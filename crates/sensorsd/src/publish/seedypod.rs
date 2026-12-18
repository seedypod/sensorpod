//! The seedypod publisher: `POST {url}/api/readings` on seedypod's core, with
//! the external source's token (core ADR 0033).
//!
//! **What is sent.** Readings in canonical units with the time each was
//! read, how often the box reads, and when each probe was last calibrated:
//!
//! ```json
//! { "source": { "model": "seedypod-sensors 0.1.0", "interval_s": 60 },
//!   "readings": [ { "sensor": "ph", "value": 6.12, "unit": "pH", "ts": "2026-12-17T10:00:00Z" } ],
//!   "calibrated": { "ph": "2026-12-15T09:00:00Z" } }
//! ```
//!
//! **Suspect readings are not sent.** ADR 0033 has no quality field: core
//! would show a suspect reading as current, record it, and let Autopilot act
//! on it. A reading is suspect when the probe was out of its range, when it
//! wasn't temperature-compensated, or when the box's clock wasn't
//! synchronised, and then its timestamp can't be trusted either. They stay in
//! the local history and on the box's own page; the cursor moves past them.
//! While every reading is suspect seedypod gets nothing, and the sensor goes
//! stale there, which is the honest picture.
//!
//! **What core answers**, and what it means here:
//!
//! - `200`: every reading is answered for. The body this expects is
//!   `{ "current": 2, "history": 0, "refused": [ { "index": 1, "reason": "…" } ] }`
//!   with `index` counting from 0 into the `readings` that were posted. The
//!   ADR fixes what the body says, not its field names, so the parse is
//!   tolerant: only `refused[].index` and `refused[].reason` are read, and
//!   a body without them (or not JSON at all) means all were taken. Getting
//!   this wrong costs log lines and counts, never readings: a refused reading
//!   is finished with either way.
//! - `400`: malformed, a bug on this side. The runner narrows it down (see
//!   `publish`).
//! - `401` or `403`: the token is missing, unknown or revoked.
//! - `413`: over core's size limit; the runner halves the batch.
//! - Anything else, a timeout or no connection: transient. That includes a
//!   `404` from a core that predates the endpoint, which an update fixes.
//!
//! One HTTP client per publisher, with connect and request timeouts, no
//! redirects (the token goes to the configured host only) and no proxy. The
//! token is never logged.

use std::collections::BTreeMap;
use std::error::Error;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::header::CONTENT_TYPE;
use reqwest::StatusCode;
use serde::Serialize;

use super::{Batch, Delivery, Publisher, Refusal};
use crate::config::{SeedypodConfig, Token};
use crate::reading::{Quality, Reading, SensorKind};

pub const KIND: &str = "seedypod";

const MODEL: &str = concat!("seedypod-sensors ", env!("CARGO_PKG_VERSION"));
/// Core takes up to 1 MB a request. A full batch of 1,000 readings is about
/// 80 kB, so this only ever guards against a bug.
const MAX_BODY: usize = 1_000_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How much of an error body goes into a log line.
const QUOTE: usize = 200;

pub struct Seedypod {
    name: String,
    endpoint: String,
    token: Token,
    batch: usize,
    client: reqwest::Client,
}

#[derive(Serialize)]
struct Body<'a> {
    source: Source,
    readings: Vec<Item<'a>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    calibrated: BTreeMap<&'static str, &'a DateTime<Utc>>,
}

#[derive(Serialize)]
struct Source {
    model: &'static str,
    interval_s: u64,
}

#[derive(Serialize)]
struct Item<'a> {
    sensor: SensorKind,
    value: f64,
    unit: &'static str,
    /// RFC 3339 in UTC, so always with an offset (`Z`).
    ts: &'a DateTime<Utc>,
}

impl Seedypod {
    pub fn new(config: &SeedypodConfig) -> reqwest::Result<Self> {
        Self::with_timeouts(config, CONNECT_TIMEOUT, REQUEST_TIMEOUT)
    }

    fn with_timeouts(config: &SeedypodConfig, connect: Duration, request: Duration) -> reqwest::Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(connect)
            .timeout(request)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        Ok(Self {
            name: config.name.clone(),
            endpoint: format!("{}/api/readings", config.url.trim_end_matches('/')),
            token: config.token.clone(),
            batch: config.batch,
            client,
        })
    }
}

