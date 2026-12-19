//! A probe watched closely, for the calibration wizard: the page wants a
//! fresh reading about once a second while a person waits for a buffer to
//! settle, on a bus where one read takes most of a second.
//!
//! So the page doesn't read; it asks to *watch*. While anyone has asked
//! within the last [`IDLE`], one task on the box reads that one probe back to
//! back and keeps the last [`WINDOW`] of samples, and every request is
//! answered at once from what it holds. However many pages poll, and however
//! fast, the bus sees one read at a time:
//!
//! - **One reader.** Every command goes through the probes' one thread, in
//!   the order it was queued. The watcher queues its next read only when its
//!   last has answered, so the reading loop's round waits behind at most one
//!   of them (under two seconds, on a round that has the whole interval).
//! - **One watcher**, of one probe. Asking for another probe ends the first.
//! - **It gives way to a calibration.** A step that stores a point holds the
//!   API's turn on the bus ([`ApiState::bus`]); the watcher only ever tries
//!   for that turn and waits its while out.
//! - **It stops by itself** a few seconds after the last request, so a
//!   closed tab or a phone that fell asleep costs nothing.
//!
//! The samples are never stored or published. Reading a probe this way marks
//! it as being handled, so the rounds stored meanwhile are `suspect` with
//! the flag `calibration`. That is a session, and it ends when the page says
//! so ([`done`]: the last point saved, Cancel, "Finish later") or, for a
//! page that was closed or a phone that slept, `probes::HANDLED_FOR` after
//! the watcher's last read. That is also why this is a `POST`: a page from elsewhere
//! can't make a browser send it (the JSON rule in the module doc), so it
//! can't keep a box's readings marked as doubted from afar.

use std::collections::VecDeque;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use tokio::time::Instant;

use super::error::ApiError;
use super::ApiState;
use crate::reading::SensorKind;

/// How much of the recent past is kept and returned.
const WINDOW: TimeDelta = TimeDelta::seconds(30);
/// How long after the last request the watcher keeps reading.
const IDLE: Duration = Duration::from_secs(5);
/// Between two reads, so whatever is queued behind them is never starved of the runtime.
const BREATH: Duration = Duration::from_millis(50);
/// How long to wait out a calibration step, or a circuit that didn't answer.
const BUSY_PAUSE: Duration = Duration::from_millis(250);
const ERROR_PAUSE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Live {
    watch: Option<Watch>,
    /// Counts watchers, so one that has been replaced knows it.
    started: u64,
}

impl Live {
    #[cfg(test)]
    pub(super) fn is_watching(&self) -> bool {
        self.watch.is_some()
    }
}

struct Watch {
    id: u64,
    sensor: SensorKind,
    asked: Instant,
    samples: VecDeque<Sample>,
    /// When the newest sample came in.
    sampled: Option<Instant>,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Sample {
    value: f64,
    /// When the probe was read.
    ts: DateTime<Utc>,
}

#[derive(Serialize)]
pub(super) struct Watched {
    sensor: SensorKind,
    unit: &'static str,
    now: DateTime<Utc>,
    /// How much of the past `samples` covers, at most.
    window_s: i64,
    /// Oldest first; empty until the first read answers, and after an error.
    samples: Vec<Sample>,
    /// Why the last read got nothing.
    error: Option<String>,
}

/// Watch one probe: start reading it if nobody was, and answer with the
/// samples so far.
pub(super) async fn watch(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
) -> Result<Json<Watched>, ApiError> {
    let sensor = state.sensor(&sensor)?;
    let (samples, error, start) = {
        let mut live = state.live.lock().unwrap_or_else(|e| e.into_inner());
        match &mut live.watch {
            Some(watch) if watch.sensor == sensor => {
                watch.asked = Instant::now();
                (watch.samples.iter().cloned().collect(), watch.error.clone(), None)
            }
            _ => {
                live.started += 1;
                let id = live.started;
                live.watch = Some(Watch {
                    id,
                    sensor,
                    asked: Instant::now(),
                    samples: VecDeque::new(),
                    sampled: None,
                    error: None,
                });
                (Vec::new(), None, Some(id))
            }
        }
    };
    if let Some(id) = start {
        tokio::spawn(run(state.clone(), sensor, id));
    }
    Ok(Json(Watched {
        sensor,
        unit: sensor.unit(),
        now: state.now(),
        window_s: WINDOW.num_seconds(),
        samples,
        error,
    }))
}

#[derive(Serialize)]
pub(super) struct Done {
    sensor: SensorKind,
    /// Whether a watch of this probe was still running and was ended.
    watching: bool,
}

/// The person is done with this probe: end the watch of it, and stop
/// doubting its readings for having been handled. Harmless when no session
/// was open.
pub(super) async fn done(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
) -> Result<Json<Done>, ApiError> {
    let sensor = state.sensor(&sensor)?;
    // With the API's turn on the bus, so the watcher can't slip one more read in behind this.
    let _turn = state.bus().await?;
    let watching = {
        let mut live = state.live.lock().unwrap_or_else(|e| e.into_inner());
        let watching = live.watch.as_ref().is_some_and(|watch| watch.sensor == sensor);
        if watching {
            live.watch = None;
        }
        watching
    };
    state
        .probes
        .release(sensor)
        .await
        .map_err(|e| ApiError::probe(&e))?;
    Ok(Json(Done { sensor, watching }))
}

/// A sample older than this says nothing about where the probe is now.
const FRESH: Duration = Duration::from_secs(5);

impl ApiState {
    /// What the watched probe read a moment ago, if `sensor` is being watched:
    /// the reading a calibration point is recorded beside, had without
    /// another command on the bus.
    pub(super) fn just_read(&self, sensor: SensorKind) -> Option<f64> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let watch = live.watch.as_ref().filter(|watch| watch.sensor == sensor)?;
        watch.sampled.filter(|at| at.elapsed() < FRESH)?;
        watch.samples.back().map(|sample| sample.value)
    }
}

async fn run(state: ApiState, sensor: SensorKind, id: u64) {
    loop {
        {
            let mut live = state.live.lock().unwrap_or_else(|e| e.into_inner());
            match &live.watch {
                Some(watch) if watch.id != id => return,
                Some(watch) if watch.asked.elapsed() < IDLE => {}
                _ => {
                    live.watch = None;
                    return;
                }
            }
        }
        let read = match state.bus.try_lock() {
            Ok(_turn) => Some(state.probes.read_one(sensor).await),
            Err(_) => None,
        };
        let pause = {
            let mut live = state.live.lock().unwrap_or_else(|e| e.into_inner());
            let Some(watch) = live.watch.as_mut().filter(|watch| watch.id == id) else {
                return;
            };
            match read {
                None => BUSY_PAUSE,
                Some(Ok(reading)) => {
                    watch.error = None;
                    watch.sampled = Some(Instant::now());
                    watch.samples.push_back(Sample {
                        value: reading.value,
                        ts: reading.ts,
                    });
                    // By the readings' own times, and whichever way the clock stepped.
                    while watch
                        .samples
                        .front()
                        .is_some_and(|oldest| (reading.ts - oldest.ts).abs() > WINDOW)
                    {
                        watch.samples.pop_front();
                    }
                    BREATH
                }
                Some(Err(e)) => {
                    watch.error = Some(ApiError::probe(&e).message);
                    watch.samples.clear();
                    ERROR_PAUSE
                }
            }
        };
        tokio::time::sleep(pause).await;
    }
}
