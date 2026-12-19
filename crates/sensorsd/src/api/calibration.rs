//! Calibration, run from the box (ADR 0005: the box owns it). The points
//! live on the EZO circuits; the history keeps when each was stored.
//!
//! `POST /api/calibration/{sensor}/{point}` stores one point with the probe
//! sitting in its reference, given in the body as `{"reference": <number>}`
//! in the sensor's own unit (pH, or mS/cm for EC) or left out for the usual
//! solution. The points, in the order `knowledge/calibration/` gives:
//!
//! | sensor | point | reference | rule |
//! |---|---|---|---|
//! | `ph` | `mid` | 7.00 (6–8) | first; it clears low and high |
//! | `ph` | `low` | 4.00 (1–6) | needs a mid point on the circuit |
//! | `ph` | `high` | 10.00 (8–13) | needs a mid point on the circuit |
//! | `ec` | `dry` | none | first, probe dry and in air |
//! | `ec` | `low` | 12.88 (0–200] | needs a dry point since the last reset |
//! | `ec` | `high` | 80 (0–200] | needs a low point since the last dry |
//! | either | `clear` | none | deletes the calibration |
//!
//! **Order is enforced**, as `409 out_of_order`, where breaking it gives a
//! calibration that is wrong without looking wrong: a pH low or high with no
//! zero point under it, an EC solution point with no dry point, an EC high
//! with no low. The pH circuit says how many points it holds, so its rule is
//! checked against the circuit; the EC circuit doesn't report a dry or a low
//! point, so its rules are checked against the box's own calibration log.
//! What is merely worth knowing (a new mid point has just wiped low and
//! high) comes back as `warnings` on a successful reply.
//!
//! **The log must not outlive what it describes.** An EC `dry` or `clear`
//! starts the circuit's calibration over, and can reach the circuit without
//! the box managing to record it (the reply is lost, the disk is full). So a
//! [`RESET`] entry goes into the log *before* either is sent: from then on
//! the earlier dry and low points authorise nothing, whatever happens next.
//! If that entry can't be written the step is refused and the circuit isn't
//! touched. While it is the newest entry the box doesn't claim to know when
//! the probe was calibrated. The entry is the box's own bookkeeping and is
//! left out of the `log` in replies.
//!
//! **When the circuit goes quiet mid-step.** A point can be stored and the
//! status query after it fail. The handler asks again; if the circuit's point
//! count shows the point went in, the step is recorded and succeeds with a
//! warning. If the count can't show it (EC dry and low don't change it), the
//! reply is `502 unconfirmed`: nothing is recorded, and the message says to
//! repeat the step, which is harmless when the point was in fact stored.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use ezo::{CalPoint, EzoError};
use serde::{Deserialize, Serialize};

use super::error::ApiError;
use super::ApiState;
use crate::history::Calibration;
use crate::probes::{CalStatus, PhSlope, ProbeError};
use crate::reading::SensorKind;

/// The log is a handful of entries a year; this is all of it for a long time.
const LOG_SCAN: usize = 1000;
/// The log entry written before an EC `dry` or `clear` goes to the circuit.
pub(super) const RESET: &str = "reset";
/// Entries of the log returned per sensor.
const LOG_SHOWN: usize = 20;

/// How often the box asks its circuits whether they are still calibrated.
const POINTS_REFRESH: std::time::Duration = std::time::Duration::from_secs(600);

/// Atlas's recalibration advice for a pH probe in a tank: yearly. The
/// conductivity probe has no schedule (`knowledge/calibration/`).
const PH_RECALIBRATE_DAYS: u32 = 365;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    reference: Option<f64>,
}

