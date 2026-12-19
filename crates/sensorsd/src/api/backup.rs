//! A backup of what the box would otherwise have to be given again by hand
//! (ADR 0012): the settings changed from the page, and each probe's
//! calibration, read off its circuit.
//!
//! `GET /api/backup` answers with one JSON document:
//!
//! - `format` and `kind` say what it is; `made_at`, `build` and `name` say
//!   where it came from and are never read back.
//! - `settings` is what the page has changed, and only that: a setting left
//!   at the config file's value isn't in it.
//! - `calibration` has an entry per calibrated probe: what the circuit says
//!   it is, how many points it holds, its export `strings` (the circuit's own
//!   format for carrying a calibration to another circuit, opaque to the
//!   box), and the box's `record` of the calibration in force. A circuit that
//!   didn't answer has `strings: null` and an `error`; the rest is still a
//!   backup.
//!
//! `POST /api/backup/restore` takes such a document and puts back the parts
//! it carries: `settings` in place of everything the page has changed, and
//! each calibration entry with strings onto the circuit of the same sensor.
//! A part left out of the document is left alone, and one with nothing in it
//! to restore is refused. **The whole document is
//! checked before anything is changed**: a format this build doesn't know, a
//! setting this box can't use, a sensor it doesn't have, another kind of
//! circuit's export or strings that can't be one are `422 invalid_backup`
//! with nothing touched.
//!
//! **Restoring a calibration replaces the one on the circuit**, and the log
//! follows the same rule as a calibration step (see `calibration`): a `reset`
//! entry goes in before the first string is sent, so the earlier points
//! authorise nothing whatever happens next. Once the circuit has restarted on
//! the import, a `restore` entry is recorded, then the document's `record`
//! with its own times, so the box shows the calibration as it was made and
//! not as made today. A document without a record leaves the box not
//! claiming to know when the probe was calibrated.
//!
//! The reply lists each part with `restored`. If any part failed after the
//! check, the status is `502 restore_incomplete` and the same list is under
//! `parts`, each failure with its `error`: the parts before it stay restored.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ezo::EzoError;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::calibration::{calibrates, points_of, Event, RESET};
use super::error::ApiError;
use super::snapshots::{BEFORE_RESTORE, RESTORED};
use super::ApiState;
use crate::history::Snapshot;
use crate::probes::ProbeError;
use crate::reading::SensorKind;
use crate::settings::{Overrides, SaveError};

/// The document's version. A build refuses one it doesn't know.
const FORMAT: u32 = 1;
const KIND: &str = "sensorsd-backup";
/// The log entry that says the points after it came from a backup.
const RESTORE: &str = "restore";
/// The largest document a restore takes: two probes' are about 2 kB.
pub(super) const MAX_BODY: usize = 64 * 1024;
/// More points than any calibration has.
const MAX_RECORD: usize = 8;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Document {
    format: u32,
    kind: String,
    #[serde(default, skip_deserializing)]
    made_at: Option<DateTime<Utc>>,
    #[serde(default, skip_deserializing)]
    build: Option<&'static str>,
    #[serde(default, skip_deserializing)]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<Overrides>,
    #[serde(default)]
    calibration: Vec<Probe>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Probe {
    sensor: SensorKind,
    /// How the circuit names itself: `pH`, `EC`.
    #[serde(default)]
    circuit: Option<String>,
    #[serde(default)]
    firmware: Option<String>,
    /// Points the circuit held when it was exported.
    #[serde(default)]
    points: Option<u8>,
    /// The export, in order; `null` when the circuit didn't answer.
    strings: Option<Vec<String>>,
    /// The box's record of the calibration in force, in the order it was done.
    #[serde(default)]
    record: Vec<Event>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct Part {
    /// `settings`, or `calibration.<sensor>`.
    part: String,
    restored: bool,
    /// Points the circuit holds after the restore.
    #[serde(skip_serializing_if = "Option::is_none")]
    points: Option<u8>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Part {
    fn failed(part: String, error: String) -> Self {
        Self {
            part,
            restored: false,
            points: None,
            warnings: Vec::new(),
            error: Some(error),
        }
    }
}

fn invalid(problems: Vec<String>) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({
            "error": "invalid_backup",
            "message": format!("Nothing was restored: {}", problems.join("; ")),
            "problems": problems,
        })),
    )
        .into_response()
}

