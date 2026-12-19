//! The settings the page may change, and everything it may only look at
//! (ADR 0010).
//!
//! `GET /api/settings` gives the box's name, reading interval and target
//! ranges as they are in effect, which of them were changed from the page,
//! what the config file says, the limits a change is checked against, and a
//! `version`. `PUT /api/settings` takes the fields to change with the
//! `version` they were loaded at; a field left out is left alone and `null`
//! puts one back to the config file's value. The box checks the whole
//! change, keeps it, puts it into effect at once and answers with the
//! settings as they now are; or it changes nothing and says why: `409 stale`
//! when the version has moved on, `422 invalid_settings` with a message per
//! field.
//!
//! What can't be changed here is listed under `file_only`, as the config
//! file has it: probes, history, publishers, event sources, where the API
//! listens. A publisher's or a source's token is never among it.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::{json, Value};

use super::error::ApiError;
use super::ApiState;
use crate::config::{Config, PublisherConfig};
use crate::settings::{Change, SaveError, View};

#[derive(Serialize)]
pub(super) struct Shown {
    #[serde(flatten)]
    view: View,
    /// Set in the config file and nowhere else.
    file_only: Value,
}

/// What the page shows as "file only". Names and addresses; never a token.
pub(super) fn file_only(config: &Config) -> Value {
    json!({
        "path": config.origin.as_ref().map(|origin| origin.path.display().to_string()),
        "listen": config.api.listen.to_string(),
        "usage": config.usage,
        "slack": config.notify.slack.as_ref().map(|slack| json!({"daily": slack.daily})),
        "probes": config.probes.iter().map(|p| json!({"sensor": p.sensor, "address": p.address})).collect::<Vec<_>>(),
        "history": {"retention_days": config.history.retention_days},
        "publishers": config.publishers.iter().map(|p| match p {
            PublisherConfig::Seedypod(p) => json!({"name": p.name, "kind": "seedypod", "url": p.url}),
        }).collect::<Vec<_>>(),
        "events": config.events.iter().map(|s| json!({"name": s.name, "url": s.url, "kinds": s.kinds})).collect::<Vec<_>>(),
    })
}

impl ApiState {
    fn shown(&self, view: View) -> Shown {
        Shown {
            view,
            file_only: (*self.file_only).clone(),
        }
    }
}

pub(super) async fn show(State(state): State<ApiState>) -> Json<Shown> {
    Json(state.shown(state.settings.view()))
}

pub(super) async fn change(State(state): State<ApiState>, body: Result<Bytes, BytesRejection>) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(e) => return ApiError::bad_request(format!("the body can't be read: {e}")).into_response(),
    };
    let change: Change = match serde_json::from_slice(&body) {
        Ok(change) => change,
        Err(e) => {
            return ApiError::bad_request(format!(
                "the body must be JSON with the version from GET /api/settings and the settings to change, \
                 like {{\"version\": \"…\", \"interval_s\": 300}}; only name, interval_s and targets can be \
                 changed here: {e}"
            ))
            .into_response()
        }
    };
    let before = state.settings.interval().get();
    // The save writes and syncs a file on the SD card.
    let settings = state.settings.clone();
    let saved = match tokio::task::spawn_blocking(move || settings.save(change)).await {
        Ok(saved) => saved,
        Err(e) => Err(SaveError::Failed(format!("the save stopped unexpectedly ({e})"))),
    };
    match saved {
        Ok(view) => {
            let interval_s = view.values.interval_s;
            if interval_s != before {
                // So charts can tell a gap from readings that are simply further apart from here on.
                if let Err(e) = state.history.record_interval(state.now(), interval_s) {
                    tracing::warn!("noting the new reading interval in the history: {e:#}");
                }
            }
            tracing::info!(
                name = view.values.name,
                interval_s,
                from_page = view.from_page.join(","),
                "settings changed from the page"
            );
            Json(state.shown(view)).into_response()
        }
        Err(SaveError::Stale(now)) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "stale",
                "message": "The settings were changed somewhere else since this page loaded them, so nothing was saved. \
                            They are shown as they are now; make the change again.",
                "settings": state.shown(*now),
            })),
        )
            .into_response(),
        Err(SaveError::Invalid(fields)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": "invalid_settings",
                "message": "Nothing was saved: some values can't be used.",
                "fields": fields,
            })),
        )
            .into_response(),
        Err(SaveError::Failed(why)) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "settings_failed", why).into_response()
        }
    }
}
