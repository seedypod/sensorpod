//! Telling a person, beyond the page (ADR 0016): a message when a top-off
//! is noticed, another when it has settled with what to do about the water,
//! and a summary of the last 24 hours once a day. It goes to one webhook: a
//! Slack channel, a Discord channel, or any address that takes JSON. All of
//! it is opt-in: with no webhook nothing here sends, and the box needs no
//! way out of the LAN.
//!
//! **Where it is set.** From the page's Settings (`PUT /api/notify`), kept
//! in `notify.toml` beside the history, or in `[notify]` in the config file,
//! which the page's choice takes the place of. A change applies at once.
//!
//! **Never in the way.** Messages are composed and sent on tasks of their
//! own. A webhook that is down or slow costs the message, after
//! [`ATTEMPTS`] tries, and nothing else; the reading loop never hears of it.
//!
//! **The webhook is a secret.** Whoever has it can post to the channel. It
//! is never in a reply, a backup or the log: the API says only whether one
//! is set and the host it names, and an error from the HTTP client is
//! stripped of its URL before it is kept.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Local, NaiveTime, TimeDelta, TimeZone, Utc};
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};

use crate::advice::{self, advice, Advice};
use crate::config::{Config, NotifyKind, Target, Targets, Token, Usage};
use crate::history::History;
use crate::reading::{Quality, Reading, SensorKind};
use crate::sampler::Latest;
use crate::settings::Settings;
use crate::water::{Change, TopOff};

/// How many times a message is tried before it is dropped.
pub const ATTEMPTS: usize = 3;
/// The waits between tries.
const BACKOFF: [Duration; ATTEMPTS - 1] = [Duration::from_secs(10), Duration::from_secs(60)];
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// The least time between two summaries asked for through the API.
pub const SUMMARY_GAP: Duration = Duration::from_secs(60);
/// The least time between two test messages.
pub const TEST_GAP: Duration = Duration::from_secs(5);
/// What the summary looks back over.
pub const DAY: TimeDelta = TimeDelta::hours(24);
/// A daily summary is sent up to this long after its time, for a box that was busy or off at it.
const DAILY_GRACE: TimeDelta = TimeDelta::minutes(10);
/// The most Discord takes in one message.
const DISCORD_MAX_CHARS: usize = 2000;
/// A change over the day smaller than this reads as "steady": pH, mS/cm, °C.
const STEADY: [(SensorKind, f64); 3] = [
    (SensorKind::Ph, 0.05),
    (SensorKind::Ec, 0.025),
    (SensorKind::WaterTemp, 0.5),
];
/// The name a box without one goes by in a message.
const UNNAMED: &str = "Water sensors";
const FILE_NAME: &str = "notify.toml";

/// Where messages go: the kind of webhook, its address, and when the daily summary is sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Outlet {
    pub kind: NotifyKind,
    pub url: Token,
    pub daily: Option<NaiveTime>,
}

/// What the page chose, in place of the config file's.
#[derive(Debug, Clone, PartialEq)]
enum Chosen {
    Off,
    On(Outlet),
}

/// `notify.toml` as it is written and read.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    /// `off`, `slack`, `discord` or `custom`.
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daily: Option<String>,
}

/// A change from the page: `{"kind": "slack", "url": "https://…", "daily": "08:00"}`.
/// `kind` is `off`, `slack`, `discord`, `custom`, or `file` to go back to the
/// config file's. `url` left out keeps the address already set.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {
    pub kind: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub daily: Option<String>,
}

/// How delivery is doing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    /// `off` with no webhook; else `idle` before the first message, then `ok` or `failing`.
    pub state: &'static str,
    pub last_success: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

/// What the API says about it. Never the webhook's address.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    /// `slack`, `discord` or `custom`; `null` when nothing is sent.
    pub kind: Option<NotifyKind>,
    /// The host the webhook names, such as `hooks.slack.com`.
    pub host: Option<String>,
    /// The local time of the daily summary, `HH:MM`; `null` when there is none.
    pub daily: Option<String>,
    /// Whether this was chosen from the page; `false` when it is the config file's.
    pub from_page: bool,
    /// Whether the config file has a webhook to go back to.
    pub file: bool,
    #[serde(flatten)]
    pub status: Status,
}

struct Sent {
    last_success: Option<DateTime<Utc>>,
    last_error: Option<String>,
    any: bool,
}

struct Inner {
    /// `None` keeps a change in memory only (tests, a box with nowhere to write).
    path: Option<PathBuf>,
    file: Option<Outlet>,
    chosen: RwLock<Option<Chosen>>,
    client: reqwest::Client,
    backoff: [Duration; ATTEMPTS - 1],
    /// One message at a time, in the order they were sent.
    turn: tokio::sync::Mutex<()>,
    sent: Mutex<Sent>,
    asked: Mutex<Option<tokio::time::Instant>>,
    tested: Mutex<Option<tokio::time::Instant>>,
    /// Told when the outlet changes, for whoever times the daily summary.
    changed: watch::Sender<()>,
}

/// Where messages are handed over, and where the webhook is kept. A cheap clone.
#[derive(Clone)]
pub struct Notify(Arc<Inner>);

/// How a message is marked up for where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Slack,
    Discord,
    /// No markup, for a custom webhook and for the API.
    Plain,
}

impl Style {
    fn of(kind: NotifyKind) -> Self {
        match kind {
            NotifyKind::Slack => Style::Slack,
            NotifyKind::Discord => Style::Discord,
            NotifyKind::Custom => Style::Plain,
        }
    }

    fn bold(self, text: &str) -> String {
        match self {
            Style::Slack => format!("*{text}*"),
            Style::Discord => format!("**{text}**"),
            Style::Plain => text.to_owned(),
        }
    }

    /// A time shown in the reader's own zone where the service can, in UTC where it can't.
    fn clock(self, at: DateTime<Utc>) -> String {
        match self {
            Style::Slack => format!("<!date^{}^{{time}}|{} UTC>", at.timestamp(), at.format("%H:%M")),
            Style::Discord => format!("<t:{}:t>", at.timestamp()),
            Style::Plain => format!("{} UTC", at.format("%H:%M")),
        }
    }
}

