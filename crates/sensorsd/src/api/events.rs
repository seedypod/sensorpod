//! `GET /api/events`: what happened around the tank over a span, for the
//! charts to shade (ADR 0009). The reply is the agreed events shape, merged
//! from every configured source by [`crate::events`]. A box with no sources,
//! or whose sources are down, answers `200` with no events.
//!
//! The span is given as the history's is: `from` and `to`, or `last` before
//! `to` (now by default), so the page can ask for "the last 24 hours" on the
//! box's clock. `kinds` is a comma-separated list; left out, every kind.

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::Json;
use chrono::TimeDelta;
use serde::Deserialize;

use super::error::ApiError;
use super::history::Span;
use super::ApiState;
use crate::events::Reply;

/// The longest span served; the contract's own suggestion.
const MAX_SPAN_DAYS: i64 = 400;

#[derive(Debug, Default, Deserialize)]
pub(super) struct Params {
    from: Option<String>,
    to: Option<String>,
    last: Option<String>,
    kinds: Option<String>,
}

pub(super) async fn events(
    State(state): State<ApiState>,
    query: Result<Query<Params>, QueryRejection>,
) -> Result<Json<Reply>, ApiError> {
    let Query(params) =
        query.map_err(|e| ApiError::bad_request(format!("the query string can't be read: {e}")))?;
    let span = Span {
        from: params.from,
        to: params.to,
        last: params.last,
    };
    let (from, to) = span.bounds(state.now())?;
    if to - from > TimeDelta::days(MAX_SPAN_DAYS) {
        return Err(ApiError::bad_request(format!(
            "the span is longer than {MAX_SPAN_DAYS} days; ask for less"
        )));
    }
    // An empty `kinds=` is every kind, as leaving it out is.
    let kinds: Option<Vec<String>> = params
        .kinds
        .map(|list| {
            list.split(',')
                .map(|kind| kind.trim().to_owned())
                .filter(|kind| !kind.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|kinds| !kinds.is_empty());
    Ok(Json(state.events.between(from, to, kinds.as_deref()).await))
}
