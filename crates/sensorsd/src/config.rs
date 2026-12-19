//! The daemon's one TOML file. Everything is checked when it's loaded, and
//! every problem is reported at once in words that say what to change, so a
//! bad edit fails `sensorsd --check` rather than a reading at three in the
//! morning. Nothing past this module validates configuration again.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ezo::{EzoKind, READ_WAIT, SHORT_WAIT};
use serde::Deserialize;

use crate::reading::SensorKind;

/// The most readings core's ingest endpoint takes in one request (core ADR 0033).
pub const MAX_BATCH: usize = 1000;

/// The longest interval between readings: a day. Past that the box isn't
/// monitoring anything, and a number near `u64::MAX` overflows the timers.
pub const MAX_INTERVAL_S: u64 = 86_400;
/// The longest gap between checks for an update: 30 days.
pub const MAX_CHECK_INTERVAL_H: u32 = 720;
/// Where the installed service keeps its history; `--fake-bus` refuses to write there.
pub const DEFAULT_HISTORY_PATH: &str = "/var/lib/sensorsd/history.db";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// What the owner calls this box, for the page's heading. The hostname
    /// stands in when there is none.
    #[serde(default)]
    pub name: Option<String>,
    /// Seconds between readings.
    #[serde(default = "default_interval_s")]
    pub interval_s: u64,
    /// What the probes sit in, which decides what the box reads into a change.
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub history: HistoryConfig,
    #[serde(default)]
    pub api: ApiConfig,
    #[serde(default)]
    pub probes: Vec<ProbeConfig>,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default)]
    pub publishers: Vec<PublisherConfig>,
    /// Where the charts' shading comes from.
    #[serde(default)]
    pub events: Vec<EventSourceConfig>,
    #[serde(default)]
    pub display: DisplayConfig,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default)]
    pub notify: NotifyConfig,
    /// The file this was loaded from; `None` for a config parsed from text.
    #[serde(skip)]
    pub origin: Option<crate::settings::Origin>,
}

/// What the water is for. The box measures the same either way; this only
/// decides what it makes of a change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Usage {
    /// A nutrient tank: a sudden fall in conductivity is water going in (ADR 0015).
    #[default]
    Hydroponics,
    /// Anything else: the box reports what it reads and draws no conclusions.
    Other,
}

/// Who is told what the box finds, beyond its own page (ADR 0016): one
/// webhook. The page's Settings can choose another in its place.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NotifyConfig {
    /// What kind of webhook `url` is; with `url`, turns notifications on.
    pub kind: Option<NotifyKind>,
    /// The webhook's address. Whoever has it can post to the channel, so it is kept as a token is.
    pub url: Option<Token>,
    /// When the summary of the last 24 hours is sent each day, `HH:MM` by
    /// the box's clock; none when left out.
    pub daily: Option<String>,
}

/// What a webhook takes: Slack's `{"text"}`, Discord's `{"content"}`, or
/// the box's own JSON for anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyKind {
    Slack,
    Discord,
    Custom,
}

impl NotifyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NotifyKind::Slack => "slack",
            NotifyKind::Discord => "discord",
            NotifyKind::Custom => "custom",
        }
    }
}

impl NotifyConfig {
    /// `daily` as a time of day; `None` when there is none or it can't be read.
    pub fn daily(&self) -> Option<chrono::NaiveTime> {
        chrono::NaiveTime::parse_from_str(self.daily.as_deref()?, "%H:%M").ok()
    }

    /// Where the file says to send; `None` when it doesn't.
    pub fn outlet(&self) -> Option<crate::notify::Outlet> {
        Some(crate::notify::Outlet {
            kind: self.kind?,
            url: self.url.clone()?,
            daily: self.daily(),
        })
    }
}

/// A system that knows what happened around the tank and serves it as
/// `GET /api/events` (ADR 0009): seedypod core, first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventSourceConfig {
    /// For the log and the health endpoint; unique among event sources.
    pub name: String,
    /// The base URL; `/api/events` is added to its path.
    pub url: String,
    pub token: Token,
    /// The kinds to ask for; every kind the source has when left out.
    #[serde(default)]
    pub kinds: Option<Vec<String>>,
}

/// The range each probe's reading should sit in. A target changes what the
/// page says about a reading and the band on its chart, never what is
/// recorded or published.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Targets {
    pub ph: Target,
    pub ec: Target,
    pub water_temp: Target,
}

/// In the sensor's unit: pH, mS/cm, °C.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub low: f64,
    pub high: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HistoryConfig {
    pub path: PathBuf,
    /// Readings older than this are dropped.
    pub retention_days: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ApiConfig {
    pub listen: SocketAddr,
    /// Names the box answers to besides its IP address, `localhost` and its
    /// own hostname: another DNS name, or the name a proxy forwards.
    pub allowed_hosts: Vec<String>,
}

/// One EZO circuit. `address` defaults to Atlas's for the sensor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(from = "RawProbe")]
pub struct ProbeConfig {
    pub sensor: SensorKind,
    pub address: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProbe {
    sensor: SensorKind,
    address: Option<u16>,
}

/// Where readings are pushed. Tagged on `kind`, so another consumer is
/// another variant.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PublisherConfig {
    Seedypod(SeedypodConfig),
}

/// seedypod core's `POST /api/readings` (core ADR 0033).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedypodConfig {
    /// Keys this publisher's cursor in the history; unique among publishers.
    pub name: String,
    /// Core's base URL, e.g. `http://seedypod.local:3000`.
    pub url: String,
    /// The external source's token from seedypod's Settings.
    pub token: Token,
    /// Readings per request when catching up.
    #[serde(default = "default_batch")]
    pub batch: usize,
}