impl Publisher for Seedypod {
    fn name(&self) -> &str {
        &self.name
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    fn batch(&self) -> usize {
        self.batch
    }

    fn wants(&self, reading: &Reading) -> bool {
        reading.quality == Quality::Good
    }

    async fn deliver(&self, batch: &Batch<'_>) -> Delivery {
        let body = match serde_json::to_vec(&body(batch)) {
            Ok(body) => body,
            Err(e) => return Delivery::Malformed(format!("can't encode the batch: {e}")),
        };
        if body.len() > MAX_BODY {
            return Delivery::TooLarge(format!("{} bytes is over seedypod's 1 MB", body.len()));
        }
        let sent = self
            .client
            .post(&self.endpoint)
            .bearer_auth(self.token.expose())
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await;
        let response = match sent {
            Ok(response) => response,
            Err(e) => return Delivery::Transient(chain(&e)),
        };
        let status = response.status();
        // An answer whose body can't be read was still an answer.
        let text = response.text().await.unwrap_or_default();
        match status {
            s if s.is_success() => Delivery::Answered {
                refused: refusals(&text),
            },
            StatusCode::BAD_REQUEST => Delivery::Malformed(format!(
                "seedypod can't parse what was sent (HTTP 400): {}",
                said(&text)
            )),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Delivery::Unauthorized(format!(
                "seedypod doesn't accept the token (HTTP {}): check the external source in \
                 seedypod's Settings and the token in this box's config",
                status.as_u16()
            )),
            StatusCode::PAYLOAD_TOO_LARGE => {
                Delivery::TooLarge(format!("HTTP 413 for {} readings", batch.readings.len()))
            }
            StatusCode::NOT_FOUND => Delivery::Transient(
                "seedypod has no /api/readings (HTTP 404): is the url right, and is seedypod up to date?"
                    .to_owned(),
            ),
            s => Delivery::Transient(format!("seedypod answered HTTP {}: {}", s.as_u16(), said(&text))),
        }
    }
}

fn body<'a>(batch: &'a Batch<'_>) -> Body<'a> {
    Body {
        source: Source {
            model: MODEL,
            interval_s: batch.interval_s,
        },
        readings: batch
            .readings
            .iter()
            .map(|reading| Item {
                sensor: reading.sensor,
                value: reading.value,
                unit: reading.sensor.unit(),
                ts: &reading.ts,
            })
            .collect(),
        calibrated: batch
            .calibrated
            .iter()
            .map(|(sensor, at)| (sensor.as_str(), at))
            .collect(),
    }
}

/// The refusals in a `200` body; see the module doc for the shape and why a
/// body that doesn't fit it reads as "all taken".
fn refusals(text: &str) -> Vec<Refusal> {
    let Ok(answer) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(refused) = answer.get("refused").and_then(|r| r.as_array()) else {
        return Vec::new();
    };
    refused
        .iter()
        .filter_map(|entry| {
            let index = usize::try_from(entry.get("index")?.as_u64()?).ok()?;
            let reason = entry.get("reason").and_then(|r| r.as_str());
            Some(Refusal {
                index,
                reason: reason.unwrap_or("no reason given").to_owned(),
            })
        })
        .collect()
}

/// What an error body says, short enough for a log line: its `error` field,
/// as core's endpoints give one, or else the start of the text.
fn said(text: &str) -> String {
    let error = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("error")?.as_str().map(str::to_owned));
    let said = error.unwrap_or_else(|| text.trim().to_owned());
    if said.is_empty() {
        return "no explanation".to_owned();
    }
    match said.char_indices().nth(QUOTE) {
        Some((end, _)) => format!("{}…", &said[..end]),
        None => said,
    }
}

