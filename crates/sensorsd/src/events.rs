//! What happened around the tank, for the charts to shade behind their
//! lines: when the grow light was on, when the pump ran. The box doesn't know
//! any of that. A system that does (seedypod core, first) serves it as
//! `GET /api/events`, and the box pulls from each configured source when a
//! chart asks, merges the answers, and serves them on its own API in the same
//! shape (ADR 0009). The browser never talks to the other system, and never
//! sees its token.
//!
//! **Never in the way.** Nothing here touches the probes or the bus, and
//! nothing is fetched unless a request for events arrives. A source that is
//! down, slow or wrong yields no events and a note for the health endpoint,
//! never an error: a chart without shading is still the chart.
//!
//! **Little traffic.** Each source keeps the last answer it gave for
//! [`CACHE`]; a request inside that answer's span is served from it. One
//! request at a time goes to a source, with at least [`MIN_GAP`] between
//! two, however many pages ask and whatever spans they ask for: the
//! endpoint needs no login, so it mustn't be a way to make the box hammer
//! another machine.
//!
//! **What comes back is checked**, since it is drawn on the page: at most
//! [`MAX_EVENTS`] events a source, kinds that are plain identifiers, levels
//! within 0 to 1, short labels, nothing that ends before it starts.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::config::{publisher_url, EventSourceConfig, Token};

/// How long a source's answer is served again without asking.
pub const CACHE: Duration = Duration::from_secs(60);
/// How old an answer may be and still stand in for a source that doesn't answer.
pub const STALE: Duration = Duration::from_secs(3600);
/// The least time between two requests to one source.
pub const MIN_GAP: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
/// The most of a reply that is read, and the most events kept from one source.
const MAX_REPLY: usize = 2 * 1024 * 1024;
pub const MAX_EVENTS: usize = 5000;
const MAX_LABEL_CHARS: usize = 80;

/// One interval: the grow light on, the pump running. `end` is `None` while
/// it is still going. The bounds are the event's own, not clipped to the
/// span that was asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub kind: String,
    pub start: DateTime<Utc>,
    pub end: Option<DateTime<Utc>>,
    /// 0 to 1: the light's brightness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The agreed reply, from a source and from the box alike.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub kinds: Vec<String>,
    pub events: Vec<Event>,
    #[serde(default)]
    pub truncated: bool,
}

/// How a source is doing, for the health endpoint. Never its token.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceStatus {
    pub name: String,
    /// `idle` before the first request, then `ok` or `failing`.
    pub state: &'static str,
    pub last_success: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

struct Answer {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    at: Instant,
    kinds: Vec<String>,
    events: Vec<Event>,
    truncated: bool,
}

#[derive(Default)]
struct Standing {
    answer: Option<Answer>,
    asked: Option<Instant>,
    last_success: Option<DateTime<Utc>>,
    last_error: Option<String>,
}

struct Source {
    name: String,
    endpoint: reqwest::Url,
    token: Token,
    kinds: Option<Vec<String>>,
    client: reqwest::Client,
    standing: Mutex<Standing>,
    /// Held while a request to the source is in flight.
    flight: tokio::sync::Mutex<()>,
}

/// The configured sources. A cheap clone of one shared set.
#[derive(Clone, Default)]
pub struct Events(Arc<Vec<Source>>);

fn plain_kind(kind: &str) -> bool {
    !kind.is_empty()
        && kind.len() <= 32
        && kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

impl Events {
    /// A source whose client can't be built is logged and left out: the
    /// charts go unshaded, and nothing else depends on it.
    pub fn new(configs: &[EventSourceConfig]) -> Self {
        let sources = configs
            .iter()
            .filter_map(|config| match Source::new(config) {
                Ok(source) => Some(source),
                Err(e) => {
                    tracing::error!(source = config.name, "event source can't be used: {e:#}");
                    None
                }
            })
            .collect();
        Self(Arc::new(sources))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every source's events overlapping `from <= t < to`, merged and sorted
    /// by start, then kind. `kinds` narrows the answer; `None` is every kind.
    pub async fn between(&self, from: DateTime<Utc>, to: DateTime<Utc>, kinds: Option<&[String]>) -> Reply {
        let wanted = |kind: &str| kinds.is_none_or(|kinds| kinds.iter().any(|k| k == kind));
        let mut reply = Reply {
            from,
            to,
            kinds: Vec::new(),
            events: Vec::new(),
            truncated: false,
        };
        for source in self.0.iter() {
            let Some((kinds, events, truncated)) = source.between(from, to).await else {
                continue;
            };
            reply.kinds.extend(kinds.into_iter().filter(|k| wanted(k)));
            reply
                .events
                .extend(events.into_iter().filter(|e| wanted(&e.kind)));
            reply.truncated |= truncated;
        }
        reply.kinds.sort();
        reply.kinds.dedup();
        reply
            .events
            .sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.kind.cmp(&b.kind)));
        reply
    }

    pub fn status(&self) -> Vec<SourceStatus> {
        self.0
            .iter()
            .map(|source| {
                let standing = source.standing.lock().unwrap_or_else(|e| e.into_inner());
                SourceStatus {
                    name: source.name.clone(),
                    state: match (&standing.last_error, &standing.asked) {
                        (Some(_), _) => "failing",
                        (None, Some(_)) => "ok",
                        (None, None) => "idle",
                    },
                    last_success: standing.last_success,
                    last_error: standing.last_error.clone(),
                }
            })
            .collect()
    }
}

