//! A sensor's past: raw readings for whoever wants the data, and buckets
//! (mean, min, max) for charts.
//!
//! Both take the same time span, `from <= ts < to`, and report it as the
//! history keeps time, to the millisecond. `to` defaults to now and
//! `from` to `last` before `to`; `last` is a length such as `90m`, `24h` or
//! `7d` and defaults to `24h`. `last` is measured on the box's clock, so a
//! phone whose clock disagrees with the box still gets "the last day".

use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

use super::error::ApiError;
use super::{blocking, ApiState};
use crate::history::{Bucket, IntervalChange};
use crate::reading::{Flag, Quality, SensorKind};

const DEFAULT_LIMIT: usize = 1000;
const MAX_LIMIT: usize = 10_000;
const DEFAULT_BUCKETS: usize = 240;
const MAX_BUCKETS: usize = 2000;

#[derive(Debug, Default, Deserialize)]
pub(super) struct Params {
    from: Option<String>,
    to: Option<String>,
    last: Option<String>,
    limit: Option<String>,
    buckets: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Point {
    value: f64,
    ts: DateTime<Utc>,
    quality: Quality,
    /// Why, when `suspect` and the box knows.
    flag: Option<Flag>,
}

#[derive(Serialize)]
pub(super) struct Raw {
    sensor: SensorKind,
    unit: &'static str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    limit: usize,
    /// More readings in the span than `limit`: these are the oldest, ask
    /// again from `next_from` for the rest.
    truncated: bool,
    /// Just past the last reading returned; `null` unless `truncated`.
    next_from: Option<DateTime<Utc>>,
    /// How often the box was reading over the span: what it was set to at
    /// `from`, if it knows, then each change. A chart tells a gap by it.
    intervals: Vec<IntervalChange>,
    readings: Vec<Point>,
}

#[derive(Serialize)]
pub(super) struct Buckets {
    sensor: SensorKind,
    unit: &'static str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    /// The width of each bucket, in seconds.
    bucket_s: f64,
    /// As in the raw history.
    intervals: Vec<IntervalChange>,
    /// Oldest first; a bucket with no readings is left out.
    buckets: Vec<Bucket>,
}

type QueryParams = Result<Query<Params>, QueryRejection>;

fn params(query: QueryParams) -> Result<Params, ApiError> {
    query
        .map(|Query(p)| p)
        .map_err(|e| ApiError::bad_request(format!("the query string can't be read: {e}")))
}

fn time(name: &str, text: &str) -> Result<DateTime<Utc>, ApiError> {
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| {
            ApiError::bad_request(format!(
                "{name}={text:?} isn't an RFC 3339 time; use e.g. 2026-12-17T08:00:00Z \
                 (in a URL, write a + offset as %2B)"
            ))
        })
}

fn length(text: &str) -> Result<TimeDelta, ApiError> {
    let bad = || {
        ApiError::bad_request(format!(
            "last={text:?} isn't a length of time; use minutes, hours or days, e.g. 90m, 24h, 7d"
        ))
    };
    let unit = text.chars().last().ok_or_else(bad)?;
    let count: i64 = text[..text.len() - unit.len_utf8()].parse().map_err(|_| bad())?;
    let minutes = match unit {
        'm' => Some(count),
        'h' => count.checked_mul(60),
        'd' => count.checked_mul(60 * 24),
        _ => None,
    };
    minutes
        .filter(|m| *m > 0)
        .and_then(TimeDelta::try_minutes)
        .ok_or_else(bad)
}

fn count(name: &str, text: Option<&str>, default: usize, max: usize) -> Result<usize, ApiError> {
    let Some(text) = text else { return Ok(default) };
    text.parse()
        .ok()
        .filter(|n| (1..=max).contains(n))
        .ok_or_else(|| {
            ApiError::bad_request(format!("{name}={text:?} must be a whole number from 1 to {max}"))
        })
}

/// The first whole millisecond at or after `t`. Readings are kept to the
/// millisecond, so as a bound this selects exactly what `t` would.
fn whole_ms(t: DateTime<Utc>) -> DateTime<Utc> {
    let ms = t.timestamp_millis() + i64::from(!t.timestamp_subsec_nanos().is_multiple_of(1_000_000));
    DateTime::from_timestamp_millis(ms).unwrap_or(t)
}

impl Params {
    fn span(&self, now: DateTime<Utc>) -> Result<(DateTime<Utc>, DateTime<Utc>), ApiError> {
        Span {
            from: self.from.clone(),
            to: self.to.clone(),
            last: self.last.clone(),
        }
        .bounds(now)
    }
}

