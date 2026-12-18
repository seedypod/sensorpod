//! Self-update, as the page's Software card uses it (ADR 0007): what build this is and what
//! the channel offers, and two requests, to check and to install. Neither takes a body that
//! means anything: the channel is the config's and the source is the helper's, so the most
//! anyone on the LAN can cause is the official build for the configured channel being
//! installed. The work is the root helper's; these handlers only leave it a request and
//! read back what it wrote, and never touch the probes.

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;

use super::error::ApiError;
use super::ApiState;
use crate::update::{Info, Refused};

fn refused(e: Refused) -> ApiError {
    match e {
        Refused::Unavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "update_unavailable",
            e.to_string(),
        ),
        Refused::Busy => ApiError::busy(format!("{e}; watch GET /api/update for how it ends")),
        Refused::Io(_) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "update_failed", e.to_string()),
    }
}

async fn info(state: &ApiState) -> Result<Json<Info>, ApiError> {
    let updater = state.updater.clone();
    let now = state.now();
    match tokio::task::spawn_blocking(move || updater.info(now)).await {
        Ok(info) => Ok(Json(info)),
        Err(e) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "update_failed",
            format!("the box couldn't read its update state: {e}"),
        )),
    }
}

pub(super) async fn status(State(state): State<ApiState>) -> Result<Json<Info>, ApiError> {
    info(&state).await
}

/// `202`: the request is with the helper, and the answer shows on `GET /api/update`.
pub(super) async fn check(State(state): State<ApiState>) -> Result<(StatusCode, Json<Info>), ApiError> {
    state.updater.request_check(state.now()).map_err(refused)?;
    Ok((StatusCode::ACCEPTED, info(&state).await?))
}

pub(super) async fn start(State(state): State<ApiState>) -> Result<(StatusCode, Json<Info>), ApiError> {
    state.updater.request_start(state.now()).map_err(refused)?;
    Ok((StatusCode::ACCEPTED, info(&state).await?))
}