#[derive(Serialize)]
struct SlopeView {
    #[serde(flatten)]
    slope: PhSlope,
    /// `good`: both sides at 90 % or more of an ideal probe and the zero
    /// offset within ±15 mV. `check`: outside that; the probe is ageing or a
    /// buffer was contaminated. `null` with no calibration to judge.
    health: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Event {
    pub point: String,
    pub at: DateTime<Utc>,
    /// The solution's value, in the sensor's unit; `null` where a point takes none.
    pub reference: Option<f64>,
    /// What the probe read in it just before the point was stored.
    pub reading: Option<f64>,
}

impl From<Calibration> for Event {
    fn from(c: Calibration) -> Self {
        Self {
            point: c.point,
            at: c.at,
            reference: c.reference,
            reading: c.reading,
        }
    }
}

/// A sensor's calibration points, in the order they are done.
pub(super) fn points_of(sensor: SensorKind) -> [&'static str; 3] {
    match sensor {
        SensorKind::Ph => ["mid", "low", "high"],
        _ => ["dry", "low", "high"],
    }
}

/// How many earlier calibrations a reply lists.
const EARLIER_SHOWN: usize = 10;

/// The calibration the box believes the circuit holds, point by point in the
/// order they are done, and when each calibration before it was begun; both
/// read off this sensor's log, newest first. A pH mid point or an EC dry point
/// begins a calibration; a clear ends one.
fn record(sensor: SensorKind, log: &[Calibration]) -> (Vec<Event>, Vec<DateTime<Utc>>) {
    let order = points_of(sensor);
    let (mut current, mut earlier): (Vec<Event>, Vec<DateTime<Utc>>) = (Vec::new(), Vec::new());
    for entry in log.iter().rev() {
        let point = entry.point.as_str();
        if point == "clear" || point == RESET || point == order[0] {
            earlier.extend(current.first().map(|first| first.at));
            current.clear();
        }
        if order.contains(&point) {
            current.retain(|held| held.point != point);
            current.push(entry.clone().into());
        }
    }
    current.sort_by_key(|event| order.iter().position(|p| *p == event.point));
    earlier.reverse();
    earlier.truncate(EARLIER_SHOWN);
    (current, earlier)
}

#[derive(Serialize)]
pub(super) struct Status {
    sensor: SensorKind,
    /// Points the circuit holds (`Cal,?`); `null` when it didn't answer.
    points: Option<u8>,
    /// What a full calibration reports: 3 for pH, 2 for EC (dry + low + high).
    max_points: u8,
    slope: Option<SlopeView>,
    /// When the last point was stored; `null` if never, or cleared since.
    last_calibrated: Option<DateTime<Utc>>,
    age_days: Option<i64>,
    recalibrate_after_days: Option<u32>,
    /// Why the circuit's side of this is missing.
    error: Option<String>,
    /// This sensor's calibration events, newest first.
    log: Vec<Event>,
    /// The points of the calibration in force, as the box recorded them, in
    /// the order they are done. The circuit's own count is `points`.
    record: Vec<Event>,
    /// When each calibration before this one was begun, newest first.
    earlier: Vec<DateTime<Utc>>,
}

#[derive(Serialize)]
pub(super) struct All {
    now: DateTime<Utc>,
    sensors: Vec<Status>,
}

#[derive(Serialize)]
pub(super) struct Calibrated {
    #[serde(flatten)]
    status: Status,
    recorded: Event,
    warnings: Vec<String>,
}

pub(super) fn calibrates(sensor: SensorKind) -> bool {
    matches!(sensor, SensorKind::Ph | SensorKind::Ec)
}

/// What a full calibration reports: 3 for pH, 2 for EC (dry + low + high).
fn max_points(sensor: SensorKind) -> u8 {
    if sensor == SensorKind::Ph {
        3
    } else {
        2
    }
}

/// A probe's calibration without asking its circuit.
pub(super) struct Known {
    /// `None` until the circuit has answered once since the daemon started.
    pub points: Option<u8>,
    pub max_points: u8,
    pub age_days: Option<i64>,
    /// Past Atlas's yearly advice for a pH probe.
    pub due: bool,
}

fn slope_view(points: u8, slope: PhSlope) -> SlopeView {
    let within =
        slope.acid_pct >= 90.0 && slope.base_pct >= 90.0 && slope.zero_mv.is_none_or(|mv| mv.abs() <= 15.0);
    SlopeView {
        slope,
        health: (points > 0).then_some(if within { "good" } else { "check" }),
    }
}

impl ApiState {
    fn calibration_log(&self, sensor: SensorKind) -> Result<Vec<Calibration>, ApiError> {
        let mut log = self.history.calibrations(LOG_SCAN).map_err(ApiError::history)?;
        log.retain(|c| c.sensor == sensor);
        Ok(log)
    }

