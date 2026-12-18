//! The box on its LAN: the pull API of ADR 0005, the calibration API, and the
//! one static page that uses both. Everything is under `/api/` as JSON, with
//! timestamps in RFC 3339 UTC and errors as `{"error": <code>, "message": …}`.
//!
//! **Trust.** There is no authentication: whoever is on the LAN may read the
//! box and calibrate it, as with seedypod itself. What is kept out is other
//! web pages. Every `POST` must carry `Content-Type: application/json`, which
//! a browser only sends cross-origin after a preflight, and no CORS headers
//! are ever sent, so the preflight fails. The page forbids being framed.
//!
//! **The bus.** Reading never depends on this module. Handlers reach the
//! circuits only through [`ProbeHandle`], and one at a time ([`ApiState::bus`]),
//! so however hard the API is called the reading loop waits behind at most
//! one of its commands. A caller that would wait longer than [`BUSY_WAIT`]
//! is told the box is busy.
//!
//! Current readings come from the sampler's [`Latest`]; history queries that
//! can be long run on the blocking pool.

mod calibration;
mod error;
mod health;
mod history;
mod readings;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, Request};
use axum::http::header::{self, HeaderValue};
use axum::http::Method;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, Utc};
use tokio::sync::{watch, Mutex, MutexGuard};

use crate::config::{Config, ProbeConfig};
use crate::history::History;
use crate::probes::ProbeHandle;
use crate::reading::SensorKind;
use crate::sampler::Latest;

use error::ApiError;

const PAGE: &str = include_str!("../../assets/index.html");

/// How long a request waits for another request's turn on the bus. Each
/// turn can itself sit behind a round of readings, a few seconds long.
const BUSY_WAIT: Duration = Duration::from_secs(10);

/// The largest body a calibration takes; it is one number.
const MAX_BODY: usize = 4096;

/// What the health endpoint reports for the publishers: a cheap snapshot, as JSON.
pub type PublisherStatus = Arc<dyn Fn() -> serde_json::Value + Send + Sync>;

#[derive(Clone)]
pub struct ApiState {
    history: History,
    latest: watch::Receiver<Latest>,
    probes: ProbeHandle,
    configured: Arc<[ProbeConfig]>,
    interval: Duration,
    started: Instant,
    bus: Arc<Mutex<()>>,
    clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    publishers: Option<PublisherStatus>,
}

impl ApiState {
    pub fn new(
        config: &Config,
        history: History,
        latest: watch::Receiver<Latest>,
        probes: ProbeHandle,
    ) -> Self {
        Self {
            history,
            latest,
            probes,
            configured: config.probes.as_slice().into(),
            interval: config.interval(),
            started: Instant::now(),
            bus: Arc::default(),
            clock: Arc::new(Utc::now),
            publishers: None,
        }
    }

    /// Have the health endpoint include the publishers' state.
    pub fn with_publishers(mut self, status: PublisherStatus) -> Self {
        self.publishers = Some(status);
        self
    }

    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// The sensor a path segment names, if this box has that probe.
    fn sensor(&self, name: &str) -> Result<SensorKind, ApiError> {
        self.configured
            .iter()
            .map(|p| p.sensor)
            .find(|s| s.as_str() == name)
            .ok_or_else(|| {
                let have: Vec<_> = self.configured.iter().map(|p| p.sensor.as_str()).collect();
                ApiError::not_found(format!(
                    "this box has no \"{name}\" probe; it has: {}",
                    have.join(", ")
                ))
            })
    }

    /// This request's turn at the circuits.
    async fn bus(&self) -> Result<MutexGuard<'_, ()>, ApiError> {
        tokio::time::timeout(BUSY_WAIT, self.bus.lock())
            .await
            .map_err(|_| {
                ApiError::busy(
                    "the probes are busy with another reading or calibration; try again in a few seconds",
                )
            })
    }
}

/// Serve the page and the API on `listen` until `shutdown` resolves. An
/// address that can't be bound is logged and nothing more: the box reads
/// without its page.
pub async fn serve(listen: SocketAddr, state: ApiState, shutdown: impl Future<Output = ()> + Send + 'static) {
    let listener = match tokio::net::TcpListener::bind(listen).await {
        Ok(listener) => listener,
        Err(e) => {
            tracing::error!(%listen, error = %e, "can't listen: the local page and API are off, readings carry on");
            return;
        }
    };
    tracing::info!(%listen, "serving the local page and API");
    if let Err(e) = axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown)
        .await
    {
        tracing::error!(error = %e, "the local page and API stopped");
    }
}

pub fn router(state: ApiState) -> Router {
    let api = Router::new()
        .route("/readings", get(readings::current))
        .route("/readings/{sensor}", get(readings::one))
        .route("/readings/{sensor}/read", post(readings::read_now))
        .route("/history/{sensor}", get(history::raw))
        .route("/history/{sensor}/buckets", get(history::buckets))
        .route("/calibration", get(calibration::all))
        .route("/calibration/{sensor}", get(calibration::one))
        .route("/calibration/{sensor}/{point}", post(calibration::calibrate))
        .route("/health", get(health::health))
        .fallback(no_such_endpoint)
        .method_not_allowed_fallback(wrong_method)
        .layer(middleware::from_fn(json_posts_only))
        .layer(DefaultBodyLimit::max(MAX_BODY));
    Router::new()
        .route("/", get(page))
        .nest("/api", api)
        .fallback(no_such_endpoint)
        .with_state(state)
}

async fn page() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            // Everything is inline and talks only to this box; no other page may frame it.
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; \
                 connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
        ],
        PAGE,
    )
        .into_response()
}

async fn no_such_endpoint() -> ApiError {
    ApiError::not_found("no such endpoint; the API is under /api/: readings, history, calibration, health")
}

async fn wrong_method() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "this endpoint doesn't take that method",
    )
}

/// The cross-origin guard in the module doc, and no caching of live data.
async fn json_posts_only(request: Request, next: Next) -> Response {
    if request.method() == Method::POST && !is_json(request.headers().get(header::CONTENT_TYPE)) {
        return ApiError::new(
            axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "send this request with Content-Type: application/json",
        )
        .into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn is_json(content_type: Option<&HeaderValue>) -> bool {
    content_type
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

/// A history call that can be long, off the async workers.
async fn blocking<T: Send + 'static>(
    call: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    match tokio::task::spawn_blocking(call).await {
        Ok(result) => result.map_err(ApiError::history),
        Err(e) => Err(ApiError::history(anyhow::anyhow!(e))),
    }
}