/// Why `url` can't be `kind`'s webhook; `None` when it can.
pub fn url_problem(kind: NotifyKind, url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok().filter(|u| u.host_str().is_some());
    let Some(parsed) = parsed else {
        return Some(
            "That isn't a web address. Paste the webhook's whole address, starting with https://.".to_owned(),
        );
    };
    match (kind, parsed.scheme()) {
        (_, "https") | (NotifyKind::Custom, "http") => None,
        (NotifyKind::Custom, _) => Some("The address must start with http:// or https://.".to_owned()),
        _ => Some("The address must start with https://.".to_owned()),
    }
}

fn time_of(text: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(text.trim(), "%H:%M").ok()
}

impl Notify {
    /// The config file's webhook with the page's choice laid over it, read
    /// from `notify.toml` beside the history.
    pub fn open(config: &Config) -> Self {
        let path = config.history.path.parent().map(|dir| dir.join(FILE_NAME));
        let notify = Self::with(config, path.clone(), BACKOFF);
        let stored = match path.as_deref().map(std::fs::read_to_string) {
            Some(Ok(text)) => toml::from_str::<Stored>(&text)
                .map_err(|e| e.message().to_owned())
                .and_then(|stored| chosen_from(&stored)),
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => return notify,
        };
        match stored {
            Ok(chosen) => *notify.0.chosen.write().unwrap_or_else(|e| e.into_inner()) = Some(chosen),
            Err(why) => tracing::warn!(
                "the notification settings saved from the page can't be read ({why}); using the config file's"
            ),
        }
        notify
    }

    /// The config's webhook alone; a change is kept in memory.
    pub fn detached(config: &Config) -> Self {
        Self::with(config, None, BACKOFF)
    }

    fn with(config: &Config, path: Option<PathBuf>, backoff: [Duration; ATTEMPTS - 1]) -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        Self(Arc::new(Inner {
            path,
            file: config.notify.outlet(),
            chosen: RwLock::default(),
            client,
            backoff,
            turn: tokio::sync::Mutex::default(),
            sent: Mutex::new(Sent {
                last_success: None,
                last_error: None,
                any: false,
            }),
            asked: Mutex::default(),
            tested: Mutex::default(),
            changed: watch::channel(()).0,
        }))
    }

    fn chosen(&self) -> Option<Chosen> {
        self.0.chosen.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Where messages go now; `None` when nothing is sent.
    pub fn outlet(&self) -> Option<Outlet> {
        match self.chosen() {
            Some(Chosen::Off) => None,
            Some(Chosen::On(outlet)) => Some(outlet),
            None => self.0.file.clone(),
        }
    }

    /// Told each time the outlet changes.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.0.changed.subscribe()
    }

    pub fn view(&self) -> View {
        let outlet = self.outlet();
        let sent = self.0.sent.lock().unwrap_or_else(|e| e.into_inner());
        View {
            kind: outlet.as_ref().map(|o| o.kind),
            host: outlet.as_ref().and_then(|o| {
                reqwest::Url::parse(o.url.expose())
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned))
            }),
            daily: outlet
                .as_ref()
                .and_then(|o| o.daily)
                .map(|at| at.format("%H:%M").to_string()),
            from_page: self.chosen().is_some(),
            file: self.0.file.is_some(),
            status: Status {
                state: match (&outlet, sent.any, &sent.last_error) {
                    (None, _, _) => "off",
                    (_, false, _) => "idle",
                    (_, true, None) => "ok",
                    (_, true, Some(_)) => "failing",
                },
                last_success: sent.last_success,
                last_error: sent.last_error.clone(),
            },
        }
    }

    /// Check a change from the page, keep it and put it into effect; or say
    /// what is wrong with it, by field, and change nothing.
    pub fn save(&self, asked: Asked) -> Result<View, BTreeMap<String, String>> {
        let mut problems = BTreeMap::new();
        let chosen = match asked.kind.as_str() {
            "file" => None,
            "off" => Some(Chosen::Off),
            kind => {
                let kind = match kind {
                    "slack" => NotifyKind::Slack,
                    "discord" => NotifyKind::Discord,
                    "custom" => NotifyKind::Custom,
                    _ => {
                        problems.insert(
                            "kind".to_owned(),
                            "Choose off, slack, discord or custom.".to_owned(),
                        );
                        return Err(problems);
                    }
                };
                let typed = asked.url.as_deref().map(str::trim).filter(|url| !url.is_empty());
                // No address typed keeps the one in use, as long as it is one of this kind.
                let url = typed.map(str::to_owned).or_else(|| {
                    self.outlet()
                        .filter(|held| held.kind == kind)
                        .map(|held| held.url.expose().to_owned())
                });
                match &url {
                    None => {
                        problems.insert("url".to_owned(), "Paste the webhook's address.".to_owned());
                    }
                    Some(url) => {
                        if let Some(why) = url_problem(kind, url) {
                            problems.insert("url".to_owned(), why);
                        }
                    }
                }
                let daily = asked.daily.as_deref().map(str::trim).filter(|at| !at.is_empty());
                if daily.is_some_and(|at| time_of(at).is_none()) {
                    problems.insert(
                        "daily".to_owned(),
                        "Give the time as 24-hour HH:MM, like 08:00.".to_owned(),
                    );
                }
                if !problems.is_empty() {
                    return Err(problems);
                }
                Some(Chosen::On(Outlet {
                    kind,
                    url: Token::new(url.unwrap_or_default()),
                    daily: daily.and_then(time_of),
                }))
            }
        };
        if let Some(path) = &self.0.path {
            let kept = match &chosen {
                None => match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                },
                Some(chosen) => write(path, &render(chosen)),
            };
            if let Err(e) = kept {
                problems.insert(
                    "kind".to_owned(),
                    format!("The box couldn't keep the change ({e}); nothing was changed."),
                );
                return Err(problems);
            }
        }
        *self.0.chosen.write().unwrap_or_else(|e| e.into_inner()) = chosen;
        {
            // A new address starts with a clean record.
            let mut sent = self.0.sent.lock().unwrap_or_else(|e| e.into_inner());
            sent.any = false;
            sent.last_error = None;
        }
        self.0.changed.send_replace(());
        Ok(self.view())
    }

    /// Send a message, composed for where it goes. Nothing happens with no
    /// webhook. It is sent in turn, in the background, inside a tokio runtime.
    pub fn send(&self, event: &'static str, source: &str, compose: impl FnOnce(Style) -> String) {
        let Some(outlet) = self.outlet() else { return };
        let text = compose(Style::of(outlet.kind));
        let (inner, source) = (self.0.clone(), source.to_owned());
        tokio::spawn(async move {
            let _turn = inner.turn.lock().await;
            let mut outcome = Err(String::new());
            for attempt in 0..ATTEMPTS {
                outcome = post(&inner.client, &outlet, event, &source, &text).await;
                match &outcome {
                    Ok(()) => break,
                    Err(why) => {
                        tracing::warn!(attempt = attempt + 1, "the webhook didn't take a message: {why}")
                    }
                }
                if let Some(wait) = inner.backoff.get(attempt) {
                    tokio::time::sleep(*wait).await;
                }
            }
            record(&inner, outcome);
        });
    }

    /// Send one message now and wait for the answer, to check the webhook.
    pub async fn test(&self, source: &str) -> Result<(), TestError> {
        let Some(outlet) = self.outlet() else {
            return Err(TestError::Off);
        };
        {
            let mut tested = self.0.tested.lock().unwrap_or_else(|e| e.into_inner());
            if tested.is_some_and(|at| at.elapsed() < TEST_GAP) {
                return Err(TestError::TooSoon);
            }
            *tested = Some(tokio::time::Instant::now());
        }
        let style = Style::of(outlet.kind);
        let text = format!(
            "{} · test\nMessages from this box arrive here: top-offs as they happen{}.",
            style.bold(source),
            match outlet.daily {
                Some(at) => format!(", and a summary each day at {}", at.format("%H:%M")),
                None => String::new(),
            }
        );
        let outcome = post(&self.0.client, &outlet, "test", source, &text).await;
        record(&self.0, outcome.clone());
        outcome.map_err(TestError::Failed)
    }

    /// Whether a summary may be sent on request now; one a minute.
    pub fn may_send_summary(&self) -> bool {
        let mut asked = self.0.asked.lock().unwrap_or_else(|e| e.into_inner());
        if asked.is_some_and(|at| at.elapsed() < SUMMARY_GAP) {
            return false;
        }
        *asked = Some(tokio::time::Instant::now());
        true
    }
}

