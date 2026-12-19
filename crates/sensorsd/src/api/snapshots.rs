//! Each circuit's calibration, kept by the box as it changes (ADR 0013), so
//! one that is cleared or calibrated over by mistake can be put back.
//!
//! A snapshot is the circuit's own export (see `backup`) with the box's
//! record of the points in force, stored in the history. One is taken:
//!
//! - **after** every calibration point the circuit confirms, so the newest
//!   snapshot is what the circuit holds;
//! - **before** whatever replaces a calibration: a `clear`, a pH `mid` (it
//!   clears low and high), an EC `dry`, and a restore. This is the one that
//!   catches a circuit calibrated somewhere else, or a point whose "after"
//!   snapshot failed;
//! - once a restore has gone in (`restored`).
//!
//! A circuit holding no points is not kept: there is nothing in it to put
//! back. A snapshot the same as the sensor's newest isn't stored twice, and
//! the history keeps the newest [`SNAPSHOTS_KEPT`] of each sensor.
//!
//! **A snapshot never stands in the way of a calibration.** The export is a
//! few seconds on the bus, inside the step's own turn. If it fails after a
//! point, that is logged and the step has still succeeded; if it fails before
//! a step that replaces the calibration, the step goes ahead and its reply
//! carries a warning that the calibration it replaced wasn't kept.
//!
//! `GET /api/calibration/{sensor}/snapshots` lists them, newest first, without
//! the export strings unless `?strings=1`. `POST
//! /api/calibration/{sensor}/snapshots/{id}/restore` puts one back by the way
//! a backup's calibration goes back (same log entries, the record with its
//! original times), and answers like a calibration step.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::calibration::{Event, Status};
use super::error::ApiError;
use super::ApiState;
use crate::history::{Snapshot, SNAPSHOTS_KEPT};
use crate::reading::SensorKind;

/// Why a snapshot was taken, as the history keeps it.
pub(super) const BEFORE_RESTORE: &str = "before:restore";
pub(super) const RESTORED: &str = "restored";

#[derive(Debug, Default, Deserialize)]
pub(super) struct ListParams {
    strings: Option<String>,
}

#[derive(Serialize)]
struct Kept {
    id: i64,
    at: DateTime<Utc>,
    /// `after:<point>`, `before:<point>`, `before:clear`, `before:restore` or `restored`.
    why: String,
    /// Points the circuit held.
    points: u8,
    /// How the circuit named itself, and its firmware.
    circuit: String,
    firmware: String,
    /// The box's record of the points in force then, in the order they are done.
    record: Vec<Event>,
    /// The circuit's export; only when asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    strings: Option<Vec<String>>,
}

impl Kept {
    fn of(snapshot: Snapshot, strings: bool) -> Self {
        Self {
            id: snapshot.id,
            at: snapshot.at,
            why: snapshot.why,
            points: snapshot.points,
            circuit: snapshot.circuit,
            firmware: snapshot.firmware,
            // Written by this box; one it can't read back still has its strings.
            record: serde_json::from_str(&snapshot.record).unwrap_or_default(),
            strings: strings.then_some(snapshot.strings),
        }
    }
}

#[derive(Serialize)]
pub(super) struct List {
    sensor: SensorKind,
    /// How many the box keeps per sensor before the oldest go.
    kept: usize,
    snapshots: Vec<Kept>,
}

#[derive(Serialize)]
pub(super) struct Restored {
    #[serde(flatten)]
    status: Status,
    restored: Kept,
    warnings: Vec<String>,
}

impl ApiState {
    /// Keep what the sensor's circuit holds now, and return the snapshot's id:
    /// `None` when the circuit holds no points, or nothing the newest snapshot
    /// doesn't. The caller holds the bus. The error is for a person.
    pub(super) async fn keep_snapshot(&self, sensor: SensorKind, why: &str) -> Result<Option<i64>, String> {
        let exported = self
            .probes
            .export(sensor)
            .await
            .map_err(|e| ApiError::probe(&e).message)?;
        if exported.points == 0 {
            return Ok(None);
        }
        let record = self.calibration_record(sensor).map_err(|e| e.message)?;
        let snapshot = Snapshot {
            id: 0,
            sensor,
            at: self.now_ms(),
            why: why.to_owned(),
            points: exported.points,
            circuit: exported.circuit,
            firmware: exported.firmware,
            strings: exported.strings,
            record: serde_json::to_string(&record).map_err(|e| e.to_string())?,
        };
        let id = self
            .history
            .record_snapshot(&snapshot)
            .map_err(|e| format!("the box couldn't store it: {e:#}"))?;
        if let Some(id) = id {
            tracing::info!(sensor = sensor.as_str(), id, why, "calibration snapshot kept");
        }
        Ok(id)
    }

    /// [`ApiState::keep_snapshot`] for where a failure is only worth a line in the journal.
    pub(super) async fn keep_snapshot_or_log(&self, sensor: SensorKind, why: &str) {
        if let Err(e) = self.keep_snapshot(sensor, why).await {
            tracing::warn!(
                sensor = sensor.as_str(),
                why,
                error = e,
                "no calibration snapshot could be taken"
            );
        }
    }
}

pub(super) async fn list(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
    Query(params): Query<ListParams>,
) -> Result<Json<List>, ApiError> {
    let sensor = state.calibrated_sensor(&sensor)?;
    let strings = match params.strings.as_deref() {
        None | Some("0" | "false") => false,
        Some("1" | "true") => true,
        Some(other) => {
            return Err(ApiError::bad_request(format!(
                "strings is 1 to include each snapshot's export, or left out; got {other:?}"
            )))
        }
    };
    let snapshots = state.history.snapshots(sensor).map_err(ApiError::history)?;
    Ok(Json(List {
        sensor,
        kept: SNAPSHOTS_KEPT,
        snapshots: snapshots.into_iter().map(|s| Kept::of(s, strings)).collect(),
    }))
}

pub(super) async fn restore(
    State(state): State<ApiState>,
    Path((sensor, id)): Path<(String, String)>,
) -> Result<Json<Restored>, ApiError> {
    let sensor = state.calibrated_sensor(&sensor)?;
    let name = sensor.as_str();
    let missing = || {
        ApiError::not_found(format!(
            "{name} has no snapshot {id}; see /api/calibration/{name}/snapshots"
        ))
    };
    let snapshot = id
        .parse()
        .ok()
        .map(|id: i64| state.history.snapshot(id))
        .transpose()
        .map_err(ApiError::history)?
        .flatten()
        .filter(|s| s.sensor == sensor)
        .ok_or_else(missing)?;

    // On its own task, as a calibration step is: a page that goes away
    // mid-restore must not leave a circuit half imported.
    match tokio::spawn(put_back(state, snapshot)).await {
        Ok(result) => result.map(Json),
        Err(e) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("the restore stopped unexpectedly ({e}); check the calibration state before going on"),
        )),
    }
}

async fn put_back(state: ApiState, snapshot: Snapshot) -> Result<Restored, ApiError> {
    let sensor = snapshot.sensor;
    let _turn = state.bus().await?;
    let restored = Kept::of(snapshot.clone(), false);
    let warnings = state
        .restore_kept(snapshot)
        .await
        .map_err(|why| ApiError::new(StatusCode::BAD_GATEWAY, "restore_failed", why))?;
    let circuit = state.circuit_status(sensor).await;
    Ok(Restored {
        status: state.calibration_status(sensor, circuit)?,
        restored,
        warnings,
    })
}
