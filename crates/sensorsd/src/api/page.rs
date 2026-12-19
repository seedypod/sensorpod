//! The local page: static files built into the binary, so the box serves all
//! of it with no network (ADR 0001). There is no build step; what is in
//! `assets/` is what the browser gets. Third-party files are under
//! `assets/vendor/`, each beside its licence (docs/third-party.md).

use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use axum::extract::Path;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::no_such_endpoint;

struct Asset {
    /// Under `/assets/`; the page itself has none.
    path: &'static str,
    mime: &'static str,
    body: &'static [u8],
}

macro_rules! asset {
    ($path:literal, $mime:literal) => {
        Asset {
            path: $path,
            mime: $mime,
            body: include_bytes!(concat!("../../assets/", $path)),
        }
    };
}

static PAGE: Asset = Asset {
    path: "",
    mime: "text/html; charset=utf-8",
    body: include_bytes!("../../assets/index.html"),
};

static ASSETS: &[Asset] = &[
    asset!("app.css", "text/css; charset=utf-8"),
    asset!("app.js", "text/javascript; charset=utf-8"),
    asset!("util.js", "text/javascript; charset=utf-8"),
    asset!("chart.js", "text/javascript; charset=utf-8"),
    asset!("chart-svg.js", "text/javascript; charset=utf-8"),
    asset!("chart-gl.js", "text/javascript; charset=utf-8"),
    asset!("calibrate.js", "text/javascript; charset=utf-8"),
    asset!("settings.js", "text/javascript; charset=utf-8"),
    asset!("backup.js", "text/javascript; charset=utf-8"),
    asset!("notify.js", "text/javascript; charset=utf-8"),
    asset!("update.js", "text/javascript; charset=utf-8"),
    asset!("api.js", "text/javascript; charset=utf-8"),
    asset!("logo.png", "image/png"),
    asset!("splash.png", "image/png"),
    asset!(
        "vendor/three/three.module.min.js",
        "text/javascript; charset=utf-8"
    ),
    asset!(
        "vendor/fonts/hanken-grotesk-latin-wght-normal.woff2",
        "font/woff2"
    ),
    asset!("vendor/fonts/ibm-plex-mono-latin-400-normal.woff2", "font/woff2"),
    asset!("vendor/fonts/ibm-plex-mono-latin-500-normal.woff2", "font/woff2"),
];

/// Everything comes from this box and nothing is inline; no other page may frame it.
const POLICY: &str = "default-src 'none'; style-src 'self'; script-src 'self'; font-src 'self'; \
                      connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; \
                      frame-ancestors 'none'";

pub(super) async fn page(headers: HeaderMap) -> Response {
    let mut response = serve(&PAGE, &headers);
    response
        .headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    response
}

pub(super) async fn asset(Path(path): Path<String>, headers: HeaderMap) -> Response {
    match ASSETS.iter().find(|asset| asset.path == path) {
        Some(asset) => serve(asset, &headers),
        None => no_such_endpoint().await.into_response(),
    }
}

/// A file with the tag of this build's copy of it. The browser keeps the file
/// but asks each time whether it still stands (`no-cache`), so an upgraded box
/// is never shown through an old script, and an unchanged file costs a `304`.
fn serve(asset: &Asset, headers: &HeaderMap) -> Response {
    let tag = tag(asset);
    let fixed = [
        (header::ETAG, tag.as_str()),
        (header::CACHE_CONTROL, "no-cache"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    let has_it = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|sent| sent.split(',').any(|one| one.trim() == tag));
    if has_it {
        return (StatusCode::NOT_MODIFIED, fixed).into_response();
    }
    (fixed, [(header::CONTENT_TYPE, asset.mime)], asset.body).into_response()
}

/// Version and a hash of the bytes, worked out once per file.
fn tag(asset: &Asset) -> &'static String {
    static TAGS: OnceLock<Vec<String>> = OnceLock::new();
    let tags = TAGS.get_or_init(|| {
        std::iter::once(&PAGE)
            .chain(ASSETS)
            .map(|asset| {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                asset.body.hash(&mut hasher);
                format!("\"{}-{:016x}\"", env!("CARGO_PKG_VERSION"), hasher.finish())
            })
            .collect()
    });
    let index = ASSETS
        .iter()
        .position(|other| std::ptr::eq(other, asset))
        .map_or(0, |i| i + 1);
    &tags[index]
}

/// The files the page is made of, for the tests: path under `/assets/`, type, bytes.
#[cfg(test)]
pub(super) fn files() -> impl Iterator<Item = (&'static str, &'static str, &'static [u8])> {
    ASSETS.iter().map(|asset| (asset.path, asset.mime, asset.body))
}