    /// The calibration in force as the box recorded it, for a backup.
    pub(super) fn calibration_record(&self, sensor: SensorKind) -> Result<Vec<Event>, ApiError> {
        Ok(record(sensor, &self.calibration_log(sensor)?).0)
    }

    /// The circuit's side (or why it's missing) joined with the box's record.
    pub(super) fn calibration_status(
        &self,
        sensor: SensorKind,
        circuit: Result<CalStatus, ApiError>,
    ) -> Result<Status, ApiError> {
        let log = self.calibration_log(sensor)?;
        let last_calibrated = self.last_calibrated(sensor, &log)?;
        let (record, earlier) = record(sensor, &log);
        let (circuit, error) = match circuit {
            Ok(status) => (Some(status), None),
            Err(e) => (None, Some(e.message)),
        };
        Ok(Status {
            sensor,
            points: circuit.map(|c| c.points),
            max_points: max_points(sensor),
            slope: circuit.and_then(|c| c.slope.map(|s| slope_view(c.points, s))),
            last_calibrated,
            age_days: last_calibrated.map(|at| (self.now() - at).num_days().max(0)),
            recalibrate_after_days: (sensor == SensorKind::Ph).then_some(PH_RECALIBRATE_DAYS),
            error,
            log: log
                .into_iter()
                .filter(|c| c.point != RESET)
                .take(LOG_SHOWN)
                .map(Event::from)
                .collect(),
            record,
            earlier,
        })
    }

    /// When the box last recorded a point for `sensor`, whose `log` this is.
    fn last_calibrated(
        &self,
        sensor: SensorKind,
        log: &[Calibration],
    ) -> Result<Option<DateTime<Utc>>, ApiError> {
        // A reset with nothing recorded after it: the box can't say.
        let unsettled = log.first().is_some_and(|c| c.point == RESET);
        Ok(self
            .history
            .last_calibrated()
            .map_err(ApiError::history)?
            .remove(&sensor)
            .filter(|_| !unsettled))
    }

    /// What the login summary says of a probe's calibration: the box's record,
    /// and the circuit's point count as last heard. Never goes to the bus.
    pub(super) fn calibration_known(&self, sensor: SensorKind) -> Result<Known, ApiError> {
        let log = self.calibration_log(sensor)?;
        let age_days = self
            .last_calibrated(sensor, &log)?
            .map(|at| (self.now() - at).num_days().max(0));
        let points = self.cal_points.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Known {
            points: points.get(&sensor).copied(),
            max_points: max_points(sensor),
            age_days,
            due: age_days
                .is_some_and(|age| sensor == SensorKind::Ph && age >= i64::from(PH_RECALIBRATE_DAYS)),
        })
    }

    pub(super) async fn circuit_status(&self, sensor: SensorKind) -> Result<CalStatus, ApiError> {
        let status = self
            .probes
            .cal_status(sensor)
            .await
            .map_err(|e| ApiError::probe(&e))?;
        self.remember_points(status);
        Ok(status)
    }

    /// What `/api/readings` goes by for `calibrated`.
    pub(super) fn remember_points(&self, status: CalStatus) {
        self.cal_points
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(status.sensor, status.points);
    }