impl Source {
    fn new(config: &EventSourceConfig) -> anyhow::Result<Self> {
        let mut endpoint = publisher_url(&config.url).map_err(|why| anyhow::anyhow!("url {why}"))?;
        // Onto whatever path the base has, with or without a trailing slash.
        if let Ok(mut path) = endpoint.path_segments_mut() {
            path.pop_if_empty().extend(["api", "events"]);
        }
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .dns_resolver(crate::addresses::resolver())
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        Ok(Self {
            name: config.name.clone(),
            endpoint,
            token: config.token.clone(),
            kinds: config.kinds.clone(),
            client,
            standing: Mutex::default(),
            flight: tokio::sync::Mutex::default(),
        })
    }

    /// What the last answer has for the span, if it is fresh and covers it.
    /// `stale` settles for an answer up to [`STALE`] old, for when the source
    /// can't be asked; never for one that covers only part of the span, which
    /// would shade a chart as if nothing had happened in the rest.
    fn held(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        stale: bool,
    ) -> Option<(Vec<String>, Vec<Event>, bool)> {
        let standing = self.standing.lock().unwrap_or_else(|e| e.into_inner());
        let answer = standing.answer.as_ref()?;
        let slack = chrono::TimeDelta::from_std(CACHE).unwrap_or_default();
        let age = answer.at.elapsed();
        let covers = answer.from <= from
            && to <= answer.to + slack + chrono::TimeDelta::from_std(age).unwrap_or_default();
        if !(covers && (age < CACHE || stale && age < STALE)) {
            return None;
        }
        let events = answer
            .events
            .iter()
            .filter(|e| e.start < to && e.end.is_none_or(|end| end > from))
            .cloned()
            .collect();
        Some((answer.kinds.clone(), events, answer.truncated))
    }

    async fn between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Option<(Vec<String>, Vec<Event>, bool)> {
        if let Some(held) = self.held(from, to, false) {
            return Some(held);
        }
        let _flight = self.flight.lock().await;
        // Whoever held the flight may have fetched just this.
        if let Some(held) = self.held(from, to, false) {
            return Some(held);
        }
        {
            let mut standing = self.standing.lock().unwrap_or_else(|e| e.into_inner());
            if standing.asked.is_some_and(|at| at.elapsed() < MIN_GAP) {
                drop(standing);
                return self.held(from, to, true);
            }
            standing.asked = Some(Instant::now());
        }
        let fetched = self.fetch(from, to).await;
        let mut standing = self.standing.lock().unwrap_or_else(|e| e.into_inner());
        match fetched {
            Ok(reply) => {
                if standing.last_error.take().is_some() {
                    tracing::info!(source = self.name, "event source is answering again");
                }
                standing.last_success = Some(Utc::now());
                standing.answer = Some(Answer {
                    from,
                    to,
                    at: Instant::now(),
                    kinds: reply.kinds,
                    events: reply.events,
                    truncated: reply.truncated,
                });
            }
            Err(why) => {
                // Once per change, not once per chart, while a source stays down.
                if standing.last_error.as_deref() != Some(&why) {
                    tracing::warn!(
                        source = self.name,
                        error = why,
                        "event source didn't answer; charts go unshaded"
                    );
                }
                standing.last_error = Some(why);
            }
        }
        drop(standing);
        self.held(from, to, true)
    }

    /// One request. The error is for a person, and never holds the token.
    async fn fetch(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Reply, String> {
        let stamp = |t: DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut query = vec![("from", stamp(from)), ("to", stamp(to))];
        if let Some(kinds) = &self.kinds {
            query.push(("kinds", kinds.join(",")));
        }
        let response = self
            .client
            .get(self.endpoint.clone())
            .query(&query)
            .bearer_auth(self.token.expose())
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "it didn't answer in time".to_owned()
                } else if e.is_connect() {
                    "it can't be reached; check the url and that it is running".to_owned()
                } else {
                    "the request failed".to_owned()
                }
            })?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err("it refused the token (401); check the token".to_owned());
        }
        if !status.is_success() {
            return Err(format!("it answered {}", status.as_u16()));
        }
        let mut body = Vec::new();
        let mut response = response;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "its answer was cut short".to_owned())?
        {
            if body.len() + chunk.len() > MAX_REPLY {
                return Err("its answer is too large".to_owned());
            }
            body.extend_from_slice(&chunk);
        }
        let mut reply: Reply = serde_json::from_slice(&body)
            .map_err(|_| "its answer isn't the events reply the box expects; check the url".to_owned())?;
        reply.kinds.retain(|kind| plain_kind(kind));
        reply
            .events
            .retain(|e| plain_kind(&e.kind) && e.end.is_none_or(|end| end >= e.start));
        if reply.events.len() > MAX_EVENTS {
            // The newest are the ones a chart ending now shows.
            reply.events.sort_by_key(|e| e.start);
            let extra = reply.events.len() - MAX_EVENTS;
            reply.events.drain(..extra);
            reply.truncated = true;
        }
        for event in &mut reply.events {
            event.level = event.level.filter(|l| l.is_finite()).map(|l| l.clamp(0.0, 1.0));
            if let Some(label) = &mut event.label {
                *label = label
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_LABEL_CHARS)
                    .collect();
            }
        }
        Ok(reply)
    }
}