/// A secret from the config. `Debug` never shows it, so a config can be
/// logged or put in an error whole; [`Token::expose`] is the one way to it.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

/// Where and why the file didn't parse. It carries the parser's message and
/// the position, never the line itself, which `toml` would print: the line
/// with the mistake may be the one with a token on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    message: String,
    /// Line and column, from 1.
    at: Option<(usize, usize)>,
}

/// The ST7789 on SPI0 (CE0). The pins are BCM GPIO numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DisplayConfig {
    pub enabled: bool,
    /// 0, or 180 for a display mounted the other way up.
    pub rotation: u16,
    pub backlight: bool,
    /// Seconds each page shows before the next.
    pub page_s: u64,
    pub dc_pin: u8,
    pub reset_pin: u8,
    pub backlight_pin: u8,
}

/// Which releases the box follows and whether it installs them unasked (ADR 0011). The
/// update helper reads `channel` from the file itself, so nothing the daemon is told can
/// change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct UpdateConfig {
    pub channel: Channel,
    /// Install a newer build when a check finds one, without being asked.
    pub auto: bool,
    /// Hours between checks for a newer build; 0 checks only when asked.
    pub check_interval_h: u32,
}

/// `stable` is the newest release from `main`; `dev` is the rolling build of `dev`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Stable,
    Dev,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("can't read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("not valid TOML for sensorsd: {0}")]
    Parse(ParseError),
    /// Every problem found, one per entry.
    #[error("{}", .0.join("\n"))]
    Invalid(Vec<String>),
}

/// The longest name the page has room for.
pub const MAX_NAME_CHARS: usize = 40;

impl Default for Targets {
    /// A leafy hydroponic reservoir: nutrients are taken up best between
    /// pH 5.5 and 6.5, and lettuce and herbs are fed at about 1 to 2 mS/cm.
    fn default() -> Self {
        Self {
            ph: Target { low: 5.5, high: 6.5 },
            ec: Target { low: 1.0, high: 2.0 },
            water_temp: Target {
                low: 18.0,
                high: 24.0,
            },
        }
    }
}

impl Targets {
    pub fn of(&self, sensor: SensorKind) -> Target {
        match sensor {
            SensorKind::Ph => self.ph,
            SensorKind::Ec => self.ec,
            SensorKind::WaterTemp => self.water_temp,
        }
    }

    pub fn set(&mut self, sensor: SensorKind, target: Target) {
        match sensor {
            SensorKind::Ph => self.ph = target,
            SensorKind::Ec => self.ec = target,
            SensorKind::WaterTemp => self.water_temp = target,
        }
    }
}

impl Target {
    /// What a target may span: a pH on the scale, a conductivity the K 1.0
    /// probe measures, water that is liquid.
    pub fn limits(sensor: SensorKind) -> (f64, f64) {
        match sensor {
            SensorKind::Ph => (0.0, 14.0),
            SensorKind::Ec => (0.0, 200.0),
            SensorKind::WaterTemp => (0.0, 50.0),
        }
    }

    /// Why this can't be `sensor`'s target, as the end of "… target": `None` when it can.
    pub fn problem(&self, sensor: SensorKind) -> Option<String> {
        let (floor, ceiling) = Self::limits(sensor);
        let unit = sensor.unit();
        if !(self.low.is_finite() && self.high.is_finite()) {
            Some("low and high must both be numbers".to_owned())
        } else if self.low >= self.high {
            Some(format!("low ({}) must be below high ({})", self.low, self.high))
        } else if self.low < floor || self.high > ceiling {
            Some(format!("must lie within {floor} to {ceiling} {unit}"))
        } else {
            None
        }
    }
}

/// Why `name` can't be the box's name; `None` when it can.
pub fn name_problem(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        Some("is empty: give the box a name, or leave the key out to use its hostname".to_owned())
    } else if name.chars().count() > MAX_NAME_CHARS {
        Some(format!("is longer than {MAX_NAME_CHARS} characters"))
    } else if name.chars().any(char::is_control) {
        Some("has a control character in it".to_owned())
    } else {
        None
    }
}

fn default_interval_s() -> u64 {
    60
}

fn default_batch() -> usize {
    500
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            path: DEFAULT_HISTORY_PATH.into(),
            retention_days: 365,
        }
    }
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            rotation: 0,
            backlight: true,
            page_s: 8,
            dc_pin: 25,
            reset_pin: 24,
            backlight_pin: 18,
        }
    }
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            channel: Channel::Stable,
            auto: false,
            check_interval_h: 24,
        }
    }
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Dev => "dev",
        }
    }
}

impl UpdateConfig {
    /// How long between checks, or `None` when the box only checks when asked.
    pub fn check_interval(&self) -> Option<Duration> {
        (self.check_interval_h > 0).then(|| Duration::from_secs(u64::from(self.check_interval_h) * 3600))
    }
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], 80)),
            allowed_hosts: Vec::new(),
        }
    }
}

impl From<RawProbe> for ProbeConfig {
    fn from(raw: RawProbe) -> Self {
        let sensor = raw.sensor;
        Self {
            sensor,
            address: raw
                .address
                .unwrap_or_else(|| ProbeConfig::circuit(sensor).default_addr()),
        }
    }
}

impl ProbeConfig {
    /// The EZO circuit that measures `sensor`.
    pub fn circuit(sensor: SensorKind) -> EzoKind {
        match sensor {
            SensorKind::Ph => EzoKind::Ph,
            SensorKind::Ec => EzoKind::Ec,
            SensorKind::WaterTemp => EzoKind::Rtd,
        }
    }
}

