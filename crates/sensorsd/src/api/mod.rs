//! The box on its LAN: the pull API of ADR 0005, the calibration API, and the
//! static page that uses both. Everything is under `/api/` as JSON, with
//! timestamps in RFC 3339 UTC and errors as `{"error": <code>, "message": …}`.
//!
//! **Trust.** There is no authentication: whoever is on the LAN may read the
//! box and calibrate it, as with seedypod itself, and may have it install the
//! official build for its configured channel and nothing else (ADR 0011). Two things keep a web page
//! from somewhere else, open in a browser on the LAN, from doing the same:
//!
//! - *Cross-origin forms and fetches.* Every write (anything but `GET` and
//!   `HEAD`) must carry `Content-Type: application/json`, which a browser
//!   only sends cross-origin after a preflight, and no CORS headers are ever
//!   sent, so the preflight fails. A write that says it comes from another
//!   origin (`Origin`, `Sec-Fetch-Site`) is refused outright (ADR 0010).
//! - *DNS rebinding*, where a page's own domain is re-pointed at the box so
//!   its requests count as same-origin. Such a request still names that
//!   domain in `Host`, so every request must come under a name the box goes
//!   by ([`Hosts`]); any other gets `421`.
//!
//! The page forbids being framed and loads nothing from anywhere else. None of this is a defence against a person
//! or a program on the LAN, which can send whatever headers it likes.
//!
//! **The bus.** Reading never depends on this module. Handlers reach the
//! circuits only through [`ProbeHandle`], and one at a time ([`ApiState::bus`]),
//! so however hard the API is called the reading loop waits behind at most
//! one of its commands. A caller that would wait longer than [`BUSY_WAIT`]
//! is told the box is busy.
//!
//! Current readings come from the sampler's [`Latest`]; history queries that
//! can be long run on the blocking pool.

mod backup;
mod boost;
mod calibration;
mod error;
mod events;
mod health;
mod history;
mod live;
mod login;
mod notify;
mod page;
mod readings;
mod settings;
mod snapshots;
#[cfg(test)]
mod tests;
mod update;

use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::uri::Authority;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, Utc};
use tokio::sync::{watch, Mutex, MutexGuard};

use crate::boost::Boost;
use crate::config::{Config, ProbeConfig, Usage};
use crate::events::Events;
use crate::history::History;
use crate::notify::Notify;
use crate::probes::{KernelTimeSync, ProbeHandle, TimeSync};
use crate::reading::SensorKind;
use crate::sampler::Latest;
use crate::settings::Settings;
use crate::update::{Paths, Updater};
use crate::water::Water;

use error::ApiError;

/// How long a request waits for another request's turn on the bus. Each
/// turn can itself sit behind a round of readings, a few seconds long.
const BUSY_WAIT: Duration = Duration::from_secs(10);

/// The largest body a calibration takes; it is one number. A backup being restored has its own.
const MAX_BODY: usize = 4096;

/// What the health endpoint reports for the publishers: a cheap snapshot, as JSON.
pub type PublisherStatus = Arc<dyn Fn() -> serde_json::Value + Send + Sync>;

/// The names the box goes by, lower case: `localhost`, its hostname with and
/// without `.local`, and `[api] allowed_hosts`. An IP address needs no entry:
/// no domain can be re-pointed to make a browser send one.
#[derive(Clone)]
struct Hosts(Arc<[String]>);

impl Hosts {
    fn new(hostname: Option<String>, configured: &[String]) -> Self {
        let tidy = |name: &str| name.trim().trim_end_matches('.').to_ascii_lowercase();
        let mut names = vec!["localhost".to_owned()];
        if let Some(name) = hostname.as_deref().map(tidy).filter(|name| !name.is_empty()) {
            if !name.ends_with(".local") {
                names.push(format!("{name}.local"));
            }
            names.push(name);
        }
        names.extend(configured.iter().map(|name| tidy(name)));
        Self(names.into())
    }

    /// Whether a `Host` header (or a request target's authority) names the
    /// box, with any port.
    fn allows(&self, authority: &str) -> bool {
        let Ok(authority) = authority.parse::<Authority>() else {
            return false;
        };
        if authority.as_str().contains('@') {
            return false;
        }
        let host = authority.host();
        if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            return v6.parse::<Ipv6Addr>().is_ok();
        }
        let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
        host.parse::<Ipv4Addr>().is_ok() || self.0.contains(&host)
    }
}

/// As the display finds it (`display::hostname`).
fn hostname() -> Option<String> {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .map(|name| name.trim().to_owned())
        .find(|name| !name.is_empty())
}

