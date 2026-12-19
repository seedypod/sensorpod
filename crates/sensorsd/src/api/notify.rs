//! The summary of the last 24 hours (ADR 0016): `GET /api/summary` gives it
//! as the text the box would send, and `POST /api/summary/send` sends it to
//! Slack now, on a box whose config has a webhook.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Serialize;

use super::error::ApiError;
use super::ApiState;
use crate::notify::{compose_summary, SUMMARY_GAP};

#[derive(Serialize)]
pub(super) struct Summary {
    /// The end of the 24 hours it covers.
    to: DateTime<Utc>,
    /// As it is sent: Slack's markup, a line per fact.
    text: String,
}

#[derive(Serialize)]
pub(super) struct Sent {
    sent: bool,
}

pub(super) async fn summary(State(state): State<ApiState>) -> Result<Json<Summary>, ApiError> {
    let to = state.now();
    let sensors: Vec<_> = state.configured.iter().map(|p| p.sensor).collect();
    let text = compose_summary(&state.history, &sensors, &state.settings, state.usage, to)
        .await
        .map_err(ApiError::history)?;
    Ok(Json(Summary { to, text }))
}

pub(super) async fn send(State(state): State<ApiState>) -> Result<Json<Sent>, ApiError> {
    let Some(reporter) = &state.reporter else {
        return Err(ApiError::not_found(
            "this box isn't set up to send to Slack: add [notify.slack] with a webhook to its config",
        ));
    };
    if !reporter.send_summary().await.map_err(ApiError::history)? {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_soon",
            format!(
                "a summary was sent less than {} seconds ago; try again shortly",
                SUMMARY_GAP.as_secs()
            ),
        ));
    }
    Ok(Json(Sent { sent: true }))
}