/// Why a test message wasn't delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestError {
    /// There is no webhook.
    Off,
    /// One was sent less than [`TEST_GAP`] ago.
    TooSoon,
    /// The webhook's answer, or why there was none.
    Failed(String),
}

fn record(inner: &Inner, outcome: Result<(), String>) {
    let mut sent = inner.sent.lock().unwrap_or_else(|e| e.into_inner());
    sent.any = true;
    match outcome {
        Ok(()) => {
            sent.last_success = Some(Utc::now());
            sent.last_error = None;
        }
        Err(why) => sent.last_error = Some(why),
    }
}

fn chosen_from(stored: &Stored) -> Result<Chosen, String> {
    let kind = match stored.kind.as_str() {
        "off" => return Ok(Chosen::Off),
        "slack" => NotifyKind::Slack,
        "discord" => NotifyKind::Discord,
        "custom" => NotifyKind::Custom,
        _ => return Err("kind isn't off, slack, discord or custom".to_owned()),
    };
    let url = stored.url.as_deref().unwrap_or_default();
    if url_problem(kind, url).is_some() {
        return Err("url isn't a webhook's address".to_owned());
    }
    Ok(Chosen::On(Outlet {
        kind,
        url: Token::new(url.to_owned()),
        daily: stored.daily.as_deref().and_then(time_of),
    }))
}

fn render(chosen: &Chosen) -> String {
    let stored = match chosen {
        Chosen::Off => Stored {
            kind: "off".to_owned(),
            url: None,
            daily: None,
        },
        Chosen::On(outlet) => Stored {
            kind: outlet.kind.as_str().to_owned(),
            url: Some(outlet.url.expose().to_owned()),
            daily: outlet.daily.map(|at| at.format("%H:%M").to_string()),
        },
    };
    format!(
        "# Chosen on the box's Settings page, in place of [notify] in /etc/sensorsd/config.toml.\n\
         # The address is a secret: whoever has it can post to the channel.\n{}",
        toml::to_string(&stored).unwrap_or_default()
    )
}

/// The whole file or none of it, and nobody's to read but the daemon's.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let partial = path.with_extension("toml.partial");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&partial, path)
}

async fn post(
    client: &reqwest::Client,
    outlet: &Outlet,
    event: &str,
    source: &str,
    text: &str,
) -> Result<(), String> {
    let body = match outlet.kind {
        NotifyKind::Slack => serde_json::json!({ "text": text }),
        NotifyKind::Discord => {
            serde_json::json!({ "content": text.chars().take(DISCORD_MAX_CHARS).collect::<String>() })
        }
        NotifyKind::Custom => serde_json::json!({
            "source": source, "event": event, "text": text, "sent": Utc::now(),
        }),
    };
    let endpoint =
        reqwest::Url::parse(outlet.url.expose()).map_err(|_| "the webhook isn't a URL".to_owned())?;
    let sent = client
        .post(endpoint)
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .send()
        .await;
    let response = sent.map_err(|e| {
        let e = e.without_url();
        match std::error::Error::source(&e) {
            Some(cause) => format!("{e}: {cause}"),
            None => e.to_string(),
        }
    })?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let said: String = response
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect();
    Err(format!("it answered {} {}", status.as_u16(), said.trim())
        .trim()
        .to_owned())
}