#[derive(Clone)]
pub struct ApiState {
    history: History,
    latest: watch::Receiver<Latest>,
    probes: ProbeHandle,
    configured: Arc<[ProbeConfig]>,
    /// The name, the reading interval and the targets, as they are now.
    settings: Settings,
    /// Whether the box is reading faster than that for a while, and why.
    boost: Boost,
    /// The last top-off the box noticed.
    water: Water,
    /// What the probes sit in.
    usage: Usage,
    /// The webhook messages go to, if any.
    notify: Notify,
    /// What the config file holds that the page may only look at.
    file_only: Arc<serde_json::Value>,
    /// How many points each circuit held when it was last asked, so the
    /// readings can say whether a probe is calibrated without asking it.
    cal_points: Arc<std::sync::Mutex<std::collections::HashMap<SensorKind, u8>>>,
    live: Arc<std::sync::Mutex<live::Live>>,
    events: Events,
    started: Instant,
    bus: Arc<Mutex<()>>,
    clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    synced: Arc<dyn Fn() -> bool + Send + Sync>,
    hosts: Hosts,
    publishers: Option<PublisherStatus>,
    updater: Updater,
}

impl ApiState {
    pub fn new(
        config: &Config,
        history: History,
        latest: watch::Receiver<Latest>,
        probes: ProbeHandle,
    ) -> Self {
        let settings = Settings::detached(config);
        Self {
            history,
            latest,
            probes,
            configured: config.probes.as_slice().into(),
            boost: Boost::new(settings.interval(), config.min_interval_s()),
            settings,
            water: Water::default(),
            usage: config.usage,
            notify: Notify::detached(config),
            file_only: Arc::new(settings::file_only(config)),
            cal_points: Arc::default(),
            live: Arc::default(),
            events: Events::new(&config.events),
            started: Instant::now(),
            bus: Arc::default(),
            clock: Arc::new(Utc::now),
            synced: Arc::new(|| KernelTimeSync.synchronized()),
            hosts: Hosts::new(hostname(), &config.api.allowed_hosts),
            publishers: None,
            updater: Updater::new(config.update, Paths::installed()),
        }
    }

    /// The box's side of self-update, for the daemon to run its checks.
    pub fn updater(&self) -> Updater {
        self.updater.clone()
    }

    /// Run on the settings the daemon keeps, so a change from the page lasts
    /// and reaches the reading loop.
    pub fn with_settings(mut self, settings: Settings) -> Self {
        self.settings = settings;
        self
    }

    /// Run on the requests for fast readings the reading loop follows.
    pub fn with_boost(mut self, boost: Boost) -> Self {
        self.boost = boost;
        self
    }

    /// Report the top-offs the daemon's watch finds.
    pub fn with_water(mut self, water: Water) -> Self {
        self.water = water;
        self
    }

    /// Send through the webhook the daemon keeps.
    pub fn with_notify(mut self, notify: Notify) -> Self {
        self.notify = notify;
        self
    }

    /// Have the health endpoint include the publishers' state.
    pub fn with_publishers(mut self, status: PublisherStatus) -> Self {
        self.publishers = Some(status);
        self
    }

    fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }

    /// Whether the clock has been set from the network since boot.
    fn clock_synchronized(&self) -> bool {
        (self.synced)()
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

/// Set by systemd to the unit's `RuntimeDirectory=`, `/run/sensorsd`.
const RUNTIME_DIRECTORY: &str = "RUNTIME_DIRECTORY";

/// Says where the API listens in `<dir>/listen`, as `0.0.0.0:80`, for the SSH
/// login banner: the config is the service's alone to read, and a login isn't
/// the service. World-readable whatever the unit's umask. Only ever a nicety,
/// so a failure is logged and nothing more.
fn announce(dir: &Path, listen: SocketAddr) {
    let file = dir.join("listen");
    let written = std::fs::write(
        &file,
        format!(
            "{listen}
"
        ),
    )
    .and_then(|()| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))?;
        }
        Ok(())
    });
    if let Err(e) = written {
        tracing::warn!(file = %file.display(), error = %e, "couldn't write where the API listens; the login banner assumes port 80");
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
    if let Some(dir) = std::env::var_os(RUNTIME_DIRECTORY) {
        announce(Path::new(&dir), listener.local_addr().unwrap_or(listen));
    }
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
        .route("/readings/{sensor}/live", post(live::watch))
        .route("/history/{sensor}", get(history::raw))
        .route("/history/{sensor}/buckets", get(history::buckets))
        .route("/history/clear", post(history::clear_all))
        .route("/history/{sensor}/clear", post(history::clear))
        .route("/calibration", get(calibration::all))
        .route("/calibration/{sensor}", get(calibration::one))
        .route("/calibration/{sensor}/done", post(live::done))
        .route("/calibration/{sensor}/{point}", post(calibration::calibrate))
        .route("/calibration/{sensor}/snapshots", get(snapshots::list))
        .route(
            "/calibration/{sensor}/snapshots/{id}/restore",
            post(snapshots::restore),
        )
        .route("/backup", get(backup::make))
        .route(
            "/backup/restore",
            post(backup::restore).layer(DefaultBodyLimit::max(backup::MAX_BODY)),
        )
        .route("/events", get(events::events))
        .route("/boost", get(boost::show).post(boost::ask))
        .route("/notify", get(notify::show).put(notify::change))
        .route("/notify/test", post(notify::test))
        .route("/summary", get(notify::summary))
        .route("/summary/send", post(notify::send))
        .route("/settings", get(settings::show).put(settings::change))
        .route("/health", get(health::health))
        .route("/login-summary", get(login::summary))
        .route("/update", get(update::status))
        .route("/update/check", post(update::check))
        .route("/update/start", post(update::start))
        .fallback(no_such_endpoint)
        .method_not_allowed_fallback(wrong_method)
        .layer(middleware::from_fn(json_posts_only))
        .layer(DefaultBodyLimit::max(MAX_BODY));
    Router::new()
        .route("/", get(page::page))
        .route("/assets/{*path}", get(page::asset))
        .nest("/api", api)
        .fallback(no_such_endpoint)
        .layer(middleware::from_fn_with_state(state.clone(), known_hosts_only))
        .with_state(state)
}

async fn no_such_endpoint() -> ApiError {
    ApiError::not_found(
        "no such endpoint; the API is under /api/: readings, history, calibration, backup, events, boost, notify, summary, settings, health, update",
    )
}

async fn wrong_method() -> ApiError {
    ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "this endpoint doesn't take that method",
    )
}

/// The rebinding guard in the module doc. The name is taken from `Host` and,
/// where the request target carries one (HTTP/2, a proxy's absolute form),
/// from there too; each one given must be the box's.
async fn known_hosts_only(State(state): State<ApiState>, request: Request, next: Next) -> Response {
    let header = request.headers().get(header::HOST).map(|v| v.to_str().ok());
    let target = request.uri().authority().map(|a| Some(a.as_str()));
    let mut given = header.iter().chain(&target);
    if (header.is_some() || target.is_some())
        && given.all(|name| name.is_some_and(|name| state.hosts.allows(name)))
    {
        return next.run(request).await;
    }
    let asked = match header.or(target) {
        Some(Some(name)) => format!("{name:?}"),
        Some(None) => "a name that can't be read".to_owned(),
        None => "nothing (the request has no Host header)".to_owned(),
    };
    ApiError::new(
        StatusCode::MISDIRECTED_REQUEST,
        "unknown_host",
        format!(
            "this box was asked for as {asked}, which isn't one of its names. It answers to its IP \
             address and to: {}. To use another name (your own DNS, a reverse proxy), add it to \
             allowed_hosts under [api] in the config and restart sensorsd.",
            state.hosts.0.join(", ")
        ),
    )
    .into_response()
}

/// The cross-origin guards in the module doc, and no caching of live data.
/// Anything that isn't a plain read (`GET`, `HEAD`) is a write here.
async fn json_posts_only(request: Request, next: Next) -> Response {
    let write = !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if write && !same_origin(request.headers()) {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "cross_origin",
            "this request comes from another site's page; the box only takes changes from its own page \
             or from a program on the network",
        )
        .into_response();
    }
    if write && !is_json(request.headers().get(header::CONTENT_TYPE)) {
        return ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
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

/// Whether a write may have come from the box's own page. A browser says
/// where a request comes from: `Sec-Fetch-Site` on every request it makes,
/// `Origin` on every cross-origin one and on same-origin writes. A request
/// that says it comes from another site is refused; one that says nothing is
/// a program, not a page, and is the LAN's to send.
fn same_origin(headers: &axum::http::HeaderMap) -> bool {
    let text = |name: &str| headers.get(name).map(|v| v.to_str().unwrap_or("\u{0}"));
    if text("sec-fetch-site").is_some_and(|site| site != "same-origin" && site != "none") {
        return false;
    }
    let Some(origin) = text("origin") else { return true };
    let host = text("host").unwrap_or_default();
    origin.split_once("://").is_some_and(|(scheme, authority)| {
        matches!(scheme, "http" | "https") && authority.eq_ignore_ascii_case(host)
    })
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
