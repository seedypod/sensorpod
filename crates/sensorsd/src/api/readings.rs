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
use crate::advice::{self, advice, Advice};
use crate::config::Target;
use crate::reading::{Flag, Quality, Reading, SensorKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Good,
    Suspect,
    Stale,
    Error,
    Waiting,
}

#[derive(Serialize)]
pub(super) struct Current {
    pub sensor: SensorKind,
    pub unit: &'static str,
    pub value: Option<f64>,
    /// When the probe was read.
    ts: Option<DateTime<Utc>>,
    quality: Option<Quality>,
    /// Why the reading is suspect, when the box knows.
    pub flag: Option<Flag>,
    /// Seconds since `ts`, by the box's clock.
    pub age_s: Option<i64>,
    pub status: Status,
    /// Why the last round got no reading from this probe.
    error: Option<String>,
    /// Whether the circuit holds a calibration: at least one point, which
    /// Atlas counts as a valid, narrower one. `null` until the circuit has
    /// been asked, and for a probe that isn't calibrated from this box.
    calibrated: Option<bool>,
    /// The range the reading should sit in.
    target: Target,
    /// Where the value sits against it; `null` with no value.
    position: Option<Position>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Position {
    Below,
    Within,
    Above,
}

#[derive(Serialize)]
pub(super) struct CurrentAll {
    now: DateTime<Utc>,
    /// What the owner calls the box, if they have said.
    name: Option<String>,
    /// Seconds between readings as they are being taken now: the interval,
    /// or less while the box has been asked to read faster.
    interval_s: u64,
    stale_after_s: u64,
    clock_synchronized: bool,
    /// Why the box is reading faster than its interval and until when; `null` when it isn't.
    boost: Option<crate::boost::View>,
    /// The last top-off the box noticed, for a day after it; `null` otherwise.
    top_off: Option<TopOffView>,
    /// What to do about the water, in order; empty when it is fine, and on a
    /// box that isn't for hydroponics.
    advice: Vec<Advice>,
    readings: Vec<Current>,
}

#[derive(Serialize)]
struct TopOffView {
    /// `settling` while the water is still mixing, then `settled`.
    state: &'static str,
    #[serde(flatten)]
    top_off: crate::water::TopOff,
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
        self.settings.interval().get() * 3
    }

    pub(super) fn current(&self) -> Vec<Current> {
        let latest = self.latest.borrow().clone();
        let mut stored = None;
        let now = self.now();
        let targets = self.settings.targets();
        let cal_points = self.cal_points.lock().unwrap_or_else(|e| e.into_inner()).clone();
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
                let target = targets.of(sensor);
                let position = reading.as_ref().map(|r| {
                    if r.value < target.low {
                        Position::Below
                    } else if r.value > target.high {
                        Position::Above
                    } else {
                        Position::Within
                    }
                });
                Current {
                    sensor,
                    unit: sensor.unit(),
                    value: reading.as_ref().map(|r| r.value),
                    ts: reading.as_ref().map(|r| r.ts),
                    quality: reading.as_ref().map(|r| r.quality),
                    flag: reading.as_ref().and_then(|r| r.flag),
                    age_s,
                    status,
                    error,
                    calibrated: cal_points.get(&sensor).map(|points| *points > 0),
                    target,
                    position,
                }
            })
            .collect()
    }
}

pub(super) async fn current(State(state): State<ApiState>) -> Json<CurrentAll> {
    let boost = state.boost.view();
    let readings = state.current();
    let top_off = state.water.top_off(state.now());
    // Only what the box stands by is advised on.
    let trusted = |sensor| {
        readings
            .iter()
            .find(|c| c.sensor == sensor && c.status == Status::Good && c.calibrated != Some(false))
            .and_then(|c| c.value)
    };
    let water = advice::Water {
        ph: trusted(SensorKind::Ph),
        ec: trusted(SensorKind::Ec),
        settling: top_off.is_some_and(|top_off| top_off.settling(state.now())),
    };
    Json(CurrentAll {
        now: state.now(),
        name: state.settings.name(),
        interval_s: boost.interval_s,
        stale_after_s: state.stale_after_s(),
        clock_synchronized: state.clock_synchronized(),
        boost: boost.active.then_some(boost),
        advice: advice(state.usage, water, &state.settings.targets()),
        top_off: top_off.map(|top_off| TopOffView {
            state: if top_off.settling(state.now()) {
                "settling"
            } else {
                "settled"
            },
            top_off,
        }),
        readings,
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