// ---- what is said -------------------------------------------------------------

fn digits(sensor: SensorKind) -> usize {
    if sensor == SensorKind::WaterTemp {
        1
    } else {
        2
    }
}

fn short(sensor: SensorKind) -> &'static str {
    match sensor {
        SensorKind::Ph => "pH",
        SensorKind::Ec => "EC",
        SensorKind::WaterTemp => "Water",
    }
}

fn amount(sensor: SensorKind, value: f64) -> String {
    format!("{value:.*}", digits(sensor))
}

fn with_unit(sensor: SensorKind, value: f64) -> String {
    match sensor {
        SensorKind::Ph => amount(sensor, value),
        _ => format!("{} {}", amount(sensor, value), sensor.unit()),
    }
}

fn span(sensor: SensorKind, target: Target) -> String {
    match sensor {
        SensorKind::Ph => format!("{} to {}", target.low, target.high),
        _ => format!("{} to {} {}", target.low, target.high, sensor.unit()),
    }
}

fn bullets(lines: &[Advice]) -> String {
    lines
        .iter()
        .map(|a| format!("• {}", a.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `7.80 → 7.20`, or the one there is.
fn moved(sensor: SensorKind, before: Option<f64>, after: Option<f64>) -> Option<String> {
    match (before, after) {
        (Some(before), Some(after)) => Some(format!(
            "{} {} → {}",
            short(sensor),
            amount(sensor, before),
            with_unit(sensor, after)
        )),
        (Some(only), None) | (None, Some(only)) => {
            Some(format!("{} {}", short(sensor), with_unit(sensor, only)))
        }
        (None, None) => None,
    }
}

/// A top-off has just been noticed. `now` is where the probes stand.
pub fn detected(
    style: Style,
    name: &str,
    top_off: &TopOff,
    ph_now: Option<f64>,
    ec_now: Option<f64>,
) -> String {
    let levels = [
        moved(SensorKind::Ec, Some(top_off.before.ec), ec_now),
        moved(SensorKind::Ph, top_off.before.ph, ph_now),
    ];
    format!(
        "{} · top-off detected at {}\n{}. The water is still mixing, so wait before adjusting anything; \
         the box is reading every 10 seconds and will say when it has settled.",
        style.bold(name),
        style.clock(top_off.at),
        levels.into_iter().flatten().collect::<Vec<_>>().join(", "),
    )
}

/// The top-off has settled, or the box has stopped waiting for it to.
pub fn settled(style: Style, name: &str, top_off: &TopOff, targets: &Targets, usage: Usage) -> String {
    let Some(after) = top_off.after else {
        return format!(
            "{} · the top-off at {} hasn't settled\nEC was still moving after 45 minutes, so the box has \
             stopped waiting. Check the tank before adjusting anything.",
            style.bold(name),
            style.clock(top_off.at)
        );
    };
    let levels = [
        moved(SensorKind::Ec, Some(top_off.before.ec), Some(after.ec)),
        moved(SensorKind::Ph, top_off.before.ph, after.ph),
    ];
    let water = advice::Water {
        ph: after.ph,
        ec: Some(after.ec),
        settling: false,
    };
    let to_do = advice(usage, water, targets);
    format!(
        "{} · the top-off at {} has settled\n{}\n{}",
        style.bold(name),
        style.clock(top_off.at),
        levels.into_iter().flatten().collect::<Vec<_>>().join(", "),
        if to_do.is_empty() {
            "Nothing to do: the water is inside its targets.".to_owned()
        } else {
            format!("{}\n{}", style.bold("What to do"), bullets(&to_do))
        }
    )
}

/// One sensor's day: the readings the box stands by, oldest first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Day {
    pub sensor: SensorKind,
    pub now: f64,
    pub low: f64,
    pub high: f64,
    /// The newest reading against the mean of the day's first hour.
    pub change: f64,
    /// How much of the day the readings cover.
    pub hours: i64,
}

impl Day {
    /// `None` when there is nothing to go by.
    pub fn of(sensor: SensorKind, readings: &[Reading]) -> Option<Self> {
        let good: Vec<&Reading> = readings.iter().filter(|r| r.quality == Quality::Good).collect();
        let (first, newest) = (good.first()?, good.last()?);
        let opening: Vec<f64> = good
            .iter()
            .filter(|r| r.ts - first.ts < TimeDelta::hours(1))
            .map(|r| r.value)
            .collect();
        let began = opening.iter().sum::<f64>() / opening.len() as f64;
        Some(Self {
            sensor,
            now: newest.value,
            low: good.iter().map(|r| r.value).fold(f64::MAX, f64::min),
            high: good.iter().map(|r| r.value).fold(f64::MIN, f64::max),
            change: newest.value - began,
            hours: ((newest.ts - first.ts).num_minutes() + 30) / 60,
        })
    }

    fn line(&self, style: Style, target: Target) -> String {
        let sensor = self.sensor;
        let band = STEADY.iter().find(|(s, _)| *s == sensor).map_or(0.0, |(_, b)| *b);
        let trend = if self.change.abs() < band {
            "steady".to_owned()
        } else {
            format!(
                "{} {}",
                if self.change > 0.0 { "up" } else { "down" },
                amount(sensor, self.change.abs())
            )
        };
        let over = if self.hours >= 23 {
            String::new()
        } else {
            format!(" over {} h", self.hours.max(1))
        };
        let position = if self.now > target.high {
            "above"
        } else if self.now < target.low {
            "below"
        } else {
            "inside"
        };
        format!(
            "• {} {} · {trend}{over} · low {}, high {} · {position} its target of {}",
            style.bold(short(sensor)),
            with_unit(sensor, self.now),
            amount(sensor, self.low),
            amount(sensor, self.high),
            span(sensor, target),
        )
    }
}

/// The last 24 hours. `days` has an entry per configured probe, `None`
/// for one with no reading the box stands by.
pub fn summary(
    style: Style,
    name: &str,
    days: &[(SensorKind, Option<Day>)],
    top_offs: &[TopOff],
    targets: &Targets,
    usage: Usage,
    now: DateTime<Utc>,
) -> String {
    let mut lines = vec![format!("{} · the last 24 hours", style.bold(name))];
    for (sensor, day) in days {
        lines.push(match day {
            Some(day) => day.line(style, targets.of(*sensor)),
            None => format!("• {} no readings the box stands by", style.bold(short(*sensor))),
        });
    }
    if !top_offs.is_empty() {
        let times: Vec<String> = top_offs.iter().map(|t| style.clock(t.at)).collect();
        lines.push(format!(
            "• {} at {}",
            if times.len() == 1 {
                "1 top-off".to_owned()
            } else {
                format!("{} top-offs", times.len())
            },
            times.join(", ")
        ));
    }
    if usage == Usage::Hydroponics {
        let value = |sensor| {
            days.iter()
                .find(|(s, _)| *s == sensor)
                .and_then(|(_, day)| day.map(|day| day.now))
        };
        let water = advice::Water {
            ph: value(SensorKind::Ph),
            ec: value(SensorKind::Ec),
            settling: top_offs.last().is_some_and(|t| t.settling(now)),
        };
        let to_do = advice(usage, water, targets);
        if !to_do.is_empty() {
            lines.push(format!("{}\n{}", style.bold("What to do"), bullets(&to_do)));
        } else if !days.is_empty() && days.iter().all(|(_, day)| day.is_some()) {
            lines.push("Nothing to do: the water is inside its targets.".to_owned());
        }
    }
    lines.join("\n")
}

// ---- when it is said ----------------------------------------------------------

/// The summary of the 24 hours before `now`, from the history.
pub async fn compose_summary(
    style: Style,
    history: &History,
    sensors: &[SensorKind],
    settings: &Settings,
    usage: Usage,
    now: DateTime<Utc>,
) -> anyhow::Result<String> {
    let (history, sensors) = (history.clone(), sensors.to_vec());
    let (days, top_offs) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let mut days = Vec::new();
        for sensor in sensors {
            let readings = history.range(sensor, now - DAY, now, usize::MAX)?;
            days.push((sensor, Day::of(sensor, &readings)));
        }
        Ok((days, history.top_offs(now - DAY, now)?))
    })
    .await??;
    Ok(summary(
        style,
        &source(settings),
        &days,
        &top_offs,
        &settings.targets(),
        usage,
        now,
    ))
}

