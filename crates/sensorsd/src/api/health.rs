//! Is the box well: what it is, how long it has run, whether each probe
//! read last round, and how much history it holds. Always 200 while the
//! daemon answers; `status` is `degraded` when something in it needs a look.

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Serialize;

use super::ApiState;
use crate::history::Stats;
use crate::probes::{TimeSync, Timesyncd};
use crate::reading::SensorKind;

#[derive(Serialize)]
struct Probe {
    sensor: SensorKind,
    /// The circuit's I²C address.
    address: u16,
    /// Whether the last round got a reading from it.
    ok: bool,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum HistoryHealth {
    Ok(Stats),
    Failed { error: String },
}

#[derive(Serialize)]
pub(super) struct Health {
    status: &'static str,
    version: &'static str,
    now: DateTime<Utc>,
    uptime_s: u64,
    /// False until the clock has been set from the network since boot (the
    /// Pi has no clock of its own); readings taken before are `suspect`.
    clock_synchronized: bool,
    interval_s: u64,
    probes: Vec<Probe>,
    history: HistoryHealth,
    #[serde(skip_serializing_if = "Option::is_none")]
    publishers: Option<serde_json::Value>,
}

pub(super) async fn health(State(state): State<ApiState>) -> Json<Health> {
    let latest = state.latest.borrow().clone();
    let probes: Vec<Probe> = state
        .configured
        .iter()
        .map(|p| {
            let error = latest.errors.get(&p.sensor).cloned();
            Probe {
                sensor: p.sensor,
                address: p.address,
                ok: error.is_none(),
                error,
            }
        })
        .collect();
    let stats = state.history.clone();
    let history = match super::blocking(move || stats.stats()).await {
        Ok(stats) => HistoryHealth::Ok(stats),
        Err(e) => HistoryHealth::Failed { error: e.message },
    };
    let well = probes.iter().all(|p| p.ok) && matches!(history, HistoryHealth::Ok(_));
    Json(Health {
        status: if well { "ok" } else { "degraded" },
        version: env!("CARGO_PKG_VERSION"),
        now: state.now(),
        uptime_s: state.started.elapsed().as_secs(),
        clock_synchronized: Timesyncd::default().synchronized(),
        interval_s: state.interval.as_secs(),
        probes,
        history,
        publishers: state.publishers.as_ref().map(|status| status()),
    })
}
