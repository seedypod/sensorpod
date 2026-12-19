use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use ezo::fake::{FakeBus, Fault};
use serde_json::{json, Value};
use tokio::sync::watch;
use tower::ServiceExt;

use super::*;
use crate::probes::testing::{fake_bus, handle, start, EC, PH};
use crate::reading::{Flag, Quality, Reading};
use SensorKind::{Ec, Ph, WaterTemp};

/// The box as built, with the API's clock held at `now()`.
struct Box {
    bus: FakeBus,
    history: History,
    latest: watch::Sender<Latest>,
    state: ApiState,
}

/// Well after the probes' test clock starts, so their timestamps are in the past.
fn now() -> DateTime<Utc> {
    start() + TimeDelta::hours(1)
}

fn the_box() -> Box {
    box_with(&[Ph, Ec])
}

fn box_with(sensors: &[SensorKind]) -> Box {
    let history = History::open_in_memory(Duration::from_secs(365 * 86_400)).unwrap();
    box_on(sensors, history, "")
}

/// A box on `history`, with `config` after its probes. It is called `Tank`
/// and its clock counts as set.
fn box_on(sensors: &[SensorKind], history: History, config: &str) -> Box {
    let bus = fake_bus(sensors);
    let (latest, receiver) = watch::channel(Latest::default());
    let blocks: String = sensors
        .iter()
        .map(|s| format!("[[probes]]\nsensor = \"{}\"\n", s.as_str()))
        .collect();
    let config: Config = format!("{blocks}{config}").parse().unwrap();
    let mut state = ApiState::new(&config, history.clone(), receiver, handle(&bus, sensors));
    state.clock = Arc::new(now);
    state.synced = Arc::new(|| true);
    state.hosts = Hosts::new(Some("Tank".to_owned()), &config.api.allowed_hosts);
    Box {
        bus,
        history,
        latest,
        state,
    }
}

/// Call the box something, as its Settings page would.
fn rename(b: &Box, name: &str) {
    let version = b.state.settings.view().version;
    let change = serde_json::from_value(json!({"version": version, "name": name})).unwrap();
    b.state.settings.save(change).unwrap();
}

/// How a browser on the LAN names the box when it has nothing better.
const ADDRESS: &str = "192.168.1.20";

fn reading(sensor: SensorKind, value: f64, age: TimeDelta) -> Reading {
    Reading {
        sensor,
        value,
        ts: now() - age,
        quality: Quality::Good,
        flag: None,
    }
}

impl Box {
    fn app(&self) -> Router {
        router(self.state.clone())
    }

    /// Under the box's address, unless the request names a host itself.
    async fn send(&self, mut request: Request<Body>) -> (StatusCode, Value) {
        let headers = request.headers_mut();
        headers
            .entry(header::HOST)
            .or_insert(HeaderValue::from_static(ADDRESS));
        let response = self.app().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| panic!("not JSON: {:?}", String::from_utf8_lossy(&bytes)));
        (status, body)
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        self.send(Request::get(path).body(Body::empty()).unwrap()).await
    }

    async fn post(&self, path: &str, body: &str) -> (StatusCode, Value) {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap();
        self.send(request).await
    }

    /// A POST that must succeed.
    async fn done(&self, path: &str) -> Value {
        let (status, body) = self.post(path, "").await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        body
    }

    /// A calibration step that must be refused for its order; the message.
    async fn refused(&self, step: &str) -> String {
        let (status, body) = self.post(&format!("/api/calibration/{step}"), "").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(error(&body).0, "out_of_order");
        error(&body).1.to_owned()
    }

    fn show(&self, readings: &[Reading], errors: &[(SensorKind, &str)]) {
        self.latest.send_replace(Latest {
            readings: readings.iter().map(|r| (r.sensor, r.clone())).collect(),
            errors: errors.iter().map(|(s, e)| (*s, (*e).to_owned())).collect(),
        });
    }

    fn cal_commands(&self) -> Vec<String> {
        let sent = self.bus.commands().into_iter().map(|(_, c)| c);
        sent.filter(|c| c.starts_with("Cal,") && c != "Cal,?").collect()
    }

    fn recorded(&self) -> Vec<(SensorKind, String)> {
        let log = self.history.calibrations(100).unwrap();
        log.into_iter().rev().map(|c| (c.sensor, c.point)).collect()
    }
}

fn error(body: &Value) -> (&str, &str) {
    (body["error"].as_str().unwrap(), body["message"].as_str().unwrap())
}

#[tokio::test]
async fn current_readings_say_how_old_and_how_good_each_one_is() {
    let b = the_box();
    let mut suspect = reading(Ec, 1.413, TimeDelta::seconds(12));
    suspect.quality = Quality::Suspect;
    suspect.flag = Some(Flag::ClockUnset);
    b.show(&[reading(Ph, 6.21, TimeDelta::seconds(13)), suspect], &[]);

    let (status, body) = b.get("/api/readings").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "now": "2026-12-17T09:00:00Z",
            "name": null,
            "interval_s": 60,
            "stale_after_s": 180,
            "clock_synchronized": true,
            "boost": null,
            "top_off": null,
            "advice": [],
            "readings": [
                {"sensor": "ph", "unit": "pH", "value": 6.21, "ts": "2026-12-17T08:59:47Z",
                 "quality": "good", "flag": null, "age_s": 13, "status": "good", "error": null,
                 "calibrated": null, "target": {"low": 5.5, "high": 6.5}, "position": "within"},
                {"sensor": "ec", "unit": "mS/cm", "value": 1.413, "ts": "2026-12-17T08:59:48Z",
                 "quality": "suspect", "flag": "clock_unset", "age_s": 12, "status": "suspect", "error": null,
                 "calibrated": null, "target": {"low": 1.0, "high": 2.0}, "position": "within"},
            ]
        })
    );

    let (status, one) = b.get("/api/readings/ec").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one, body["readings"][1]);
}

#[tokio::test]
async fn a_failing_probe_keeps_its_last_reading_beside_the_error() {
    let b = the_box();
    b.show(
        &[
            reading(Ph, 6.2, TimeDelta::seconds(10)),
            reading(Ec, 1.4, TimeDelta::minutes(30)),
        ],
        &[(Ec, "I²C bus: no ACK from 0x64")],
    );

    let (_, body) = b.get("/api/readings").await;
    let ec = &body["readings"][1];
    assert_eq!(ec["status"], "error");
    assert_eq!(ec["error"], "I²C bus: no ACK from 0x64");
    assert_eq!(ec["value"], 1.4);
    assert_eq!(ec["age_s"], 1800);
    assert_eq!(body["readings"][0]["status"], "good");
}

#[tokio::test]
async fn a_reading_older_than_three_intervals_is_stale() {
    let b = the_box();
    b.show(
        &[
            reading(Ph, 6.2, TimeDelta::seconds(180)),
            reading(Ec, 1.4, TimeDelta::seconds(181)),
        ],
        &[],
    );
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["readings"][0]["status"], "good");
    assert_eq!(body["readings"][1]["status"], "stale");
}

#[tokio::test]
async fn a_reading_says_where_it_sits_against_its_target_and_whether_the_probe_is_calibrated() {
    let history = History::open_in_memory(Duration::from_secs(86_400)).unwrap();
    let b = box_on(&[Ph, Ec], history, "[targets.ph]\nlow = 5.8\nhigh = 6.2\n");
    rename(&b, "Lettuce tank");
    b.show(
        &[
            reading(Ph, 6.21, TimeDelta::seconds(3)),
            reading(Ec, 0.4, TimeDelta::seconds(2)),
        ],
        &[],
    );
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["name"], "Lettuce tank");
    let (ph, ec) = (&body["readings"][0], &body["readings"][1]);
    assert_eq!(ph["target"], json!({"low": 5.8, "high": 6.2}));
    assert_eq!(
        (&ph["position"], &ec["position"]),
        (&json!("above"), &json!("below"))
    );
    // Nobody has asked the circuits yet.
    assert_eq!(ph["calibrated"], Value::Null);

    // Asking them, here through the calibration endpoint, is remembered.
    b.get("/api/calibration").await;
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["readings"][0]["calibrated"], false);
    // One point is a calibration (knowledge/calibration/ph.md): narrower, but valid.
    b.done("/api/calibration/ph/mid").await;
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["readings"][0]["calibrated"], true);
    assert_eq!(body["readings"][1]["calibrated"], false);
    b.done("/api/calibration/ph/clear").await;
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["readings"][0]["calibrated"], false);
    let (_, health) = b.get("/api/health").await;
    assert_eq!(health["name"], "Lettuce tank");
}

