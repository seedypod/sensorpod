//! What the SSH login banner shows beside the logo, in one flat object so
//! `scripts/login-logo/login-stats` can pick each fact out with a regex: it
//! has no JSON parser, and every login waits on this. Nothing here goes to
//! the bus. The calibration endpoint asks each circuit, which takes about a
//! second on the box and makes a round of readings wait; this one answers
//! from the last readings, the box's calibration record and what the
//! circuits said when they were last asked (`ApiState::watch_calibration`).
//!
//! Per-probe facts are keyed by the sensor's name (`ph_value`, `ec_status`),
//! per-publisher ones by position from 1 (`publisher_1_state`).

use axum::extract::State;
use axum::Json;
use serde_json::{json, Map, Value};

use super::calibration::calibrates;
use super::error::ApiError;
use super::health::health;
use super::ApiState;

pub(super) async fn summary(State(state): State<ApiState>) -> Result<Json<Value>, ApiError> {
    let health = health(State(state.clone())).await.0;
    let mut out = Map::new();
    out.insert("version".into(), json!(health.version));
    out.insert("name".into(), json!(health.name));
    out.insert("status".into(), json!(health.status));
    out.insert("uptime_s".into(), json!(health.uptime_s));
    out.insert("clock_synchronized".into(), json!(health.clock_synchronized));

    let current = state.current();
    let names: Vec<_> = current.iter().map(|c| c.sensor.as_str()).collect();
    out.insert("sensors".into(), json!(names.join(" ")));
    for reading in current {
        let name = reading.sensor.as_str();
        out.insert(format!("{name}_value"), json!(reading.value));
        out.insert(format!("{name}_unit"), json!(reading.unit));
        out.insert(format!("{name}_status"), json!(reading.status));
        out.insert(format!("{name}_flag"), json!(reading.flag));
        out.insert(format!("{name}_age_s"), json!(reading.age_s));
        if calibrates(reading.sensor) {
            let cal = state.calibration_known(reading.sensor)?;
            out.insert(format!("{name}_cal_points"), json!(cal.points));
            out.insert(format!("{name}_cal_max_points"), json!(cal.max_points));
            out.insert(format!("{name}_cal_age_days"), json!(cal.age_days));
            out.insert(format!("{name}_cal_due"), json!(cal.due));
        }
    }

    let publishers = health.publishers.unwrap_or_default();
    let publishers = publishers.as_array().map(Vec::as_slice).unwrap_or_default();
    out.insert("publishers".into(), json!(publishers.len()));
    for (i, publisher) in publishers.iter().enumerate() {
        let n = i + 1;
        out.insert(format!("publisher_{n}_name"), publisher["name"].clone());
        out.insert(format!("publisher_{n}_state"), publisher["state"].clone());
        out.insert(format!("publisher_{n}_lag"), publisher["lag"].clone());
    }
    Ok(Json(Value::Object(out)))
}