    /// Ask each calibrated circuit how many points it holds, now and then
    /// every [`POINTS_REFRESH`], so the readings can say whether a probe is
    /// calibrated: a circuit swapped or calibrated elsewhere is noticed
    /// without anyone opening the Calibration view. Each ask is one short
    /// command behind whatever the bus is doing; a circuit that doesn't
    /// answer keeps what was last known.
    pub async fn watch_calibration(self) {
        let mut tick = tokio::time::interval(POINTS_REFRESH);
        loop {
            tick.tick().await;
            for sensor in self.probes.sensors().iter().copied().filter(|s| calibrates(*s)) {
                if let Ok(_turn) = self.bus().await {
                    let _ = self.circuit_status(sensor).await;
                }
            }
        }
    }

    /// Now, to the millisecond, as the history keeps it.
    pub(super) fn now_ms(&self) -> DateTime<Utc> {
        let now = self.now();
        DateTime::from_timestamp_millis(now.timestamp_millis()).unwrap_or(now)
    }

    pub(super) fn calibrated_sensor(&self, name: &str) -> Result<SensorKind, ApiError> {
        let sensor = self.sensor(name)?;
        if calibrates(sensor) {
            Ok(sensor)
        } else {
            Err(ApiError::not_found(format!(
                "the {name} probe isn't calibrated from this box; ph and ec are"
            )))
        }
    }
}

/// Every calibrated probe's state. A circuit that doesn't answer is an
/// `error` on its entry, beside what the box itself knows, not a failed request.
pub(super) async fn all(State(state): State<ApiState>) -> Result<Json<All>, ApiError> {
    let turn = state.bus().await;
    let mut sensors = Vec::new();
    for sensor in state.probes.sensors().iter().copied().filter(|s| calibrates(*s)) {
        let circuit = match &turn {
            Ok(_) => state.circuit_status(sensor).await,
            Err(busy) => Err(busy.clone()),
        };
        sensors.push(state.calibration_status(sensor, circuit)?);
    }
    Ok(Json(All {
        now: state.now(),
        sensors,
    }))
}

pub(super) async fn one(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
) -> Result<Json<Status>, ApiError> {
    let sensor = state.calibrated_sensor(&sensor)?;
    let circuit = match state.bus().await {
        Ok(_turn) => state.circuit_status(sensor).await,
        Err(busy) => Err(busy),
    };
    Ok(Json(state.calibration_status(sensor, circuit)?))
}

/// The point a request names, with its reference checked for the solution
/// it's meant to be.
fn point(sensor: SensorKind, name: &str, reference: Option<f64>) -> Result<CalPoint, ApiError> {
    use SensorKind::{Ec, Ph};
    let no_reference = |what: &str| match reference {
        None => Ok(()),
        Some(_) => Err(ApiError::bad_request(format!(
            "{what} takes no reference; send an empty body"
        ))),
    };
    let ph = |default: f64, low: f64, high: f64| {
        let value = reference.unwrap_or(default);
        if value.is_finite() && (low..=high).contains(&value) {
            Ok(value)
        } else {
            Err(ApiError::bad_request(format!(
                "reference {value} isn't a pH {name} buffer: expected {low} to {high} (usually {default:.2}); \
                 use the value printed on the bottle"
            )))
        }
    };
    let ec = |default: f64| {
        let value = reference.unwrap_or(default);
        if value.is_finite() && value > 0.0 && value <= 200.0 {
            Ok(value)
        } else {
            Err(ApiError::bad_request(format!(
                "reference {value} isn't a conductivity this probe measures: give it in mS/cm, above 0 and \
                 at most 200 (a 12,880 µS/cm solution is 12.88)"
            )))
        }
    };
    Ok(match (sensor, name) {
        (_, "clear") => no_reference("clear").map(|()| CalPoint::Clear)?,
        (Ph, "mid") => CalPoint::PhMid(ph(7.0, 6.0, 8.0)?),
        (Ph, "low") => CalPoint::PhLow(ph(4.0, 1.0, 6.0)?),
        (Ph, "high") => CalPoint::PhHigh(ph(10.0, 8.0, 13.0)?),
        (Ec, "dry") => no_reference("the dry point").map(|()| CalPoint::EcDry)?,
        (Ec, "low") => CalPoint::EcLow(ec(12.88)?),
        (Ec, "high") => CalPoint::EcHigh(ec(80.0)?),
        _ => {
            return Err(ApiError::not_found(format!(
                "{} has no \"{name}\" calibration point; it has: {}",
                sensor.as_str(),
                if sensor == Ph {
                    "mid, low, high, clear"
                } else {
                    "dry, low, high, clear"
                }
            )))
        }
    })
}