pub(super) async fn make(State(state): State<ApiState>) -> Result<Json<Document>, ApiError> {
    let turn = state.bus().await;
    let mut calibration = Vec::new();
    for sensor in state.probes.sensors().iter().copied().filter(|s| calibrates(*s)) {
        let exported = match &turn {
            Ok(_) => state.probes.export(sensor).await.map_err(|e| ApiError::probe(&e)),
            Err(busy) => Err(busy.clone()),
        };
        let record = state.calibration_record(sensor)?;
        calibration.push(match exported {
            Ok(exported) => Probe {
                sensor,
                circuit: Some(exported.circuit),
                firmware: Some(exported.firmware),
                points: Some(exported.points),
                strings: Some(exported.strings),
                record,
                error: None,
            },
            Err(e) => Probe {
                sensor,
                circuit: None,
                firmware: None,
                points: None,
                strings: None,
                record,
                error: Some(e.message),
            },
        });
    }
    Ok(Json(Document {
        format: FORMAT,
        kind: KIND.to_owned(),
        made_at: Some(state.now()),
        build: Some(crate::version::BUILD),
        name: state.settings.name(),
        settings: Some(state.settings.saved()),
        calibration,
    }))
}

impl ApiState {
    /// Everything that keeps `document` from being restored here; nothing is changed.
    fn backup_problems(&self, document: &Document) -> Vec<String> {
        let mut problems = Vec::new();
        if document.kind != KIND || document.format != FORMAT {
            problems.push(format!(
                "this isn't a backup this build can read (it wants kind \"{KIND}\", format {FORMAT}; the \
                 document says {:?}, format {})",
                document.kind, document.format
            ));
            return problems;
        }
        if let Some(settings) = &document.settings {
            for (field, why) in self.settings.check(settings) {
                problems.push(format!("settings.{field}: {why}"));
            }
        }
        if document.settings.is_none() && document.calibration.iter().all(|p| p.strings.is_none()) {
            problems.push("the document carries neither settings nor a calibration".to_owned());
        }
        let mut seen = Vec::new();
        for probe in &document.calibration {
            let name = probe.sensor.as_str();
            if seen.contains(&probe.sensor) {
                problems.push(format!("calibration has two entries for {name}"));
            }
            seen.push(probe.sensor);
            let Some(strings) = &probe.strings else { continue };
            if !calibrates(probe.sensor) || !self.probes.sensors().contains(&probe.sensor) {
                problems.push(format!(
                    "this box has no {name} probe to restore a calibration to"
                ));
                continue;
            }
            let wanted = crate::config::ProbeConfig::circuit(probe.sensor).circuit_name();
            match probe.circuit.as_deref() {
                Some(circuit) if circuit.eq_ignore_ascii_case(wanted) => {}
                other => problems.push(format!(
                    "the {name} entry is an export of {} circuit, and {name} is read by an EZO-{wanted}",
                    other.map_or("an unnamed".to_owned(), |c| format!("an EZO-{c}"))
                )),
            }
            if let Err(e) = ezo::check_export(strings) {
                problems.push(format!("the {name} entry's strings: {e}"));
            }
            if probe.record.len() > MAX_RECORD {
                problems.push(format!(
                    "the {name} entry's record is longer than any calibration"
                ));
            }
            let known = points_of(probe.sensor);
            if let Some(odd) = probe.record.iter().find(|e| !known.contains(&e.point.as_str())) {
                problems.push(format!(
                    "the {name} entry's record has a {:?} point; {name} has: {}",
                    odd.point,
                    known.join(", ")
                ));
            }
        }
        problems
    }

