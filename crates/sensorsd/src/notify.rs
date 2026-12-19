//! Telling a person, in Slack (ADR 0016): a message when a top-off is
//! noticed, another when it has settled with what to do about the water,
//! and a summary of the last 24 hours once a day. All of it is opt-in: with
//! no `[notify.slack]` in the config nothing here runs, and the box needs
//! no way out of the LAN.
//!
//! **Never in the way.** Messages are composed and sent on tasks of their
//! own. A webhook that is down or slow costs the message, after
//! [`ATTEMPTS`] tries, and nothing else; the reading loop never hears of it.
//!
//! **The webhook is a secret.** Whoever has it can post to the channel. It
//! lives in the config file only, is never in a reply or in the log, and an
//! error from the HTTP client is stripped of its URL before it is kept.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local, NaiveTime, TimeDelta, TimeZone, Utc};
use reqwest::header::CONTENT_TYPE;
use serde::Serialize;
use tokio::sync::{mpsc, watch};

use crate::advice::{self, advice, Advice};
use crate::config::{SlackConfig, Target, Targets, Usage};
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
/// What the summary looks back over.
pub const DAY: TimeDelta = TimeDelta::hours(24);
/// A change over the day smaller than this reads as "steady": pH, mS/cm, °C.
const STEADY: [(SensorKind, f64); 3] = [
    (SensorKind::Ph, 0.05),
    (SensorKind::Ec, 0.025),
    (SensorKind::WaterTemp, 0.5),
];
/// The name a box without one goes by in a message.
const UNNAMED: &str = "Water sensors";

/// How Slack is doing, for the health endpoint. Never the webhook.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    /// `idle` before the first message, then `ok` or `failing`.
    pub state: &'static str,
    pub last_success: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    /// The local time of the daily summary, `HH:MM`; `null` when there is none.
    pub daily: Option<String>,
}

struct Inner {
    queue: mpsc::UnboundedSender<String>,
    status: Mutex<Status>,
}

/// Where messages are handed over. A cheap clone of one queue.
#[derive(Clone)]
pub struct Notifier(Arc<Inner>);

impl Notifier {
    /// Queue a message. It is sent in turn, in the background.
    pub fn send(&self, text: String) {
        let _ = self.0.queue.send(text);
    }