/// What the box is called in a message.
pub fn source(settings: &Settings) -> String {
    settings.name().unwrap_or_else(|| UNNAMED.to_owned())
}

/// Whether the daily summary is due: `at` has come today, within the last
/// [`DAILY_GRACE`], it wasn't sent for today already, and `at` was the time
/// in force when it came (a time set after it has passed waits for tomorrow).
pub fn daily_due<Tz: TimeZone>(
    now: &DateTime<Tz>,
    at: NaiveTime,
    since: &DateTime<Tz>,
    last: Option<chrono::NaiveDate>,
) -> bool {
    let today = now.date_naive();
    let Some(due) = now.timezone().from_local_datetime(&today.and_time(at)).earliest() else {
        return false;
    };
    last != Some(today) && *now >= due && now.clone() - due.clone() < DAILY_GRACE && due >= *since
}

/// Composes the messages: what it needs to know about the box, and where they go.
#[derive(Clone)]
pub struct Reporter {
    pub notify: Notify,
    pub history: History,
    pub settings: Settings,
    pub usage: Usage,
    /// The configured probes, in the config's order.
    pub sensors: Arc<[SensorKind]>,
    pub latest: watch::Receiver<Latest>,
}

impl Reporter {
    /// Queue the summary of the last 24 hours.
    pub async fn send_summary(&self) -> anyhow::Result<()> {
        let Some(outlet) = self.notify.outlet() else {
            return Ok(());
        };
        let text = compose_summary(
            Style::of(outlet.kind),
            &self.history,
            &self.sensors,
            &self.settings,
            self.usage,
            Utc::now(),
        )
        .await?;
        self.notify.send("summary", &source(&self.settings), |_| text);
        Ok(())
    }

    fn on(&self, change: Change) {
        let name = source(&self.settings);
        match change {
            Change::Detected(top_off) => {
                let (ph, ec) = {
                    let latest = self.latest.borrow();
                    let now = |sensor| latest.readings.get(&sensor).map(|r: &Reading| r.value);
                    (now(SensorKind::Ph), now(SensorKind::Ec))
                };
                self.notify.send("top_off_detected", &name, |style| {
                    detected(style, &name, &top_off, ph, ec)
                });
            }
            Change::Settled(top_off) => {
                let (targets, usage) = (self.settings.targets(), self.usage);
                self.notify.send("top_off_settled", &name, |style| {
                    settled(style, &name, &top_off, &targets, usage)
                });
            }
        }
    }

