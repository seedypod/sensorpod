//! Every failure the API answers with: a status, a stable code for programs
//! and a message for the person at the tank.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ezo::EzoError;
use serde_json::json;

use crate::probes::ProbeError;

#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "busy", message)
    }

    /// A calibration step asked for before the one it depends on.
    pub fn out_of_order(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "out_of_order", message)
    }

    pub fn history(e: anyhow::Error) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "history_failed",
            format!("the box couldn't read its history: {e:#}"),
        )
    }

    /// 502 when the circuit or the bus gave a wrong answer or none, 503 when
    /// waiting and asking again can help.
    pub fn probe(e: &ProbeError) -> Self {
        let sensor = e.sensor().as_str();
        match e {
            ProbeError::NotConfigured(_) => Self::not_found(format!("this box has {e}")),
            ProbeError::Stopped(_) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "probe_unavailable",
                "the box has stopped talking to its probes; restart it (sudo systemctl restart sensorsd)",
            ),
            ProbeError::Ezo { source, .. } => match source {
                EzoError::Calibration(why) => Self::bad_request(why.clone()),
                EzoError::Import(why) => Self::bad_request(why.clone()),
                EzoError::StillProcessing => Self::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "probe_unavailable",
                    format!("the {sensor} circuit was still busy when asked; try again in a few seconds"),
                ),
                EzoError::Bus(_) => Self::new(
                    StatusCode::BAD_GATEWAY,
                    "probe_unavailable",
                    format!(
                        "the {sensor} circuit isn't answering ({source}); check that it's seated on the \
                         shield and in I²C mode (its LED is blue)"
                    ),
                ),
                _ => Self::new(
                    StatusCode::BAD_GATEWAY,
                    "probe_unavailable",
                    format!("the {sensor} circuit gave an answer the box can't use ({source}); try again"),
                ),
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"error": self.code, "message": self.message})),
        )
            .into_response()
    }
}