/// A span as a query gives it: `from` and `to`, or `last` before `to`.
pub(super) struct Span {
    pub(super) from: Option<String>,
    pub(super) to: Option<String>,
    pub(super) last: Option<String>,
}

impl Span {
    pub(super) fn bounds(&self, now: DateTime<Utc>) -> Result<(DateTime<Utc>, DateTime<Utc>), ApiError> {
        let to = match &self.to {
            Some(text) => time("to", text)?,
            None => now,
        };
        let from = match (&self.from, &self.last) {
            (Some(_), Some(_)) => return Err(ApiError::bad_request("give from or last, not both")),
            (Some(text), None) => time("from", text)?,
            (None, last) => to
                .checked_sub_signed(length(last.as_deref().unwrap_or("24h"))?)
                .ok_or_else(|| {
                    ApiError::bad_request("last reaches back before any date the box can store")
                })?,
        };
        let (from, to) = (whole_ms(from), whole_ms(to));
        if from >= to {
            return Err(ApiError::bad_request(format!(
                "from ({}) must be before to ({})",
                from.to_rfc3339(),
                to.to_rfc3339()
            )));
        }
        Ok((from, to))
    }
}

pub(super) async fn raw(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
    query: QueryParams,
) -> Result<Json<Raw>, ApiError> {
    let sensor = state.sensor(&sensor)?;
    let params = params(query)?;
    let (from, to) = params.span(state.now())?;
    let limit = count("limit", params.limit.as_deref(), DEFAULT_LIMIT, MAX_LIMIT)?;
    let history = state.history.clone();
    // One more than asked, to know whether there is more.
    let (mut readings, intervals) = blocking(move || {
        Ok((
            history.range(sensor, from, to, limit + 1)?,
            history.intervals(from, to)?,
        ))
    })
    .await?;
    let truncated = readings.len() > limit;
    readings.truncate(limit);
    // A sensor has one reading per round, so one millisecond on is past it.
    let next_from = readings
        .last()
        .filter(|_| truncated)
        .map(|last| last.ts + TimeDelta::milliseconds(1));
    Ok(Json(Raw {
        sensor,
        unit: sensor.unit(),
        from,
        to,
        limit,
        truncated,
        next_from,
        intervals,
        readings: readings
            .into_iter()
            .map(|r| Point {
                value: r.value,
                ts: r.ts,
                quality: r.quality,
                flag: r.flag,
            })
            .collect(),
    }))
}

/// How many stored readings a clear deleted.
#[derive(Serialize)]
pub(super) struct Cleared {
    /// The sensor cleared; `null` when it was all of them.
    sensor: Option<SensorKind>,
    cleared: usize,
}

/// Deletes one sensor's stored readings: after a calibration, what was read
/// before it is on another scale. The calibration log stays.
pub(super) async fn clear(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
) -> Result<Json<Cleared>, ApiError> {
    let sensor = state.sensor(&sensor)?;
    let history = state.history.clone();
    let cleared = blocking(move || history.clear(Some(sensor))).await?;
    if sensor == SensorKind::Ec {
        state.water.forget();
    }
    tracing::info!(sensor = sensor.as_str(), cleared, "history cleared from the page");
    Ok(Json(Cleared {
        sensor: Some(sensor),
        cleared,
    }))
}

/// Deletes every sensor's stored readings.
pub(super) async fn clear_all(State(state): State<ApiState>) -> Result<Json<Cleared>, ApiError> {
    let history = state.history.clone();
    let cleared = blocking(move || history.clear(None)).await?;
    state.water.forget();
    tracing::info!(cleared, "all history cleared from the page");
    Ok(Json(Cleared {
        sensor: None,
        cleared,
    }))
}

pub(super) async fn buckets(
    State(state): State<ApiState>,
    Path(sensor): Path<String>,
    query: QueryParams,
) -> Result<Json<Buckets>, ApiError> {
    let sensor = state.sensor(&sensor)?;
    let params = params(query)?;
    let (from, to) = params.span(state.now())?;
    let wanted = count("buckets", params.buckets.as_deref(), DEFAULT_BUCKETS, MAX_BUCKETS)?;
    let history = state.history.clone();
    let (buckets, intervals) = blocking(move || {
        Ok((
            history.buckets(sensor, from, to, wanted)?,
            history.intervals(from, to)?,
        ))
    })
    .await?;
    // The width `History::buckets` cuts the span into; `from` and `to` are whole milliseconds.
    let span_ms = (to - from).num_milliseconds();
    let width_ms = span_ms / wanted as i64 + i64::from(span_ms % wanted as i64 != 0);
    Ok(Json(Buckets {
        sensor,
        unit: sensor.unit(),
        from,
        to,
        bucket_s: width_ms as f64 / 1000.0,
        intervals,
        buckets,
    }))
}
