//! Reading faster for a while (ADR 0014): `GET /api/boost` says whether the
//! box is, and `POST /api/boost` asks it to, with `{"reason": "pump",
//! "for_s": 900}`. Both fields may be left out. A request replaces the
//! earlier one with the same reason; `for_s: 0` ends it.

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::Json;
use serde::Deserialize;

use super::error::ApiError;
use super::ApiState;
use crate::boost::{plain_reason, View, DEFAULT_FOR, DEFAULT_REASON, MAX_FOR, MAX_REASONS};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    reason: Option<String>,
    for_s: Option<u64>,
}

pub(super) async fn show(State(state): State<ApiState>) -> Json<View> {
    Json(state.boost.view())
}

pub(super) async fn ask(State(state): State<ApiState>, body: Bytes) -> Result<Json<View>, ApiError> {
    let asked = if body.iter().all(u8::is_ascii_whitespace) {
        Asked {
            reason: None,
            for_s: None,
        }
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            ApiError::bad_request(format!(
                "the body must be JSON like {{\"reason\": \"pump\", \"for_s\": 900}}; both may be left out: {e}"
            ))
        })?
    };
    let reason = asked.reason.as_deref().unwrap_or(DEFAULT_REASON);
    if !plain_reason(reason) {
        return Err(ApiError::bad_request(
            "reason must be a short name in lower-case letters, digits, - and _, like \"pump\"",
        ));
    }
    let length = asked.for_s.map_or(DEFAULT_FOR, Duration::from_secs);
    if length > MAX_FOR {
        return Err(ApiError::bad_request(format!(
            "for_s must be between 0 and {} (an hour); ask again before it ends to carry on",
            MAX_FOR.as_secs()
        )));
    }
    if !state.boost.request(reason, length, state.now()) {
        return Err(ApiError::busy(format!(
            "the box is already reading fast for {MAX_REASONS} reasons; reuse one of them"
        )));
    }
    tracing::info!(reason, for_s = length.as_secs(), "asked to read faster");
    Ok(Json(state.boost.view()))
}