    /// Say what the top-off watch finds, and send the summary each day at
    /// the outlet's time by the box's clock, for as long as the daemon runs.
    pub async fn run(self, mut changes: mpsc::UnboundedReceiver<Change>) {
        let mut watching = true;
        let mut outlets = self.notify.changes();
        let mut daily = self.notify.outlet().and_then(|o| o.daily);
        let mut since = Local::now();
        let mut last = None;
        loop {
            tokio::select! {
                change = changes.recv(), if watching => match change {
                    Some(change) => self.on(change),
                    None => watching = false,
                },
                _ = outlets.changed() => {
                    let now = self.notify.outlet().and_then(|o| o.daily);
                    if now != daily {
                        (daily, since) = (now, Local::now());
                    }
                }
                // Short sleeps: the clock can be set while waiting.
                _ = tokio::time::sleep(Duration::from_secs(20)) => {
                    let now = Local::now();
                    if daily.is_some_and(|at| daily_due(&now, at, &since, last)) {
                        last = Some(now.date_naive());
                        if let Err(e) = self.send_summary().await {
                            tracing::warn!("composing the daily summary: {e:#}");
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::routing::post as posted;
    use axum::Router;
    use chrono::FixedOffset;
    use tokio::net::TcpListener;

    use super::*;
    use crate::water::Levels;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    fn top_off() -> TopOff {
        TopOff {
            at: at("2026-12-18T18:05:01Z"),
            settled_at: None,
            before: Levels {
                ec: 3.07,
                ph: Some(7.8),
            },
            after: None,
        }
    }

    #[test]
    fn a_top_off_is_announced_with_what_moved_and_to_wait_in_each_services_markup() {
        assert_eq!(
            detected(Style::Slack, "Lettuce tank", &top_off(), Some(7.2), Some(2.5)),
            "*Lettuce tank* · top-off detected at <!date^1797617101^{time}|18:05 UTC>\n\
             EC 3.07 → 2.50 mS/cm, pH 7.80 → 7.20. The water is still mixing, so wait before adjusting \
             anything; the box is reading every 10 seconds and will say when it has settled."
        );
        let discord = detected(Style::Discord, "Lettuce tank", &top_off(), Some(7.2), Some(2.5));
        assert!(
            discord.starts_with("**Lettuce tank** · top-off detected at <t:1797617101:t>\n"),
            "{discord}"
        );
        let plain = detected(Style::Plain, "Lettuce tank", &top_off(), Some(7.2), Some(2.5));
        assert!(
            plain.starts_with("Lettuce tank · top-off detected at 18:05 UTC\n"),
            "{plain}"
        );
    }

    #[test]
    fn a_settled_top_off_comes_with_what_to_do_in_order() {
        let settled_one = TopOff {
            settled_at: Some(at("2026-12-18T18:17:01Z")),
            after: Some(Levels {
                ec: 2.52,
                ph: Some(7.21),
            }),
            ..top_off()
        };
        let text = settled(
            Style::Slack,
            "Lettuce tank",
            &settled_one,
            &Targets::default(),
            Usage::Hydroponics,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[..3],
            [
                "*Lettuce tank* · the top-off at <!date^1797617101^{time}|18:05 UTC> has settled",
                "EC 3.07 → 2.52 mS/cm, pH 7.80 → 7.21",
                "*What to do*",
            ]
        );
        assert!(
            lines[3].starts_with("• EC is above target: add plain water"),
            "{text}"
        );
        assert!(
            lines[4].starts_with("• pH is above target: once EC is in range"),
            "{text}"
        );

        // Into the targets: nothing to do. And given up on: no levels to act on.
        let fine = TopOff {
            after: Some(Levels {
                ec: 1.8,
                ph: Some(6.2),
            }),
            ..settled_one
        };
        assert!(settled(
            Style::Plain,
            "Tank",
            &fine,
            &Targets::default(),
            Usage::Hydroponics
        )
        .ends_with("Nothing to do: the water is inside its targets."));
        let moving = TopOff {
            after: None,
            ..settled_one
        };
        assert!(settled(
            Style::Plain,
            "Tank",
            &moving,
            &Targets::default(),
            Usage::Hydroponics
        )
        .contains("hasn't settled"));
    }

    fn readings(sensor: SensorKind, from: &str, every_min: i64, values: &[f64]) -> Vec<Reading> {
        values
            .iter()
            .enumerate()
            .map(|(i, value)| Reading {
                sensor,
                value: *value,
                ts: at(from) + TimeDelta::minutes(i as i64 * every_min),
                quality: Quality::Good,
                flag: None,
            })
            .collect()
    }

    #[test]
    fn the_summary_gives_each_probe_its_day_and_what_to_do() {
        // pH drifts from 7.80 to 7.20 over the day; EC holds at 2.50 after a top-off from 3.07.
        let ph: Vec<f64> = (0..=24).map(|h| 7.8 - 0.025 * f64::from(h)).collect();
        let mut ec = vec![3.07; 10];
        ec.extend([2.5; 15]);
        let from = "2026-12-17T16:00:00Z";
        let days = [
            (
                SensorKind::Ph,
                Day::of(SensorKind::Ph, &readings(SensorKind::Ph, from, 60, &ph)),
            ),
            (
                SensorKind::Ec,
                Day::of(SensorKind::Ec, &readings(SensorKind::Ec, from, 60, &ec)),
            ),
        ];
        let settled_one = TopOff {
            at: at("2026-12-18T02:00:00Z"),
            settled_at: Some(at("2026-12-18T02:12:00Z")),
            ..top_off()
        };
        let now = at("2026-12-18T16:00:00Z");
        let text = summary(
            Style::Slack,
            "Lettuce tank",
            &days,
            &[settled_one],
            &Targets::default(),
            Usage::Hydroponics,
            now,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[..5],
            [
                "*Lettuce tank* · the last 24 hours",
                "• *pH* 7.20 · down 0.60 · low 7.20, high 7.80 · above its target of 5.5 to 6.5",
                "• *EC* 2.50 mS/cm · down 0.57 · low 2.50, high 3.07 · above its target of 1 to 2 mS/cm",
                "• 1 top-off at <!date^1797559200^{time}|02:00 UTC>",
                "*What to do*",
            ]
        );
        assert_eq!(lines.len(), 7, "{text}");

        // Discord's bold and time, and no markup at all for a custom webhook.
        let discord = summary(
            Style::Discord,
            "Lettuce tank",
            &days,
            &[settled_one],
            &Targets::default(),
            Usage::Hydroponics,
            now,
        );
        assert!(
            discord.contains("• **pH** 7.20")
                && discord.contains("<t:1797559200:t>")
                && discord.contains("**What to do**"),
            "{discord}"
        );
        let plain = summary(
            Style::Plain,
            "Lettuce tank",
            &days,
            &[settled_one],
            &Targets::default(),
            Usage::Hydroponics,
            now,
        );
        assert!(
            plain.contains("• pH 7.20") && plain.contains("at 02:00 UTC") && !plain.contains('*'),
            "{plain}"
        );

        // Elsewhere than a nutrient tank the box reports and advises nothing.
        let other = summary(
            Style::Plain,
            "Lettuce tank",
            &days,
            &[],
            &Targets::default(),
            Usage::Other,
            now,
        );
        assert_eq!(other.lines().count(), 3, "{other}");
    }

    #[test]
    fn the_summary_says_so_when_there_is_little_or_nothing_to_go_by() {
        let few = readings(
            SensorKind::Ph,
            "2026-12-18T12:00:00Z",
            60,
            &[6.0, 6.01, 6.02, 6.01],
        );
        let mut doubted = readings(SensorKind::Ec, "2026-12-18T12:00:00Z", 60, &[1.5]);
        doubted[0].quality = Quality::Suspect;
        let days = [
            (SensorKind::Ph, Day::of(SensorKind::Ph, &few)),
            (SensorKind::Ec, Day::of(SensorKind::Ec, &doubted)),
        ];
        let text = summary(
            Style::Slack,
            "Tank",
            &days,
            &[],
            &Targets::default(),
            Usage::Hydroponics,
            at("2026-12-18T16:00:00Z"),
        );
        assert_eq!(
            text,
            "*Tank* · the last 24 hours\n\
             • *pH* 6.01 · steady over 3 h · low 6.00, high 6.02 · inside its target of 5.5 to 6.5\n\
             • *EC* no readings the box stands by"
        );
    }

    #[test]
    fn the_daily_summary_is_due_once_at_its_time_and_not_for_a_time_set_after_it_passed() {
        let pst = FixedOffset::west_opt(8 * 3600).unwrap();
        let eight = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
        let now = |text: &str| at(text).with_timezone(&pst);
        let started = now("2026-12-18T10:00:00Z");
        // 07:59 local: not yet. 08:00 to 08:09: due. 08:10: the moment has passed.
        assert!(!daily_due(&now("2026-12-18T15:59:59Z"), eight, &started, None));
        assert!(daily_due(&now("2026-12-18T16:00:00Z"), eight, &started, None));
        assert!(daily_due(&now("2026-12-18T16:09:00Z"), eight, &started, None));
        assert!(!daily_due(&now("2026-12-18T16:10:00Z"), eight, &started, None));
        // Sent today already.
        let today = now("2026-12-18T16:00:30Z").date_naive();
        assert!(!daily_due(
            &now("2026-12-18T16:00:30Z"),
            eight,
            &started,
            Some(today)
        ));
        assert!(daily_due(
            &now("2026-12-19T16:00:30Z"),
            eight,
            &started,
            Some(today)
        ));
        // The time was set to 08:00 at 08:03: tomorrow, not now.
        let set_late = now("2026-12-18T16:03:00Z");
        assert!(!daily_due(&now("2026-12-18T16:03:20Z"), eight, &set_late, None));
        assert!(daily_due(&now("2026-12-19T16:00:10Z"), eight, &set_late, None));
    }

    type Got = Arc<Mutex<Vec<serde_json::Value>>>;

    /// A stand-in for the webhook's service: keeps what it was sent, and refuses the first `refusals`.
    async fn hook(refusals: usize) -> (String, Got) {
        let got = Got::default();
        let left = Arc::new(Mutex::new(refusals));
        let handler = {
            let got = got.clone();
            move |body: String| {
                let (got, left) = (got.clone(), left.clone());
                async move {
                    let mut left = left.lock().unwrap();
                    if *left > 0 {
                        *left -= 1;
                        return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "no_service");
                    }
                    got.lock().unwrap().push(serde_json::from_str(&body).unwrap());
                    (axum::http::StatusCode::OK, "ok")
                }
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/services/T0/B0/s3cret", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route("/services/{*rest}", posted(handler)),
            )
            .await
            .unwrap();
        });
        (url, got)
    }

    const TWO_PROBES: &str = "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\n";

    /// A box with no webhook in its config, keeping the page's choice in `dir` when given one.
    fn notify_in(dir: Option<&Path>, extra: &str) -> Notify {
        let history =
            dir.map(|d| format!("[history]\npath = {:?}\n", d.join("history.db").to_str().unwrap()));
        let config: Config = format!("{TWO_PROBES}{}{extra}", history.unwrap_or_default())
            .parse()
            .unwrap();
        let path = dir.map(|d| d.join(FILE_NAME));
        Notify::with(&config, path, [Duration::from_millis(5); ATTEMPTS - 1])
    }

    fn asked(kind: &str, url: Option<&str>, daily: Option<&str>) -> Asked {
        Asked {
            kind: kind.to_owned(),
            url: url.map(str::to_owned),
            daily: daily.map(str::to_owned),
        }
    }

    async fn until(mut done: impl FnMut() -> bool) {
        let patience = std::time::Instant::now();
        while !done() {
            assert!(patience.elapsed() < Duration::from_secs(10), "nothing happened");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn each_kind_of_webhook_is_sent_the_body_it_takes() {
        let (url, got) = hook(0).await;
        let notify = notify_in(None, "");
        assert_eq!(notify.view().status.state, "off");
        notify.send("summary", "Tank", |_| {
            unreachable!("nothing is composed with no webhook")
        });

        // Custom may be plain http; Slack and Discord are theirs, so the stand-in is reached as custom.
        notify.save(asked("custom", Some(&url), Some("08:00"))).unwrap();
        assert_eq!(notify.view().status.state, "idle");
        notify.send("summary", "Tank", |style| {
            format!("{} · hello", style.bold("Tank"))
        });
        until(|| notify.view().status.state == "ok").await;
        let body = got.lock().unwrap()[0].clone();
        assert_eq!(
            (&body["source"], &body["event"], &body["text"]),
            (&"Tank".into(), &"summary".into(), &"Tank · hello".into())
        );
        assert!(body["sent"].is_string());

        let outlet = |kind| Outlet {
            kind,
            url: Token::new(url.clone()),
            daily: None,
        };
        let client = reqwest::Client::new();
        post(&client, &outlet(NotifyKind::Slack), "test", "Tank", "*Tank* · hi")
            .await
            .unwrap();
        post(
            &client,
            &outlet(NotifyKind::Discord),
            "test",
            "Tank",
            &"x".repeat(2100),
        )
        .await
        .unwrap();
        let got = got.lock().unwrap();
        assert_eq!(got[1], serde_json::json!({"text": "*Tank* · hi"}));
        assert_eq!(got[2]["content"].as_str().unwrap().len(), 2000);
    }

    #[tokio::test]
    async fn a_refused_message_is_tried_again_and_then_given_up_on_without_the_webhook_in_the_error() {
        let (url, got) = hook(1).await;
        let notify = notify_in(None, "");
        notify.save(asked("custom", Some(&url), None)).unwrap();
        notify.send("summary", "Tank", |_| "first".to_owned());
        until(|| notify.view().status.state == "ok").await;
        assert_eq!(got.lock().unwrap().len(), 1, "taken at the second try");

        // Nobody listening: three tries, then it is dropped.
        let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gone = format!("http://{}/services/T0/B0/s3cret", dead.local_addr().unwrap());
        drop(dead);
        notify.save(asked("custom", Some(&gone), None)).unwrap();
        notify.send("summary", "Tank", |_| "lost".to_owned());
        until(|| notify.view().status.state == "failing").await;
        let why = notify.view().status.last_error.unwrap();
        assert!(!why.contains("s3cret") && !why.contains("services"), "{why}");

        // A test message answers with the same, at once, and not twice in a row.
        assert!(matches!(notify.test("Tank").await, Err(TestError::Failed(_))));
        assert_eq!(notify.test("Tank").await, Err(TestError::TooSoon));
        assert_eq!(notify_in(None, "").test("Tank").await, Err(TestError::Off));
    }

    #[tokio::test]
    async fn the_pages_choice_is_checked_kept_beside_the_history_and_never_shown() {
        let dir = tempfile::tempdir().unwrap();
        let notify = notify_in(Some(dir.path()), "");
        let slack = "https://hooks.slack.com/services/T0/B0/s3cret";

        let wrong = notify
            .save(asked("slack", Some("hooks.slack.com/x"), Some("8am")))
            .unwrap_err();
        assert_eq!(wrong.keys().collect::<Vec<_>>(), ["daily", "url"]);
        assert_eq!(
            notify
                .save(asked("slack", Some("http://hooks.slack.com/x"), None))
                .unwrap_err()["url"],
            "The address must start with https://."
        );
        assert!(notify
            .save(asked("slack", None, None))
            .unwrap_err()
            .contains_key("url"));
        assert!(notify
            .save(asked("teams", Some(slack), None))
            .unwrap_err()
            .contains_key("kind"));
        assert_eq!(notify.outlet(), None, "nothing was changed");

        let view = notify.save(asked("slack", Some(slack), Some("08:00"))).unwrap();
        assert_eq!(
            serde_json::to_value(&view).unwrap(),
            serde_json::json!({"kind": "slack", "host": "hooks.slack.com", "daily": "08:00", "from_page": true,
                "file": false, "state": "idle", "last_success": null, "last_error": null})
        );
        assert!(!format!("{:?}", notify.outlet()).contains("s3cret"));

        // No address typed keeps the one in use; another kind needs its own.
        let view = notify.save(asked("slack", None, None)).unwrap();
        assert_eq!((view.kind, view.daily), (Some(NotifyKind::Slack), None));
        assert_eq!(notify.outlet().unwrap().url.expose(), slack);
        assert!(notify
            .save(asked("discord", None, None))
            .unwrap_err()
            .contains_key("url"));

        // A restart reads it back; the file is the daemon's alone to read.
        let again = notify_reopened(dir.path(), "");
        assert_eq!(again.outlet(), notify.outlet());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(FILE_NAME))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        notify.save(asked("off", None, None)).unwrap();
        assert_eq!(notify_reopened(dir.path(), "").outlet(), None);
    }

    fn notify_reopened(dir: &Path, extra: &str) -> Notify {
        let config: Config = format!(
            "{extra}{TWO_PROBES}[history]\npath = {:?}\n",
            dir.join("history.db").to_str().unwrap()
        )
        .parse()
        .unwrap();
        Notify::open(&config)
    }

    #[tokio::test]
    async fn the_config_files_webhook_stands_until_the_page_chooses_and_again_when_it_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let file = "[notify]\nkind = \"discord\"\nurl = \"https://discord.com/api/webhooks/1/s3cret\"\ndaily = \"07:30\"\n";
        let notify = notify_reopened(dir.path(), "");
        assert_eq!(notify.outlet(), None);
        let config: Config = format!(
            "{TWO_PROBES}[history]\npath = {:?}\n{file}",
            dir.path().join("history.db").to_str().unwrap()
        )
        .parse()
        .unwrap();
        let notify = Notify::open(&config);
        let view = notify.view();
        assert_eq!(
            (
                view.kind,
                view.host.as_deref(),
                view.daily.as_deref(),
                view.from_page,
                view.file
            ),
            (
                Some(NotifyKind::Discord),
                Some("discord.com"),
                Some("07:30"),
                false,
                true
            )
        );

        notify.save(asked("off", None, None)).unwrap();
        assert_eq!((notify.outlet(), notify.view().from_page), (None, true));
        assert_eq!(Notify::open(&config).outlet(), None, "off outlasts a restart");

        let changes = notify.changes();
        let view = notify.save(asked("file", None, None)).unwrap();
        assert_eq!((view.kind, view.from_page), (Some(NotifyKind::Discord), false));
        assert!(changes.has_changed().unwrap());
        assert!(!dir.path().join(FILE_NAME).exists());
    }
}