    pub fn status(&self) -> Status {
        self.0.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Start sending to the webhook, inside a tokio runtime. The task runs
/// until it is aborted or every [`Notifier`] has gone.
pub fn spawn(config: &SlackConfig) -> anyhow::Result<(Notifier, tokio::task::JoinHandle<()>)> {
    spawn_pacing(config, BACKOFF)
}

fn spawn_pacing(
    config: &SlackConfig,
    backoff: [Duration; ATTEMPTS - 1],
) -> anyhow::Result<(Notifier, tokio::task::JoinHandle<()>)> {
    let endpoint = reqwest::Url::parse(config.webhook.expose())
        .map_err(|_| anyhow::anyhow!("the webhook isn't a URL"))?;
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let (queue, mut waiting) = mpsc::unbounded_channel::<String>();
    let notifier = Notifier(Arc::new(Inner {
        queue,
        status: Mutex::new(Status {
            state: "idle",
            last_success: None,
            last_error: None,
            daily: config.daily().map(|at| at.format("%H:%M").to_string()),
        }),
    }));
    let inner = Arc::downgrade(&notifier.0);
    let task = tokio::spawn(async move {
        while let Some(text) = waiting.recv().await {
            let mut outcome = Err(String::new());
            for attempt in 0..ATTEMPTS {
                outcome = post(&client, &endpoint, &text).await;
                match &outcome {
                    Ok(()) => break,
                    Err(why) => tracing::warn!(attempt = attempt + 1, "Slack didn't take a message: {why}"),
                }
                if let Some(wait) = backoff.get(attempt) {
                    tokio::time::sleep(*wait).await;
                }
            }
            let Some(inner) = inner.upgrade() else { return };
            let mut status = inner.status.lock().unwrap_or_else(|e| e.into_inner());
            match outcome {
                Ok(()) => {
                    status.state = "ok";
                    status.last_success = Some(Utc::now());
                    status.last_error = None;
                }
                Err(why) => {
                    status.state = "failing";
                    status.last_error = Some(why);
                }
            }
        }
    });
    Ok((notifier, task))
}

async fn post(client: &reqwest::Client, endpoint: &reqwest::Url, text: &str) -> Result<(), String> {
    let sent = client
        .post(endpoint.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(serde_json::json!({ "text": text }).to_string())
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

/// A time Slack shows in the reader's own zone, with UTC for where it can't.
fn clock(at: DateTime<Utc>) -> String {
    format!("<!date^{}^{{time}}|{} UTC>", at.timestamp(), at.format("%H:%M"))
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
pub fn detected(name: &str, top_off: &TopOff, ph_now: Option<f64>, ec_now: Option<f64>) -> String {
    let levels = [
        moved(SensorKind::Ec, Some(top_off.before.ec), ec_now),
        moved(SensorKind::Ph, top_off.before.ph, ph_now),
    ];
    format!(
        "*{name}* · top-off detected at {}\n{}. The water is still mixing, so wait before adjusting anything; \
         the box is reading every 10 seconds and will say when it has settled.",
        clock(top_off.at),
        levels.into_iter().flatten().collect::<Vec<_>>().join(", "),
    )
}

/// The top-off has settled, or the box has stopped waiting for it to.
pub fn settled(name: &str, top_off: &TopOff, targets: &Targets, usage: Usage) -> String {
    let Some(after) = top_off.after else {
        return format!(
            "*{name}* · the top-off at {} hasn't settled\nEC was still moving after 45 minutes, so the box has \
             stopped waiting. Check the tank before adjusting anything.",
            clock(top_off.at)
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
        "*{name}* · the top-off at {} has settled\n{}\n{}",
        clock(top_off.at),
        levels.into_iter().flatten().collect::<Vec<_>>().join(", "),
        if to_do.is_empty() {
            "Nothing to do: the water is inside its targets.".to_owned()
        } else {
            format!("*What to do*\n{}", bullets(&to_do))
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

    fn line(&self, target: Target) -> String {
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
            "• *{}* {} · {trend}{over} · low {}, high {} · {position} its target of {}",
            short(sensor),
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
    name: &str,
    days: &[(SensorKind, Option<Day>)],
    top_offs: &[TopOff],
    targets: &Targets,
    usage: Usage,
    now: DateTime<Utc>,
) -> String {
    let mut lines = vec![format!("*{name}* · the last 24 hours")];
    for (sensor, day) in days {
        lines.push(match day {
            Some(day) => day.line(targets.of(*sensor)),
            None => format!("• *{}* no readings the box stands by", short(*sensor)),
        });
    }
    if !top_offs.is_empty() {
        let times: Vec<String> = top_offs.iter().map(|t| clock(t.at)).collect();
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
            lines.push(format!("*What to do*\n{}", bullets(&to_do)));
        } else if !days.is_empty() && days.iter().all(|(_, day)| day.is_some()) {
            lines.push("Nothing to do: the water is inside its targets.".to_owned());
        }
    }
    lines.join("\n")
}

// ---- when it is said ----------------------------------------------------------

/// The next `at` on the clock after `now`, in `now`'s zone. An hour a
/// clock change skips is taken at the first moment after it.
pub fn next_at<Tz: TimeZone>(now: &DateTime<Tz>, at: NaiveTime) -> DateTime<Tz> {
    let zone = now.timezone();
    (0..=2)
        .filter_map(|days| {
            let day = now.date_naive() + TimeDelta::days(days);
            zone.from_local_datetime(&day.and_time(at))
                .earliest()
                .or_else(|| {
                    zone.from_local_datetime(&(day.and_time(at) + TimeDelta::hours(1)))
                        .earliest()
                })
        })
        .find(|then| then > now)
        .unwrap_or_else(|| now.clone() + TimeDelta::days(1))
}

/// The summary of the 24 hours before `now`, from the history.
pub async fn compose_summary(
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
    let name = settings.name().unwrap_or_else(|| UNNAMED.to_owned());
    Ok(summary(&name, &days, &top_offs, &settings.targets(), usage, now))
}

/// Composes the messages: what it needs to know about the box, and where they go.
#[derive(Clone)]
pub struct Reporter {
    pub notifier: Notifier,
    pub history: History,
    pub settings: Settings,
    pub usage: Usage,
    /// The configured probes, in the config's order.
    pub sensors: Arc<[SensorKind]>,
    pub latest: watch::Receiver<Latest>,
    asked: Arc<Mutex<Option<tokio::time::Instant>>>,
}

impl Reporter {
    pub fn new(
        notifier: Notifier,
        history: History,
        settings: Settings,
        usage: Usage,
        sensors: &[SensorKind],
        latest: watch::Receiver<Latest>,
    ) -> Self {
        Self {
            notifier,
            history,
            settings,
            usage,
            sensors: sensors.into(),
            latest,
            asked: Arc::default(),
        }
    }

    fn name(&self) -> String {
        self.settings.name().unwrap_or_else(|| UNNAMED.to_owned())
    }

    /// The summary of the 24 hours before `now`, as text.
    pub async fn compose_summary(&self, now: DateTime<Utc>) -> anyhow::Result<String> {
        compose_summary(&self.history, &self.sensors, &self.settings, self.usage, now).await
    }

    /// Send the summary now. `false` when one was asked for less than
    /// [`SUMMARY_GAP`] ago: the API has no login, and the channel is someone's.
    pub async fn send_summary(&self) -> anyhow::Result<bool> {
        {
            let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
            if asked.is_some_and(|at| at.elapsed() < SUMMARY_GAP) {
                return Ok(false);
            }
            *asked = Some(tokio::time::Instant::now());
        }
        self.notifier.send(self.compose_summary(Utc::now()).await?);
        Ok(true)
    }

    fn on(&self, change: Change) {
        let name = self.name();
        match change {
            Change::Detected(top_off) => {
                let latest = self.latest.borrow();
                let now = |sensor| latest.readings.get(&sensor).map(|r: &Reading| r.value);
                self.notifier.send(detected(
                    &name,
                    &top_off,
                    now(SensorKind::Ph),
                    now(SensorKind::Ec),
                ));
            }
            Change::Settled(top_off) => {
                self.notifier
                    .send(settled(&name, &top_off, &self.settings.targets(), self.usage));
            }
        }
    }

    /// Say what the top-off watch finds, and send the summary each day at
    /// `daily` by the box's clock, for as long as the daemon runs.
    pub async fn run(self, mut changes: mpsc::UnboundedReceiver<Change>, daily: Option<NaiveTime>) {
        let mut watching = true;
        loop {
            // Never slept through in one go: the clock can be set while waiting.
            let wait = daily.map(|at| {
                let now = Local::now();
                (next_at(&now, at) - now)
                    .to_std()
                    .unwrap_or_default()
                    .min(Duration::from_secs(600))
            });
            let due = daily.map(|at| next_at(&Local::now(), at));
            tokio::select! {
                change = changes.recv(), if watching => match change {
                    Some(change) => self.on(change),
                    None => watching = false,
                },
                _ = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {
                    if due.is_some_and(|due| Local::now() >= due) {
                        match self.compose_summary(Utc::now()).await {
                            Ok(text) => self.notifier.send(text),
                            Err(e) => tracing::warn!("composing the daily summary: {e:#}"),
                        }
                    }
                }
                else => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::routing::post;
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
    fn a_top_off_is_announced_with_what_moved_and_to_wait() {
        assert_eq!(
            detected("Lettuce tank", &top_off(), Some(7.2), Some(2.5)),
            "*Lettuce tank* · top-off detected at <!date^1797617101^{time}|18:05 UTC>\n\
             EC 3.07 → 2.50 mS/cm, pH 7.80 → 7.20. The water is still mixing, so wait before adjusting \
             anything; the box is reading every 10 seconds and will say when it has settled."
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
        assert!(settled("Tank", &fine, &Targets::default(), Usage::Hydroponics)
            .ends_with("Nothing to do: the water is inside its targets."));
        let moving = TopOff {
            after: None,
            ..settled_one
        };
        assert!(settled("Tank", &moving, &Targets::default(), Usage::Hydroponics).contains("hasn't settled"));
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
        let days = [
            (
                SensorKind::Ph,
                Day::of(
                    SensorKind::Ph,
                    &readings(SensorKind::Ph, "2026-12-17T16:00:00Z", 60, &ph),
                ),
            ),
            (
                SensorKind::Ec,
                Day::of(
                    SensorKind::Ec,
                    &readings(SensorKind::Ec, "2026-12-17T16:00:00Z", 60, &ec),
                ),
            ),
        ];
        let settled_one = TopOff {
            at: at("2026-12-18T02:00:00Z"),
            settled_at: Some(at("2026-12-18T02:12:00Z")),
            ..top_off()
        };
        let text = summary(
            "Lettuce tank",
            &days,
            &[settled_one],
            &Targets::default(),
            Usage::Hydroponics,
            at("2026-12-18T16:00:00Z"),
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

        // Elsewhere than a nutrient tank the box reports and advises nothing.
        let plain = summary(
            "Lettuce tank",
            &days,
            &[],
            &Targets::default(),
            Usage::Other,
            at("2026-12-18T16:00:00Z"),
        );
        assert_eq!(plain.lines().count(), 3, "{plain}");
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
    fn the_daily_time_is_the_next_one_on_the_boxs_clock() {
        let pst = FixedOffset::west_opt(8 * 3600).unwrap();
        let eight = NaiveTime::from_hms_opt(8, 0, 0).unwrap();
        let now = |text: &str| at(text).with_timezone(&pst);
        // 07:59 local: today at 8. 08:00 sharp and after: tomorrow.
        assert_eq!(
            next_at(&now("2026-12-18T15:59:00Z"), eight),
            now("2026-12-18T16:00:00Z")
        );
        assert_eq!(
            next_at(&now("2026-12-18T16:00:00Z"), eight),
            now("2026-12-19T16:00:00Z")
        );
        assert_eq!(
            next_at(&now("2026-12-19T03:00:00Z"), eight),
            now("2026-12-19T16:00:00Z")
        );
    }

    /// A stand-in for Slack: keeps what it was sent, and refuses the first `refusals`.
    async fn slack(refusals: usize) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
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
            axum::serve(listener, Router::new().route("/services/{*rest}", post(handler)))
                .await
                .unwrap();
        });
        (url, got)
    }

    fn config(url: &str) -> SlackConfig {
        toml::from_str(&format!("webhook = \"{url}\"\ndaily = \"08:00\"\n")).unwrap()
    }

    async fn until(mut done: impl FnMut() -> bool) {
        let patience = std::time::Instant::now();
        while !done() {
            assert!(patience.elapsed() < Duration::from_secs(10), "nothing happened");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn a_message_goes_to_the_webhook_as_slack_takes_it() {
        let (url, got) = slack(0).await;
        let (notifier, _task) = spawn(&config(&url)).unwrap();
        assert_eq!(notifier.status().state, "idle");
        assert_eq!(notifier.status().daily.as_deref(), Some("08:00"));

        notifier.send("*Tank* · hello".to_owned());
        until(|| notifier.status().state == "ok").await;
        assert_eq!(
            *got.lock().unwrap(),
            [serde_json::json!({"text": "*Tank* · hello"})]
        );
        assert!(notifier.status().last_success.is_some());
    }

    #[tokio::test]
    async fn a_refused_message_is_tried_again_and_then_given_up_on_without_the_webhook_in_the_error() {
        let quick = [Duration::from_millis(5); ATTEMPTS - 1];
        let (url, got) = slack(1).await;
        let (notifier, _task) = spawn_pacing(&config(&url), quick).unwrap();
        notifier.send("first".to_owned());
        until(|| notifier.status().state == "ok").await;
        assert_eq!(got.lock().unwrap().len(), 1, "taken at the second try");

        // Nobody listening: three tries, then the next message gets its turn.
        let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gone = format!("http://{}/services/T0/B0/s3cret", dead.local_addr().unwrap());
        drop(dead);
        let (notifier, _task) = spawn_pacing(&config(&gone), quick).unwrap();
        notifier.send("lost".to_owned());
        until(|| notifier.status().state == "failing").await;
        let why = notifier.status().last_error.unwrap();
        assert!(!why.contains("s3cret") && !why.contains("services"), "{why}");
    }
}
