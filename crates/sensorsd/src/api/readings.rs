//! Where each probe stands now, and one fresh reading on request.
//!
//! A sensor's `status` is one word a display can show as it is:
//! `error` (the last round failed; the last good reading, if any, is still
//! given with its own time), `stale` (no reading for three intervals),
//! `suspect` or `good` (the reading's own quality), and `waiting` (nothing
//! read yet). Until the first round after a start, the newest reading in
//! the history stands in.

use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Serialize;

use super::error::ApiError;
use super::ApiState;
use crate::reading::{Quality, Reading, SensorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Good,
    Suspect,
    Stale,
    Error,
    Waiting,
}

#[derive(Serialize)]
pub(super) struct Current {
    sensor: SensorKind,
    unit: &'static str,
    value: Option<f64>,
    /// When the probe was read.
    ts: Option<DateTime<Utc>>,
    quality: Option<Quality>,
    /// Seconds since `ts`, by the box's clock.
    age_s: Option<i64>,
    status: Status,
    /// Why the last round got no reading from this probe.
    error: Option<String>,
}

#[derive(Serialize)]
pub(super) struct CurrentAll {
    now: DateTime<Utc>,
    interval_s: u64,
    stale_after_s: u64,
    readings: Vec<Current>,
}

#[derive(Serialize)]
pub(super) struct Live {
    sensor: SensorKind,
    unit: &'static str,
    value: f64,
    ts: DateTime<Utc>,
    quality: Quality,
}

impl ApiState {
    fn stale_after_s(&self) -> u64 {
        self.interval.as_secs() * 3
    }

    fn current(&self) -> Vec<Current> {
        let latest = self.latest.borrow().clone();
        let mut stored = None;
        let now = self.now();
        self.configured
            .iter()
            .map(|probe| {
                let sensor = probe.sensor;
                let error = latest.errors.get(&sensor).cloned();
                let reading = latest.readings.get(&sensor).cloned().or_else(|| {
                    stored
                        .get_or_insert_with(|| self.history.latest().unwrap_or_default())
                        .iter()
                        .find(|r: &&Reading| r.sensor == sensor)
                        .cloned()
                });
                let age_s = reading.as_ref().map(|r| (now - r.ts).num_seconds().max(0));
                let status = match (&error, &reading) {
                    (Some(_), _) => Status::Error,
                    (None, None) => Status::Waiting,
                    (None, Some(_)) if age_s.is_some_and(|age| age as u64 > self.stale_after_s()) => {
                        Status::Stale
                    }
                    (None, Some(r)) => match r.quality {
                        Quality::Good => Status::Good,
                        Quality::Suspect => Status::Suspect,
                    },
                };
                Current {
                    sensor,
                    unit: sensor.unit(),
                    value: reading.as_ref().map(|r| r.value),
                    ts: reading.as_ref().map(|r| r.ts),
                    quality: reading.as_ref().map(|r| r.quality),
                    age_s,
                    status,
                    error,
                }
            })
            .collect()
    }
}

pub(super) async fn current(State(state): State<ApiState>) -> Json<CurrentAll> {
    Json(CurrentAll {
        now: state.now(),
        interval_s: state.interval.as_secs(),
        stale_after_s: state.stale_after_s(),
        readings: state.current(),
    })
}

pub(super) async fn one(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
) -> Result<Json<Current>, ApiError> {
    let sensor = state.sensor(&sensor)?;
    let current = state.current().into_iter().find(|c| c.sensor == sensor);
    Ok(Json(current.expect("a configured sensor has an entry")))
}

/// Read one probe now. For watching a value settle during calibration: the
/// reading is returned and nothing else; it doesn't go to the history or to
/// publishers, and the regular rounds carry on around it.
pub(super) async fn read_now(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
) -> Result<Json<Live>, ApiError> {
    let sensor = state.sensor(&sensor)?;
    let _turn = state.bus().await?;
    let reading = state
        .probes
        .read_one(sensor)
        .await
        .map_err(|e| ApiError::probe(&e))?;
    Ok(Json(Live {
        sensor,
        unit: sensor.unit(),
        value: reading.value,
        ts: reading.ts,
        quality: reading.quality,
    }))
}