    fn restore_settings(&self, saved: Overrides) -> Part {
        let part = "settings".to_owned();
        let before = self.settings.interval().get();
        match self.settings.restore(saved) {
            Ok(view) => {
                let interval_s = view.values.interval_s;
                if interval_s != before {
                    if let Err(e) = self.history.record_interval(self.now(), interval_s) {
                        tracing::warn!("noting the new reading interval in the history: {e:#}");
                    }
                }
                Part {
                    part,
                    restored: true,
                    points: None,
                    warnings: Vec::new(),
                    error: None,
                }
            }
            Err(SaveError::Invalid(fields)) => Part::failed(
                part,
                fields
                    .into_iter()
                    .map(|(field, why)| format!("{field}: {why}"))
                    .collect::<Vec<_>>()
                    .join("; "),
            ),
            Err(SaveError::Failed(why)) => Part::failed(part, why),
            Err(SaveError::Stale(_)) => Part::failed(part, "the settings changed meanwhile".to_owned()),
        }
    }

    /// A calibration the box kept itself (see `snapshots`), back onto its
    /// circuit by the way a backup's goes. The caller holds the bus. `Ok` is
    /// the warnings; `Err` says why it wasn't restored.
    pub(super) async fn restore_kept(&self, snapshot: Snapshot) -> Result<Vec<String>, String> {
        let probe = Probe {
            sensor: snapshot.sensor,
            circuit: Some(snapshot.circuit),
            firmware: Some(snapshot.firmware),
            points: Some(snapshot.points),
            strings: None,
            // Written by this box; one it can't read back is restored without its dates.
            record: serde_json::from_str(&snapshot.record).unwrap_or_default(),
            error: None,
        };
        let part = self.restore_calibration(probe, snapshot.strings).await;
        match part.error {
            Some(why) => Err(why),
            None => Ok(part.warnings),
        }
    }

    /// One probe's calibration, onto its circuit and into the log. The caller holds the bus.
    async fn restore_calibration(&self, probe: Probe, strings: Vec<String>) -> Part {
        let sensor = probe.sensor;
        let (name, part) = (sensor.as_str(), format!("calibration.{}", sensor.as_str()));
        // What the circuit holds is about to be replaced: kept first, if it holds anything.
        let mut warnings = Vec::new();
        let kept = match self.circuit_status(sensor).await {
            Ok(before) if before.points == 0 => Ok(None),
            Ok(_) => self.keep_snapshot(sensor, BEFORE_RESTORE).await,
            Err(e) => Err(e.message),
        };
        if let Err(why) = kept {
            tracing::warn!(
                sensor = name,
                error = why,
                "no snapshot of the calibration being replaced"
            );
            warnings.push(format!(
                "The calibration this replaced wasn't kept, so the box can't put it back: no snapshot                  could be taken ({why})."
            ));
        }
        if let Err(e) = self.history.record_calibration(sensor, RESET, self.now_ms()) {
            return Part::failed(
                part,
                format!(
                    "the box can't record calibrations just now ({e:#}), so nothing was sent to the {name} \
                     circuit and its calibration is as it was"
                ),
            );
        }
        let after = match self.probes.import(sensor, strings).await {
            Ok(after) => after,
            Err(e) => {
                let untouched = matches!(
                    e,
                    ProbeError::Ezo {
                        source: EzoError::Import(_),
                        ..
                    }
                );
                return Part::failed(
                    part,
                    format!(
                        "{} {}",
                        ApiError::probe(&e).message,
                        if untouched {
                            "Nothing was sent to the circuit."
                        } else {
                            "The box can't tell what the circuit now holds: look at its calibration, and \
                             restore again or calibrate it."
                        }
                    ),
                );
            }
        };
        self.remember_points(after);

        if probe.points.is_some_and(|points| points != after.points) {
            warnings.push(format!(
                "The backup was made with {} point(s) on the circuit, and it now holds {}.",
                probe.points.unwrap_or_default(),
                after.points
            ));
        }
        let now = self.now_ms();
        let mut entries = vec![(RESTORE.to_owned(), now, None, None)];
        entries.extend(
            probe
                .record
                .into_iter()
                .map(|e| (e.point, e.at, e.reference, e.reading)),
        );
        if entries.len() == 1 {
            // No record came with it: the box doesn't claim to know when it was calibrated.
            entries.push((RESET.to_owned(), now, None, None));
        }
        for (point, at, reference, reading) in entries {
            if let Err(e) = self
                .history
                .record_calibration_point(sensor, &point, at, reference, reading)
            {
                tracing::error!(
                    sensor = name,
                    error = format!("{e:#}"),
                    "recording a restore failed"
                );
                warnings.push(format!(
                    "The calibration is on the circuit, but the box couldn't record it: {e:#}"
                ));
                break;
            }
        }
        tracing::info!(
            sensor = name,
            points = after.points,
            "calibration restored from a backup"
        );
        if after.points > 0 {
            self.keep_snapshot_or_log(sensor, RESTORED).await;
        }
        Part {
            part,
            restored: true,
            points: Some(after.points),
            warnings,
            error: None,
        }
    }
}

