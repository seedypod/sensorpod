//! Where the box's messages go (ADR 0016). `GET /api/notify` says what kind
//! of webhook is set, the host it names and how delivery is doing, never the
//! address; `PUT /api/notify` sets one; `POST /api/notify/test` sends a
//! message now and waits for the answer. `GET /api/summary` gives the last
//! 24 hours as plain text on any box, and `POST /api/summary/send` sends
//! that summary to the webhook.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;

use super::error::ApiError;
use super::ApiState;
use crate::notify::{
    compose_summary, source, Asked, Reporter, Style, TestError, View, SUMMARY_GAP, TEST_GAP,
};

#[derive(Serialize)]
pub(super) struct Summary {
    /// The end of the 24 hours it covers.
    to: DateTime<Utc>,
    /// A line per fact, with no markup.
    text: String,
}

#[derive(Serialize)]
pub(super) struct Sent {
    sent: bool,
}

const NO_WEBHOOK: &str = "this box has no webhook to send to: choose one under Settings, Notifications";

pub(super) async fn show(State(state): State<ApiState>) -> Json<View> {
    Json(state.notify.view())
}

pub(super) async fn change(State(state): State<ApiState>, body: Bytes) -> Response {
    let asked: Asked = match serde_json::from_slice(&body) {
        Ok(asked) => asked,
        // Never the body: it may hold the address.
        Err(_) => {
            return ApiError::bad_request(
                "the body must be JSON like {\"kind\": \"slack\", \"url\": \"https://…\", \"daily\": \"08:00\"}; \
                 kind is off, slack, discord, custom or file, and url and daily may be left out",
            )
            .into_response()
        }
    };
    let notify = state.notify.clone();
    // The save writes and syncs a file on the SD card.
    let saved = tokio::task::spawn_blocking(move || notify.save(asked)).await;
    match saved {
        Ok(Ok(view)) => {
            tracing::info!(kind = ?view.kind, daily = view.daily, "notifications changed from the page");
            Json(view).into_response()
        }
        Ok(Err(fields)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": "invalid_settings",
                "message": "Nothing was saved: some values can't be used.",
                "fields": fields,
            })),
        )
            .into_response(),
        Err(e) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "settings_failed",
            format!("the save stopped unexpectedly ({e})"),
        )
        .into_response(),
    }
}

pub(super) async fn test(State(state): State<ApiState>) -> Result<Json<Sent>, ApiError> {
    match state.notify.test(&source(&state.settings)).await {
        Ok(()) => Ok(Json(Sent { sent: true })),
        Err(TestError::Off) => Err(ApiError::not_found(NO_WEBHOOK)),
        Err(TestError::TooSoon) => Err(too_soon("test message", TEST_GAP.as_secs())),
        Err(TestError::Failed(why)) => Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            "not_delivered",
            format!("the webhook didn't take the message: {why}"),
        )),
    }
}

fn too_soon(what: &str, seconds: u64) -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        "too_soon",
        format!("a {what} was sent less than {seconds} seconds ago; try again shortly"),
    )
}

pub(super) async fn summary(State(state): State<ApiState>) -> Result<Json<Summary>, ApiError> {
    let to = state.now();
    let sensors: Vec<_> = state.configured.iter().map(|p| p.sensor).collect();
    let text = compose_summary(
        Style::Plain,
        &state.history,
        &sensors,
        &state.settings,
        state.usage,
        to,
    )
    .await
    .map_err(ApiError::history)?;
    Ok(Json(Summary { to, text }))
}

pub(super) async fn send(State(state): State<ApiState>) -> Result<Json<Sent>, ApiError> {
    if state.notify.outlet().is_none() {
        return Err(ApiError::not_found(NO_WEBHOOK));
    }
    if !state.notify.may_send_summary() {
        return Err(too_soon("summary", SUMMARY_GAP.as_secs()));
    }
    let reporter = Reporter {
        notify: state.notify.clone(),
        history: state.history.clone(),
        settings: state.settings.clone(),
        usage: state.usage,
        sensors: state.configured.iter().map(|p| p.sensor).collect(),
        latest: state.latest.clone(),
    };
    reporter.send_summary().await.map_err(ApiError::history)?;
    Ok(Json(Sent { sent: true }))
}