#[tokio::test]
async fn history_says_how_often_the_box_was_reading() {
    let b = the_box();
    b.history
        .record_interval(now() - TimeDelta::hours(3), 60)
        .unwrap();
    b.history
        .record_interval(now() - TimeDelta::minutes(30), 900)
        .unwrap();
    let mut handled = reading(Ph, 4.0, TimeDelta::minutes(5));
    (handled.quality, handled.flag) = (Quality::Suspect, Some(Flag::Calibration));
    b.history.insert(&[handled]).unwrap();
    let want = json!([
        {"from": "2026-12-17T06:00:00Z", "interval_s": 60},
        {"from": "2026-12-17T08:30:00Z", "interval_s": 900},
    ]);
    let (_, raw) = b.get("/api/history/ph?last=1h").await;
    assert_eq!(raw["intervals"], want);
    assert_eq!(raw["readings"][0]["flag"], "calibration");
    let (_, buckets) = b.get("/api/history/ph/buckets?last=1h&buckets=4").await;
    assert_eq!(buckets["intervals"], want);
    let bucket = &buckets["buckets"][0];
    assert_eq!(
        (&bucket["suspect"], &bucket["calibration"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(bucket["good_mean"], Value::Null);
}

#[tokio::test]
async fn before_the_first_round_the_history_stands_in() {
    let b = the_box();
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(
        body["readings"][0],
        json!({"sensor": "ph", "unit": "pH", "value": null, "ts": null, "quality": null, "flag": null,
               "age_s": null, "status": "waiting", "error": null, "calibrated": null,
               "target": {"low": 5.5, "high": 6.5}, "position": null})
    );

    b.history
        .insert(&[reading(Ph, 6.4, TimeDelta::minutes(20))])
        .unwrap();
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["readings"][0]["value"], 6.4);
    assert_eq!(body["readings"][0]["status"], "stale");
    assert_eq!(body["readings"][1]["status"], "waiting");
}

#[tokio::test]
async fn a_sensor_the_box_does_not_have_is_not_found() {
    let b = the_box();
    for path in [
        "/api/readings/water_temp",
        "/api/readings/orp",
        "/api/history/water_temp",
        "/api/history/pH/buckets",
        "/api/calibration/water_temp",
    ] {
        let (status, body) = b.get(path).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(error(&body).0, "not_found");
        assert!(error(&body).1.contains("it has: ph, ec"), "{body}");
    }
    let (status, body) = b.get("/api/nothing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error(&body).0, "not_found");
    let (status, body) = b.post("/api/readings", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(error(&body).0, "method_not_allowed");
}

#[tokio::test]
async fn raw_history_is_a_time_range_oldest_first_with_a_limit() {
    let b = the_box();
    let stored: Vec<_> = (1..=5)
        .map(|i| {
            reading(
                Ph,
                6.0 + f64::from(i) / 10.0,
                TimeDelta::minutes(i64::from(6 - i) * 10),
            )
        })
        .collect();
    b.history.insert(&stored).unwrap();
    b.history
        .insert(&[reading(Ec, 1.5, TimeDelta::minutes(5))])
        .unwrap();

    let (status, body) = b.get("/api/history/ph").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["from"], "2026-12-16T09:00:00Z");
    assert_eq!(body["to"], "2026-12-17T09:00:00Z");
    assert_eq!(body["truncated"], false);
    assert_eq!(body["next_from"], Value::Null);
    assert_eq!(body["limit"], 1000);
    let values: Vec<_> = body["readings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["value"].as_f64().unwrap())
        .collect();
    assert_eq!(values, [6.1, 6.2, 6.3, 6.4, 6.5]);
    assert_eq!(
        body["readings"][0],
        json!({"value": 6.1, "ts": "2026-12-17T08:10:00Z", "quality": "good", "flag": null})
    );

    let (_, body) = b.get("/api/history/ph?limit=2").await;
    assert_eq!(body["readings"].as_array().unwrap().len(), 2);
    assert_eq!(body["truncated"], true);
    assert_eq!(body["readings"][1]["value"], 6.2);

    let (_, body) = b.get("/api/history/ph?last=25m").await;
    assert_eq!(body["readings"].as_array().unwrap().len(), 2);

    // `to` is exclusive, `from` inclusive.
    let (_, body) = b
        .get("/api/history/ph?from=2026-12-17T08:20:00Z&to=2026-12-17T08:40:00%2B00:00")
        .await;
    assert_eq!(body["readings"].as_array().unwrap().len(), 2);
    assert_eq!(body["readings"][0]["value"], 6.2);
}

#[tokio::test]
async fn bucketed_history_gives_a_mean_and_a_band_per_bucket() {
    let b = the_box();
    let at = |minutes, value| reading(Ec, value, TimeDelta::minutes(minutes));
    let mut odd = at(50, 2.0);
    odd.quality = Quality::Suspect;
    b.history
        .insert(&[at(55, 1.0), odd, at(40, 3.0), at(5, 4.0)])
        .unwrap();

    let (status, body) = b.get("/api/history/ec/buckets?last=1h&buckets=4").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["unit"], "mS/cm");
    assert_eq!(body["bucket_s"], 900.0);
    assert_eq!(
        body["buckets"],
        json!([
            {"start": "2026-12-17T08:00:00Z", "mean": 1.5, "min": 1.0, "max": 2.0, "count": 2, "suspect": 1,
             "calibration": 0, "good_mean": 1.0, "good_min": 1.0, "good_max": 1.0},
            {"start": "2026-12-17T08:15:00Z", "mean": 3.0, "min": 3.0, "max": 3.0, "count": 1, "suspect": 0,
             "calibration": 0, "good_mean": 3.0, "good_min": 3.0, "good_max": 3.0},
            {"start": "2026-12-17T08:45:00Z", "mean": 4.0, "min": 4.0, "max": 4.0, "count": 1, "suspect": 0,
             "calibration": 0, "good_mean": 4.0, "good_min": 4.0, "good_max": 4.0},
        ])
    );

    let (_, body) = b.get("/api/history/ph/buckets").await;
    assert_eq!(body["bucket_s"], 360.0);
    assert_eq!(body["buckets"], json!([]));
}

#[tokio::test]
async fn a_bad_history_query_says_what_to_send_instead() {
    let b = the_box();
    for (query, says) in [
        ("from=yesterday", "isn't an RFC 3339 time"),
        ("to=2026-12-17", "isn't an RFC 3339 time"),
        ("last=24", "isn't a length of time"),
        ("last=0h", "isn't a length of time"),
        ("last=h", "isn't a length of time"),
        ("last=7w", "isn't a length of time"),
        ("last=99999999999999999d", "isn't a length of time"),
        ("from=2026-12-17T08:00:00Z&last=1h", "from or last, not both"),
        ("from=2026-12-17T09:00:00Z", "must be before"),
        (
            "from=2026-12-17T08:00:00Z&to=2026-12-17T07:00:00Z",
            "must be before",
        ),
        ("limit=0", "limit=\"0\" must be a whole number from 1 to 10000"),
        ("limit=10001", "from 1 to 10000"),
        ("limit=lots", "from 1 to 10000"),
    ] {
        let (status, body) = b.get(&format!("/api/history/ph?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(error(&body).0, "bad_request");
        assert!(error(&body).1.contains(says), "{query}: {body}");
    }
    for (query, says) in [
        ("buckets=0", "from 1 to 2000"),
        ("buckets=2001", "from 1 to 2000"),
    ] {
        let (status, body) = b.get(&format!("/api/history/ph/buckets?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert!(error(&body).1.contains(says), "{query}: {body}");
    }
}

#[tokio::test]
async fn reading_now_returns_one_fresh_reading_and_stores_nothing() {
    let b = the_box();
    b.bus.set_value(PH, 7.03);

    let (status, body) = b.post("/api/readings/ph/read", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"sensor": "ph", "unit": "pH", "value": 7.03, "ts": "2026-12-17T08:00:00.900Z", "quality": "good"})
    );
    assert_eq!(b.bus.commands(), [(PH, "R".to_owned())]);
    assert!(b.history.latest().unwrap().is_empty());
}

#[tokio::test]
async fn a_circuit_that_does_not_answer_is_a_bad_gateway_with_what_to_check() {
    let b = the_box();
    b.bus.set_offline(PH, true);

    for path in ["/api/readings/ph/read", "/api/calibration/ph/mid"] {
        let (status, body) = b.post(path, "").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{path}");
        let (code, message) = error(&body);
        assert_eq!(code, "probe_unavailable");
        assert!(message.contains("the ph circuit isn't answering"), "{message}");
        assert!(message.contains("no ACK from 0x63"), "{message}");
    }
    assert!(b.recorded().is_empty());

    // Still processing after the driver's second wait: worth asking again.
    b.bus.set_offline(PH, false);
    b.bus.fail_next(PH, Fault::Busy);
    b.bus.fail_next(PH, Fault::Busy);
    let (status, body) = b.post("/api/readings/ph/read", "").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(error(&body).1.contains("try again"), "{body}");
}

#[tokio::test]
async fn a_post_without_a_json_content_type_is_refused_before_anything_happens() {
    let b = the_box();
    for content_type in [
        None,
        Some("text/plain"),
        Some("application/x-www-form-urlencoded"),
    ] {
        for path in [
            "/api/calibration/ph/mid",
            "/api/calibration/ph/clear",
            "/api/readings/ph/read",
        ] {
            let mut request = Request::post(path);
            if let Some(content_type) = content_type {
                request = request.header(header::CONTENT_TYPE, content_type);
            }
            let (status, body) = b.send(request.body(Body::from("{}")).unwrap()).await;
            assert_eq!(
                status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{content_type:?} {path}"
            );
            assert_eq!(error(&body).0, "unsupported_media_type");
        }
    }
    assert!(b.bus.commands().is_empty());

    let request = Request::post("/api/calibration/ph/mid")
        .header(header::CONTENT_TYPE, "Application/JSON; charset=utf-8")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(b.send(request).await.0, StatusCode::OK);
}

#[tokio::test]
async fn nothing_invites_another_origin_in() {
    let b = the_box();
    let preflight = Request::options("/api/calibration/ph/mid")
        .header(header::HOST, ADDRESS)
        .header(header::ORIGIN, "http://elsewhere.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
        .body(Body::empty())
        .unwrap();
    let response = b.app().oneshot(preflight).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(!response
        .headers()
        .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));

    let request = Request::get("/api/readings")
        .header(header::HOST, ADDRESS)
        .header(header::ORIGIN, "http://elsewhere.example")
        .body(Body::empty())
        .unwrap();
    let response = b.app().oneshot(request).await.unwrap();
    assert!(!response
        .headers()
        .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

#[tokio::test]
async fn ph_calibrates_mid_low_high_and_records_each() {
    let b = the_box();

    let mid = b.done("/api/calibration/ph/mid").await;
    assert_eq!(mid["points"], 1);
    assert_eq!(
        mid["recorded"],
        json!({"point": "mid", "at": "2026-12-17T09:00:00Z", "reference": 7.0, "reading": null})
    );
    assert_eq!(mid["warnings"], json!([]));
    let (status, low) = b.post("/api/calibration/ph/low", r#"{"reference": 4.01}"#).await;
    assert_eq!(status, StatusCode::OK, "{low}");
    assert_eq!(low["points"], 2);
    let high = b.done("/api/calibration/ph/high").await;

    assert_eq!(
        high,
        json!({
            "sensor": "ph",
            "points": 3,
            "max_points": 3,
            "slope": {"acid_pct": 99.7, "base_pct": 100.3, "zero_mv": -0.89, "health": "good"},
            "last_calibrated": "2026-12-17T09:00:00Z",
            "age_days": 0,
            "recalibrate_after_days": 365,
            "error": null,
            "log": [
                {"point": "high", "at": "2026-12-17T09:00:00Z", "reference": 10.0, "reading": null},
                {"point": "low", "at": "2026-12-17T09:00:00Z", "reference": 4.01, "reading": null},
                {"point": "mid", "at": "2026-12-17T09:00:00Z", "reference": 7.0, "reading": null},
            ],
            "record": [
                {"point": "mid", "at": "2026-12-17T09:00:00Z", "reference": 7.0, "reading": null},
                {"point": "low", "at": "2026-12-17T09:00:00Z", "reference": 4.01, "reading": null},
                {"point": "high", "at": "2026-12-17T09:00:00Z", "reference": 10.0, "reading": null},
            ],
            "earlier": [],
            "recorded": {"point": "high", "at": "2026-12-17T09:00:00Z", "reference": 10.0, "reading": null},
            "warnings": [],
        })
    );
    assert_eq!(
        b.cal_commands(),
        ["Cal,mid,7.00", "Cal,low,4.01", "Cal,high,10.00"]
    );
    assert_eq!(
        b.recorded(),
        [(Ph, "mid".into()), (Ph, "low".into()), (Ph, "high".into())]
    );
    assert_eq!(b.history.last_calibrated().unwrap()[&Ph], now());
}

#[tokio::test]
async fn ec_calibrates_dry_low_high_in_ms_per_cm() {
    let b = the_box();

    assert_eq!(b.done("/api/calibration/ec/dry").await["points"], 0);
    assert_eq!(b.done("/api/calibration/ec/low").await["points"], 0);
    let (status, high) = b.post("/api/calibration/ec/high", r#"{"reference": 80}"#).await;
    assert_eq!(status, StatusCode::OK, "{high}");
    assert_eq!(high["points"], 2);
    assert_eq!(high["max_points"], 2);
    assert_eq!(high["slope"], Value::Null);
    assert_eq!(high["recalibrate_after_days"], Value::Null);
    assert_eq!(high["last_calibrated"], "2026-12-17T09:00:00Z");

    assert_eq!(b.cal_commands(), ["Cal,dry", "Cal,low,12880", "Cal,high,80000"]);
    // The dry point is preceded by the box's own note that EC started over.
    assert_eq!(
        b.recorded(),
        [
            (Ec, "reset".into()),
            (Ec, "dry".into()),
            (Ec, "low".into()),
            (Ec, "high".into())
        ]
    );
    let log: Vec<_> = high["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["point"])
        .collect();
    assert_eq!(log, ["high", "low", "dry"]);
}

#[tokio::test]
async fn ph_low_and_high_wait_for_a_mid_point() {
    let b = the_box();
    for point in ["low", "high"] {
        let (status, body) = b.post(&format!("/api/calibration/ph/{point}"), "").await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (code, message) = error(&body);
        assert_eq!(code, "out_of_order");
        assert!(message.contains("mid point comes first"), "{message}");
    }
    assert!(b.cal_commands().is_empty());
    assert!(b.recorded().is_empty());
}

#[tokio::test]
async fn a_new_mid_point_warns_that_low_and_high_are_gone() {
    let b = the_box();
    for point in ["mid", "low", "high"] {
        b.done(&format!("/api/calibration/ph/{point}")).await;
    }
    let again = b.done("/api/calibration/ph/mid").await;
    assert_eq!(again["points"], 1);
    let warnings = again["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].as_str().unwrap().contains("clears the low and high"));
}

#[tokio::test]
async fn ec_solution_points_wait_for_dry_and_high_waits_for_low() {
    let b = the_box();
    let no_dry = b.refused("ec/low").await;
    assert!(no_dry.contains("dry point comes first"), "{no_dry}");
    assert!(no_dry.contains("the box has no record of one"), "{no_dry}");
    assert!(b.refused("ec/high").await.contains("dry point comes first"));
    b.done("/api/calibration/ec/dry").await;
    assert!(b.refused("ec/high").await.contains("low point comes before"));
    b.done("/api/calibration/ec/low").await;
    b.done("/api/calibration/ec/high").await;

    // A new dry point starts a new calibration: low comes before high again.
    b.done("/api/calibration/ec/dry").await;
    assert!(b.refused("ec/high").await.contains("low point comes before"));

    // And a clear takes the dry point with it.
    b.done("/api/calibration/ec/clear").await;
    assert!(b.refused("ec/low").await.contains("dry point comes first"));
    assert_eq!(
        b.cal_commands(),
        [
            "Cal,dry",
            "Cal,low,12880",
            "Cal,high,80000",
            "Cal,dry",
            "Cal,clear"
        ]
    );

    // pH's log doesn't stand in for EC's.
    b.done("/api/calibration/ph/mid").await;
    assert!(b.refused("ec/low").await.contains("dry point comes first"));
}

#[tokio::test]
async fn clearing_deletes_the_points_and_the_calibrated_time() {
    let b = the_box();
    b.done("/api/calibration/ph/mid").await;
    let cleared = b.done("/api/calibration/ph/clear").await;
    assert_eq!(cleared["points"], 0);
    assert_eq!(cleared["last_calibrated"], Value::Null);
    assert_eq!(cleared["age_days"], Value::Null);
    assert_eq!(cleared["slope"]["health"], Value::Null);
    assert_eq!(cleared["log"][0]["point"], "clear");
    assert_eq!(cleared["log"][1]["point"], "mid");
    assert_eq!(b.bus.calibration_points(PH), 0);
    assert!(b.history.last_calibrated().unwrap().is_empty());
}

#[tokio::test]
async fn a_reference_is_checked_against_the_point_it_is_for() {
    let b = the_box();
    b.done("/api/calibration/ph/mid").await;
    b.done("/api/calibration/ec/dry").await;
    for (path, body, says) in [
        ("ph/mid", r#"{"reference": 4.0}"#, "isn't a pH mid buffer"),
        ("ph/low", r#"{"reference": 7.0}"#, "isn't a pH low buffer"),
        ("ph/high", r#"{"reference": 14.5}"#, "isn't a pH high buffer"),
        ("ec/low", r#"{"reference": 12880}"#, "give it in mS/cm"),
        ("ec/high", r#"{"reference": 0}"#, "give it in mS/cm"),
        ("ec/dry", r#"{"reference": 0}"#, "takes no reference"),
        ("ph/clear", r#"{"reference": 7}"#, "takes no reference"),
        ("ph/mid", r#"{"reference": "7"}"#, "must be JSON like"),
        ("ph/mid", r#"{"value": 7}"#, "must be JSON like"),
        ("ph/mid", "seven", "must be JSON like"),
    ] {
        let (status, reply) = b.post(&format!("/api/calibration/{path}"), body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {body}: {reply}");
        assert!(error(&reply).1.contains(says), "{path} {body}: {reply}");
    }
    for path in ["ph/dry", "ec/mid", "ph/factory"] {
        let (status, reply) = b.post(&format!("/api/calibration/{path}"), "").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(error(&reply).1.contains("calibration point; it has:"), "{reply}");
    }
    assert_eq!(b.cal_commands(), ["Cal,mid,7.00", "Cal,dry"]);
}

#[tokio::test]
async fn a_probe_that_is_not_calibrated_here_says_so() {
    let b = box_with(&[Ph, Ec, WaterTemp]);
    let (status, body) = b.post("/api/calibration/water_temp/clear", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(
        error(&body).1.contains("isn't calibrated from this box"),
        "{body}"
    );
    let (_, all) = b.get("/api/calibration").await;
    let sensors: Vec<_> = all["sensors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["sensor"])
        .collect();
    assert_eq!(sensors, ["ph", "ec"]);
}

/// Let the status query before a step through, then the step itself, then
/// fail the status query after it on the bus.
fn lose_the_reply_after(bus: &FakeBus, addr: u16, before: &[&str]) {
    for reply in before {
        bus.fail_next(addr, Fault::Text((*reply).to_owned()));
    }
    bus.fail_next(addr, Fault::Text(String::new()));
    bus.fail_next(addr, Fault::Bus);
}

#[tokio::test]
async fn a_point_whose_confirmation_is_lost_still_counts_when_the_circuit_shows_it() {
    let b = the_box();
    lose_the_reply_after(&b.bus, PH, &["?Cal,0", "?Slope,100,100,0"]);

    let mid = b.done("/api/calibration/ph/mid").await;
    assert_eq!(mid["points"], 1);
    let warnings = mid["warnings"].as_array().unwrap();
    assert!(
        warnings[0].as_str().unwrap().contains("first reply was lost"),
        "{mid}"
    );
    assert_eq!(b.recorded(), [(Ph, "mid".into())]);
}

#[tokio::test]
async fn a_point_the_box_cannot_confirm_is_not_recorded_and_says_to_repeat() {
    let b = the_box();
    b.done("/api/calibration/ec/dry").await;
    // The EC circuit's count doesn't move on a low point, so nothing can confirm it.
    lose_the_reply_after(&b.bus, EC, &["?CAL,0"]);

    let (status, body) = b.post("/api/calibration/ec/low", "").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let (code, message) = error(&body);
    assert_eq!(code, "unconfirmed");
    assert!(message.contains("can't tell whether it was stored"), "{message}");
    assert!(message.contains("repeat this step"), "{message}");
    assert_eq!(b.recorded(), [(Ec, "reset".into()), (Ec, "dry".into())]);

    // Repeating it is all it takes.
    b.done("/api/calibration/ec/low").await;
    assert_eq!(
        b.recorded(),
        [(Ec, "reset".into()), (Ec, "dry".into()), (Ec, "low".into())]
    );
}

#[tokio::test]
async fn calibration_status_joins_the_circuit_with_the_box_record() {
    let b = the_box();
    b.history
        .record_calibration(Ph, "mid", now() - TimeDelta::days(400))
        .unwrap();
    b.bus.fail_next(PH, Fault::Text("?Cal,3".into()));
    b.bus.fail_next(PH, Fault::Text("?Slope,71.3,89.5,22.9".into()));
    b.bus.set_offline(EC, true);

    let (status, body) = b.get("/api/calibration").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["now"], "2026-12-17T09:00:00Z");
    let ph = &body["sensors"][0];
    assert_eq!(ph["points"], 3);
    assert_eq!(ph["age_days"], 400);
    assert_eq!(
        ph["slope"],
        json!({"acid_pct": 71.3, "base_pct": 89.5, "zero_mv": 22.9, "health": "check"})
    );
    // An unplugged circuit is this entry's problem, not the request's.
    let ec = &body["sensors"][1];
    assert_eq!(ec["points"], Value::Null);
    assert!(
        ec["error"]
            .as_str()
            .unwrap()
            .contains("ec circuit isn't answering"),
        "{ec}"
    );
    assert_eq!(ec["last_calibrated"], Value::Null);

    let (status, one) = b.get("/api/calibration/ph").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(one["points"], 0);
    assert_eq!(
        one["log"],
        json!([{"point": "mid", "at": "2025-11-12T09:00:00Z", "reference": null, "reading": null}])
    );
}

/// Ask to watch `sensor` until the box has at least `want` samples of it.
async fn watched(b: &Box, sensor: &str, want: usize) -> Value {
    let patience = std::time::Instant::now();
    loop {
        let (status, body) = b.post(&format!("/api/readings/{sensor}/live"), "").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if body["samples"].as_array().unwrap().len() >= want {
            return body;
        }
        assert!(patience.elapsed() < Duration::from_secs(10), "no samples: {body}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn reads(b: &Box, address: u16) -> usize {
    let commands = b.bus.commands();
    commands.iter().filter(|(a, c)| *a == address && c == "R").count()
}

#[tokio::test]
async fn a_watched_probe_is_read_by_the_box_and_every_request_is_answered_from_what_it_holds() {
    let b = the_box();
    b.bus.set_value(PH, 7.03);
    let (status, first) = b.post("/api/readings/ph/live", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["samples"], json!([]));
    assert_eq!(
        (&first["sensor"], &first["unit"], &first["window_s"]),
        (&json!("ph"), &json!("pH"), &json!(30))
    );

    let body = watched(&b, "ph", 3).await;
    assert!(
        body["samples"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["value"] == 7.03),
        "{body}"
    );
    assert_eq!(body["error"], Value::Null);
    assert_eq!(reads(&b, EC), 0, "only the watched probe is read");

    // A burst of requests costs the bus nothing: the reads are the watcher's own.
    let before = reads(&b, PH);
    for _ in 0..50 {
        b.post("/api/readings/ph/live", "").await;
    }
    assert!(
        reads(&b, PH) <= before + 2,
        "{} reads for 50 requests",
        reads(&b, PH) - before
    );

    // The reading loop's round gets its turn between two of the watcher's reads.
    let round = tokio::time::timeout(Duration::from_secs(5), b.state.probes.read_all()).await;
    assert_eq!(round.expect("the round was starved").len(), 2);

    // Watching the other probe ends this watch.
    watched(&b, "ec", 1).await;
    let ph_reads = reads(&b, PH);
    watched(&b, "ec", 3).await;
    assert!(reads(&b, PH) <= ph_reads + 1);

    // It is a write as far as the guards go, and a probe has to exist.
    let (status, _) = b.get("/api/readings/ph/live").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    let (status, _) = b.post("/api/readings/orp/live", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test(start_paused = true)]
async fn a_watch_nobody_asks_after_stops_by_itself() {
    // The bus answers on a thread of its own, so wait on what it has done, not on the paused clock.
    async fn until(mut done: impl FnMut() -> bool) {
        let patience = std::time::Instant::now();
        while !done() {
            assert!(patience.elapsed() < Duration::from_secs(10), "nothing happened");
            tokio::task::yield_now().await;
        }
    }
    let b = the_box();
    let watching = |b: &Box| b.state.live.lock().unwrap().is_watching();
    b.post("/api/readings/ph/live", "").await;
    until(|| reads(&b, PH) > 0).await;
    assert!(watching(&b));

    // Past the idle time, in steps: the watcher takes a breath of the paused clock between reads.
    let patience = std::time::Instant::now();
    while watching(&b) {
        assert!(patience.elapsed() < Duration::from_secs(10), "still watching");
        tokio::time::advance(Duration::from_millis(500)).await;
    }
    let stopped = reads(&b, PH);
    tokio::time::advance(Duration::from_secs(60)).await;
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(reads(&b, PH), stopped, "still reading with nobody watching");
    // And starts afresh, with nothing left over from before.
    let (_, again) = b.post("/api/readings/ph/live", "").await;
    assert_eq!(again["samples"], json!([]));
}

#[tokio::test]
async fn a_watched_probe_that_stops_answering_says_so() {
    let b = the_box();
    watched(&b, "ph", 1).await;
    b.bus.set_offline(PH, true);
    let patience = std::time::Instant::now();
    loop {
        let (_, body) = b.post("/api/readings/ph/live", "").await;
        if body["error"].is_string() {
            assert!(
                body["error"].as_str().unwrap().contains("isn't answering"),
                "{body}"
            );
            assert_eq!(body["samples"], json!([]));
            break;
        }
        assert!(patience.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_record_holds_each_point_with_its_solution_and_what_the_probe_read_in_it() {
    let b = the_box();
    // An earlier calibration, begun over a year ago and since replaced.
    b.history
        .record_calibration(Ph, "mid", now() - TimeDelta::days(400))
        .unwrap();
    b.history
        .record_calibration(Ph, "low", now() - TimeDelta::days(400))
        .unwrap();

    b.bus.set_value(PH, 7.12);
    watched(&b, "ph", 2).await;
    let mid = b.done("/api/calibration/ph/mid").await;
    assert_eq!(
        mid["recorded"],
        json!({"point": "mid", "at": "2026-12-17T09:00:00Z", "reference": 7.0, "reading": 7.12})
    );
    assert_eq!(mid["record"], json!([mid["recorded"].clone()]));
    assert_eq!(mid["earlier"], json!(["2025-11-12T09:00:00Z"]));

    // Without a watch the point is recorded all the same, just without the reading.
    tokio::time::sleep(Duration::from_millis(50)).await;
    b.post("/api/readings/ec/live", "").await;
    let (_, high) = b
        .post("/api/calibration/ph/high", r#"{"reference": 10.01}"#)
        .await;
    let record = high["record"].as_array().unwrap();
    assert_eq!(record.len(), 2);
    assert_eq!(
        (
            &record[1]["point"],
            &record[1]["reference"],
            &record[1]["reading"]
        ),
        (&json!("high"), &json!(10.01), &Value::Null)
    );

    // Clearing ends that calibration: nothing is in force, and it joins the earlier ones.
    let cleared = b.done("/api/calibration/ph/clear").await;
    assert_eq!(cleared["record"], json!([]));
    assert_eq!(cleared["earlier"].as_array().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_cannot_get_a_turn_on_the_bus_is_told_the_box_is_busy() {
    let b = the_box();
    let held = b.state.bus.clone();
    let _turn = held.lock().await;

    let (status, body) = b.post("/api/readings/ph/read", "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&body).0, "busy");
    let (status, _) = b.post("/api/calibration/ph/mid", "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(b.bus.commands().is_empty());

    // Status still answers with what the box knows.
    let (status, body) = b.get("/api/calibration/ph").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["error"].as_str().unwrap().contains("busy"), "{body}");
}

#[tokio::test]
async fn health_reports_the_box_its_probes_and_its_history() {
    let b = the_box();
    b.history
        .insert(&[reading(Ph, 6.2, TimeDelta::minutes(2))])
        .unwrap();
    b.show(&[reading(Ph, 6.2, TimeDelta::minutes(2))], &[]);

    let (status, body) = b.get("/api/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["now"], "2026-12-17T09:00:00Z");
    assert_eq!(body["interval_s"], 60);
    assert!(body["uptime_s"].is_u64());
    assert!(body["clock_synchronized"].is_boolean());
    assert_eq!(
        body["probes"],
        json!([
            {"sensor": "ph", "address": 99, "ok": true, "error": null},
            {"sensor": "ec", "address": 100, "ok": true, "error": null},
        ])
    );
    assert_eq!(body["history"]["rows"], 1);
    assert_eq!(body["history"]["newest"], "2026-12-17T08:58:00Z");
    assert!(body.get("publishers").is_none());

    b.show(&[], &[(Ec, "EZO: no data")]);
    let (_, body) = b.get("/api/health").await;
    assert_eq!(body["status"], "degraded");
    assert_eq!(
        body["probes"][1],
        json!({"sensor": "ec", "address": 100, "ok": false, "error": "EZO: no data"})
    );
}

#[tokio::test]
async fn health_carries_the_publishers_when_they_are_connected() {
    let b = the_box();
    let state = b
        .state
        .clone()
        .with_publishers(Arc::new(|| json!([{"name": "seedypod", "behind": 0}])));
    let response = router(state)
        .oneshot(
            Request::get("/api/health")
                .header(header::HOST, ADDRESS)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["publishers"], json!([{"name": "seedypod", "behind": 0}]));
}

/// A `GET` for the page or one of its files: status, headers, body.
async fn fetch(b: &Box, path: &str, etag: Option<&str>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut request = Request::get(path).header(header::HOST, ADDRESS);
    if let Some(etag) = etag {
        request = request.header(header::IF_NONE_MATCH, etag);
    }
    let response = b
        .app()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

#[tokio::test]
async fn the_page_is_served_whole_and_may_not_be_framed() {
    let b = the_box();
    let (status, headers, bytes) = fetch(&b, "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(policy.contains("frame-ancestors 'none'") && policy.contains("default-src 'none'"));
    // Nothing inline may run: scripts and styles come from the box's own files.
    assert!(policy.contains("script-src 'self';") && !policy.contains("unsafe"));
    // The logo is a file of the box's; no picture comes from anywhere else, or from a data: URL.
    assert!(policy.contains("img-src 'self';") && !policy.contains("data:"));
    let page = String::from_utf8(bytes).unwrap();
    assert!(page.starts_with("<!doctype html>"));
    assert!(!page.contains("<style") && !page.contains("style=\""));
    // No build step and no network: nothing in it may point off the box.
    for external in ["http://", "https://", "src=\"//", "@import"] {
        assert!(!page.contains(external), "the page refers to {external}");
    }
}

#[tokio::test]
async fn the_page_s_files_come_from_the_box_with_their_types() {
    let b = the_box();
    let (_, _, page) = fetch(&b, "/", None).await;
    let mut text = String::from_utf8(page).unwrap();
    for (path, mime, body) in page::files() {
        let (status, headers, bytes) = fetch(&b, &format!("/assets/{path}"), None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(headers[header::CONTENT_TYPE], mime, "{path}");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{path}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-cache", "{path}");
        assert_eq!(bytes, body, "{path}");
        let by_ending = match path.rsplit('.').next().unwrap() {
            "css" => "text/css; charset=utf-8",
            "js" => "text/javascript; charset=utf-8",
            "woff2" => "font/woff2",
            "png" => "image/png",
            other => panic!("{path}: no type known for .{other}"),
        };
        assert_eq!(mime, by_ending, "{path}");
        // Our own files point nowhere else; a vendored one is as its authors wrote it,
        // and a picture has no text to point with.
        if !path.starts_with("vendor/") && !mime.starts_with("image/") {
            let own = String::from_utf8(bytes).unwrap();
            let checked = own.replace("http://www.w3.org/2000/svg", "");
            for external in ["http://", "https://", "url(//", "url(\"//", "@import"] {
                assert!(!checked.contains(external), "{path} refers to {external}");
            }
            text.push_str(&own);
        }
    }
    // Every file is used, by the page or by one of its own files, under the path it is served at.
    for (path, _, _) in page::files() {
        let name = path.rsplit('/').next().unwrap();
        assert!(text.contains(name), "nothing loads {path}");
    }
    for quoted in text
        .split(['"', '\'', '(', ')'])
        .filter(|s| s.starts_with("/assets/"))
    {
        let (status, _, _) = fetch(&b, quoted, None).await;
        assert_eq!(status, StatusCode::OK, "{quoted} is referred to but not served");
    }
    let (status, headers, body) = fetch(&b, "/assets/vendor/three/LICENSE", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"], "not_found");
    // The files answer to the box's names only, like everything else.
    let rebound = Request::get("/assets/app.js")
        .header(header::HOST, "evil.example")
        .body(Body::empty())
        .unwrap();
    let response = b.app().oneshot(rebound).await.unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
}

#[tokio::test]
async fn an_unchanged_file_is_not_sent_again() {
    let b = the_box();
    for path in ["/", "/assets/app.js", "/assets/vendor/three/three.module.min.js"] {
        let (_, headers, _) = fetch(&b, path, None).await;
        let tag = headers[header::ETAG].to_str().unwrap().to_owned();
        assert!(
            tag.starts_with(&format!("\"{}-", env!("CARGO_PKG_VERSION"))),
            "{tag}"
        );
        let (status, headers, body) = fetch(&b, path, Some(&tag)).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED, "{path}");
        assert!(body.is_empty() && headers[header::ETAG] == tag.as_str(), "{path}");
        // Another build's copy, or a list that includes this one.
        let (status, _, body) = fetch(&b, path, Some("\"0.0.0-0\"")).await;
        assert!(status == StatusCode::OK && !body.is_empty(), "{path}");
        let (status, _, _) = fetch(&b, path, Some(&format!("\"0.0.0-0\", {tag}"))).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED, "{path}");
    }
    let (_, page, _) = fetch(&b, "/", None).await;
    let (_, script, _) = fetch(&b, "/assets/app.js", None).await;
    assert_ne!(page[header::ETAG], script[header::ETAG]);
}

#[tokio::test]
async fn serving_stops_on_shutdown_and_a_taken_port_is_not_fatal() {
    let b = the_box();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    // Returns at once instead of serving; the caller's loop is untouched.
    serve(addr, b.state.clone(), std::future::pending()).await;
    drop(taken);

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve(addr, b.state.clone(), async {
        let _ = stopped.await;
    }));
    let mut answered = None;
    for _ in 0..200 {
        if let Ok(mut stream) = tokio::net::TcpStream::connect(addr).await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            stream
                .write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await.unwrap();
            answered = Some(reply);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(answered.unwrap().starts_with("HTTP/1.1 200 OK"));
    stop.send(()).unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn a_request_under_a_name_the_box_does_not_go_by_is_refused() {
    let b = box_on(
        &[Ph, Ec],
        History::open_in_memory(Duration::from_secs(86_400)).unwrap(),
        "[api]\nallowed_hosts = [\"Sensors.Example.net\"]\n",
    );
    b.done("/api/calibration/ph/mid").await;
    let under = |host: Option<&'static str>, request: axum::http::request::Builder| {
        let request = match host {
            Some(host) => request.header(header::HOST, host),
            None => request,
        };
        b.app().oneshot(request.body(Body::empty()).unwrap())
    };
    let post = |path| Request::post(path).header(header::CONTENT_TYPE, "application/json");

    // A page whose own domain was re-pointed at the box still names that domain.
    for host in [
        Some("evil.example"),
        Some("evil.example:8080"),
        Some("tank.local.evil.example"),
        Some("192.168.1.20.evil.example"),
        Some("localhost.evil.example"),
        Some("tank@evil.example"),
        Some("192.168.1.20@evil.example"),
        Some("evil.example@192.168.1.20"),
        Some("3232235796"),
        Some("[evil.example]"),
        Some("tank local"),
        Some(""),
        None,
    ] {
        for request in [
            Request::get("/"),
            Request::get("/api/readings"),
            Request::get("/api/nowhere"),
            post("/api/calibration/ph/clear"),
            post("/api/readings/ph/read"),
        ] {
            let response = under(host, request).await.unwrap();
            assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST, "{host:?}");
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let (code, message) = error(&body);
            assert_eq!(code, "unknown_host");
            assert!(
                message.contains("localhost, tank.local, tank, sensors.example.net")
                    && message.contains("allowed_hosts under [api]"),
                "{message}"
            );
        }
    }
    // Nothing reached the circuit: the mid point stands.
    assert_eq!(b.cal_commands(), ["Cal,mid,7.00"]);
    assert_eq!(b.bus.calibration_points(PH), 1);

    for host in [
        "192.168.1.20",
        "192.168.1.20:8080",
        "127.0.0.1:8080",
        "[::1]",
        "[fe80::1c2d:3e4f:5a6b:7c8d]:8080",
        "localhost",
        "LOCALHOST:8080",
        "tank",
        "Tank:8080",
        "tank.local",
        "TANK.local.:8080",
        "sensors.example.net",
        "sensors.example.net.:443",
    ] {
        let response = under(Some(host), Request::get("/api/readings")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{host}");
        let response = under(Some(host), post("/api/readings/ph/read")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{host}");
    }

    // HTTP/2 names the host in the request target instead; both must be the box's.
    let target = |uri: &str, host| under(host, Request::get(uri));
    let ok = target("http://tank.local:8080/api/readings", None).await.unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    for (uri, host) in [
        ("http://evil.example/api/readings", None),
        ("http://evil.example/api/readings", Some("tank.local")),
        ("http://tank.local/api/readings", Some("evil.example")),
    ] {
        let refused = target(uri, host).await.unwrap();
        assert_eq!(
            refused.status(),
            StatusCode::MISDIRECTED_REQUEST,
            "{uri} {host:?}"
        );
    }
}

#[test]
fn a_box_without_a_hostname_still_answers_to_addresses_and_localhost() {
    let hosts = Hosts::new(None, &[]);
    assert!(hosts.allows("10.0.0.7:8080") && hosts.allows("localhost"));
    assert!(!hosts.allows("tank.local") && !hosts.allows(".local"));
    // A hostname that already ends in .local isn't given a second one.
    let hosts = Hosts::new(Some("tank.local\n".to_owned()), &[]);
    assert_eq!(*hosts.0, ["localhost", "tank.local"]);
}

#[tokio::test]
async fn raw_history_is_walked_a_page_at_a_time_with_next_from() {
    let b = the_box();
    let stored: Vec<_> = (1..=3)
        .map(|i| reading(Ph, f64::from(i), TimeDelta::seconds(i64::from(40 - i * 10))))
        .collect();
    b.history.insert(&stored).unwrap();

    let mut path = "/api/history/ph?limit=1".to_owned();
    let mut walked = Vec::new();
    loop {
        let (status, body) = b.get(&path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let page = body["readings"].as_array().unwrap();
        assert_eq!(page.len(), 1);
        walked.push(page[0]["value"].as_f64().unwrap());
        if body["truncated"] == false {
            assert_eq!(body["next_from"], Value::Null);
            break;
        }
        assert!(walked.len() < 3, "the walk doesn't advance: {body}");
        let next = body["next_from"].as_str().unwrap();
        path = format!("/api/history/ph?limit=1&from={next}");
    }
    assert_eq!(walked, [1.0, 2.0, 3.0]);

    let (_, first) = b.get("/api/history/ph?limit=1").await;
    assert_eq!(first["readings"][0]["ts"], "2026-12-17T08:59:30Z");
    assert_eq!(first["next_from"], "2026-12-17T08:59:30.001Z");
}

#[tokio::test]
async fn a_span_finer_than_a_millisecond_selects_and_reports_whole_milliseconds() {
    let b = the_box();
    let at = |ms| Reading {
        ts: now() - TimeDelta::hours(1) + TimeDelta::milliseconds(ms),
        ..reading(Ph, ms as f64, TimeDelta::zero())
    };
    b.history.insert(&[at(0), at(1), at(2)]).unwrap();

    // from <= ts < to: the reading at .000 is before `from`, the one at .001 before `to`.
    let span = "from=2026-12-17T08:00:00.000900Z&to=2026-12-17T08:00:00.001100Z";
    let (_, raw) = b.get(&format!("/api/history/ph?{span}")).await;
    let values: Vec<_> = raw["readings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["value"])
        .collect();
    assert_eq!(values, [1.0]);
    assert_eq!(raw["from"], "2026-12-17T08:00:00.001Z");
    assert_eq!(raw["to"], "2026-12-17T08:00:00.002Z");

    // One bucket holds what the raw span does, and says how wide it really is.
    let span = "from=2026-12-17T08:00:00.000900Z&to=2026-12-17T08:00:00.002100Z";
    let (_, body) = b.get(&format!("/api/history/ph/buckets?{span}&buckets=1")).await;
    assert_eq!(body["bucket_s"], 0.002);
    assert_eq!(
        body["buckets"],
        json!([{"start": "2026-12-17T08:00:00.001Z", "mean": 1.5, "min": 1.0, "max": 2.0, "count": 2, "suspect": 0,
                "calibration": 0, "good_mean": 1.5, "good_min": 1.0, "good_max": 2.0}])
    );

    let (status, body) = b
        .get("/api/history/ph?from=2026-12-17T08:00:00.000100Z&to=2026-12-17T08:00:00.000900Z")
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

/// A history on disk whose calibration log refuses the entries `unless` lets through.
fn history_refusing_calibrations(dir: &tempfile::TempDir, unless: &str) -> History {
    let path = dir.path().join("history.db");
    let history = History::open(&path, Duration::from_secs(86_400)).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(&format!(
            "CREATE TRIGGER full BEFORE INSERT ON calibrations WHEN NOT ({unless})
             BEGIN SELECT RAISE(FAIL, 'database or disk is full'); END;"
        ))
        .unwrap();
    history
}

#[tokio::test]
async fn an_ec_reset_the_box_could_not_record_still_takes_the_old_points_with_it() {
    let dir = tempfile::tempdir().unwrap();
    // Everything is recorded until the calibration is cleared: then only the reset note is.
    let history = history_refusing_calibrations(
        &dir,
        "NEW.point <> 'clear' AND (NEW.point <> 'dry' OR NOT EXISTS (SELECT 1 FROM calibrations WHERE point = 'high'))",
    );
    let b = box_on(&[Ph, Ec], history, "");
    for point in ["dry", "low", "high"] {
        b.done(&format!("/api/calibration/ec/{point}")).await;
    }

    let cleared = b.done("/api/calibration/ec/clear").await;
    assert_eq!(cleared["points"], 0);
    let warnings = cleared["warnings"].as_array().unwrap();
    assert!(
        warnings[0].as_str().unwrap().contains("couldn't record when"),
        "{cleared}"
    );
    assert_eq!(cleared["last_calibrated"], Value::Null);
    // The old dry and low points no longer authorise anything.
    let said = b.refused("ec/high").await;
    assert!(
        said.contains("dry point comes first") && said.contains("/api/health"),
        "{said}"
    );
    assert!(b.refused("ec/low").await.contains("dry point comes first"));

    // The same for a new dry point whose own record is lost: low is asked for again after it.
    let dry = b.done("/api/calibration/ec/dry").await;
    assert!(dry["warnings"][0]
        .as_str()
        .unwrap()
        .contains("couldn't record when"));
    assert_eq!(dry["last_calibrated"], Value::Null);
    assert!(b.refused("ec/low").await.contains("the box couldn't record it"));
    assert_eq!(
        b.cal_commands(),
        [
            "Cal,dry",
            "Cal,low,12880",
            "Cal,high,80000",
            "Cal,clear",
            "Cal,dry"
        ]
    );
}

#[tokio::test]
async fn an_ec_reset_whose_reply_is_lost_takes_the_old_points_with_it() {
    let b = the_box();
    for point in ["dry", "low"] {
        b.done(&format!("/api/calibration/ec/{point}")).await;
    }
    // The clear reaches the circuit; the box never hears so, twice over.
    lose_the_reply_after(&b.bus, EC, &["?CAL,0"]);
    b.bus.fail_next(EC, Fault::Bus);
    let (status, body) = b.post("/api/calibration/ec/clear", "").await;
    assert_eq!(error(&body).0, "unconfirmed", "{status} {body}");

    assert!(b.refused("ec/high").await.contains("dry point comes first"));
    let (_, state) = b.get("/api/calibration/ec").await;
    assert_eq!(state["last_calibrated"], Value::Null);
    let log: Vec<_> = state["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["point"])
        .collect();
    assert_eq!(log, ["low", "dry"]);
}

#[tokio::test]
async fn an_ec_reset_is_refused_untouched_when_the_box_cannot_record_it() {
    let dir = tempfile::tempdir().unwrap();
    let b = box_on(&[Ph, Ec], history_refusing_calibrations(&dir, "0"), "");
    for point in ["dry", "clear"] {
        let (status, body) = b.post(&format!("/api/calibration/ec/{point}"), "").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        let (code, message) = error(&body);
        assert_eq!(code, "history_failed");
        assert!(
            message.contains("can't record calibrations")
                && message.contains("nothing was sent to the circuit")
                && message.contains("/api/health"),
            "{message}"
        );
    }
    assert!(b.cal_commands().is_empty());

    // pH's order is read off the circuit, so it calibrates with a warning as before.
    let mid = b.done("/api/calibration/ph/mid").await;
    assert!(mid["warnings"][0]
        .as_str()
        .unwrap()
        .contains("couldn't record when"));
}

#[tokio::test]
async fn a_point_stored_before_the_clock_is_set_says_its_time_may_be_wrong() {
    let mut b = the_box();
    b.state.synced = Arc::new(|| false);
    let mid = b.done("/api/calibration/ph/mid").await;
    let warnings = mid["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{mid}");
    assert!(
        warnings[0].as_str().unwrap().contains("clock hasn't been set")
            && warnings[0].as_str().unwrap().contains("may be wrong"),
        "{mid}"
    );
    // It is still stored and recorded.
    assert_eq!(b.recorded(), [(Ph, "mid".into())]);

    b.state.synced = Arc::new(|| true);
    assert_eq!(b.done("/api/calibration/ph/low").await["warnings"], json!([]));
}

#[tokio::test]
async fn the_login_summary_is_flat_and_never_goes_to_the_bus() {
    let mut b = the_box();
    b.state = b.state.clone().with_publishers(Arc::new(|| {
        json!([
            {"name": "seedypod", "kind": "seedypod", "state": "ok", "lag": 0},
            {"name": "spare", "kind": "seedypod", "state": "backing_off", "lag": 12},
        ])
    }));
    b.history
        .record_calibration(Ph, "mid", now() - TimeDelta::days(400))
        .unwrap();
    let mut suspect = reading(Ec, 1.413, TimeDelta::seconds(12));
    suspect.quality = Quality::Suspect;
    suspect.flag = Some(Flag::OutOfRange);
    b.show(&[reading(Ph, 6.21, TimeDelta::seconds(13)), suspect], &[]);

    let (status, body) = b.get("/api/login-summary").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "version": env!("CARGO_PKG_VERSION"), "name": null, "status": "ok", "uptime_s": 0,
            "clock_synchronized": true,
            "sensors": "ph ec",
            "ph_value": 6.21, "ph_unit": "pH", "ph_status": "good", "ph_flag": null, "ph_age_s": 13,
            "ph_cal_points": null, "ph_cal_max_points": 3, "ph_cal_age_days": 400, "ph_cal_due": true,
            "ec_value": 1.413, "ec_unit": "mS/cm", "ec_status": "suspect", "ec_flag": "out_of_range", "ec_age_s": 12,
            "ec_cal_points": null, "ec_cal_max_points": 2, "ec_cal_age_days": null, "ec_cal_due": false,
            "publishers": 2,
            "publisher_1_name": "seedypod", "publisher_1_state": "ok", "publisher_1_lag": 0,
            "publisher_2_name": "spare", "publisher_2_state": "backing_off", "publisher_2_lag": 12,
        })
    );
    // Flat: the banner's script picks each value out with a regex.
    assert!(body
        .as_object()
        .unwrap()
        .values()
        .all(|v| !v.is_object() && !v.is_array()));
    assert!(b.bus.commands().is_empty(), "{:?}", b.bus.commands());
}

#[tokio::test]
async fn the_login_summary_knows_the_points_once_the_circuits_were_asked() {
    let b = the_box();
    // Asking the circuits (the daemon does as it starts, and every ten minutes) is what tells it.
    b.get("/api/calibration").await;
    let (_, body) = b.get("/api/login-summary").await;
    assert_eq!(
        (&body["ph_cal_points"], &body["ec_cal_points"]),
        (&json!(0), &json!(0))
    );

    // A point stored from the box is known without asking again.
    b.done("/api/calibration/ph/mid").await;
    let after = b.bus.commands().len();
    let (_, body) = b.get("/api/login-summary").await;
    assert_eq!(body["ph_cal_points"], json!(1));
    assert_eq!(body["ph_cal_age_days"], json!(0));
    assert_eq!(body["ph_cal_due"], json!(false));
    assert_eq!(b.bus.commands().len(), after);
}

#[tokio::test]
async fn the_login_summary_says_what_is_wrong_with_a_probe_and_the_clock() {
    let mut b = box_with(&[Ph, Ec, WaterTemp]);
    rename(&b, "Tank A");
    b.state.synced = Arc::new(|| false);
    b.show(&[reading(Ph, 6.21, TimeDelta::minutes(10))], &[(Ec, "no reply")]);
    let (_, body) = b.get("/api/login-summary").await;
    assert_eq!(body["status"], json!("degraded"));
    assert_eq!(body["name"], json!("Tank A"));
    assert_eq!(body["clock_synchronized"], json!(false));
    assert_eq!(body["sensors"], json!("ph ec water_temp"));
    assert_eq!(
        (&body["ph_status"], &body["ph_age_s"]),
        (&json!("stale"), &json!(600))
    );
    assert_eq!(
        (&body["ec_status"], &body["ec_value"]),
        (&json!("error"), &Value::Null)
    );
    assert_eq!(body["water_temp_status"], json!("waiting"));
    // Only pH and EC are calibrated from the box.
    assert!(body.get("water_temp_cal_points").is_none());
    assert_eq!(body["publishers"], json!(0));
}

#[test]
fn where_the_api_listens_is_written_for_any_login_to_read() {
    let dir = tempfile::tempdir().unwrap();
    announce(dir.path(), "0.0.0.0:8080".parse().unwrap());
    let file = dir.path().join("listen");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "0.0.0.0:8080\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
    // A directory that isn't there is no reason to stop serving.
    announce(&dir.path().join("gone"), "[::]:80".parse().unwrap());
}

/// A system that speaks the events contract, for the box to pull from: it
/// answers with `reply` (or `status` when that isn't 200) and notes what it was asked.
#[derive(Clone)]
struct FakeCore {
    url: String,
    reply: Arc<std::sync::Mutex<(u16, Value)>>,
    asked: Arc<std::sync::Mutex<Vec<(String, String)>>>,
}

impl FakeCore {
    async fn start(reply: Value) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let core = Self {
            url: format!("http://{}", listener.local_addr().unwrap()),
            reply: Arc::new(std::sync::Mutex::new((200, reply))),
            asked: Arc::default(),
        };
        let shared = core.clone();
        let app = Router::new().route(
            "/api/events",
            axum::routing::get(move |request: Request<Body>| {
                let core = shared.clone();
                async move {
                    let auth = request.headers().get(header::AUTHORIZATION);
                    let auth = auth.and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
                    let query = request.uri().query().unwrap_or_default().to_owned();
                    core.asked.lock().unwrap().push((query, auth));
                    let (status, body) = core.reply.lock().unwrap().clone();
                    (StatusCode::from_u16(status).unwrap(), axum::Json(body))
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        core
    }

    fn source(&self, name: &str) -> String {
        format!(
            "[[events]]\nname = \"{name}\"\nurl = \"{}\"\ntoken = \"s3cret-{name}\"\n",
            self.url
        )
    }

    fn answer(&self, status: u16, body: Value) {
        *self.reply.lock().unwrap() = (status, body);
    }

    fn asked(&self) -> Vec<(String, String)> {
        self.asked.lock().unwrap().clone()
    }
}

fn box_with_events(config: &str) -> Box {
    let history = History::open_in_memory(Duration::from_secs(86_400)).unwrap();
    box_on(&[Ph, Ec], history, config)
}

fn a_day_of_events() -> Value {
    json!({
        "from": "2026-12-16T09:00:00Z", "to": "2026-12-17T09:00:00Z", "kinds": ["light", "pump"],
        "events": [
            {"kind": "light", "start": "2026-12-16T14:00:00Z", "end": "2026-12-17T06:00:00Z", "level": 0.8},
            {"kind": "pump", "start": "2026-12-17T08:00:00Z", "end": "2026-12-17T08:05:00Z"},
            {"kind": "light", "start": "2026-12-17T08:40:00Z", "end": null, "level": 1.0, "label": "Follow the sun"},
        ],
        "truncated": false,
    })
}

#[tokio::test]
async fn a_box_with_no_event_sources_answers_with_no_events() {
    let b = the_box();
    let (status, body) = b.get("/api/events?last=1h").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"from": "2026-12-17T08:00:00Z", "to": "2026-12-17T09:00:00Z", "kinds": [], "events": [], "truncated": false})
    );
    let (_, health) = b.get("/api/health").await;
    assert_eq!(health["events"], json!([]));

    for bad in ["from=yesterday", "last=1h&from=2026-12-17T08:00:00Z", "last=401d"] {
        let (status, body) = b.get(&format!("/api/events?{bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
}

#[tokio::test]
async fn events_are_pulled_from_the_source_and_served_in_the_agreed_shape() {
    let core = FakeCore::start(a_day_of_events()).await;
    let b = box_with_events(&core.source("seedypod"));

    let (status, body) = b.get("/api/events?last=24h").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "from": "2026-12-16T09:00:00Z", "to": "2026-12-17T09:00:00Z", "kinds": ["light", "pump"],
            "events": [
                {"kind": "light", "start": "2026-12-16T14:00:00Z", "end": "2026-12-17T06:00:00Z", "level": 0.8},
                {"kind": "pump", "start": "2026-12-17T08:00:00Z", "end": "2026-12-17T08:05:00Z"},
                {"kind": "light", "start": "2026-12-17T08:40:00Z", "end": null, "level": 1.0, "label": "Follow the sun"},
            ],
            "truncated": false,
        })
    );
    // The source was asked once, for that span, with its token; the token goes nowhere else.
    let asked = core.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, "Bearer s3cret-seedypod");
    assert!(
        asked[0].0.contains("from=2026-12-16T09%3A00%3A00.000Z")
            && asked[0].0.contains("to=2026-12-17T09%3A00%3A00.000Z"),
        "{asked:?}"
    );
    let (_, health) = b.get("/api/health").await;
    assert_eq!(health["events"][0]["name"], "seedypod");
    assert_eq!(health["events"][0]["state"], "ok");
    assert!(!format!("{body}{health}").contains("s3cret"));

    // A second chart, a shorter span inside it, one kind: all from what the box holds.
    b.get("/api/events?last=24h").await;
    let (_, pumps) = b.get("/api/events?last=6h&kinds=pump,dose").await;
    assert_eq!(core.asked().len(), 1, "asked again within the cache's life");
    assert_eq!(pumps["kinds"], json!(["pump"]));
    assert_eq!(pumps["events"].as_array().unwrap().len(), 1);
    let (_, every) = b.get("/api/events?last=6h&kinds=").await;
    assert_eq!(
        every["kinds"],
        json!(["light", "pump"]),
        "an empty kinds is every kind"
    );
    // An event is given whole when it overlaps the span, not clipped to it.
    let (_, lit) = b.get("/api/events?last=6h&kinds=light").await;
    assert_eq!(lit["events"][0]["start"], "2026-12-16T14:00:00Z");
    assert_eq!(lit["events"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_source_that_is_down_costs_the_chart_its_shading_and_nothing_else() {
    let core = FakeCore::start(a_day_of_events()).await;
    core.answer(503, json!({"error": "not ready"}));
    let dead = "[[events]]\nname = \"gone\"\nurl = \"http://127.0.0.1:1\"\ntoken = \"s3cret-gone\"\n";
    let b = box_with_events(&format!("{}{dead}", core.source("seedypod")));

    let (status, body) = b.get("/api/events?last=24h").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["events"], json!([]));
    let (_, health) = b.get("/api/health").await;
    assert_eq!(
        health["status"], "ok",
        "event sources never make the box degraded"
    );
    let sources = health["events"].as_array().unwrap();
    assert_eq!(
        (&sources[0]["state"], &sources[0]["last_error"]),
        (&json!("failing"), &json!("it answered 503"))
    );
    assert_eq!(sources[1]["state"], "failing");
    assert!(
        sources[1]["last_error"]
            .as_str()
            .unwrap()
            .contains("can't be reached"),
        "{health}"
    );
    assert!(!health.to_string().contains("s3cret"));

    // Asked straight away again, the box doesn't knock on a source it has just tried.
    core.answer(200, a_day_of_events());
    b.get("/api/events?last=24h").await;
    assert_eq!(core.asked().len(), 1);
    // A little later it does, and the shading is back.
    tokio::time::sleep(crate::events::MIN_GAP + Duration::from_millis(200)).await;
    let (_, body) = b.get("/api/events?last=24h").await;
    assert_eq!(body["events"].as_array().unwrap().len(), 3);
    let (_, health) = b.get("/api/health").await;
    assert_eq!(health["events"][0]["state"], "ok");
    assert_eq!(health["events"][0]["last_error"], Value::Null);

    // A 401 says to check the token, without saying what it is.
    let refused = FakeCore::start(json!({})).await;
    refused.answer(401, json!({"error": "unauthorized"}));
    let b = box_with_events(&refused.source("seedypod"));
    b.get("/api/events?last=1h").await;
    let (_, health) = b.get("/api/health").await;
    assert_eq!(
        health["events"][0]["last_error"],
        "it refused the token (401); check the token"
    );
}

#[tokio::test]
async fn what_a_source_sends_is_checked_and_two_sources_are_merged_in_order() {
    let odd = FakeCore::start(json!({
        "from": "2026-12-17T08:00:00Z", "to": "2026-12-17T09:00:00Z", "kinds": ["light", "<script>"],
        "events": [
            {"kind": "light", "start": "2026-12-17T08:30:00Z", "end": "2026-12-17T08:50:00Z", "level": 7.5, "label": "x".repeat(500)},
            {"kind": "<script>", "start": "2026-12-17T08:10:00Z", "end": null},
            {"kind": "pump", "start": "2026-12-17T08:20:00Z", "end": "2026-12-17T08:00:00Z"},
        ],
        "truncated": true,
    }))
    .await;
    let other = FakeCore::start(json!({
        "from": "2026-12-17T08:00:00Z", "to": "2026-12-17T09:00:00Z", "kinds": ["pump"],
        "events": [{"kind": "pump", "start": "2026-12-17T08:05:00Z", "end": "2026-12-17T08:06:00Z"}],
    }))
    .await;
    let b = box_with_events(&format!("{}{}", odd.source("one"), other.source("two")));
    let (_, body) = b.get("/api/events?last=1h").await;
    assert_eq!(body["kinds"], json!(["light", "pump"]));
    assert_eq!(body["truncated"], true);
    let events = body["events"].as_array().unwrap();
    assert_eq!(events.len(), 2, "{body}");
    assert_eq!(
        (&events[0]["kind"], &events[1]["kind"]),
        (&json!("pump"), &json!("light"))
    );
    assert_eq!(events[1]["level"], 1.0);
    assert_eq!(events[1]["label"].as_str().unwrap().len(), 80);
    // A reply that isn't the contract's is a source that is failing, not a broken chart.
    odd.answer(200, json!({"hello": "world"}));
    tokio::time::sleep(crate::events::MIN_GAP + Duration::from_millis(200)).await;
    let (status, _) = b.get("/api/events?last=2h").await;
    assert_eq!(status, StatusCode::OK);
    let (_, health) = b.get("/api/health").await;
    assert!(health["events"][0]["last_error"]
        .as_str()
        .unwrap()
        .contains("isn't the events reply"));
}

/// A box with the update helper in place, on the dev channel, with the wall clock.
fn updatable() -> (Box, crate::update::testing::Installed) {
    let mut b = box_on(
        &[Ph, Ec],
        History::open_in_memory(Duration::from_secs(86_400)).unwrap(),
        "[update]\nchannel = \"dev\"\n",
    );
    let installed = crate::update::testing::Installed::new();
    b.state.updater = installed.updater(crate::config::UpdateConfig {
        channel: crate::config::Channel::Dev,
        auto: false,
        check_interval_h: 24,
    });
    b.state.clock = Arc::new(Utc::now);
    (b, installed)
}

#[tokio::test]
async fn update_says_what_runs_and_that_a_box_without_the_helper_cannot_update() {
    let b = the_box();
    let (status, body) = b.get("/api/update").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["available"], false);
    assert_eq!(body["current"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["current"]["build"], crate::version::BUILD);
    assert_eq!(body["channel"], "stable");
    assert_eq!(body["auto"], false);
    assert_eq!(body["check_interval_h"], 24);
    assert_eq!(body["latest"], Value::Null);
    assert_eq!(body["update_available"], false);
    assert_eq!(body["state"], "idle");
    assert_eq!(body["running"], false);
    assert_eq!(body["last"], Value::Null);

    for path in ["/api/update/check", "/api/update/start"] {
        let (status, body) = b.post(path, "").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(error(&body).0, "update_unavailable");
        assert!(error(&body).1.contains("scripts/install"), "{body}");
    }
}

#[tokio::test]
async fn asking_for_an_update_leaves_a_request_and_reports_the_helpers_progress() {
    let (b, installed) = updatable();
    let (status, body) = b.post("/api/update/check", "").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["check"]["running"], true);
    assert_eq!(installed.asked_for(), ["update-request-check"]);

    let commit = "0123456789abcdef0123456789abcdef01234567";
    installed.helper_wrote(
        "check.json",
        json!({"at": Utc::now().to_rfc3339(), "channel": "dev",
               "latest": {"version": "0.2.0", "commit": commit, "built": "2026-12-18T10:00:00Z"}}),
    );
    let (_, body) = b.get("/api/update").await;
    assert_eq!(body["channel"], "dev");
    assert_eq!(body["latest"]["build"], "0.2.0+0123456");
    assert_eq!(body["latest"]["commit"], commit);
    assert_eq!(body["update_available"], true);

    let (status, body) = b.post("/api/update/start", "").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["state"], "queued");
    assert_eq!(body["running"], true);
    assert_eq!(
        installed.asked_for(),
        ["update-request-check", "update-request-start"]
    );
    let (status, body) = b.post("/api/update/start", "").await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error(&body).0, "busy");

    // The helper took the request, and its status is the progress, then the result.
    for name in installed.asked_for() {
        std::fs::remove_file(installed.paths.requests.join(name)).unwrap();
    }
    let wrote = |state: &str, message: Value| {
        installed.helper_wrote(
            "status.json",
            json!({"state": state, "at": Utc::now().to_rfc3339(), "channel": "dev",
                   "from": {"version": "0.1.0", "commit": "aaaaaaa"},
                   "to": {"version": "0.2.0", "commit": commit}, "code": null, "message": message}),
        );
    };
    wrote("health", Value::Null);
    let (_, body) = b.get("/api/update").await;
    assert_eq!(body["state"], "health");
    assert_eq!(body["running"], true);
    wrote("rolled-back", json!("the new build didn't come up healthy"));
    let (_, body) = b.get("/api/update").await;
    assert_eq!(body["state"], "idle");
    assert_eq!(body["last"]["state"], "rolled-back");
    assert_eq!(body["last"]["to"]["commit"], commit);
    assert_eq!(body["last"]["message"], "the new build didn't come up healthy");
}

#[tokio::test]
async fn an_update_request_names_nothing_and_passes_the_same_guards_as_every_post() {
    let (b, installed) = updatable();
    for path in ["/api/update/check", "/api/update/start"] {
        // A form post from another site's page.
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from("{}"))
            .unwrap();
        assert_eq!(
            b.send(request).await.0,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{path}"
        );
        // A page whose own domain was re-pointed at the box.
        let request = Request::post(path)
            .header(header::HOST, "rebound.example")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::empty())
            .unwrap();
        assert_eq!(b.send(request).await.0, StatusCode::MISDIRECTED_REQUEST, "{path}");
        let request = Request::get(path).body(Body::empty()).unwrap();
        assert_eq!(b.send(request).await.0, StatusCode::METHOD_NOT_ALLOWED, "{path}");
    }
    assert!(installed.asked_for().is_empty());

    // Whatever the body says, the request is the same: a file by name, with the time in it.
    let body = r#"{"channel": "stable", "url": "http://elsewhere.example/sensorsd", "version": "9.9.9"}"#;
    assert_eq!(b.post("/api/update/start", body).await.0, StatusCode::ACCEPTED);
    assert_eq!(installed.asked_for(), ["update-request-start"]);
    let said = std::fs::read_to_string(installed.paths.requests.join("update-request-start")).unwrap();
    assert!(!said.contains("elsewhere") && !said.contains("9.9.9"), "{said}");
    assert!(b.bus.commands().is_empty());
}

impl Box {
    async fn put(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::put(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.send(request).await
    }
}

#[tokio::test]
async fn settings_show_what_is_in_effect_and_what_only_the_file_can_change_without_any_token() {
    let b = box_with_events(
        "[[publishers]]\nkind = \"seedypod\"\nname = \"tank\"\nurl = \"http://seedypod.local:3000\"\ntoken = \"s3cret-pub\"\n\
         [[events]]\nname = \"core\"\nurl = \"http://seedypod.local:3000\"\ntoken = \"s3cret-events\"\nkinds = [\"light\"]\n",
    );
    let (status, body) = b.get("/api/settings").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], Value::Null);
    assert_eq!(body["interval_s"], 60);
    assert_eq!(body["targets"]["ph"], json!({"low": 5.5, "high": 6.5}));
    assert_eq!(body["from_page"], json!([]));
    assert_eq!(body["file"]["interval_s"], 60);
    assert_eq!(body["limits"]["interval_choices"], json!([30, 60, 300, 900]));
    assert_eq!(
        body["limits"]["targets"]["ec"],
        json!({"low": 0.0, "high": 200.0})
    );
    assert_eq!(body["restart_pending"], false);
    assert!(body["version"].as_str().unwrap().len() == 16);
    let file_only = &body["file_only"];
    assert_eq!(file_only["usage"], "hydroponics");
    assert_eq!(
        file_only["probes"],
        json!([{"sensor": "ph", "address": 99}, {"sensor": "ec", "address": 100}])
    );
    assert_eq!(file_only["history"], json!({"retention_days": 365}));
    assert_eq!(
        file_only["publishers"],
        json!([{"name": "tank", "kind": "seedypod", "url": "http://seedypod.local:3000"}])
    );
    assert_eq!(
        file_only["events"],
        json!([{"name": "core", "url": "http://seedypod.local:3000", "kinds": ["light"]}])
    );
    assert!(!body.to_string().contains("s3cret"), "{body}");
}

#[tokio::test]
async fn a_saved_setting_is_in_effect_at_once_everywhere_the_box_reports_it() {
    let b = the_box();
    b.show(&[reading(Ph, 6.21, TimeDelta::seconds(3))], &[]);
    let (_, loaded) = b.get("/api/settings").await;

    let change = json!({
        "version": loaded["version"], "name": "Lettuce tank", "interval_s": 300,
        "targets": {"ph": {"low": 5.6, "high": 6.0}},
    });
    let (status, saved) = b.put("/api/settings", change).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["from_page"], json!(["name", "interval_s", "targets.ph"]));
    assert_ne!(saved["version"], loaded["version"]);
    assert!(
        saved["file_only"]["probes"].is_array(),
        "a save answers as a read does"
    );

    let (_, now) = b.get("/api/readings").await;
    assert_eq!(
        (&now["name"], &now["interval_s"], &now["stale_after_s"]),
        (&json!("Lettuce tank"), &json!(300), &json!(900))
    );
    assert_eq!(now["readings"][0]["target"], json!({"low": 5.6, "high": 6.0}));
    assert_eq!(now["readings"][0]["position"], "above");
    let (_, health) = b.get("/api/health").await;
    assert_eq!(
        (&health["name"], &health["interval_s"]),
        (&json!("Lettuce tank"), &json!(300))
    );
    // Charts are told from when the readings are further apart; what is stored is untouched.
    let (_, history) = b
        .get("/api/history/ph?from=2026-12-17T08:00:00Z&to=2026-12-17T10:00:00Z")
        .await;
    assert_eq!(
        history["intervals"],
        json!([{"from": "2026-12-17T09:00:00Z", "interval_s": 300}])
    );

    // null goes back to what the config file says.
    let back = json!({"version": saved["version"], "interval_s": null, "targets": {"ph": null}});
    let (_, saved) = b.put("/api/settings", back).await;
    assert_eq!(saved["from_page"], json!(["name"]));
    assert_eq!(saved["interval_s"], 60);
}

#[tokio::test]
async fn a_stale_or_invalid_save_changes_nothing_and_says_which() {
    let b = the_box();
    let (_, loaded) = b.get("/api/settings").await;
    let version = loaded["version"].clone();
    b.put("/api/settings", json!({"version": version, "interval_s": 300}))
        .await;

    let (status, body) = b
        .put("/api/settings", json!({"version": version, "interval_s": 30}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "stale");
    assert_eq!(body["settings"]["interval_s"], 300);
    let current = body["settings"]["version"].clone();

    let bad = json!({"version": current, "interval_s": 45, "targets": {"ph": {"low": 8, "high": 6}}});
    let (status, body) = b.put("/api/settings", bad).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "invalid_settings");
    assert_eq!(
        body["fields"]["targets.ph.high"],
        "The highest must be above the lowest."
    );
    assert!(body["fields"]["interval_s"]
        .as_str()
        .unwrap()
        .contains("30 seconds"));
    let (_, after) = b.get("/api/settings").await;
    assert_eq!((&after["interval_s"], &after["version"]), (&json!(300), &current));

    // What isn't one of the three can't be sent at all, a token least of all.
    for body in [
        json!({"version": current, "publishers": [{"name": "x", "url": "http://evil.example", "token": "t"}]}),
        json!({"version": current, "events": []}),
        json!({"version": current, "history": {"retention_days": 1}}),
        json!({"interval_s": 30}),
        json!("interval_s = 30"),
    ] {
        let (status, reply) = b.put("/api/settings", body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {reply}");
        assert_eq!(reply["error"], "bad_request");
    }
    let (status, _) = b.post("/api/settings", "{}").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn a_write_from_another_sites_page_is_refused_whatever_the_method() {
    let b = the_box();
    let (_, loaded) = b.get("/api/settings").await;
    let body = json!({"version": loaded["version"], "interval_s": 300}).to_string();
    let put = |headers: &[(&str, &str)]| {
        let mut request = Request::put("/api/settings");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        b.send(request.body(Body::from(body.clone())).unwrap())
    };
    let json_type = ("content-type", "application/json");

    // No JSON content type: the rule that used to cover POST covers every write.
    let (status, reply) = put(&[("content-type", "text/plain")]).await;
    assert_eq!(
        (status, error(&reply).0),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type")
    );
    // A page on another origin, however it got the request out.
    for foreign in [
        vec![json_type, ("origin", "http://evil.example")],
        vec![json_type, ("origin", "null")],
        vec![json_type, ("origin", "http://192.168.1.20:8080")],
        vec![json_type, ("sec-fetch-site", "cross-site")],
        vec![
            json_type,
            ("sec-fetch-site", "same-site"),
            ("origin", "http://192.168.1.20"),
        ],
    ] {
        let (status, reply) = put(&foreign).await;
        assert_eq!(
            (status, error(&reply).0),
            (StatusCode::FORBIDDEN, "cross_origin"),
            "{foreign:?}"
        );
    }
    let (_, after) = b.get("/api/settings").await;
    assert_eq!(after["interval_s"], 60, "nothing got through");
    // The same guard is in front of the POSTs: a calibration, a watch.
    for path in ["/api/calibration/ph/clear", "/api/readings/ph/live"] {
        let request = Request::post(path)
            .header("content-type", "application/json")
            .header("origin", "http://evil.example")
            .body(Body::empty())
            .unwrap();
        assert_eq!(b.send(request).await.0, StatusCode::FORBIDDEN, "{path}");
    }
    // A read is never stopped by where it comes from.
    let request = Request::get("/api/readings")
        .header("origin", "http://evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(b.send(request).await.0, StatusCode::OK);

    // The box's own page (same origin, as a browser marks it) and a program that says nothing.
    let (status, _) = put(&[
        json_type,
        ("origin", "http://192.168.1.20"),
        ("sec-fetch-site", "same-origin"),
    ])
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, now) = b.get("/api/settings").await;
    let body = json!({"version": now["version"], "interval_s": 60}).to_string();
    let request = Request::put("/api/settings")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    assert_eq!(b.send(request).await.0, StatusCode::OK);
}

/// A box with pH at two points and conductivity at all three, renamed, and its backup.
async fn backed_up() -> (Box, Value) {
    let b = the_box();
    for step in ["ph/mid", "ph/low", "ec/dry", "ec/low", "ec/high"] {
        b.done(&format!("/api/calibration/{step}")).await;
    }
    rename(&b, "Lettuce tank");
    let (status, backup) = b.get("/api/backup").await;
    assert_eq!(status, StatusCode::OK, "{backup}");
    (b, backup)
}

fn imports(b: &Box) -> Vec<(u16, String)> {
    let sent = b.bus.commands().into_iter();
    sent.filter(|(_, c)| c.starts_with("Import")).collect()
}

#[tokio::test]
async fn a_backup_holds_the_settings_the_page_changed_and_each_circuits_calibration() {
    let (b, backup) = backed_up().await;
    let strings = |i: usize| backup["calibration"][i]["strings"].as_array().unwrap().clone();
    assert_eq!(
        backup,
        json!({
            "format": 1,
            "kind": "sensorsd-backup",
            "made_at": "2026-12-17T09:00:00Z",
            "build": crate::version::BUILD,
            "name": "Lettuce tank",
            "settings": {"name": "Lettuce tank", "targets": {}},
            "calibration": [
                {"sensor": "ph", "circuit": "pH", "firmware": "2.14", "points": 2, "strings": strings(0),
                 "record": [
                    {"point": "mid", "at": "2026-12-17T09:00:00Z", "reference": 7.0, "reading": null},
                    {"point": "low", "at": "2026-12-17T09:00:00Z", "reference": 4.0, "reading": null},
                 ]},
                {"sensor": "ec", "circuit": "EC", "firmware": "2.16", "points": 2, "strings": strings(1),
                 "record": [
                    {"point": "dry", "at": "2026-12-17T09:00:00Z", "reference": null, "reading": null},
                    {"point": "low", "at": "2026-12-17T09:00:00Z", "reference": 12.88, "reading": null},
                    {"point": "high", "at": "2026-12-17T09:00:00Z", "reference": 80.0, "reading": null},
                 ]},
            ],
        })
    );
    assert!(strings(0).len() > 1 && strings(0) != strings(1));
    // Reading a calibration off a circuit changes nothing on it, and nothing was imported.
    assert!(imports(&b).is_empty());
    assert_eq!(b.bus.calibration_points(PH), 2);
}

#[tokio::test]
async fn a_restore_puts_back_settings_circuits_and_the_record_with_its_own_times() {
    let (mut b, backup) = backed_up().await;
    // Three days on, the box is calibrated afresh and called something else.
    b.state.clock = Arc::new(|| now() + TimeDelta::days(3));
    b.done("/api/calibration/ph/mid").await;
    b.done("/api/calibration/ec/clear").await;
    rename(&b, "Basil");
    assert_eq!(
        (b.bus.calibration_points(PH), b.bus.calibration_points(EC)),
        (1, 0)
    );

    let (status, body) = b.post("/api/backup/restore", &backup.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"parts": [
            {"part": "settings", "restored": true},
            {"part": "calibration.ph", "restored": true, "points": 2},
            {"part": "calibration.ec", "restored": true, "points": 2},
        ]})
    );
    assert_eq!(
        (b.bus.calibration_points(PH), b.bus.calibration_points(EC)),
        (2, 2)
    );
    assert_eq!(b.state.settings.name().as_deref(), Some("Lettuce tank"));
    let sent: Vec<_> = backup["calibration"]
        .as_array()
        .unwrap()
        .iter()
        .zip([PH, EC])
        .flat_map(|(probe, addr)| {
            let strings = probe["strings"].as_array().unwrap().iter();
            strings.map(move |s| (addr, format!("Import,{}", s.as_str().unwrap())))
        })
        .collect();
    assert_eq!(imports(&b), sent);

    // The record is the backup's, dated when it was made; the log says how it got here.
    let (_, ph) = b.get("/api/calibration/ph").await;
    assert_eq!(ph["record"], backup["calibration"][0]["record"]);
    assert_eq!(ph["last_calibrated"], "2026-12-17T09:00:00Z");
    assert_eq!(ph["age_days"], 3);
    assert_eq!(
        ph["earlier"],
        json!(["2026-12-20T09:00:00Z", "2026-12-17T09:00:00Z"])
    );
    let log: Vec<_> = ph["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["point"].as_str().unwrap())
        .collect();
    assert_eq!(log[..3], ["low", "mid", "restore"]);
    assert_eq!(ph["log"][2]["at"], "2026-12-20T09:00:00Z");
    // The restored dry and low points stand, so the conductivity can go on from them.
    b.done("/api/calibration/ec/high").await;

    // Restoring it again changes nothing that shows.
    let (status, _) = b.post("/api/backup/restore", &backup.to_string()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(b.get("/api/calibration/ph").await.1["record"], ph["record"]);
}

#[tokio::test]
async fn a_restore_leaves_alone_what_the_document_leaves_out() {
    let (b, mut backup) = backed_up().await;
    b.done("/api/calibration/ph/clear").await;
    rename(&b, "Basil");
    let before = b.recorded();

    // Only the conductivity entry, and it without its record.
    backup.as_object_mut().unwrap().remove("settings");
    let ec = json!({"sensor": "ec", "circuit": "EC", "strings": backup["calibration"][1]["strings"]});
    backup["calibration"] = json!([ec]);
    let (status, body) = b.post("/api/backup/restore", &backup.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"parts": [{"part": "calibration.ec", "restored": true, "points": 2}]})
    );
    assert_eq!(b.state.settings.name().as_deref(), Some("Basil"));
    assert_eq!(b.bus.calibration_points(PH), 0);
    assert!(imports(&b).iter().all(|(addr, _)| *addr == EC));
    // With no record in the document the box doesn't claim to know when it was calibrated.
    let (_, ec) = b.get("/api/calibration/ec").await;
    assert_eq!(
        (&ec["points"], &ec["last_calibrated"], &ec["record"]),
        (&json!(2), &json!(null), &json!([]))
    );
    assert_eq!(
        b.recorded()[before.len()..],
        [(Ec, "reset".into()), (Ec, "restore".into()), (Ec, "reset".into())]
    );

    // An empty settings part puts every setting back to the config file's.
    let (status, _) = b
        .post(
            "/api/backup/restore",
            r#"{"format": 1, "kind": "sensorsd-backup", "settings": {}}"#,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(b.state.settings.name(), None);
}

#[tokio::test]
async fn a_backup_that_cannot_be_restored_whole_changes_nothing() {
    let (b, backup) = backed_up().await;
    b.done("/api/calibration/ph/clear").await;
    rename(&b, "Basil");
    let before = (b.recorded(), b.bus.commands().len());
    let with = |change: &dyn Fn(&mut Value)| {
        let mut document = backup.clone();
        change(&mut document);
        document.to_string()
    };

    for (document, says) in [
        (with(&|d| d["format"] = json!(2)), "format 2"),
        (with(&|d| d["kind"] = json!("something-else")), "something-else"),
        (
            with(&|d| d["settings"]["interval_s"] = json!(7)),
            "settings.interval_s",
        ),
        (
            with(&|d| d["settings"]["targets"]["ph"] = json!({"low": 9.0, "high": 3.0})),
            "settings.targets.ph.high",
        ),
        (
            with(&|d| d["calibration"][0]["sensor"] = json!("water_temp")),
            "no water_temp probe",
        ),
        (
            with(&|d| d["calibration"][1]["sensor"] = json!("ph")),
            "two entries for ph",
        ),
        (
            with(&|d| d["calibration"][1]["circuit"] = json!("pH")),
            "an EZO-pH circuit, and ec is read by an EZO-EC",
        ),
        (
            with(&|d| {
                d["calibration"][1]
                    .as_object_mut()
                    .unwrap()
                    .remove("circuit")
                    .map_or((), drop)
            }),
            "an unnamed circuit",
        ),
        (
            with(&|d| d["calibration"][0]["strings"] = json!([])),
            "1 to 32 strings",
        ),
        (
            with(&|d| d["calibration"][0]["strings"][0] = json!("R,1")),
            "isn't an export string",
        ),
        (
            with(&|d| d["calibration"][0]["record"][0]["point"] = json!("dry")),
            "\"dry\" point",
        ),
        (
            r#"{"format": 1, "kind": "sensorsd-backup", "calibration": [{"sensor": "ph", "strings": null}]}"#
                .to_owned(),
            "neither settings nor a calibration",
        ),
    ] {
        let (status, body) = b.post("/api/backup/restore", &document).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{says}: {body}");
        assert_eq!(error(&body).0, "invalid_backup");
        assert!(error(&body).1.starts_with("Nothing was restored: "), "{body}");
        assert!(error(&body).1.contains(says), "{says}: {body}");
        assert!(body["problems"].as_array().is_some_and(|p| !p.is_empty()));
    }
    for body in ["", "[]", "{", r#"{"format": 1}"#] {
        let (status, answer) = b.post("/api/backup/restore", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}: {answer}");
    }
    assert_eq!((b.recorded(), b.bus.commands().len()), before);
    assert_eq!(b.state.settings.name().as_deref(), Some("Basil"));
}

#[tokio::test]
async fn a_circuit_that_does_not_answer_is_left_out_of_the_backup_and_of_the_restore() {
    let (b, _) = backed_up().await;
    b.bus.set_offline(EC, true);
    let (status, backup) = b.get("/api/backup").await;
    assert_eq!(status, StatusCode::OK, "{backup}");
    let ec = &backup["calibration"][1];
    assert_eq!((&ec["sensor"], &ec["strings"]), (&json!("ec"), &json!(null)));
    assert!(ec["error"].as_str().unwrap().contains("isn't answering"), "{ec}");
    assert_eq!(
        ec["record"].as_array().unwrap().len(),
        3,
        "what the box knows is still kept"
    );
    assert!(backup["calibration"][0]["strings"].is_array());

    b.bus.set_offline(EC, false);
    let (status, body) = b.post("/api/backup/restore", &backup.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parts: Vec<_> = body["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["settings", "calibration.ph"]);
    assert!(imports(&b).iter().all(|(addr, _)| *addr == PH));
}

#[tokio::test]
async fn a_restore_that_fails_part_way_says_which_parts_went_in() {
    let (b, backup) = backed_up().await;
    b.done("/api/calibration/ph/clear").await;
    rename(&b, "Basil");
    b.bus.set_offline(EC, true);

    let (status, body) = b.post("/api/backup/restore", &backup.to_string()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(error(&body).0, "restore_incomplete");
    assert!(error(&body).1.contains("calibration.ec failed"), "{body}");
    assert_eq!(body["parts"][0], json!({"part": "settings", "restored": true}));
    assert_eq!(
        body["parts"][1],
        json!({"part": "calibration.ph", "restored": true, "points": 2})
    );
    let ec = &body["parts"][2];
    assert_eq!(
        (&ec["part"], &ec["restored"]),
        (&json!("calibration.ec"), &json!(false))
    );
    let why = ec["error"].as_str().unwrap();
    assert!(
        why.contains("isn't answering") && why.contains("can't tell what the circuit now holds"),
        "{why}"
    );
    assert_eq!(b.state.settings.name().as_deref(), Some("Lettuce tank"));
    assert_eq!(b.bus.calibration_points(PH), 2);
    // Its earlier points authorise nothing now.
    assert_eq!(b.recorded().last().unwrap(), &(Ec, "reset".to_owned()));
    b.bus.set_offline(EC, false);
    b.refused("ec/high").await;

    // A calibration the box can't record is not begun.
    let dir = tempfile::tempdir().unwrap();
    let b = box_on(&[Ph, Ec], history_refusing_calibrations(&dir, "0"), "");
    let (status, body) = b.post("/api/backup/restore", &backup.to_string()).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(body["parts"][1]["error"]
        .as_str()
        .unwrap()
        .contains("nothing was sent to the ph circuit"));
    assert!(imports(&b).is_empty());
}

#[tokio::test]
async fn a_backup_larger_than_a_calibration_body_is_still_taken() {
    let (b, backup) = backed_up().await;
    let padded = format!("{}{}", " ".repeat(3 * MAX_BODY), backup);
    let (status, body) = b.post("/api/backup/restore", &padded).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = b
        .post(
            "/api/backup/restore",
            &format!("{}{}", " ".repeat(backup::MAX_BODY), backup),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    // Every other write keeps the small limit.
    let (status, _) = b.post("/api/calibration/ph/mid", &" ".repeat(2 * MAX_BODY)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn clearing_history_deletes_one_sensors_readings_or_everyones() {
    let b = the_box();
    b.history
        .insert(&[
            reading(Ph, 6.0, TimeDelta::seconds(120)),
            reading(Ph, 6.1, TimeDelta::seconds(60)),
            reading(Ec, 1.5, TimeDelta::seconds(60)),
        ])
        .unwrap();
    let body = b.done("/api/history/ph/clear").await;
    assert_eq!(
        (body["sensor"].as_str(), body["cleared"].as_u64()),
        (Some("ph"), Some(2))
    );
    let (_, ph) = b.get("/api/history/ph?last=1h").await;
    assert_eq!(ph["readings"].as_array().unwrap().len(), 0);
    let (_, ec) = b.get("/api/history/ec?last=1h").await;
    assert_eq!(ec["readings"].as_array().unwrap().len(), 1);
    let body = b.done("/api/history/clear").await;
    assert_eq!(
        (body["sensor"].clone(), body["cleared"].as_u64()),
        (Value::Null, Some(1))
    );
    let (status, body) = b.post("/api/history/orp/clear", "").await;
    assert_eq!((status, error(&body).0), (StatusCode::NOT_FOUND, "not_found"));
}

/// A sensor's snapshots as the API lists them: (id, why, points), newest first.
async fn snapshots(b: &Box, sensor: &str) -> Vec<(i64, String, u64)> {
    let (status, body) = b.get(&format!("/api/calibration/{sensor}/snapshots")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let list = body["snapshots"].as_array().unwrap().iter();
    list.map(|s| {
        (
            s["id"].as_i64().unwrap(),
            s["why"].as_str().unwrap().to_owned(),
            s["points"].as_u64().unwrap(),
        )
    })
    .collect()
}

fn whys(list: &[(i64, String, u64)]) -> Vec<&str> {
    list.iter().map(|(_, why, _)| why.as_str()).collect()
}

#[tokio::test]
async fn every_point_leaves_a_snapshot_of_what_the_circuit_then_holds() {
    let b = the_box();
    assert_eq!(snapshots(&b, "ph").await, []);
    b.done("/api/calibration/ph/mid").await;
    b.done("/api/calibration/ph/low").await;
    // A dry conductivity circuit holds nothing worth keeping.
    b.done("/api/calibration/ec/dry").await;

    let (_, body) = b.get("/api/calibration/ph/snapshots").await;
    assert_eq!((&body["sensor"], &body["kept"]), (&json!("ph"), &json!(50)));
    let list = body["snapshots"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let newest = &list[0];
    assert_eq!(
        (&newest["why"], &newest["points"], &newest["circuit"]),
        (&json!("after:low"), &json!(2), &json!("pH"))
    );
    assert_eq!(newest["at"], json!(now()));
    assert!(newest.get("strings").is_none(), "only when asked for: {newest}");
    let points = |snapshot: &Value| -> Vec<String> {
        let record = snapshot["record"].as_array().unwrap().iter();
        record.map(|e| e["point"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(points(newest), ["mid", "low"]);
    assert_eq!(
        (&list[1]["why"], points(&list[1])),
        (&json!("after:mid"), vec!["mid".to_owned()])
    );
    assert_eq!(snapshots(&b, "ec").await, []);

    // With the strings, the newest is what a backup would export now.
    let (_, with) = b.get("/api/calibration/ph/snapshots?strings=1").await;
    let (_, backup) = b.get("/api/backup").await;
    assert_eq!(
        with["snapshots"][0]["strings"],
        backup["calibration"][0]["strings"]
    );
    assert_ne!(with["snapshots"][1]["strings"], with["snapshots"][0]["strings"]);

    let (status, body) = b.get("/api/calibration/ph/snapshots?strings=yes").await;
    assert_eq!((status, error(&body).0), (StatusCode::BAD_REQUEST, "bad_request"));
}

#[tokio::test]
async fn a_cleared_calibration_is_put_back_from_its_snapshot_with_its_own_dates() {
    let mut b = the_box();
    for step in ["mid", "low", "high"] {
        b.done(&format!("/api/calibration/ph/{step}")).await;
    }
    let before = b.done("/api/calibration/ph/clear").await["log"].clone();
    // What the clear replaced was already the newest snapshot, so it isn't kept twice.
    let kept = snapshots(&b, "ph").await;
    assert_eq!(whys(&kept), ["after:high", "after:low", "after:mid"]);
    let (_, with) = b.get("/api/calibration/ph/snapshots?strings=1").await;
    let (record, strings) = (
        with["snapshots"][0]["record"].clone(),
        with["snapshots"][0]["strings"].clone(),
    );

    // A day later, so "its own dates" can be told from "today".
    b.state.clock = Arc::new(|| now() + TimeDelta::days(1));
    let path = format!("/api/calibration/ph/snapshots/{}/restore", kept[0].0);
    let restored = b.done(&path).await;
    assert_eq!(restored["points"], 3);
    assert_eq!(b.bus.calibration_points(PH), 3);
    assert_eq!(restored["warnings"], json!([]));
    assert_eq!(
        (&restored["restored"]["id"], &restored["restored"]["why"]),
        (&json!(kept[0].0), &json!("after:high"))
    );
    assert_eq!(restored["record"], record);
    assert_eq!(restored["last_calibrated"], json!(now()));
    let log: Vec<_> = restored["log"].as_array().unwrap().iter().collect();
    assert_eq!(
        log.iter()
            .map(|e| e["point"].as_str().unwrap())
            .collect::<Vec<_>>()[..5],
        ["high", "low", "mid", "restore", "clear"]
    );
    assert_eq!(before[0]["point"], "clear");
    let sent: Vec<_> = strings
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (PH, format!("Import,{}", s.as_str().unwrap())))
        .collect();
    assert_eq!(imports(&b), sent);
    // The circuit is back where the newest snapshot has it: nothing new to keep.
    assert_eq!(snapshots(&b, "ph").await, kept);
}

#[tokio::test]
async fn going_back_to_an_older_snapshot_keeps_the_newer_state_too() {
    let b = the_box();
    for step in ["mid", "low", "high"] {
        b.done(&format!("/api/calibration/ph/{step}")).await;
    }
    let kept = snapshots(&b, "ph").await;
    let mid_only = kept[2].0;
    let restored = b
        .done(&format!("/api/calibration/ph/snapshots/{mid_only}/restore"))
        .await;
    assert_eq!(restored["points"], 1);
    let now_kept = snapshots(&b, "ph").await;
    assert_eq!(
        whys(&now_kept),
        ["restored", "after:high", "after:low", "after:mid"]
    );
    assert_eq!(now_kept[0].2, 1);
    // And forward again to all three points.
    let again = b
        .done(&format!("/api/calibration/ph/snapshots/{}/restore", kept[0].0))
        .await;
    assert_eq!(again["points"], 3);
    assert_eq!(whys(&snapshots(&b, "ph").await)[..2], ["restored", "restored"]);
}

#[tokio::test]
async fn a_restore_from_a_backup_keeps_what_it_replaces() {
    let (b, backup) = backed_up().await;
    b.done("/api/calibration/ph/high").await;
    let (status, body) = b.post("/api/backup/restore", &backup.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let kept = snapshots(&b, "ph").await;
    assert_eq!(whys(&kept), ["restored", "after:high", "after:low", "after:mid"]);
    assert_eq!((kept[0].2, kept[1].2), (2, 3));
    // The three-point calibration the backup overwrote can be had back.
    let back = b
        .done(&format!("/api/calibration/ph/snapshots/{}/restore", kept[1].0))
        .await;
    assert_eq!(back["points"], 3);
}

#[tokio::test]
async fn a_point_whose_snapshot_failed_is_kept_before_the_next_step_replaces_it() {
    let b = the_box();
    b.done("/api/calibration/ph/mid").await;
    // The low point goes in and is confirmed; the export after it fails on the bus.
    for reply in ["?CAL,1", "?Slope,100,100,0", "", "?CAL,2", "?Slope,100,100,0"] {
        b.bus.fail_next(PH, Fault::Text(reply.to_owned()));
    }
    b.bus.fail_next(PH, Fault::Bus);
    let low = b.done("/api/calibration/ph/low").await;
    assert_eq!((&low["points"], &low["warnings"]), (&json!(2), &json!([])));
    assert_eq!(whys(&snapshots(&b, "ph").await), ["after:mid"]);

    b.done("/api/calibration/ph/clear").await;
    let kept = snapshots(&b, "ph").await;
    assert_eq!(whys(&kept), ["before:clear", "after:mid"]);
    assert_eq!(kept[0].2, 2);
    let back = b
        .done(&format!("/api/calibration/ph/snapshots/{}/restore", kept[0].0))
        .await;
    assert_eq!(back["points"], 2);
}

#[tokio::test]
async fn a_snapshot_that_cannot_be_taken_does_not_stop_the_step_but_the_reply_says_so() {
    let b = the_box();
    b.done("/api/calibration/ph/mid").await;
    b.done("/api/calibration/ph/low").await;
    // The status before the clear answers; the export before it fails on the bus.
    for reply in ["?CAL,2", "?Slope,100,100,0"] {
        b.bus.fail_next(PH, Fault::Text(reply.to_owned()));
    }
    b.bus.fail_next(PH, Fault::Bus);
    let cleared = b.done("/api/calibration/ph/clear").await;
    assert_eq!(cleared["points"], 0);
    let warnings = cleared["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{cleared}");
    let warning = warnings[0].as_str().unwrap();
    assert!(
        warning.contains("wasn't kept") && warning.contains("isn't answering"),
        "{warning}"
    );
    assert_eq!(whys(&snapshots(&b, "ph").await), ["after:low", "after:mid"]);
}

#[tokio::test]
async fn a_snapshot_is_restored_only_to_its_own_sensor_and_a_failure_says_what_to_do() {
    let (b, _) = backed_up().await;
    let ec = snapshots(&b, "ec").await[0].0;
    for path in [
        format!("/api/calibration/ph/snapshots/{ec}/restore"),
        "/api/calibration/ph/snapshots/9999/restore".to_owned(),
        "/api/calibration/ph/snapshots/newest/restore".to_owned(),
        format!("/api/calibration/water_temp/snapshots/{ec}/restore"),
    ] {
        let (status, body) = b.post(&path, "").await;
        assert_eq!(
            (status, error(&body).0),
            (StatusCode::NOT_FOUND, "not_found"),
            "{path}"
        );
    }
    assert_eq!(imports(&b), []);

    b.bus.set_offline(EC, true);
    let (status, body) = b
        .post(&format!("/api/calibration/ec/snapshots/{ec}/restore"), "")
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    let (code, message) = error(&body);
    assert_eq!(code, "restore_failed");
    assert!(message.contains("isn't answering"), "{message}");
    // As with any restore that didn't finish, the box stops vouching for the old points.
    assert_eq!(b.recorded().last().unwrap(), &(Ec, "reset".to_owned()));
}

#[tokio::test]
async fn saying_a_calibration_is_done_ends_the_watch_and_the_doubt() {
    let b = the_box();
    let quality = |round: Vec<Result<Reading, crate::probes::ProbeError>>| -> Vec<Quality> {
        round.into_iter().map(|r| r.unwrap().quality).collect()
    };
    watched(&b, "ph", 2).await;
    assert_eq!(
        quality(b.state.probes.read_all().await),
        [Quality::Suspect, Quality::Good]
    );

    let body = b.done("/api/calibration/ph/done").await;
    assert_eq!(body, json!({"sensor": "ph", "watching": true}));
    assert!(!b.state.live.lock().unwrap().is_watching());
    assert_eq!(
        quality(b.state.probes.read_all().await),
        [Quality::Good, Quality::Good]
    );

    // Said twice, or with no session open, it changes nothing and isn't an error.
    let body = b.done("/api/calibration/ph/done").await;
    assert_eq!(body["watching"], false);
    // A point saved without the page saying so is doubted until the box gives up waiting.
    b.done("/api/calibration/ph/mid").await;
    assert_eq!(
        quality(b.state.probes.read_all().await),
        [Quality::Suspect, Quality::Good]
    );
    let (status, body) = b.post("/api/calibration/orp/done", "").await;
    assert_eq!((status, error(&body).0), (StatusCode::NOT_FOUND, "not_found"));
}

#[tokio::test(start_paused = true)]
async fn asked_to_read_faster_the_box_says_so_until_the_time_is_up() {
    let b = the_box();
    let (status, body) = b.get("/api/boost").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"active": false, "interval_s": 60, "until": null, "reasons": []})
    );

    let (status, body) = b.post("/api/boost", r#"{"reason": "pump", "for_s": 900}"#).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = json!({
        "active": true, "interval_s": 10, "until": "2026-12-17T09:15:00Z",
        "reasons": [{"reason": "pump", "until": "2026-12-17T09:15:00Z"}],
    });
    assert_eq!(body, asked);
    assert_eq!(b.get("/api/boost").await.1, asked);

    // Readings are due every ten seconds now; what counts as stale is still by the interval.
    let (_, now) = b.get("/api/readings").await;
    assert_eq!(
        (&now["interval_s"], &now["stale_after_s"], &now["boost"]),
        (&json!(10), &json!(180), &asked)
    );
    let (_, health) = b.get("/api/health").await;
    assert_eq!((&health["interval_s"], &health["boost"]), (&json!(60), &asked));

    // Nothing in the body is ten minutes for the page's own reason, beside the pump's.
    let body = b.done("/api/boost").await;
    assert_eq!(
        body["reasons"],
        json!([
            {"reason": "manual", "until": "2026-12-17T09:10:00Z"},
            {"reason": "pump", "until": "2026-12-17T09:15:00Z"},
        ])
    );

    // The pump stopped: its request is replaced, and zero ends the page's.
    b.post("/api/boost", r#"{"reason": "pump", "for_s": 600}"#).await;
    let (_, body) = b.post("/api/boost", r#"{"reason": "manual", "for_s": 0}"#).await;
    assert_eq!(
        body["reasons"],
        json!([{"reason": "pump", "until": "2026-12-17T09:10:00Z"}])
    );

    tokio::time::advance(Duration::from_secs(600)).await;
    let (_, now) = b.get("/api/readings").await;
    assert_eq!((&now["interval_s"], &now["boost"]), (&json!(60), &Value::Null));
}

#[tokio::test]
async fn a_request_to_read_faster_that_cannot_be_used_is_refused_with_why() {
    let b = the_box();
    for (body, says) in [
        (r#"{"for_s": 3601}"#, "between 0 and 3600"),
        (r#"{"for_s": -1}"#, "must be JSON like"),
        (r#"{"reason": "The Pump"}"#, "reason must be a short name"),
        (r#"{"seconds": 60}"#, "must be JSON like"),
        ("[]", "must be JSON like"),
    ] {
        let (status, answer) = b.post("/api/boost", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(error(&answer).0, "bad_request");
        assert!(error(&answer).1.contains(says), "{body}: {answer}");
    }
    assert_eq!(b.get("/api/boost").await.1["active"], false);

    for n in 0..crate::boost::MAX_REASONS {
        b.post("/api/boost", &format!(r#"{{"reason": "r{n}"}}"#)).await;
    }
    let (status, answer) = b.post("/api/boost", r#"{"reason": "one-more"}"#).await;
    assert_eq!((status, error(&answer).0), (StatusCode::CONFLICT, "busy"));
}

#[tokio::test]
async fn a_top_off_is_named_while_it_settles_and_for_a_day_after() {
    use crate::water::{Levels, TopOff, Water};
    let mut b = the_box();
    let water = Water::default();
    b.state = b.state.clone().with_water(water.clone());
    let top_off = TopOff {
        at: now() - TimeDelta::minutes(5),
        settled_at: None,
        before: Levels {
            ec: 3.07,
            ph: Some(7.8),
        },
        after: None,
    };
    water.show(top_off);

    let (_, body) = b.get("/api/readings").await;
    assert_eq!(
        body["top_off"],
        json!({"state": "settling", "at": "2026-12-17T08:55:00Z", "settled_at": null,
               "before": {"ec": 3.07, "ph": 7.8}, "after": null})
    );

    water.show(TopOff {
        settled_at: Some(now() - TimeDelta::minutes(1)),
        after: Some(Levels { ec: 2.5, ph: None }),
        ..top_off
    });
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(
        (&body["top_off"]["state"], &body["top_off"]["after"]),
        (&json!("settled"), &json!({"ec": 2.5, "ph": null}))
    );

    // A day on it is history, and clearing the conductivity readings forgets it at once.
    water.show(TopOff {
        at: now() - TimeDelta::hours(25),
        settled_at: Some(now() - TimeDelta::hours(24)),
        ..top_off
    });
    assert_eq!(b.get("/api/readings").await.1["top_off"], Value::Null);
    water.show(top_off);
    b.done("/api/history/ph/clear").await;
    assert_eq!(b.get("/api/readings").await.1["top_off"]["state"], "settling");
    b.done("/api/history/ec/clear").await;
    assert_eq!(b.get("/api/readings").await.1["top_off"], Value::Null);
}

#[tokio::test]
async fn the_box_says_what_to_do_about_water_it_stands_by_and_nothing_while_a_top_off_settles() {
    use crate::water::{Levels, TopOff, Water};
    let mut b = the_box();
    let water = Water::default();
    b.state = b.state.clone().with_water(water.clone());
    b.show(
        &[
            reading(Ph, 7.2, TimeDelta::seconds(10)),
            reading(Ec, 2.5, TimeDelta::seconds(9)),
        ],
        &[],
    );
    let (_, body) = b.get("/api/readings").await;
    let about: Vec<&str> = body["advice"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["about"].as_str().unwrap())
        .collect();
    assert_eq!(about, ["ec", "ph"]);
    assert!(body["advice"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("EC is above target: add plain water"));

    // A reading the box doubts is not advised on; the other still is.
    let mut doubted = reading(Ec, 2.5, TimeDelta::seconds(9));
    doubted.quality = Quality::Suspect;
    b.show(&[reading(Ph, 7.2, TimeDelta::seconds(10)), doubted], &[]);
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["advice"].as_array().unwrap().len(), 1);
    assert_eq!(body["advice"][0]["about"], "ph");

    water.show(TopOff {
        at: now() - TimeDelta::minutes(3),
        settled_at: None,
        before: Levels {
            ec: 3.07,
            ph: Some(7.8),
        },
        after: None,
    });
    let (_, body) = b.get("/api/readings").await;
    assert_eq!(body["advice"].as_array().unwrap().len(), 1);
    assert_eq!(body["advice"][0]["about"], "top_off");

    // A box that isn't for hydroponics advises nothing.
    let mut other = the_box();
    other.state.usage = Usage::Other;
    other.show(
        &[
            reading(Ph, 9.0, TimeDelta::seconds(10)),
            reading(Ec, 5.0, TimeDelta::seconds(9)),
        ],
        &[],
    );
    assert_eq!(other.get("/api/readings").await.1["advice"], json!([]));
}

#[tokio::test]
async fn the_summary_is_served_as_plain_text_and_sent_only_from_a_box_with_a_webhook() {
    let b = the_box();
    b.history
        .insert(&[
            reading(Ph, 6.1, TimeDelta::hours(3)),
            reading(Ph, 6.2, TimeDelta::minutes(1)),
            reading(Ec, 1.5, TimeDelta::minutes(1)),
        ])
        .unwrap();
    let (status, body) = b.get("/api/summary").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["to"], "2026-12-17T09:00:00Z");
    assert_eq!(
        body["text"],
        "Water sensors · the last 24 hours\n\
         • pH 6.20 · up 0.10 over 3 h · low 6.10, high 6.20 · inside its target of 5.5 to 6.5\n\
         • EC 1.50 mS/cm · steady over 1 h · low 1.50, high 1.50 · inside its target of 1 to 2 mS/cm\n\
         Nothing to do: the water is inside its targets."
    );
    let (_, health) = b.get("/api/health").await;
    assert_eq!(health["notify"]["state"], "off");

    for path in ["/api/summary/send", "/api/notify/test"] {
        let (status, body) = b.post(path, "").await;
        assert_eq!(
            (status, error(&body).0),
            (StatusCode::NOT_FOUND, "not_found"),
            "{path}"
        );
        assert!(error(&body).1.contains("Settings, Notifications"));
    }
}

#[tokio::test]
async fn a_webhook_is_chosen_from_the_page_checked_and_never_given_back() {
    let b = the_box();
    let (status, body) = b.get("/api/notify").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"kind": null, "host": null, "daily": null, "from_page": false, "file": false,
               "state": "off", "last_success": null, "last_error": null})
    );

    let (status, body) = b
        .put(
            "/api/notify",
            json!({"kind": "discord", "url": "discord.com/api/webhooks/1/s3cret", "daily": "25:00"}),
        )
        .await;
    assert_eq!(
        (status, error(&body).0),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings")
    );
    assert_eq!(
        body["fields"].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["daily", "url"]
    );
    assert!(!body.to_string().contains("s3cret"));
    let (status, body) = b
        .put("/api/notify", json!({"url": "https://x.example/s3cret"}))
        .await;
    assert_eq!((status, error(&body).0), (StatusCode::BAD_REQUEST, "bad_request"));
    assert!(
        !body.to_string().contains("s3cret"),
        "a body that can't be read is never quoted"
    );

    // Nobody listens there: a summary is queued and the answer doesn't wait for it.
    let (status, body) = b
        .put(
            "/api/notify",
            json!({"kind": "custom", "url": "http://127.0.0.1:9/hook/s3cret", "daily": "08:00"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            &body["kind"],
            &body["host"],
            &body["daily"],
            &body["from_page"],
            &body["state"]
        ),
        (
            &json!("custom"),
            &json!("127.0.0.1"),
            &json!("08:00"),
            &json!(true),
            &json!("idle")
        )
    );
    assert_eq!(b.done("/api/summary/send").await, json!({"sent": true}));
    let (status, body) = b.post("/api/summary/send", "").await;
    assert_eq!(
        (status, error(&body).0),
        (StatusCode::TOO_MANY_REQUESTS, "too_soon")
    );

    // A test waits for the answer, and says why there was none without the address.
    let (status, body) = b.post("/api/notify/test", "").await;
    assert_eq!(
        (status, error(&body).0),
        (StatusCode::BAD_GATEWAY, "not_delivered")
    );
    for path in ["/api/notify", "/api/health", "/api/settings", "/api/backup"] {
        let (_, body) = b.get(path).await;
        assert!(!body.to_string().contains("s3cret"), "{path}");
    }
    assert_eq!(b.get("/api/health").await.1["notify"]["kind"], "custom");

    let (_, body) = b.put("/api/notify", json!({"kind": "off"})).await;
    assert_eq!((&body["kind"], &body["state"]), (&Value::Null, &json!("off")));
}