pub(super) async fn restore(State(state): State<ApiState>, body: Result<Bytes, BytesRejection>) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(e) => return ApiError::bad_request(format!("the body can't be read: {e}")).into_response(),
    };
    let document: Document = match serde_json::from_slice(&body) {
        Ok(document) => document,
        Err(e) => {
            return ApiError::bad_request(format!(
                "the body must be a backup as GET /api/backup gives it: {e}"
            ))
            .into_response()
        }
    };
    let problems = state.backup_problems(&document);
    if !problems.is_empty() {
        return invalid(problems);
    }
    // On its own task, as a calibration step is: a page that goes away mid-restore
    // must not leave a circuit half imported.
    match tokio::spawn(apply(state, document)).await {
        Ok(response) => response,
        Err(e) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("the restore stopped unexpectedly ({e}); check the settings and the calibration state"),
        )
        .into_response(),
    }
}

async fn apply(state: ApiState, document: Document) -> Response {
    let mut parts = Vec::new();
    let to_circuits: Vec<_> = document
        .calibration
        .into_iter()
        .filter_map(|mut probe| probe.strings.take().map(|strings| (probe, strings)))
        .collect();
    // The bus first: a box too busy to restore a calibration restores nothing.
    let turn = if to_circuits.is_empty() {
        None
    } else {
        match state.bus().await {
            Ok(turn) => Some(turn),
            Err(busy) => return busy.into_response(),
        }
    };
    if let Some(saved) = document.settings {
        let settings = state.clone();
        // The save writes and syncs a file on the SD card.
        parts.push(
            match tokio::task::spawn_blocking(move || settings.restore_settings(saved)).await {
                Ok(part) => part,
                Err(e) => Part::failed(
                    "settings".to_owned(),
                    format!("the save stopped unexpectedly ({e})"),
                ),
            },
        );
    }
    for (probe, strings) in to_circuits {
        parts.push(state.restore_calibration(probe, strings).await);
    }
    drop(turn);
    let failed: Vec<_> = parts
        .iter()
        .filter(|p| !p.restored)
        .map(|p| p.part.clone())
        .collect();
    tracing::info!(
        restored = parts.iter().filter(|p| p.restored).count(),
        failed = failed.join(","),
        "restored from a backup"
    );
    if failed.is_empty() {
        return Json(json!({"parts": parts})).into_response();
    }
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({
            "error": "restore_incomplete",
            "message": format!("Not everything was restored: {} failed. What each part says is under parts.", failed.join(", ")),
            "parts": parts,
        })),
    )
        .into_response()
}