/// An error with its causes: reqwest's own message stops at "error sending
/// request", and the cause (refused, timed out, no such host) is the useful part.
fn chain(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use axum::extract::State as Shared;
    use axum::http::HeaderMap;
    use axum::routing::post;
    use chrono::TimeZone;
    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tokio::sync::watch;

    use super::super::{spawn, Pace, State, Status};
    use super::*;
    use crate::history::History;
    use crate::probes::testing::{fake_bus, handle};
    use crate::sampler;
    use SensorKind::{Ec, Ph};

    const TOKEN: &str = "s3cret-source-token";

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Mode {
        /// Behaves as ADR 0033 describes.
        Up,
        /// Answers every request with this status and body.
        Answers(u16, &'static str),
        /// Takes the request and never answers.
        Hung,
    }

    #[derive(Debug, Clone, PartialEq)]
    struct Request {
        authorization: Option<String>,
        content_type: Option<String>,
        body: Value,
    }

    /// A stand-in for seedypod's core.
    struct Core {
        mode: Mode,
        token: &'static str,
        /// Refuses every reading of this sensor, as core does for a quantity
        /// another source owns.
        refuses: Option<&'static str>,
        requests: Vec<Request>,
        /// The readings it took, as they were posted.
        taken: Vec<Value>,
    }

    type Mock = Arc<Mutex<Core>>;

    fn core() -> Mock {
        Arc::new(Mutex::new(Core {
            mode: Mode::Up,
            token: TOKEN,
            refuses: None,
            requests: Vec::new(),
            taken: Vec::new(),
        }))
    }

    async fn readings(Shared(core): Shared<Mock>, headers: HeaderMap, body: String) -> (StatusCode, String) {
        let header = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_owned());
        let request = Request {
            authorization: header("authorization"),
            content_type: header("content-type"),
            body: serde_json::from_str(&body).unwrap_or(Value::Null),
        };
        let mode = {
            let mut core = core.lock().unwrap();
            core.requests.push(request.clone());
            core.mode
        };
        match mode {
            Mode::Hung => std::future::pending().await,
            Mode::Answers(status, body) => return (StatusCode::from_u16(status).unwrap(), body.to_owned()),
            Mode::Up => {}
        }
        let mut core = core.lock().unwrap();
        if request.authorization != Some(format!("Bearer {}", core.token)) {
            return (
                StatusCode::UNAUTHORIZED,
                json!({"error": "unauthorized"}).to_string(),
            );
        }
        let Some(posted) = request.body.get("readings").and_then(Value::as_array) else {
            return (
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid batch"}).to_string(),
            );
        };
        if posted.len() > 1000 {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error": "too many"}).to_string(),
            );
        }
        let mut refused = Vec::new();
        for (index, reading) in posted.iter().enumerate() {
            let ts = reading["ts"].as_str().unwrap_or_default();
            if DateTime::parse_from_rfc3339(ts).is_err() || !reading["value"].is_number() {
                return (
                    StatusCode::BAD_REQUEST,
                    json!({"error": "invalid batch"}).to_string(),
                );
            }
            if reading["sensor"].as_str() == core.refuses {
                refused.push(json!({"index": index, "reason": "another source provides this quantity"}));
            } else {
                core.taken.push(reading.clone());
            }
        }
        let answer = json!({"current": posted.len() - refused.len(), "history": 0, "refused": refused});
        (StatusCode::OK, answer.to_string())
    }

    async fn serve_on(listener: TcpListener, core: &Mock) -> String {
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .route("/api/readings", post(readings))
            .with_state(core.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    async fn serve(core: &Mock) -> String {
        serve_on(TcpListener::bind("127.0.0.1:0").await.unwrap(), core).await
    }

    fn publisher(name: &str, url: &str, batch: usize) -> Seedypod {
        let config = SeedypodConfig {
            name: name.to_owned(),
            url: url.to_owned(),
            token: serde_json::from_value(json!(TOKEN)).unwrap(),
            batch,
        };
        Seedypod::with_timeouts(&config, Duration::from_millis(300), Duration::from_millis(300)).unwrap()
    }

    fn start() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 10, 0, 0).unwrap()
    }

    fn reading(sensor: SensorKind, minute: u32) -> Reading {
        Reading {
            sensor,
            value: 6.0 + f64::from(minute) / 100.0,
            ts: start() + Duration::from_secs(u64::from(minute) * 60),
            quality: Quality::Good,
        }
    }

    fn rounds(minutes: std::ops::Range<u32>) -> Vec<Reading> {
        minutes.flat_map(|m| [reading(Ph, m), reading(Ec, m)]).collect()
    }

    /// What core should have of `readings`: sensor, value and the time each was read.
    fn posted(readings: &[Reading]) -> Vec<(String, f64, DateTime<Utc>)> {
        let wire = |r: &Reading| (r.sensor.as_str().to_owned(), r.value, r.ts);
        readings.iter().map(wire).collect()
    }

    fn taken(core: &Mock) -> Vec<(String, f64, DateTime<Utc>)> {
        let core = core.lock().unwrap();
        let read = |r: &Value| {
            (
                r["sensor"].as_str().unwrap().to_owned(),
                r["value"].as_f64().unwrap(),
                r["ts"].as_str().unwrap().parse().unwrap(),
            )
        };
        core.taken.iter().map(read).collect()
    }

    async fn deliver(publisher: &Seedypod, readings: &[Reading]) -> Delivery {
        let batch = Batch {
            readings,
            calibrated: &HashMap::new(),
            interval_s: 60,
        };
        publisher.deliver(&batch).await
    }

    /// Wait, in real time, for something a task on real sockets will do.
    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let patience = std::time::Instant::now();
        while !done() {
            assert!(
                patience.elapsed() < Duration::from_secs(20),
                "never happened: {what}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// The runner's waits, short enough to test on real sockets.
    fn quick() -> Pace {
        Pace {
            poll: Duration::from_millis(10),
            backoff_start: Duration::from_millis(10),
            backoff_cap: Duration::from_millis(40),
            hold: Duration::from_millis(40),
            answer_within: Duration::from_secs(5),
        }
    }

    struct Running {
        status: Status,
    }

    impl Running {
        fn start(publisher: Seedypod, history: &History) -> Self {
            let status = Status::default();
            let slot = status.add(publisher.name(), KIND);
            spawn(publisher, history.clone(), 60, slot, quick());
            Self { status }
        }

        fn state(&self) -> State {
            self.status.snapshot()[0].state
        }

        fn lag(&self) -> u64 {
            self.status.snapshot()[0].lag
        }
    }

    fn history() -> History {
        History::open_in_memory(Duration::from_secs(365 * 86_400)).unwrap()
    }

    #[tokio::test]
    async fn the_request_is_the_one_adr_0033_specifies() {
        let core = core();
        let url = serve(&core).await;
        let sent = [
            Reading {
                sensor: Ph,
                value: 6.12,
                ts: start(),
                quality: Quality::Good,
            },
            Reading {
                sensor: Ec,
                value: 1.42,
                ts: start() + Duration::from_millis(1250),
                quality: Quality::Good,
            },
            Reading {
                sensor: SensorKind::WaterTemp,
                value: 21.5,
                ts: start(),
                quality: Quality::Good,
            },
        ];
        let calibrated = HashMap::from([
            (Ph, Utc.with_ymd_and_hms(2026, 12, 15, 9, 0, 0).unwrap()),
            (Ec, Utc.with_ymd_and_hms(2026, 12, 15, 9, 10, 0).unwrap()),
        ]);
        let batch = Batch {
            readings: &sent,
            calibrated: &calibrated,
            interval_s: 60,
        };

        let delivery = publisher("core", &url, 500).deliver(&batch).await;

        assert_eq!(delivery, Delivery::Answered { refused: vec![] });
        let core = core.lock().unwrap();
        assert_eq!(
            core.requests,
            [Request {
                authorization: Some(format!("Bearer {TOKEN}")),
                content_type: Some("application/json".into()),
                body: json!({
                    "source": { "model": concat!("seedypod-sensors ", env!("CARGO_PKG_VERSION")), "interval_s": 60 },
                    "readings": [
                        { "sensor": "ph", "value": 6.12, "unit": "pH", "ts": "2026-12-17T10:00:00Z" },
                        { "sensor": "ec", "value": 1.42, "unit": "mS/cm", "ts": "2026-12-17T10:00:01.250Z" },
                        { "sensor": "water_temp", "value": 21.5, "unit": "°C", "ts": "2026-12-17T10:00:00Z" }
                    ],
                    "calibrated": { "ph": "2026-12-15T09:00:00Z", "ec": "2026-12-15T09:10:00Z" }
                }),
            }]
        );
    }

    #[tokio::test]
    async fn calibrated_is_left_out_when_nothing_is_calibrated_and_a_trailing_slash_is_fine() {
        let core = core();
        let url = serve(&core).await;
        deliver(&publisher("core", &format!("{url}/"), 500), &rounds(0..1)).await;

        let core = core.lock().unwrap();
        assert_eq!(core.requests.len(), 1);
        let body = core.requests[0].body.as_object().unwrap();
        assert_eq!(body.keys().collect::<Vec<_>>(), ["readings", "source"]);
    }

    #[tokio::test]
    async fn refusals_come_back_with_their_index_and_reason() {
        let core = core();
        core.lock().unwrap().refuses = Some("ec");
        let url = serve(&core).await;

        let delivery = deliver(&publisher("core", &url, 500), &rounds(0..2)).await;

        let refusal = |index| Refusal {
            index,
            reason: "another source provides this quantity".into(),
        };
        assert_eq!(
            delivery,
            Delivery::Answered {
                refused: vec![refusal(1), refusal(3)]
            }
        );
        assert_eq!(taken(&core), posted(&[reading(Ph, 0), reading(Ph, 1)]));
    }

    #[tokio::test]
    async fn each_answer_core_can_give_means_what_the_adr_says() {
        let core = core();
        let url = serve(&core).await;
        let publisher = publisher("core", &url, 500);
        let answered = |refused| Delivery::Answered { refused };
        let cases = [
            // A 200 this doesn't understand still answered for every reading.
            (200, "", answered(vec![])),
            (200, "ok", answered(vec![])),
            (200, r#"{"refused": 2}"#, answered(vec![])),
            (200, r#"{"accepted": 2, "refused": []}"#, answered(vec![])),
            (
                200,
                r#"{"refused": [{"index": 1}, {"reason": "no index"}]}"#,
                answered(vec![Refusal {
                    index: 1,
                    reason: "no reason given".into(),
                }]),
            ),
            (
                400,
                r#"{"error": "invalid batch", "issues": []}"#,
                Delivery::Malformed("seedypod can't parse what was sent (HTTP 400): invalid batch".into()),
            ),
            (
                413,
                r#"{"error": "batch over 1 MB"}"#,
                Delivery::TooLarge("HTTP 413 for 2 readings".into()),
            ),
            (
                500,
                "boom",
                Delivery::Transient("seedypod answered HTTP 500: boom".into()),
            ),
            (
                503,
                "",
                Delivery::Transient("seedypod answered HTTP 503: no explanation".into()),
            ),
        ];
        for (status, body, expected) in cases {
            core.lock().unwrap().mode = Mode::Answers(status, body);
            assert_eq!(
                deliver(&publisher, &rounds(0..1)).await,
                expected,
                "{status} {body}"
            );
        }

        for status in [401, 403] {
            core.lock().unwrap().mode = Mode::Answers(status, r#"{"error": "unauthorized"}"#);
            let delivery = deliver(&publisher, &rounds(0..1)).await;
            assert!(matches!(delivery, Delivery::Unauthorized(_)), "{delivery:?}");
            assert!(!format!("{delivery:?}").contains(TOKEN));
        }
        for status in [404, 302, 429] {
            core.lock().unwrap().mode = Mode::Answers(status, "");
            let delivery = deliver(&publisher, &rounds(0..1)).await;
            assert!(matches!(delivery, Delivery::Transient(_)), "{delivery:?}");
        }
    }

    #[tokio::test]
    async fn a_core_that_never_answers_is_a_timeout_and_one_that_is_down_a_refusal_both_transient() {
        let core = core();
        core.lock().unwrap().mode = Mode::Hung;
        let url = serve(&core).await;
        let asked = std::time::Instant::now();
        let delivery = deliver(&publisher("core", &url, 500), &rounds(0..1)).await;
        assert!(
            matches!(&delivery, Delivery::Transient(why) if why.contains("timed out")),
            "{delivery:?}"
        );
        assert!(asked.elapsed() < Duration::from_secs(5));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let nobody = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let delivery = deliver(&publisher("core", &nobody, 500), &rounds(0..1)).await;
        assert!(matches!(delivery, Delivery::Transient(_)), "{delivery:?}");
        assert!(!format!("{delivery:?}").contains(TOKEN));
    }

    #[test]
    fn suspect_readings_are_not_for_seedypod() {
        let publisher = publisher("core", "http://127.0.0.1:9", 500);
        assert!(publisher.wants(&reading(Ph, 0)));
        assert!(!publisher.wants(&Reading {
            quality: Quality::Suspect,
            ..reading(Ph, 0)
        }));
    }

    #[test]
    fn a_long_error_body_is_quoted_short() {
        let quoted = said(&"é".repeat(1000));
        assert_eq!(quoted.chars().count(), QUOTE + 1);
        assert!(quoted.ends_with('…'));
    }

    #[tokio::test]
    async fn core_comes_back_and_gets_everything_it_missed_then_revokes_the_token_and_restores_it() {
        // Nothing is listening yet: core is down.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let history = history();
        let mut stored = rounds(0..25);
        stored.insert(
            7,
            Reading {
                quality: Quality::Suspect,
                ..reading(Ph, 99)
            },
        );
        history.insert(&stored).unwrap();
        let good = rounds(0..25);
        let running = Running::start(publisher("core", &format!("http://{addr}"), 20), &history);
        until("backing off", || running.state() == State::BackingOff).await;
        assert_eq!(history.cursor("core").unwrap(), 0);

        let core = core();
        serve_on(TcpListener::bind(addr).await.unwrap(), &core).await;
        until("caught up", || running.lag() == 0).await;

        assert_eq!(taken(&core), posted(&good));
        let sizes: Vec<usize> = {
            let core = core.lock().unwrap();
            let size = |r: &Request| r.body["readings"].as_array().unwrap().len();
            core.requests.iter().map(size).collect()
        };
        assert_eq!(sizes.iter().sum::<usize>(), 50);
        assert!(sizes.iter().all(|&n| n <= 20) && sizes.len() >= 3, "{sizes:?}");
        assert_eq!(history.cursor("core").unwrap(), 51);
        assert_eq!(running.state(), State::Ok);

        core.lock().unwrap().token = "a-new-token";
        history.insert(&rounds(25..27)).unwrap();
        until("unauthorized", || running.state() == State::Unauthorized).await;
        assert_eq!(history.cursor("core").unwrap(), 51);
        let status = running.status.snapshot().remove(0);
        assert!(!status.last_error.unwrap().contains(TOKEN));

        core.lock().unwrap().token = TOKEN;
        until("delivering again", || running.lag() == 0).await;
        assert_eq!(taken(&core), posted(&rounds(0..27)));
        assert_eq!(running.state(), State::Ok);
    }

    #[tokio::test]
    async fn a_hung_core_does_not_slow_the_reading_loop_or_another_publisher() {
        let (hung, healthy) = (core(), core());
        hung.lock().unwrap().mode = Mode::Hung;
        let (hung_url, healthy_url) = (serve(&hung).await, serve(&healthy).await);

        let history = history();
        let hung_run = Running::start(publisher("hung", &hung_url, 500), &history);
        let healthy_run = Running::start(publisher("healthy", &healthy_url, 500), &history);

        // The real loop, on a fake bus, storing into the history both read from.
        let bus = fake_bus(&[Ph, Ec]);
        let (latest, _latest) = watch::channel(sampler::Latest::default());
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let reading_loop = tokio::spawn(sampler::run(
            handle(&bus, &[Ph, Ec]),
            Arc::new(history.clone()),
            Duration::from_millis(20),
            latest,
            async {
                let _ = stopped.await;
            },
        ));

        // Long enough for the hung request to time out more than once.
        until("the hung publisher timing out", || {
            hung.lock().unwrap().requests.len() >= 3
        })
        .await;
        let rounds_stored = history.last_id().unwrap() / 2;
        // Two timeouts of 300 ms before the third request: some 30 rounds at 20 ms.
        assert!(rounds_stored >= 20, "only {rounds_stored} rounds were stored");
        until("the healthy publisher keeping up", || {
            healthy.lock().unwrap().taken.len() >= 40
        })
        .await;

        assert_eq!(hung_run.state(), State::BackingOff);
        assert_eq!(history.cursor("hung").unwrap(), 0);
        assert!(hung_run.lag() >= 40);
        assert_eq!(healthy_run.state(), State::Ok);
        assert!(hung.lock().unwrap().taken.is_empty());

        stop.send(()).unwrap();
        reading_loop.await.unwrap();
    }
}
