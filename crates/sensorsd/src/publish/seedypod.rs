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
//! `source` also carries `"boost_port": 80` when the box's API is up: the
//! port core may `POST /api/boost` to, at the address the batch came from,
//! when the pump runs (ADR 0014). A core that doesn't know the field ignores it.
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
//!   JSON without them means all were taken. Getting the field names wrong
//!   costs log lines and counts, never readings: a refused reading is
//!   finished with either way.
//! - A `2xx` only counts as core's answer when it is a `204`, or has an empty
//!   body, or says `Content-Type: application/json` and its body parses as
//!   JSON. Anything else (a captive portal's or a proxy's page, another
//!   program at that url) is transient: the cursor stays and the status asks
//!   whether the url is seedypod's. So core's endpoint must answer with
//!   `application/json` or `204`.
//! - `400`: malformed, a bug on this side. The runner narrows it down (see
//!   `publish`).
//! - `401` or `403`: the token is missing, unknown or revoked.
//! - `413`: over core's size limit; the runner halves the batch.
//! - Anything else, a timeout or no connection: transient. That includes a
//!   `404` from a core that predates the endpoint, which an update fixes.
//!
//! At most [`MAX_REPLY`] of a reply is read, whatever its status. A `2xx`
//! JSON body longer than that is cut short, doesn't parse, and so is
//! transient like any other `2xx` that isn't core's answer; a full batch of
//! refusals is a quarter of that.
//!
//! One HTTP client per publisher, with connect and request timeouts, no
//! redirects (the token goes to the configured host only) and no proxy. The
//! token is never logged.

use std::collections::BTreeMap;
use std::error::Error;
use std::time::Duration;

use anyhow::anyhow;
use chrono::{DateTime, Utc};
use reqwest::header::CONTENT_TYPE;
use reqwest::{StatusCode, Url};
use serde::Serialize;

use super::{Batch, Delivery, Publisher, Refusal};
use crate::config::{publisher_url, SeedypodConfig, Token};
use crate::reading::{Quality, Reading, SensorKind};

pub const KIND: &str = "seedypod";

const MODEL: &str = concat!("seedypod-sensors ", env!("CARGO_PKG_VERSION"));
/// Core takes up to 1 MB a request. A full batch of 1,000 readings is about
/// 80 kB, so this only ever guards against a bug.
const MAX_BODY: usize = 1_000_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How much of a reply is read. 1,000 refusals with core's reasons are
/// about 64 kB.
const MAX_REPLY: usize = 256 * 1024;
/// How much of an error body goes into a log line.
const QUOTE: usize = 200;

pub struct Seedypod {
    name: String,
    endpoint: Url,
    token: Token,
    batch: usize,
    client: reqwest::Client,
    boost_port: Option<u16>,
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
    /// Where on this box seedypod may ask for fast readings (ADR 0014).
    #[serde(skip_serializing_if = "Option::is_none")]
    boost_port: Option<u16>,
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
    pub fn new(config: &SeedypodConfig) -> anyhow::Result<Self> {
        Self::with_timeouts(config, CONNECT_TIMEOUT, REQUEST_TIMEOUT)
    }

    fn with_timeouts(config: &SeedypodConfig, connect: Duration, request: Duration) -> anyhow::Result<Self> {
        let mut endpoint = publisher_url(&config.url).map_err(|why| anyhow!("url {why}"))?;
        // Onto whatever path the base has, with or without a trailing slash.
        if let Ok(mut path) = endpoint.path_segments_mut() {
            path.pop_if_empty().extend(["api", "readings"]);
        }
        let client = reqwest::Client::builder()
            .connect_timeout(connect)
            .timeout(request)
            .dns_resolver(crate::addresses::resolver())
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        Ok(Self {
            name: config.name.clone(),
            endpoint,
            token: config.token.clone(),
            batch: config.batch,
            client,
            boost_port: None,
        })
    }