/// The order rules in the module doc. `log` is this sensor's, newest first.
fn in_order(point: CalPoint, on_circuit: u8, log: &[Calibration]) -> Result<(), ApiError> {
    // What was recorded after the newest dry point, if one still stands.
    let since_dry = || -> Option<Vec<&str>> {
        let at = log.iter().position(|c| c.point == "dry")?;
        let after: Vec<_> = log[..at].iter().map(|c| c.point.as_str()).collect();
        (!after.contains(&"clear") && !after.contains(&RESET)).then_some(after)
    };
    let no_dry = |then: &str| {
        ApiError::out_of_order(format!(
            "the dry point comes first, and the box has no record of one since the conductivity \
             calibration was last started over or cleared: calibrate with the probe dry and in air, {then}. \
             If you have just done that, the box couldn't record it (see /api/health); do it again."
        ))
    };
    match point {
        CalPoint::PhLow(_) | CalPoint::PhHigh(_) if on_circuit == 0 => Err(ApiError::out_of_order(
            "the mid point comes first: calibrate in the pH 7.00 buffer, then low and high",
        )),
        CalPoint::EcLow(_) if since_dry().is_none() => Err(no_dry("then the low solution")),
        CalPoint::EcHigh(_) => match since_dry() {
            Some(after) if after.contains(&"low") => Ok(()),
            Some(_) => Err(ApiError::out_of_order(
                "the low point comes before the high one, and the box has no record of one since the dry \
                 point: calibrate in the low solution first",
            )),
            None => Err(no_dry("then low, then high")),
        },
        _ => Ok(()),
    }
}

/// Whether the circuit's point count, before and after, proves the point went in.
fn count_confirms(point: CalPoint, before: u8, after: u8) -> bool {
    match point {
        CalPoint::PhMid(_) => after == 1 && before != 1,
        CalPoint::PhLow(_) | CalPoint::PhHigh(_) => after == before + 1,
        CalPoint::EcHigh(_) => after == 2 && before < 2,
        CalPoint::Clear => after == 0,
        CalPoint::EcDry | CalPoint::EcLow(_) => false,
    }
}

pub(super) async fn calibrate(
    State(state): State<ApiState>,
    Path((sensor, name)): Path<(String, String)>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Calibrated>, ApiError> {
    let sensor = state.calibrated_sensor(&sensor)?;
    let body = body.map_err(|e| ApiError::bad_request(format!("the body can't be read: {e}")))?;
    let body: Body = if body.iter().all(u8::is_ascii_whitespace) {
        Body::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            ApiError::bad_request(format!(
                "the body must be JSON like {{\"reference\": 7.00}}, or empty for the usual solution: {e}"
            ))
        })?
    };
    let point = point(sensor, &name, body.reference)?;

    // On its own task: a phone that drops off the Wi-Fi mid-step must not
    // leave a point stored on the circuit and missing from the record.
    match tokio::spawn(store(state, sensor, name, point)).await {
        Ok(result) => result.map(Json),
        Err(e) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("the calibration step stopped unexpectedly ({e}); check the calibration state before going on"),
        )),
    }
}