impl HistoryConfig {
    pub fn retention(&self) -> Duration {
        Duration::from_secs(u64::from(self.retention_days) * 86_400)
    }
}

impl PublisherConfig {
    pub fn name(&self) -> &str {
        match self {
            PublisherConfig::Seedypod(p) => &p.name,
        }
    }
}

impl Token {
    pub fn new(secret: String) -> Self {
        Self(secret)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

impl<'de> Deserialize<'de> for Token {
    /// A value of the wrong type is refused without being quoted, as serde's own message would.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)
            .map(Token)
            .map_err(|_| serde::de::Error::custom("the token must be a string in quotes"))
    }
}

impl ParseError {
    fn new(error: &toml::de::Error, text: &str) -> Self {
        let at = error.span().and_then(|span| {
            let before = text.get(..span.start)?;
            let line_start = before.rfind('\n').map_or(0, |i| i + 1);
            Some((
                before.matches('\n').count() + 1,
                before[line_start..].chars().count() + 1,
            ))
        });
        Self {
            message: error.message().lines().collect::<Vec<_>>().join(", "),
            at,
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.at {
            Some((line, column)) => write!(f, "line {line}, column {column}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::str::FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, ConfigError> {
        let config: Config =
            toml::from_str(text).map_err(|e| ConfigError::Parse(ParseError::new(&e, text)))?;
        config.validate()?;
        Ok(config)
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        let mut config: Config = text.parse()?;
        config.origin = Some(crate::settings::Origin {
            path: path.to_owned(),
            digest: crate::settings::digest(text.as_bytes()),
        });
        Ok(config)
    }

    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval_s)
    }

    /// The shortest interval one round of readings is sure to fit in, in
    /// whole seconds. Each read is a 900 ms wait and each compensation
    /// update a 300 ms one, and the driver waits once more on a circuit
    /// that's still processing, so a round can take twice its usual time.
    ///
    /// First contact with a circuit (see `probes`) adds up to 1.8 s to the
    /// round it happens in, at start and after a circuit has failed. That
    /// isn't counted: it fits in the margin above unless every circuit is
    /// also slow, and a round that does overrun only makes the next one
    /// late, once.
    pub fn min_interval_s(&self) -> u64 {
        let compensated = self.probes.iter().any(|p| p.sensor == SensorKind::WaterTemp);
        let round: Duration = self
            .probes
            .iter()
            .map(|p| match p.sensor {
                SensorKind::Ph | SensorKind::Ec if compensated => 2 * (READ_WAIT + SHORT_WAIT),
                _ => 2 * READ_WAIT,
            })
            .sum();
        round.as_secs_f64().ceil() as u64
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let mut problems = Vec::new();

        if self.probes.is_empty() {
            problems.push(
                "no probes are configured: add a [[probes]] block per circuit, e.g. sensor = \"ph\""
                    .to_owned(),
            );
        }
        for (i, probe) in self.probes.iter().enumerate() {
            let sensor = probe.sensor.as_str();
            // 0–7 and 120–127 are reserved by the I²C specification.
            if !(0x08..=0x77).contains(&probe.address) {
                problems.push(format!(
                    "address {} for the {sensor} probe isn't a usable 7-bit I²C address: use 8 to 119 \
                     (Atlas's default for {sensor} is {})",
                    probe.address,
                    ProbeConfig::circuit(probe.sensor).default_addr()
                ));
            }
            let earlier = &self.probes[..i];
            if earlier.iter().any(|p| p.sensor == probe.sensor) {
                problems.push(format!(
                    "more than one [[probes]] block has sensor = \"{sensor}\": keep one"
                ));
            }
            if let Some(other) = earlier
                .iter()
                .find(|p| p.address == probe.address && p.sensor != probe.sensor)
            {
                problems.push(format!(
                    "the {} and {sensor} probes are both at address {}: each circuit needs its own",
                    other.sensor.as_str(),
                    probe.address
                ));
            }
        }

        if let Some(why) = self.name.as_deref().and_then(name_problem) {
            problems.push(format!("name {why}"));
        }
        for sensor in [SensorKind::Ph, SensorKind::Ec, SensorKind::WaterTemp] {
            if let Some(why) = self.targets.of(sensor).problem(sensor) {
                problems.push(format!("targets.{}: {why}", sensor.as_str()));
            }
        }

        let floor = self.min_interval_s();
        if !self.probes.is_empty() && self.interval_s < floor {
            problems.push(format!(
                "interval_s = {} is too short: one round of {} can take {floor} s \
                 (about a second per read, twice that when a circuit is slow to answer); use {floor} or more",
                self.interval_s,
                match self.probes.len() {
                    1 => "1 probe".to_owned(),
                    n => format!("{n} probes"),
                },
            ));
        }

        if self.interval_s > MAX_INTERVAL_S {
            problems.push(format!(
                "interval_s = {} is too long: use {MAX_INTERVAL_S} (one reading a day) or less",
                self.interval_s
            ));
        }

        if self.history.retention_days == 0 {
            problems.push("history.retention_days = 0 would keep no history: use 1 or more".to_owned());
        }

        for host in &self.api.allowed_hosts {
            let name = host.strip_suffix('.').unwrap_or(host);
            let labels_ok = name.split('.').all(|l| {
                !l.is_empty()
                    && l.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            });
            if !labels_ok {
                problems.push(format!(
                    "api.allowed_hosts has \"{host}\", which isn't a host name: give the name alone, \
                     without http://, a port or a path, e.g. \"sensors.example.net\""
                ));
            }
        }

        for (i, publisher) in self.publishers.iter().enumerate() {
            let name = publisher.name();
            if name.trim().is_empty() {
                problems.push("a [[publishers]] block has an empty name: give each a unique name".to_owned());
            } else if self.publishers[..i].iter().any(|p| p.name() == name) {
                problems.push(format!(
                    "more than one [[publishers]] block is named \"{name}\": names must be unique, \
                     each keeps its own place in the history"
                ));
            }
            match publisher {
                PublisherConfig::Seedypod(p) => {
                    if let Err(why) = publisher_url(&p.url) {
                        problems.push(format!(
                            "publisher \"{name}\": url {why}: give seedypod's address, \
                             e.g. http://seedypod.local:3000"
                        ));
                    }
                    if p.token.expose().trim().is_empty() {
                        problems.push(format!(
                            "publisher \"{name}\": token is empty: paste the source's token from seedypod's Settings"
                        ));
                    }
                    if !(1..=MAX_BATCH).contains(&p.batch) {
                        problems.push(format!(
                            "publisher \"{name}\": batch = {} must be between 1 and {MAX_BATCH} \
                             (the most seedypod accepts in one request)",
                            p.batch
                        ));
                    }
                }
            }
        }

        match (self.notify.kind, &self.notify.url) {
            (Some(kind), Some(url)) => {
                if crate::notify::url_problem(kind, url.expose()).is_some() {
                    problems.push(format!(
                        "notify: url isn't a webhook's address: paste the whole address, starting with https://{}",
                        if kind == NotifyKind::Custom { " or http://" } else { "" }
                    ));
                }
            }
            (None, None) => {}
            (Some(_), None) => problems.push(
                "notify: kind is set without url: add the webhook's address, or remove [notify]".to_owned(),
            ),
            (None, Some(_)) => problems.push(
                "notify: url is set without kind: say kind = \"slack\", \"discord\" or \"custom\"".to_owned(),
            ),
        }
        if self.notify.daily.is_some() && self.notify.daily().is_none() {
            problems.push(format!(
                "notify: daily = \"{}\" isn't a time of day: use 24-hour HH:MM, e.g. \"08:00\"",
                self.notify.daily.as_deref().unwrap_or_default()
            ));
        }

        for (i, source) in self.events.iter().enumerate() {
            let name = &source.name;
            if name.trim().is_empty() {
                problems.push("an [[events]] block has an empty name: give each a unique name".to_owned());
            } else if self.events[..i].iter().any(|s| &s.name == name) {
                problems.push(format!(
                    "more than one [[events]] block is named \"{name}\": names must be unique"
                ));
            }
            if let Err(why) = publisher_url(&source.url) {
                problems.push(format!(
                    "event source \"{name}\": url {}: give the address of the system that has the events, \
                     e.g. http://seedypod.local:3000",
                    why.replace("/api/readings", "/api/events")
                ));
            }
            if source.token.expose().trim().is_empty() {
                problems.push(format!(
                    "event source \"{name}\": token is empty: paste the source's token from seedypod's Settings"
                ));
            }
            for kind in source.kinds.iter().flatten() {
                let plain = !kind.is_empty()
                    && kind
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
                if !plain {
                    problems.push(format!(
                        "event source \"{name}\": kinds has \"{kind}\", which isn't a kind: use lower-case names \
                         such as \"light\" and \"pump\""
                    ));
                }
            }
        }

        let display = &self.display;
        if !matches!(display.rotation, 0 | 180) {
            problems.push(format!(
                "display.rotation = {} isn't supported: the screens are landscape, so use 0, \
                 or 180 if the display is mounted the other way up",
                display.rotation
            ));
        }
        if !(1..=3600).contains(&display.page_s) {
            problems.push(format!(
                "display.page_s = {} must be between 1 and 3600 seconds",
                display.page_s
            ));
        }
        let pins = [
            ("dc_pin", display.dc_pin),
            ("reset_pin", display.reset_pin),
            ("backlight_pin", display.backlight_pin),
        ];
        for (i, &(name, pin)) in pins.iter().enumerate() {
            // The I²C bus the probes are on, and SPI0 with both its chip selects.
            if pin > 27 || matches!(pin, 2 | 3 | 7..=11) {
                problems.push(format!(
                    "display.{name} = {pin} can't be used: pick a free GPIO from 0 to 27 \
                     (2 and 3 are the probes' I²C bus, 7 to 11 are the display's SPI)"
                ));
            }
            if let Some((other, _)) = pins[..i].iter().find(|(_, p)| *p == pin) {
                problems.push(format!(
                    "display.{other} and display.{name} are both GPIO {pin}: each needs its own"
                ));
            }
        }

        if self.update.check_interval_h > MAX_CHECK_INTERVAL_H {
            problems.push(format!(
                "update.check_interval_h = {} is too long: use {MAX_CHECK_INTERVAL_H} (30 days) or less, \
                 or 0 to check only when asked",
                self.update.check_interval_h
            ));
        }

        if problems.is_empty() {
            Ok(())
        } else {
            Err(ConfigError::Invalid(problems))
        }
    }
}

/// A publisher's base URL, parsed the way the request will use it: http or
/// https, a host, and nothing a path can't be added to. The error finishes
/// the sentence "url …"; it leaves out a url that carries a password.
pub(crate) fn publisher_url(url: &str) -> Result<reqwest::Url, String> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"));
    // The parser would read `http:///api` as the host `api`.
    if rest.is_none_or(|rest| rest.starts_with(['/', '\\'])) {
        return Err(format!(
            "= \"{url}\" must start with http:// or https:// and name a host"
        ));
    }
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("= \"{url}\" isn't a URL ({e})"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("must not carry a user name or password: the token goes in `token`".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!(
            "= \"{url}\" must not have a query (?…) or a fragment (#…): /api/readings is added to its path"
        ));
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO_PROBES: &str = "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\n";

    fn publisher(fields: &str) -> String {
        format!("{TWO_PROBES}[[publishers]]\nkind = \"seedypod\"\n{fields}")
    }

    fn problems(text: &str) -> Vec<String> {
        match text.parse::<Config>() {
            Err(ConfigError::Invalid(problems)) => problems,
            other => panic!("expected validation problems, got {other:?}"),
        }
    }

    /// The one problem a config has, so a test also proves nothing else fired.
    fn problem(text: &str) -> String {
        let mut problems = problems(text);
        assert_eq!(problems.len(), 1, "{problems:?}");
        problems.remove(0)
    }

    #[test]
    fn notify_needs_a_kind_an_address_of_that_kind_and_a_daily_time_that_is_one() {
        let notify = |fields: &str| format!("{TWO_PROBES}[notify]\n{fields}").parse::<Config>();
        let config = notify(
            "kind = \"slack\"\nurl = \"https://hooks.slack.com/services/T0/B0/s3cret\"\ndaily = \"08:00\"\n",
        )
        .unwrap();
        let outlet = config.notify.outlet().unwrap();
        assert_eq!(outlet.kind, NotifyKind::Slack);
        assert_eq!(outlet.daily, chrono::NaiveTime::from_hms_opt(8, 0, 0));
        assert!(
            !format!("{:?}", config.notify).contains("s3cret"),
            "the address is never printed"
        );
        assert!(notify("kind = \"custom\"\nurl = \"http://192.168.1.5:8080/hook\"\n").is_ok());

        let err = notify("kind = \"discord\"\nurl = \"http://discord.com/s3cret\"\ndaily = \"8am\"\n")
            .unwrap_err()
            .to_string();
        assert!(err.contains("url isn't a webhook's address"), "{err}");
        assert!(err.contains("daily = \"8am\" isn't a time of day"), "{err}");
        assert!(!err.contains("s3cret"), "{err}");
        assert!(notify("kind = \"slack\"\n")
            .unwrap_err()
            .to_string()
            .contains("without url"));
        assert!(notify("url = \"https://x.example/h\"\n")
            .unwrap_err()
            .to_string()
            .contains("without kind"));
        let none: Config = TWO_PROBES.parse().unwrap();
        assert_eq!(none.notify.outlet(), None);
    }

    #[test]
    fn usage_is_hydroponics_unless_the_file_says_other() {
        let other: Config = format!("usage = \"other\"\n{TWO_PROBES}").parse().unwrap();
        assert_eq!(other.usage, Usage::Other);
        let err = format!("usage = \"pool\"\n{TWO_PROBES}")
            .parse::<Config>()
            .unwrap_err();
        assert!(err.to_string().contains("hydroponics"), "{err}");
    }

    #[test]
    fn the_packaged_example_parses_to_the_defaults() {
        let example: Config = include_str!("../../../packaging/config.example.toml")
            .parse()
            .unwrap();
        let minimal: Config = TWO_PROBES.parse().unwrap();
        assert_eq!(example, minimal);
        assert_eq!(example.interval(), Duration::from_secs(60));
        assert_eq!(example.usage, Usage::Hydroponics);
        assert_eq!(
            example.history.path,
            PathBuf::from("/var/lib/sensorsd/history.db")
        );
        assert_eq!(example.history.retention(), Duration::from_secs(365 * 86_400));
        assert_eq!(example.api.listen, "0.0.0.0:80".parse().unwrap());
        assert!(example.publishers.is_empty());
        assert!(!example.display.enabled);
    }

    #[test]
    fn the_example_with_its_optional_blocks_uncommented_parses_too() {
        let text: String = include_str!("../../../packaging/config.example.toml")
            .lines()
            .map(|line| {
                let uncommented = line.strip_prefix("# ").unwrap_or(line);
                let is_toml = uncommented.starts_with('[') || uncommented.contains(" = ");
                format!("{}\n", if is_toml { uncommented } else { line })
            })
            .collect();
        let config: Config = text.parse().unwrap();
        assert_eq!(
            config.probes.iter().map(|p| p.sensor).collect::<Vec<_>>(),
            [SensorKind::Ph, SensorKind::Ec, SensorKind::WaterTemp]
        );
        let [PublisherConfig::Seedypod(seedypod)] = config.publishers.as_slice() else {
            panic!("expected the seedypod publisher, got {:?}", config.publishers);
        };
        assert_eq!(seedypod.name, "seedypod");
        assert_eq!(seedypod.url, "http://seedypod.local:3000");
        assert_eq!(seedypod.batch, 500);
        assert_eq!(config.name.as_deref(), Some("Lettuce tank"));
        assert_eq!(config.targets, Targets::default());
    }

    #[test]
    fn probes_default_to_atlas_addresses() {
        let config: Config =
            "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\n[[probes]]\nsensor = \"water_temp\"\n"
                .parse()
                .unwrap();
        assert_eq!(
            config.probes.iter().map(|p| p.address).collect::<Vec<_>>(),
            [99, 100, 102]
        );
        let moved: Config = "[[probes]]\nsensor = \"ph\"\naddress = 98\n".parse().unwrap();
        assert_eq!(
            moved.probes,
            [ProbeConfig {
                sensor: SensorKind::Ph,
                address: 98
            }]
        );
    }

    #[test]
    fn unknown_keys_and_kinds_are_refused() {
        for text in [
            format!("{TWO_PROBES}intervall_s = 60\n"),
            format!("interval = 60\n{TWO_PROBES}"),
            "[[probes]]\nsensor = \"ph\"\naddr = 99\n".to_owned(),
            "[[probes]]\nsensor = \"orp\"\n".to_owned(),
            format!("{TWO_PROBES}[history]\nretention = 3\n"),
            format!("{TWO_PROBES}[display]\nrotate = 180\n"),
            format!("{TWO_PROBES}[api]\nlisten = \"everywhere\"\n"),
            format!("{TWO_PROBES}[[publishers]]\nkind = \"mqtt\"\nname = \"ha\"\n"),
            publisher("name = \"a\"\nurl = \"http://a\"\ntoken = \"t\"\nbatchsize = 5\n"),
        ] {
            assert!(
                matches!(text.parse::<Config>(), Err(ConfigError::Parse(_))),
                "{text}"
            );
        }
    }

    #[test]
    fn a_config_without_probes_says_how_to_add_one() {
        assert!(problem("interval_s = 60\n").contains("[[probes]]"));
    }

    #[test]
    fn the_interval_has_to_fit_a_round_of_readings() {
        let two: Config = TWO_PROBES.parse().unwrap();
        assert_eq!(two.min_interval_s(), 4);
        assert!(format!("interval_s = 4\n{TWO_PROBES}").parse::<Config>().is_ok());
        let short = problem(&format!("interval_s = 3\n{TWO_PROBES}"));
        assert!(
            short.contains("interval_s = 3") && short.contains("use 4 or more"),
            "{short}"
        );

        // With an RTD the pH and EC circuits also take the temperature each round.
        let with_rtd = format!("{TWO_PROBES}[[probes]]\nsensor = \"water_temp\"\n");
        assert_eq!(with_rtd.parse::<Config>().unwrap().min_interval_s(), 7);
        assert!(problem(&format!("interval_s = 6\n{with_rtd}")).contains("use 7 or more"));

        assert!(problem("interval_s = 0\n[[probes]]\nsensor = \"ph\"\n").contains("1 probe "));
    }

    #[test]
    fn the_interval_is_at_most_a_day() {
        assert!(format!("interval_s = 86400\n{TWO_PROBES}")
            .parse::<Config>()
            .is_ok());
        for interval in [86_401, u64::MAX / 2, i64::MAX as u64] {
            let long = problem(&format!("interval_s = {interval}\n{TWO_PROBES}"));
            assert!(
                long.contains(&format!("interval_s = {interval} is too long"))
                    && long.contains("86400 (one reading a day) or less"),
                "{long}"
            );
        }
    }

    #[test]
    fn a_syntax_error_says_where_without_quoting_the_line() {
        let shown = |text: &str| match text.parse::<Config>() {
            Err(e @ ConfigError::Parse(_)) => format!("{e} {e:?}"),
            other => panic!("expected a parse error, got {other:?}"),
        };
        for token_line in [
            "token = \"s3cret-token\" oops",
            "token = \"s3cret-token",
            "token = s3cret-token",
            "token = 's3cret-token' = 5",
            "token = 5337712345",
            "token = [\"s3cret-token\"]",
            "token == \"s3cret-token\"",
        ] {
            let said = shown(&publisher(&format!(
                "name = \"a\"\nurl = \"http://a\"\n{token_line}\n"
            )));
            assert!(
                !said.contains("s3cret") && !said.contains("5337712345"),
                "{token_line}: {said}"
            );
            // A value of the wrong type is reported at its [[publishers]] block.
            assert!(
                said.contains("line 9, column ") || said.contains("line 5, column 1: the token must be"),
                "{token_line}: {said}"
            );
            assert_eq!(said.lines().count(), 1, "{said}");
        }

        let said = shown("interval_s = 60\n[[probes]\nsensor = \"ph\"\n");
        assert!(
            said.starts_with("not valid TOML for sensorsd: line 2, column 10: unclosed array table"),
            "{said}"
        );
    }

    #[test]
    fn a_sensor_or_an_address_can_only_be_used_once() {
        let twice = problem("[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ph\"\naddress = 98\n");
        assert!(twice.contains("sensor = \"ph\""), "{twice}");
        let shared = problem("[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\naddress = 99\n");
        assert!(shared.contains("ph and ec") && shared.contains("99"), "{shared}");
    }

    #[test]
    fn an_address_has_to_be_a_usable_seven_bit_one() {
        for address in [0, 7, 120, 128, 300] {
            let text = format!("[[probes]]\nsensor = \"ph\"\naddress = {address}\n");
            let said = problem(&text);
            assert!(
                said.contains(&format!("address {address}")) && said.contains("8 to 119"),
                "{said}"
            );
        }
        for address in [8, 119] {
            let text = format!("[[probes]]\nsensor = \"ph\"\naddress = {address}\n");
            assert!(text.parse::<Config>().is_ok());
        }
        assert!(matches!(
            "[[probes]]\nsensor = \"ph\"\naddress = -1\n".parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn allowed_hosts_are_bare_host_names() {
        let config: Config =
            format!("{TWO_PROBES}[api]\nallowed_hosts = [\"Sensors.example.net\", \"tank\"]\n")
                .parse()
                .unwrap();
        assert_eq!(config.api.allowed_hosts, ["Sensors.example.net", "tank"]);
        assert!(TWO_PROBES.parse::<Config>().unwrap().api.allowed_hosts.is_empty());
        for bad in ["http://tank", "tank:8080", "tank/", "", "a..b", "*"] {
            let said = problem(&format!("{TWO_PROBES}[api]\nallowed_hosts = [\"{bad}\"]\n"));
            assert!(
                said.contains("api.allowed_hosts") && said.contains("isn't a host name"),
                "{said}"
            );
        }
    }

    #[test]
    fn targets_default_to_a_leafy_reservoir_and_must_make_sense() {
        let config: Config = TWO_PROBES.parse().unwrap();
        assert_eq!(config.targets.of(SensorKind::Ph), Target { low: 5.5, high: 6.5 });
        assert_eq!(config.targets.of(SensorKind::Ec), Target { low: 1.0, high: 2.0 });
        let set: Config = format!("{TWO_PROBES}[targets.ph]\nlow = 5.8\nhigh = 6.2\n")
            .parse()
            .unwrap();
        assert_eq!(set.targets.ph, Target { low: 5.8, high: 6.2 });
        assert_eq!(set.targets.ec, Targets::default().ec);

        let said = problem(&format!("{TWO_PROBES}[targets.ph]\nlow = 7\nhigh = 6\n"));
        assert!(
            said.contains("targets.ph") && said.contains("below high"),
            "{said}"
        );
        let said = problem(&format!("{TWO_PROBES}[targets.ec]\nlow = 1\nhigh = 300\n"));
        assert!(
            said.contains("targets.ec") && said.contains("0 to 200 mS/cm"),
            "{said}"
        );
        // Half a target is a typo, not a default.
        assert!(matches!(
            format!("{TWO_PROBES}[targets.ph]\nlow = 5\n").parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn the_box_may_be_given_a_short_name() {
        let named: Config = format!("name = \"Lettuce tank\"\n{TWO_PROBES}").parse().unwrap();
        assert_eq!(named.name.as_deref(), Some("Lettuce tank"));
        assert_eq!(TWO_PROBES.parse::<Config>().unwrap().name, None);
        assert!(problem(&format!("name = \" \"\n{TWO_PROBES}")).contains("name is empty"));
        let long = "x".repeat(41);
        assert!(problem(&format!("name = \"{long}\"\n{TWO_PROBES}")).contains("longer than 40"));
    }

    #[test]
    fn event_sources_are_named_urls_with_tokens_that_are_never_printed() {
        let source = |fields: &str| format!("{TWO_PROBES}[[events]]\n{fields}");
        let config: Config = source(
            "name = \"seedypod\"\nurl = \"http://seedypod.local:3000\"\ntoken = \"s3cret-token\"\nkinds = [\"light\", \"pump\"]\n",
        )
        .parse()
        .unwrap();
        assert_eq!(
            config.events[0].kinds.as_deref(),
            Some(&["light".to_owned(), "pump".to_owned()][..])
        );
        assert!(!format!("{config:?}").contains("s3cret-token"));
        assert!(TWO_PROBES.parse::<Config>().unwrap().events.is_empty());

        let said = problems(&source(
            "name = \"\"\nurl = \"seedypod.local\"\ntoken = \"\"\nkinds = [\"Light!\"]\n",
        ));
        assert_eq!(said.len(), 4, "{said:?}");
        assert!(
            said[1].contains("http:// or https://") && said[3].contains("isn't a kind"),
            "{said:?}"
        );
        let twice = "[[events]]\nname = \"a\"\nurl = \"http://a\"\ntoken = \"t\"\n";
        assert!(problem(&format!("{TWO_PROBES}{twice}{twice}")).contains("unique"));
    }

    #[test]
    fn retention_of_zero_days_is_refused() {
        assert!(problem(&format!("{TWO_PROBES}[history]\nretention_days = 0\n")).contains("retention_days"));
    }

    #[test]
    fn the_display_defaults_to_off_on_adafruits_pins() {
        let config: Config = TWO_PROBES.parse().unwrap();
        assert_eq!(
            config.display,
            DisplayConfig {
                enabled: false,
                rotation: 0,
                backlight: true,
                page_s: 8,
                dc_pin: 25,
                reset_pin: 24,
                backlight_pin: 18,
            }
        );
        let set: Config = format!(
            "{TWO_PROBES}[display]\nenabled = true\nrotation = 180\nbacklight = false\npage_s = 5\n\
             dc_pin = 22\nreset_pin = 27\nbacklight_pin = 17\n"
        )
        .parse()
        .unwrap();
        assert!(set.display.enabled && !set.display.backlight);
        assert_eq!((set.display.rotation, set.display.page_s), (180, 5));
        assert_eq!(
            (
                set.display.dc_pin,
                set.display.reset_pin,
                set.display.backlight_pin
            ),
            (22, 27, 17)
        );
    }

    #[test]
    fn display_settings_that_cannot_work_are_refused() {
        let display = |fields: &str| format!("{TWO_PROBES}[display]\n{fields}\n");
        let sideways = problem(&display("rotation = 90"));
        assert!(
            sideways.contains("rotation = 90") && sideways.contains("0, or 180"),
            "{sideways}"
        );
        assert!(problem(&display("page_s = 0")).contains("between 1 and 3600"));
        for pin in [2, 3, 8, 10, 11, 28] {
            let said = problem(&display(&format!("dc_pin = {pin}")));
            assert!(said.contains(&format!("display.dc_pin = {pin}")), "{said}");
        }
        let shared = problem(&display("reset_pin = 25"));
        assert!(
            shared.contains("display.dc_pin and display.reset_pin are both GPIO 25"),
            "{shared}"
        );
    }

    #[test]
    fn publisher_names_are_unique() {
        let one = "[[publishers]]\nkind = \"seedypod\"\nname = \"tank\"\nurl = \"http://a\"\ntoken = \"t\"\n";
        let said = problem(&format!("{TWO_PROBES}{one}{one}"));
        assert!(said.contains("\"tank\"") && said.contains("unique"), "{said}");
        assert!(
            problem(&publisher("name = \" \"\nurl = \"http://a\"\ntoken = \"t\"\n")).contains("empty name")
        );
    }

    #[test]
    fn a_publisher_batch_stays_within_what_core_accepts() {
        let config = |batch: usize| {
            publisher(&format!(
                "name = \"a\"\nurl = \"http://a\"\ntoken = \"t\"\nbatch = {batch}\n"
            ))
        };
        assert!(config(1).parse::<Config>().is_ok());
        assert!(config(1000).parse::<Config>().is_ok());
        assert!(problem(&config(1001)).contains("between 1 and 1000"));
        assert!(problem(&config(0)).contains("between 1 and 1000"));
    }

    #[test]
    fn a_publisher_url_is_http_or_https_with_a_host() {
        let config = |url: &str| publisher(&format!("name = \"a\"\nurl = \"{url}\"\ntoken = \"t\"\n"));
        for url in [
            "http://seedypod.local:3000",
            "https://example.org/base/",
            "http://192.168.1.20",
            "http://[fe80::1]:3000/base",
        ] {
            assert!(config(url).parse::<Config>().is_ok(), "{url}");
        }
        for (url, why) in [
            ("http://[", "isn't a URL"),
            ("http://", "isn't a URL"),
            ("http://:3000", "isn't a URL"),
            ("http://a:bad", "isn't a URL"),
            ("http://a:99999", "isn't a URL"),
            ("http://seedypod .local", "isn't a URL"),
            ("http://a?x=1", "must not have a query"),
            ("https://a/base#frag", "must not have a query"),
            ("http://a?", "must not have a query"),
            ("http://user@a", "must not carry a user name or password"),
        ] {
            assert!(
                problem(&config(url)).contains(why),
                "{url}: {}",
                problem(&config(url))
            );
        }
        let with_password = problem(&config("http://user:hunter2@a"));
        assert!(with_password.contains("must not carry a user name or password"));
        assert!(!with_password.contains("hunter2"), "{with_password}");
        for url in [
            "seedypod.local:3000",
            "ftp://seedypod.local",
            "http:///api",
            "http:seedypod.local",
            "",
        ] {
            assert!(problem(&config(url)).contains("http:// or https://"), "{url}");
        }
    }

    #[test]
    fn the_token_is_required_and_never_printed() {
        assert!(matches!(
            publisher("name = \"a\"\nurl = \"http://a\"\n").parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
        assert!(
            problem(&publisher("name = \"a\"\nurl = \"http://a\"\ntoken = \"\"\n"))
                .contains("token is empty")
        );

        let config: Config = publisher("name = \"a\"\nurl = \"http://a\"\ntoken = \"s3cret-token\"\n")
            .parse()
            .unwrap();
        let PublisherConfig::Seedypod(seedypod) = &config.publishers[0];
        assert_eq!(seedypod.token.expose(), "s3cret-token");
        let debug = format!("{config:?} {config:#?}");
        assert!(!debug.contains("s3cret-token"), "{debug}");
        assert!(debug.contains("[redacted]"));

        // A problem elsewhere in the publisher doesn't quote the token either.
        let said = problems(&publisher(
            "name = \"a\"\nurl = \"nope\"\ntoken = \"s3cret-token\"\nbatch = 5000\n",
        ));
        assert_eq!(said.len(), 2);
        assert!(!said.join(" ").contains("s3cret-token"));
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        let said = problems(
            "interval_s = 1\n[[probes]]\nsensor = \"ph\"\naddress = 200\n[[probes]]\nsensor = \"ph\"\n\
             [history]\nretention_days = 0\n",
        );
        assert_eq!(said.len(), 4, "{said:?}");
        let shown = ConfigError::Invalid(said).to_string();
        assert_eq!(shown.lines().count(), 4);
    }

    #[test]
    fn updates_follow_stable_and_wait_to_be_asked_unless_told_otherwise() {
        let config: Config = TWO_PROBES.parse().unwrap();
        assert_eq!(
            config.update,
            UpdateConfig {
                channel: Channel::Stable,
                auto: false,
                check_interval_h: 24
            }
        );
        assert_eq!(config.update.check_interval(), Some(Duration::from_secs(86_400)));

        let config: Config =
            format!("{TWO_PROBES}[update]\nchannel = \"dev\"\nauto = true\ncheck_interval_h = 0\n")
                .parse()
                .unwrap();
        assert_eq!(config.update.channel, Channel::Dev);
        assert!(config.update.auto);
        assert_eq!(config.update.check_interval(), None);

        // The channel is one of two names, never a place to download from.
        assert!(matches!(
            format!("{TWO_PROBES}[update]\nchannel = \"https://example.net/builds\"\n").parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
        assert!(matches!(
            format!("{TWO_PROBES}[update]\nurl = \"https://example.net\"\n").parse::<Config>(),
            Err(ConfigError::Parse(_))
        ));
        assert!(
            problem(&format!("{TWO_PROBES}[update]\ncheck_interval_h = 721\n")).contains("check_interval_h")
        );
    }

    #[test]
    fn a_missing_file_names_its_path() {
        let err = Config::load(Path::new("/nonexistent/sensorsd.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::Read { .. }));
        assert!(err.to_string().contains("/nonexistent/sensorsd.toml"));
    }
}