    /// Say with each batch that the box reads faster when asked on `port`:
    /// seedypod then tells it when the pump runs (core ADR 0035).
    pub fn told_on(mut self, port: u16) -> Self {
        self.boost_port = Some(port);
        self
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
        let body = match serde_json::to_vec(&body(batch, self.boost_port)) {
            Ok(body) => body,
            Err(e) => return Delivery::Malformed(format!("can't encode the batch: {e}")),
        };
        if body.len() > MAX_BODY {
            return Delivery::TooLarge(format!("{} bytes is over seedypod's 1 MB", body.len()));
        }
        let sent = self
            .client
            .post(self.endpoint.clone())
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
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        let (text, whole) = reply(response).await;
        match status {
            s if s.is_success() => answer(s, content_type.as_deref(), &text, whole),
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

fn body<'a>(batch: &'a Batch<'_>, boost_port: Option<u16>) -> Body<'a> {
    Body {
        source: Source {
            model: MODEL,
            interval_s: batch.interval_s,
            boost_port,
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

/// The start of a reply's body, at most [`MAX_REPLY`] of it, and whether
/// that is all of it: `false` when it was longer or broke off.
async fn reply(mut response: reqwest::Response) -> (String, bool) {
    let mut body = Vec::new();
    let whole = loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let room = MAX_REPLY - body.len();
                body.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if chunk.len() > room {
                    break false;
                }
            }
            Ok(None) => break true,
            Err(_) => break false,
        }
    };
    (String::from_utf8_lossy(&body).into_owned(), whole)
}

/// What a `2xx` means: core's answer, or a reply from something that isn't
/// core, which must not count as delivered (see the module doc).
fn answer(status: StatusCode, content_type: Option<&str>, text: &str, whole: bool) -> Delivery {
    let answered = |refused| Delivery::Answered { refused };
    if status == StatusCode::NO_CONTENT || (whole && text.is_empty()) {
        return answered(Vec::new());
    }
    let not_core = |what: String| {
        Delivery::Transient(format!(
            "HTTP {} with {what}, which isn't seedypod's answer: is the url seedypod's?",
            status.as_u16()
        ))
    };
    let essence = content_type
        .map(|value| value.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .unwrap_or_default();
    if essence != "application/json" && !essence.ends_with("+json") {
        return not_core(match essence.as_str() {
            "" => "no Content-Type".to_owned(),
            other => format!("Content-Type {}", said(other)),
        });
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(json) => answered(refusals(&json)),
        Err(_) if !whole => not_core(format!("a body that broke off or is over {MAX_REPLY} bytes")),
        Err(_) => not_core("a body that isn't JSON".to_owned()),
    }
}

/// The refusals in core's answer; see the module doc for the shape and why
/// JSON that doesn't fit it reads as "all taken".
fn refusals(answer: &serde_json::Value) -> Vec<Refusal> {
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

    use axum::body::Body;
    use axum::extract::State as Shared;
    use axum::http::HeaderMap;
    use axum::response::Response;
    use axum::routing::post;
    use chrono::TimeZone;
    use serde_json::{json, Value};
    use tokio::net::{TcpListener, TcpSocket};
    use tokio::sync::watch;

    use super::super::{spawn, Pace, State, Status};
    use super::*;
    use crate::history::History;
    use crate::probes::testing::{fake_bus, handle};
    use crate::sampler;
    use SensorKind::{Ec, Ph};

    const TOKEN: &str = "s3cret-source-token";
    const JSON: &str = "application/json";
    const HTML: &str = "text/html; charset=utf-8";

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Mode {
        /// Behaves as ADR 0033 describes.
        Up,
        /// Answers every request with this status, `Content-Type` and body.
        Answers(u16, Option<&'static str>, &'static str),
        /// Answers every request with this status and more JSON than [`MAX_REPLY`].
        Long(u16),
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

    fn response(status: StatusCode, content_type: Option<&str>, body: String) -> Response {
        let mut response = Response::new(Body::from(body));
        *response.status_mut() = status;
        if let Some(content_type) = content_type {
            let value = content_type.parse().unwrap();
            response.headers_mut().insert(CONTENT_TYPE, value);
        }
        response
    }

    fn answer_json(status: StatusCode, body: Value) -> Response {
        response(status, Some(JSON), body.to_string())
    }

    async fn readings(Shared(core): Shared<Mock>, headers: HeaderMap, body: String) -> Response {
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
            Mode::Answers(status, content_type, body) => {
                return response(
                    StatusCode::from_u16(status).unwrap(),
                    content_type,
                    body.to_owned(),
                )
            }
            Mode::Long(status) => {
                let body = json!({"refused": [], "error": "e".repeat(MAX_REPLY)});
                return answer_json(StatusCode::from_u16(status).unwrap(), body);
            }
            Mode::Up => {}
        }
        let mut core = core.lock().unwrap();
        if request.authorization != Some(format!("Bearer {}", core.token)) {
            return answer_json(StatusCode::UNAUTHORIZED, json!({"error": "unauthorized"}));
        }
        let Some(posted) = request.body.get("readings").and_then(Value::as_array) else {
            return answer_json(StatusCode::BAD_REQUEST, json!({"error": "invalid batch"}));
        };
        if posted.len() > 1000 {
            return answer_json(StatusCode::PAYLOAD_TOO_LARGE, json!({"error": "too many"}));
        }
        let mut refused = Vec::new();
        for (index, reading) in posted.iter().enumerate() {
            let ts = reading["ts"].as_str().unwrap_or_default();
            if DateTime::parse_from_rfc3339(ts).is_err() || !reading["value"].is_number() {
                return answer_json(StatusCode::BAD_REQUEST, json!({"error": "invalid batch"}));
            }
            if reading["sensor"].as_str() == core.refuses {
                refused.push(json!({"index": index, "reason": "another source provides this quantity"}));
            } else {
                core.taken.push(reading.clone());
            }
        }
        let answer = json!({"current": posted.len() - refused.len(), "history": 0, "refused": refused});
        answer_json(StatusCode::OK, answer)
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
            flag: None,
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
                flag: None,
            },
            Reading {
                sensor: Ec,
                value: 1.42,
                ts: start() + Duration::from_millis(1250),
                quality: Quality::Good,
                flag: None,
            },
            Reading {
                sensor: SensorKind::WaterTemp,
                value: 21.5,
                ts: start(),
                quality: Quality::Good,
                flag: None,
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
    async fn a_batch_says_where_the_box_can_be_asked_to_read_faster() {
        let core = core();
        let url = serve(&core).await;
        deliver(&publisher("core", &url, 500).told_on(8080), &rounds(0..1)).await;

        let core = core.lock().unwrap();
        assert_eq!(
            core.requests[0].body["source"],
            json!({ "model": concat!("seedypod-sensors ", env!("CARGO_PKG_VERSION")), "interval_s": 60, "boost_port": 8080 })
        );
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
        let not_core = |status: u16, what: &str| {
            Delivery::Transient(format!(
                "HTTP {status} with {what}, which isn't seedypod's answer: is the url seedypod's?"
            ))
        };
        let cases = [
            // JSON this doesn't understand still answered for every reading,
            // and so did a reply with nothing in it.
            (200, Some(JSON), "", answered(vec![])),
            (200, None, "", answered(vec![])),
            (200, Some(HTML), "", answered(vec![])),
            (204, None, "", answered(vec![])),
            (200, Some(JSON), r#"{"refused": 2}"#, answered(vec![])),
            (200, Some(JSON), "[]", answered(vec![])),
            (
                200,
                Some("Application/JSON; charset=utf-8"),
                r#"{"accepted": 2, "refused": []}"#,
                answered(vec![]),
            ),
            (
                201,
                Some("application/vnd.seedypod+json"),
                r#"{"refused": [{"index": 1}, {"reason": "no index"}]}"#,
                answered(vec![Refusal {
                    index: 1,
                    reason: "no reason given".into(),
                }]),
            ),
            // A 200 from something that isn't core delivered nothing.
            (
                200,
                Some(HTML),
                "<html><body>Sign in to the network</body></html>",
                not_core(200, "Content-Type text/html"),
            ),
            (200, None, "ok", not_core(200, "no Content-Type")),
            (
                200,
                Some("text/plain"),
                r#"{"refused": []}"#,
                not_core(200, "Content-Type text/plain"),
            ),
            (
                200,
                Some(JSON),
                "<html></html>",
                not_core(200, "a body that isn't JSON"),
            ),
            (
                400,
                Some(JSON),
                r#"{"error": "invalid batch", "issues": []}"#,
                Delivery::Malformed("seedypod can't parse what was sent (HTTP 400): invalid batch".into()),
            ),
            (
                413,
                Some(JSON),
                r#"{"error": "batch over 1 MB"}"#,
                Delivery::TooLarge("HTTP 413 for 2 readings".into()),
            ),
            (
                500,
                None,
                "boom",
                Delivery::Transient("seedypod answered HTTP 500: boom".into()),
            ),
            (
                503,
                None,
                "",
                Delivery::Transient("seedypod answered HTTP 503: no explanation".into()),
            ),
        ];
        for (status, content_type, body, expected) in cases {
            core.lock().unwrap().mode = Mode::Answers(status, content_type, body);
            assert_eq!(
                deliver(&publisher, &rounds(0..1)).await,
                expected,
                "{status} {content_type:?} {body}"
            );
        }

        for status in [401, 403] {
            core.lock().unwrap().mode = Mode::Answers(status, Some(JSON), r#"{"error": "unauthorized"}"#);
            let delivery = deliver(&publisher, &rounds(0..1)).await;
            assert!(matches!(delivery, Delivery::Unauthorized(_)), "{delivery:?}");
            assert!(!format!("{delivery:?}").contains(TOKEN));
        }
        for status in [404, 302, 429] {
            core.lock().unwrap().mode = Mode::Answers(status, None, "");
            let delivery = deliver(&publisher, &rounds(0..1)).await;
            assert!(matches!(delivery, Delivery::Transient(_)), "{delivery:?}");
        }
    }

    #[tokio::test]
    async fn a_reply_is_read_only_so_far() {
        let core = core();
        let url = serve(&core).await;
        let publisher = publisher("core", &url, 500);

        // Valid JSON, but cut short it no longer is: not counted as delivered.
        core.lock().unwrap().mode = Mode::Long(200);
        let delivery = deliver(&publisher, &rounds(0..1)).await;
        assert!(
            matches!(&delivery, Delivery::Transient(why) if why.contains("over 262144 bytes")),
            "{delivery:?}"
        );

        core.lock().unwrap().mode = Mode::Long(500);
        let delivery = deliver(&publisher, &rounds(0..1)).await;
        let Delivery::Transient(why) = delivery else {
            panic!("{delivery:?}")
        };
        assert!(why.len() < 2 * QUOTE + 100, "{} bytes", why.len());
    }

    #[tokio::test]
    async fn a_page_from_something_that_is_not_core_moves_no_cursor() {
        let core = core();
        core.lock().unwrap().mode = Mode::Answers(200, Some(HTML), "<html>another program</html>");
        let url = serve(&core).await;
        let history = history();
        history.insert(&rounds(0..3)).unwrap();
        let running = Running::start(publisher("core", &url, 500), &history);

        until("backing off", || running.state() == State::BackingOff).await;
        let status = running.status.snapshot().remove(0);
        assert_eq!((status.delivered, status.lag), (0, 6));
        assert!(status.last_error.unwrap().contains("is the url seedypod's?"));
        assert_eq!(history.cursor("core").unwrap(), 0);

        core.lock().unwrap().mode = Mode::Up;
        until("caught up", || running.lag() == 0).await;
        assert_eq!(taken(&core), posted(&rounds(0..3)));
    }

    #[test]
    fn the_endpoint_is_added_to_the_base_urls_path() {
        for (base, endpoint) in [
            (
                "http://seedypod.local:3000",
                "http://seedypod.local:3000/api/readings",
            ),
            (
                "http://seedypod.local:3000/",
                "http://seedypod.local:3000/api/readings",
            ),
            (
                "https://example.org/base",
                "https://example.org/base/api/readings",
            ),
            (
                "https://example.org/base/",
                "https://example.org/base/api/readings",
            ),
        ] {
            assert_eq!(publisher("core", base, 500).endpoint.as_str(), endpoint);
        }
    }

    #[test]
    fn a_url_the_config_would_refuse_does_not_start_a_publisher() {
        let config = SeedypodConfig {
            name: "core".to_owned(),
            url: "http://seedypod.local:3000?x=1".to_owned(),
            token: serde_json::from_value(json!(TOKEN)).unwrap(),
            batch: 500,
        };
        let refused = Seedypod::new(&config).err().unwrap().to_string();
        assert!(refused.contains("must not have a query"), "{refused}");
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

        // A port that is bound but not listening refuses, and stays ours.
        let closed = TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let nobody = format!("http://{}", closed.local_addr().unwrap());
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
            flag: None,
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
        // Core is down: its port is bound, so it stays ours, but not
        // listening, so it refuses.
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = socket.local_addr().unwrap();

        let history = history();
        let mut stored = rounds(0..25);
        stored.insert(
            7,
            Reading {
                quality: Quality::Suspect,
                flag: None,
                ..reading(Ph, 99)
            },
        );
        history.insert(&stored).unwrap();
        let good = rounds(0..25);
        let running = Running::start(publisher("core", &format!("http://{addr}"), 20), &history);
        until("backing off", || running.state() == State::BackingOff).await;
        assert_eq!(history.cursor("core").unwrap(), 0);

        let core = core();
        serve_on(socket.listen(1024).unwrap(), &core).await;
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

        // Long enough for the hung request to time out more than once, and
        // the loop stores rounds all the while.
        until("the hung publisher timing out", || {
            hung.lock().unwrap().requests.len() >= 3
        })
        .await;
        until("the loop storing 20 rounds", || history.last_id().unwrap() >= 40).await;
        until("the healthy publisher keeping up", || {
            healthy.lock().unwrap().taken.len() >= 40
        })
        .await;
        until("the hung publisher seeing what waits", || hung_run.lag() >= 40).await;

        assert_eq!(hung_run.state(), State::BackingOff);
        assert_eq!(history.cursor("hung").unwrap(), 0);
        assert_eq!(healthy_run.state(), State::Ok);
        assert!(hung.lock().unwrap().taken.is_empty());

        stop.send(()).unwrap();
        reading_loop.await.unwrap();
    }
}