async fn store(
    state: ApiState,
    sensor: SensorKind,
    name: String,
    point: CalPoint,
) -> Result<Calibrated, ApiError> {
    let _turn = state.bus().await?;
    let before = state.circuit_status(sensor).await?;
    in_order(point, before.points, &state.calibration_log(sensor)?)?;

    // What the probe said of the solution before the point changes what it says: the
    // wizard's last live sample. Nothing more is asked of the circuit for it, and it is
    // taken now, before a snapshot's seconds on the bus make it old.
    let reading = match point {
        CalPoint::Clear => None,
        _ => state.just_read(sensor),
    };

    // What this step is about to replace, kept first (see `snapshots`).
    let mut warnings = Vec::new();
    if before.points > 0 && matches!(point, CalPoint::Clear | CalPoint::PhMid(_) | CalPoint::EcDry) {
        if let Err(why) = state.keep_snapshot(sensor, &format!("before:{name}")).await {
            tracing::warn!(
                sensor = sensor.as_str(),
                point = name,
                error = why,
                "no snapshot of the calibration being replaced"
            );
            warnings.push(format!(
                "The calibration this step replaced wasn't kept, so the box can't put it back: no                  snapshot could be taken ({why})."
            ));
        }
    }

    if sensor == SensorKind::Ec && matches!(point, CalPoint::EcDry | CalPoint::Clear) {
        let started = state.now_ms();
        state
            .history
            .record_calibration(sensor, RESET, started)
            .map_err(|e| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "history_failed",
                    format!(
                    "the box can't record calibrations just now ({e:#}), so nothing was sent to the circuit \
                     and its calibration is as it was. See /api/health for the state of the history."
                ),
                )
            })?;
    }

    let reference = match point {
        CalPoint::PhMid(v) | CalPoint::PhLow(v) | CalPoint::PhHigh(v) => Some(v),
        CalPoint::EcLow(v) | CalPoint::EcHigh(v) => Some(v),
        CalPoint::EcDry | CalPoint::Clear => None,
    };

    let after = match state.probes.calibrate(sensor, point).await {
        Ok(after) => {
            state.remember_points(after);
            after
        }
        Err(
            e @ ProbeError::Ezo {
                source: EzoError::Calibration(_),
                ..
            },
        ) => return Err(ApiError::probe(&e)),
        Err(first) => {
            // The point may be in and only the status query after it lost.
            let after = state.circuit_status(sensor).await.map_err(|again| {
                ApiError::new(
                    again.status,
                    "unconfirmed",
                    format!(
                        "{} The box can't tell whether the {name} point was stored: once the circuit answers \
                         again, repeat this step.",
                        again.message
                    ),
                )
            })?;
            if !count_confirms(point, before.points, after.points) {
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "unconfirmed",
                    format!(
                        "the {} circuit didn't confirm the {name} point ({first}) and the box can't tell \
                         whether it was stored. Leave the probe where it is and repeat this step.",
                        sensor.as_str()
                    ),
                ));
            }
            warnings.push(format!(
                "The circuit stored the point, but its first reply was lost ({first})."
            ));
            after
        }
    };

    if matches!(point, CalPoint::PhMid(_)) && before.points > 1 {
        warnings.push("A new mid point clears the low and high points: calibrate them again now.".to_owned());
    }
    let at = state.now_ms();
    if !state.clock_synchronized() {
        warnings.push(
            "The box's clock hasn't been set from the network since it started, so the time recorded for \
             this point may be wrong."
                .to_owned(),
        );
    }
    if let Err(e) = state
        .history
        .record_calibration_point(sensor, &name, at, reference, reading)
    {
        tracing::error!(
            sensor = sensor.as_str(),
            point = name,
            error = format!("{e:#}"),
            "recording a calibration failed"
        );
        warnings.push(format!(
            "The point is stored on the circuit, but the box couldn't record when: {e:#}"
        ));
    }
    tracing::info!(
        sensor = sensor.as_str(),
        point = name,
        points = after.points,
        "calibrated"
    );
    if after.points > 0 {
        state.keep_snapshot_or_log(sensor, &format!("after:{name}")).await;
    }
    Ok(Calibrated {
        status: state.calibration_status(sensor, Ok(after))?,
        recorded: Event {
            point: name,
            at,
            reference,
            reading,
        },
        warnings,
    })
}
