//! Publishers: delivering the history to whoever consumes it (ADR 0005).
//!
//! Each configured publisher gets a task of its own and a cursor of its own
//! in the history, so a consumer that is down, slow or hung costs that one
//! task and its one connection. The reading loop never hears about any of
//! it: a publisher finds new readings by asking the history every
//! [`POLL`], and the only thing they share is the history itself, whose
//! calls are short.
//!
//! **Delivery is at-least-once, oldest first.** A publisher takes the next
//! page after its cursor, hands it to the consumer, and moves the cursor only
//! past readings the consumer has answered for: accepted, or refused for good.
//! The cursor is stored after the answer, so a power cut between the two (or
//! one that loses the last commits, see `history`) sends that page again.
//! Consumers must tolerate a repeated reading; nothing is skipped to avoid one.
//!
//! **What a failed attempt does**, by what the consumer said ([`Delivery`]):
//!
//! - *Transient* (down, timing out, 5xx): retry the same page after a backoff
//!   that doubles from [`BACKOFF_START`] to [`BACKOFF_CAP`], each wait cut by
//!   up to half at random so several boxes don't knock in step. The cursor
//!   stays, and the history keeps what's waiting until retention prunes it.
//! - *Unauthorized* (the token is missing, unknown or revoked): retrying
//!   sooner can't help, so the publisher asks again only every [`HOLD`] and
//!   shows the state in [`Status`]. The cursor stays: when the consumer
//!   accepts the token again, or the box restarts with a new one, delivery
//!   resumes where it stopped and nothing within retention is lost.
//! - *Too large*: the page is halved until it fits, and stays at that size.
//! - *Malformed* (the consumer can't parse what we sent, which is a bug on
//!   this side): the page is halved until the reading it chokes on stands
//!   alone, everything before it having been delivered on the way. That one
//!   reading is then dropped for this consumer, loudly, and the cursor moves
//!   past it; it stays in the local history. If more than
//!   [`MAX_POISON_RUN`] readings in a row are turned down alone, the fault
//!   isn't in the readings (it's in the envelope, or the consumer changed),
//!   so the publisher stops dropping, keeps its cursor and asks again every
//!   [`HOLD`], state `rejected`.
//!
//! **Readings pruned before they were delivered** are gone: the publisher
//! continues from what remains, or from the newest id when nothing remains,
//! and logs how many it lost.
//!
//! **Which readings.** A publisher says which readings it wants
//! ([`Publisher::wants`]); the cursor moves past the others without sending
//! them. See `seedypod` for why that one leaves out suspect readings.

pub mod seedypod;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::task::JoinHandle;

use crate::config::PublisherConfig;
use crate::history::{self, History};
use crate::reading::{Reading, SensorKind};
use crate::settings::Interval;

/// How often a publisher that has caught up looks for new readings.
pub const POLL: Duration = Duration::from_secs(2);
/// The wait after the first transient failure; it doubles with each further one.
pub const BACKOFF_START: Duration = Duration::from_secs(1);
/// The longest wait between attempts while a consumer is down.
pub const BACKOFF_CAP: Duration = Duration::from_secs(60);
/// The wait between attempts when only a person can fix it (a revoked token,
/// a consumer that turns down everything we send).
pub const HOLD: Duration = Duration::from_secs(300);
/// The runner's own limit on one delivery, over whatever timeouts the
/// publisher has: a publisher that never answers is a transient failure.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(120);
/// Readings in a row a publisher will drop as malformed before it concludes
/// the readings aren't the problem.
pub const MAX_POISON_RUN: u32 = 3;

/// What a publisher is handed to deliver: readings in the order they were
/// taken into the history, and what the box knows about itself.
#[derive(Debug, Clone, Copy)]
pub struct Batch<'a> {
    pub readings: &'a [Reading],
    /// When each sensor was last calibrated; a sensor that needs calibrating is absent.
    pub calibrated: &'a HashMap<SensorKind, DateTime<Utc>>,
    /// Seconds between readings, so a consumer knows how often to expect them.
    pub interval_s: u64,
}

/// A reading the consumer will never take. `index` is its place in
/// [`Batch::readings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub index: usize,
    pub reason: String,
}

/// The consumer's answer to one batch. The strings are for the log and the
/// status, in words a person can act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// The consumer answered for every reading: it took them all except
    /// `refused`, and those it will refuse every time. None is sent again.
    Answered { refused: Vec<Refusal> },
    /// The batch is over the consumer's size limit; a smaller one may fit.
    TooLarge(String),
    /// The consumer can't parse the batch. Sending it again won't help.
    Malformed(String),
    /// The consumer doesn't accept our credentials. Permanent until a person
    /// fixes it.
    Unauthorized(String),
    /// Nothing was delivered, and trying again later may work.
    Transient(String),
}

/// One consumer of readings. The runner owns everything about when and what
/// to send; an implementation only makes the one attempt, with its own
/// connect and request timeouts.
pub trait Publisher: Send + Sync + 'static {
    /// The configured name: keys the cursor in the history.
    fn name(&self) -> &str;
    /// The kind of consumer, as the config spells it.
    fn kind(&self) -> &'static str;
    /// The most readings to hand to one `deliver`.
    fn batch(&self) -> usize;
    /// Whether this consumer should get the reading at all.
    fn wants(&self, _reading: &Reading) -> bool {
        true
    }
    fn deliver(&self, batch: &Batch<'_>) -> impl Future<Output = Delivery> + Send;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Nothing is failing: caught up, or delivering.
    Ok,
    /// The last attempt failed and may work later; retrying with backoff.
    BackingOff,
    /// The consumer doesn't accept the token; asking again every [`HOLD`].
    Unauthorized,
    /// The consumer turns down what we send as malformed; asking again every [`HOLD`].
    Rejected,
    /// The publisher couldn't be started. It isn't running.
    Failed,
}

/// Where one publisher stands. The counts are since the daemon started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PublisherStatus {
    pub name: String,
    pub kind: &'static str,
    pub state: State,
    /// When the consumer last answered for a batch.
    pub last_success: Option<DateTime<Utc>>,
    /// Why the last failed attempt failed; cleared by the next success.
    pub last_error: Option<String>,
    /// The most recent refusal of a reading, as `sensor: reason`.
    pub last_refusal: Option<String>,
    /// Readings stored after this publisher's cursor: what's waiting. It
    /// counts readings the publisher will pass over (see [`Publisher::wants`])
    /// until it reaches them.
    pub lag: u64,
    /// Readings the consumer took.
    pub delivered: u64,
    /// Readings the consumer refused for good.
    pub refused: u64,
    /// Readings dropped because the consumer couldn't parse them.
    pub dropped: u64,
    /// Readings pruned from the history before they were delivered.
    pub lost: u64,
}

/// Every publisher's state, for the API and the display. A cheap clone of
/// one handle; [`Status::snapshot`] copies a few short structs.
#[derive(Debug, Clone, Default)]
pub struct Status(Arc<Mutex<Vec<PublisherStatus>>>);

impl Status {
    /// Each configured publisher, in the config's order.
    pub fn snapshot(&self) -> Vec<PublisherStatus> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn add(&self, name: &str, kind: &'static str) -> Slot {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(PublisherStatus {
            name: name.to_owned(),
            kind,
            state: State::Ok,
            last_success: None,
            last_error: None,
            last_refusal: None,
            lag: 0,
            delivered: 0,
            refused: 0,
            dropped: 0,
            lost: 0,
        });
        Slot {
            status: self.clone(),
            index: all.len() - 1,
        }
    }
}

/// One publisher's entry in a [`Status`].
struct Slot {
    status: Status,
    index: usize,
}

impl Slot {
    fn update<T>(&self, change: impl FnOnce(&mut PublisherStatus) -> T) -> T {
        let mut all = self.status.0.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut all[self.index])
    }
}

/// Start a task per configured publisher, inside a tokio runtime. The tasks
/// run until they're aborted or the runtime goes; stopping one at any point
/// is safe (see at-least-once above). A publisher that can't be built is
/// logged and shown as `failed`, and the rest start.
pub fn spawn_all(
    configs: &[PublisherConfig],
    history: History,
    interval_s: impl Into<Interval>,
    boost_port: Option<u16>,
) -> (Status, Vec<JoinHandle<()>>) {
    let interval_s = interval_s.into();
    let status = Status::default();
    let mut tasks = Vec::new();
    for config in configs {
        match config {
            PublisherConfig::Seedypod(config) => {
                let slot = status.add(&config.name, seedypod::KIND);
                let publisher = seedypod::Seedypod::new(config).map(|p| match boost_port {
                    Some(port) => p.told_on(port),
                    None => p,
                });
                match publisher {
                    Ok(publisher) => tasks.push(spawn(
                        publisher,
                        history.clone(),
                        interval_s.clone(),
                        slot,
                        Pace::default(),
                    )),
                    Err(e) => {
                        tracing::error!(publisher = config.name, "can't start the publisher: {e}");
                        slot.update(|s| {
                            s.state = State::Failed;
                            s.last_error = Some(e.to_string());
                        });
                    }
                }
            }
        }
    }
    (status, tasks)
}

/// The waits of a runner; the constants, except in tests on real sockets.
#[derive(Debug, Clone, Copy)]
struct Pace {
    poll: Duration,
    backoff_start: Duration,
    backoff_cap: Duration,
    hold: Duration,
    answer_within: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            poll: POLL,
            backoff_start: BACKOFF_START,
            backoff_cap: BACKOFF_CAP,
            hold: HOLD,
            answer_within: ANSWER_WITHIN,
        }
    }
}

fn spawn<P: Publisher>(
    publisher: P,
    history: History,
    interval_s: impl Into<Interval>,
    slot: Slot,
    pace: Pace,
) -> JoinHandle<()> {
    let limit = publisher.batch().max(1);
    let runner = Runner {
        publisher,
        history,
        interval_s: interval_s.into(),
        slot,
        pace,
        cursor: None,
        newest: 0,
        limit,
        ceiling: limit,
        failures: 0,
        poison_run: 0,
        refusals: HashSet::new(),
    };
    tokio::spawn(runner.run())
}

struct Runner<P> {
    publisher: P,
    history: History,
    /// As it is now: it can be changed from the page while this runs.
    interval_s: Interval,
    slot: Slot,
    pace: Pace,
    /// `None` until it has been read from the history.
    cursor: Option<i64>,
    /// The newest reading's id when the history was last asked.
    newest: i64,
    /// Readings to take in the next page: at most `ceiling`, less while a
    /// malformed page is being narrowed down.
    limit: usize,
    /// The publisher's batch, lowered for good by a "too large".
    ceiling: usize,
    /// Transient failures since the last answer.
    failures: u32,
    /// Readings dropped as malformed since the last accepted batch.
    poison_run: u32,
    /// The refusals of the previous batch, so a reason that repeats batch
    /// after batch is a warning once and debug after that.
    refusals: HashSet<(SensorKind, String)>,
}

impl<P: Publisher> Runner<P> {
    async fn run(mut self) {
        loop {
            let wait = self.step().await;
            if wait.is_zero() {
                tokio::task::yield_now().await;
            } else {
                tokio::time::sleep(wait).await;
            }
        }
    }

    /// One page: fetch, deliver, account. Returns how long to wait before the next.
    async fn step(&mut self) -> Duration {
        let (cursor, page) = match self.next_page() {
            Ok(page) => page,
            Err(e) => return self.transient(format!("reading the history: {e:#}")),
        };
        let Some(&(last_id, _)) = page.last() else {
            // Ids were given out past the cursor and none is left: all pruned.
            if self.newest > cursor {
                self.advance(self.newest, lag(self.newest, cursor));
            }
            self.caught_up();
            return self.pace.poll;
        };
        let lost = history::skipped(cursor, &page);
        let wanted: Vec<Reading> = page
            .iter()
            .filter(|(_, reading)| self.publisher.wants(reading))
            .map(|(_, reading)| reading.clone())
            .collect();
        if wanted.is_empty() {
            self.advance(last_id, lost);
            return Duration::ZERO;
        }

        let calibrated = self.history.last_calibrated().unwrap_or_else(|e| {
            tracing::warn!(
                publisher = self.publisher.name(),
                "reading calibration times: {e:#}"
            );
            HashMap::new()
        });
        let batch = Batch {
            readings: &wanted,
            calibrated: &calibrated,
            interval_s: self.interval_s.get(),
        };
        let delivery = tokio::time::timeout(self.pace.answer_within, self.publisher.deliver(&batch))
            .await
            .unwrap_or_else(|_| {
                Delivery::Transient(format!(
                    "no answer within {} s",
                    self.pace.answer_within.as_secs()
                ))
            });

        match delivery {
            Delivery::Answered { refused } => {
                let refused = self.note_refusals(&wanted, &refused);
                self.advance(last_id, lost);
                self.answered(wanted.len() as u64 - refused, refused);
                Duration::ZERO
            }
            Delivery::TooLarge(why) if wanted.len() > 1 => {
                self.ceiling = (page.len() / 2).max(1);
                self.limit = self.ceiling;
                tracing::warn!(
                    publisher = self.publisher.name(),
                    batch = self.ceiling,
                    "batch too large for the consumer, halving it: {why}"
                );
                Duration::ZERO
            }
            Delivery::Malformed(why) if wanted.len() > 1 => {
                self.limit = (page.len() / 2).max(1);
                tracing::debug!(
                    publisher = self.publisher.name(),
                    batch = self.limit,
                    "batch turned down as malformed, narrowing it down: {why}"
                );
                Duration::ZERO
            }
            Delivery::TooLarge(why) | Delivery::Malformed(why) => {
                if self.poison_run >= MAX_POISON_RUN {
                    return self.hold(State::Rejected, why);
                }
                self.poison_run += 1;
                let reading = &wanted[0];
                tracing::error!(
                    publisher = self.publisher.name(),
                    sensor = reading.sensor.as_str(),
                    value = reading.value,
                    ts = %reading.ts,
                    "the consumer can't take this reading; dropping it for this publisher \
                     (it stays in the local history): {why}"
                );
                self.advance(last_id, lost);
                self.slot.update(|s| {
                    s.dropped += 1;
                    s.last_error = Some(why);
                });
                Duration::ZERO
            }
            Delivery::Unauthorized(why) => self.hold(State::Unauthorized, why),
            Delivery::Transient(why) => self.transient(why),
        }
    }

    fn next_page(&mut self) -> anyhow::Result<(i64, Vec<(i64, Reading)>)> {
        let cursor = match self.cursor {
            Some(cursor) => cursor,
            None => {
                let cursor = self.history.cursor(self.publisher.name())?;
                self.cursor = Some(cursor);
                cursor
            }
        };
        // Before the page, so an id it counts is one the page would hold if
        // the reading were still there; a reading stored in between has a
        // higher id and waits for the next page.
        self.newest = self.history.last_id()?;
        let page = self.history.after(cursor, self.limit)?;
        self.slot.update(|s| s.lag = lag(self.newest, cursor));
        Ok((cursor, page))
    }

    /// Nothing is waiting. Also how a failure of the history itself ends.
    fn caught_up(&mut self) {
        self.failures = 0;
        self.slot.update(|s| {
            if s.state != State::Ok {
                s.state = State::Ok;
                s.last_error = None;
            }
        });
    }

    /// Move the cursor past everything up to `last_id`. If it can't be
    /// stored the publisher goes on anyway: the cost is a replay after a
    /// restart, which at-least-once already allows.
    fn advance(&mut self, last_id: i64, lost: u64) {
        let name = self.publisher.name();
        if lost > 0 {
            tracing::warn!(
                publisher = name,
                lost,
                "readings were pruned from the history before they were delivered"
            );
        }
        if let Err(e) = self.history.set_cursor(name, last_id) {
            tracing::error!(publisher = name, "storing the cursor: {e:#}");
        }
        self.cursor = Some(last_id);
        self.slot.update(|s| {
            s.lost += lost;
            s.lag = lag(self.newest, last_id);
        });
    }

    fn answered(&mut self, delivered: u64, refused: u64) {
        self.failures = 0;
        self.poison_run = 0;
        self.limit = (self.limit * 2).min(self.ceiling);
        let was = self.slot.update(|s| {
            let was = s.state;
            s.state = State::Ok;
            s.last_success = Some(Utc::now());
            s.last_error = None;
            s.delivered += delivered;
            s.refused += refused;
            was
        });
        if was != State::Ok {
            tracing::info!(publisher = self.publisher.name(), "delivering again");
        }
        tracing::debug!(
            publisher = self.publisher.name(),
            delivered,
            refused,
            "batch delivered"
        );
    }

    /// Log what was refused, once per sensor and reason while it keeps
    /// happening, and return how many readings that was. A reading refused
    /// twice in one answer counts once, under its first reason.
    fn note_refusals(&mut self, sent: &[Reading], refused: &[Refusal]) -> u64 {
        let mut counts: HashMap<(SensorKind, String), u64> = HashMap::new();
        let mut seen = HashSet::new();
        let mut last = None;
        for refusal in refused {
            match sent.get(refusal.index) {
                Some(_) if !seen.insert(refusal.index) => {}
                Some(reading) => {
                    *counts
                        .entry((reading.sensor, refusal.reason.clone()))
                        .or_default() += 1;
                    last = Some(format!("{}: {}", reading.sensor.as_str(), refusal.reason));
                }
                None => tracing::debug!(
                    publisher = self.publisher.name(),
                    index = refusal.index,
                    "the consumer refused a reading that wasn't in the batch"
                ),
            }
        }
        for (key, count) in &counts {
            let (publisher, sensor, reason) = (self.publisher.name(), key.0.as_str(), &key.1);
            if self.refusals.contains(key) {
                tracing::debug!(publisher, sensor, count, "readings refused again: {reason}");
            } else {
                tracing::warn!(
                    publisher,
                    sensor,
                    count,
                    "readings refused by the consumer and not sent again: {reason}"
                );
            }
        }
        if last.is_some() {
            self.slot.update(|s| s.last_refusal = last);
        }
        self.refusals = counts.into_keys().collect();
        seen.len() as u64
    }

    /// A failure only a person can fix: ask again every `hold`, cursor kept.
    fn hold(&mut self, state: State, why: String) -> Duration {
        let was = self.slot.update(|s| {
            let was = s.state;
            s.state = state;
            s.last_error = Some(why.clone());
            was
        });
        if was != state {
            tracing::warn!(
                publisher = self.publisher.name(),
                retry_s = self.pace.hold.as_secs(),
                "not delivering until this is fixed; readings wait in the history: {why}"
            );
        }
        self.pace.hold
    }

    fn transient(&mut self, why: String) -> Duration {
        self.failures += 1;
        let doubled = self
            .pace
            .backoff_start
            .saturating_mul(1u32 << (self.failures - 1).min(20));
        let wait = doubled.min(self.pace.backoff_cap).mul_f64(0.5 + jitter() / 2.0);
        // Once per outage, not once per attempt.
        if self.failures == 1 {
            tracing::warn!(
                publisher = self.publisher.name(),
                "delivery failed, retrying with backoff: {why}"
            );
        } else {
            tracing::debug!(
                publisher = self.publisher.name(),
                attempt = self.failures,
                "delivery failed: {why}"
            );
        }
        self.slot.update(|s| {
            s.state = State::BackingOff;
            s.last_error = Some(why);
        });
        wait
    }
}

fn lag(newest: i64, cursor: i64) -> u64 {
    newest.saturating_sub(cursor).max(0) as u64
}

/// A number in `[0, 1)` that differs between calls and between boxes. The
/// standard library seeds each `RandomState` from the OS; that's all the
/// randomness spreading retries needs.
fn jitter() -> f64 {
    let bits = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    (bits >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use tokio::time::sleep;

    use super::*;
    use crate::reading::Quality;
    use SensorKind::{Ec, Ph};

    const HOUR: Duration = Duration::from_secs(3600);
    const DAY: Duration = Duration::from_secs(86_400);

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Mode {
        Up,
        Down,
        Revoked,
        Hung,
        /// Turns down every batch as malformed, whatever is in it.
        RejectsAll,
    }

    /// A consumer whose behaviour a test changes while the runner uses it.
    struct Consumer {
        mode: Mode,
        /// Every batch it was handed, answered or not.
        calls: Vec<Vec<Reading>>,
        /// The readings it took, in the order it took them.
        taken: Vec<Reading>,
        /// Refuses every reading of this sensor.
        refuses: Option<SensorKind>,
        /// Says each refusal this many times.
        repeats: usize,
        /// Can't parse a batch with this reading in it.
        chokes_on: Option<Reading>,
        /// Answers "too large" to more readings than this.
        max: usize,
        calibrated: HashMap<SensorKind, DateTime<Utc>>,
        interval_s: u64,
    }

    #[derive(Clone)]
    struct Fake {
        name: &'static str,
        batch: usize,
        good_only: bool,
        consumer: Arc<Mutex<Consumer>>,
    }

    impl Fake {
        fn new(name: &'static str, batch: usize) -> Self {
            Self {
                name,
                batch,
                good_only: false,
                consumer: Arc::new(Mutex::new(Consumer {
                    mode: Mode::Up,
                    calls: Vec::new(),
                    taken: Vec::new(),
                    refuses: None,
                    repeats: 1,
                    chokes_on: None,
                    max: usize::MAX,
                    calibrated: HashMap::new(),
                    interval_s: 0,
                })),
            }
        }

        fn consumer(&self) -> std::sync::MutexGuard<'_, Consumer> {
            self.consumer.lock().unwrap()
        }

        fn set(&self, mode: Mode) {
            self.consumer().mode = mode;
        }

        fn calls(&self) -> Vec<Vec<Reading>> {
            self.consumer().calls.clone()
        }

        fn taken(&self) -> Vec<Reading> {
            self.consumer().taken.clone()
        }
    }

    impl Publisher for Fake {
        fn name(&self) -> &str {
            self.name
        }

        fn kind(&self) -> &'static str {
            "fake"
        }

        fn batch(&self) -> usize {
            self.batch
        }

        fn wants(&self, reading: &Reading) -> bool {
            !self.good_only || reading.quality == Quality::Good
        }

        async fn deliver(&self, batch: &Batch<'_>) -> Delivery {
            let mode = {
                let mut consumer = self.consumer();
                consumer.calls.push(batch.readings.to_vec());
                consumer.calibrated = batch.calibrated.clone();
                consumer.interval_s = batch.interval_s;
                consumer.mode
            };
            match mode {
                Mode::Down => return Delivery::Transient("connection refused".into()),
                Mode::Revoked => return Delivery::Unauthorized("token revoked".into()),
                Mode::RejectsAll => return Delivery::Malformed("unexpected field".into()),
                Mode::Hung => std::future::pending::<()>().await,
                Mode::Up => {}
            }
            let mut consumer = self.consumer();
            if batch.readings.len() > consumer.max {
                return Delivery::TooLarge("over the limit".into());
            }
            if consumer
                .chokes_on
                .as_ref()
                .is_some_and(|r| batch.readings.contains(r))
            {
                return Delivery::Malformed("can't parse a reading".into());
            }
            let mut refused = Vec::new();
            for (index, reading) in batch.readings.iter().enumerate() {
                if consumer.refuses == Some(reading.sensor) {
                    let refusal = Refusal {
                        index,
                        reason: "another source owns this quantity".into(),
                    };
                    refused.extend(std::iter::repeat_n(refusal, consumer.repeats));
                } else {
                    consumer.taken.push(reading.clone());
                }
            }
            Delivery::Answered { refused }
        }
    }

    fn start() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 17, 8, 0, 0).unwrap()
    }

    /// The reading of `sensor` taken `minute` minutes after `start()`.
    fn reading(sensor: SensorKind, minute: u32) -> Reading {
        Reading {
            sensor,
            value: f64::from(minute) / 100.0,
            ts: start() + Duration::from_secs(u64::from(minute) * 60),
            quality: Quality::Good,
            flag: None,
        }
    }

    fn suspect(sensor: SensorKind, minute: u32) -> Reading {
        Reading {
            quality: Quality::Suspect,
            flag: None,
            ..reading(sensor, minute)
        }
    }

    /// A pH and an EC reading a minute, as the box stores them.
    fn rounds(minutes: std::ops::Range<u32>) -> Vec<Reading> {
        minutes.flat_map(|m| [reading(Ph, m), reading(Ec, m)]).collect()
    }

    fn history() -> History {
        History::open_in_memory(365 * DAY).unwrap()
    }

    struct Running {
        status: Status,
        task: JoinHandle<()>,
    }

    impl Running {
        fn status(&self) -> PublisherStatus {
            self.status.snapshot().remove(0)
        }
    }

    fn run(fake: &Fake, history: &History) -> Running {
        let status = Status::default();
        let slot = status.add(fake.name, fake.kind());
        let task = spawn(fake.clone(), history.clone(), 60, slot, Pace::default());
        Running { status, task }
    }

    #[tokio::test(start_paused = true)]
    async fn after_an_hour_down_everything_is_delivered_once_in_order_and_in_batches() {
        let history = history();
        let fake = Fake::new("core", 50);
        fake.set(Mode::Down);
        let running = run(&fake, &history);

        // The box keeps reading through the outage.
        for minute in 0..60 {
            history.insert(&rounds(minute..minute + 1)).unwrap();
            sleep(Duration::from_secs(60)).await;
        }
        let attempts = fake.calls();
        // Backed off to one attempt every 30 to 60 s, not one every poll.
        assert!(
            (55..=140).contains(&attempts.len()),
            "{} attempts",
            attempts.len()
        );
        assert!(attempts.iter().all(|batch| batch[0] == reading(Ph, 0)));
        assert!(fake.taken().is_empty());
        let status = running.status();
        assert_eq!((status.state, status.lag), (State::BackingOff, 120));
        assert_eq!(status.last_error.as_deref(), Some("connection refused"));
        assert_eq!(status.last_success, None);
        assert_eq!(history.cursor("core").unwrap(), 0);

        fake.set(Mode::Up);
        sleep(BACKOFF_CAP + POLL).await;

        assert_eq!(fake.taken(), rounds(0..60));
        let delivered: Vec<usize> = fake.calls()[attempts.len()..].iter().map(Vec::len).collect();
        assert_eq!(delivered, [50, 50, 20]);
        let status = running.status();
        assert_eq!((status.state, status.lag, status.delivered), (State::Ok, 0, 120));
        assert_eq!(status.last_error, None);
        assert!(status.last_success.is_some());
        assert_eq!(history.cursor("core").unwrap(), 120);
    }

    #[tokio::test(start_paused = true)]
    async fn new_readings_are_delivered_within_a_poll() {
        let history = history();
        let fake = Fake::new("core", 50);
        let _running = run(&fake, &history);
        sleep(HOUR).await;
        assert!(fake.calls().is_empty());

        history.insert(&rounds(0..1)).unwrap();
        sleep(POLL).await;
        assert_eq!(fake.calls(), [rounds(0..1)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_reading_is_not_sent_again_and_the_rest_are_delivered() {
        let history = history();
        history.insert(&rounds(0..30)).unwrap();
        let fake = Fake::new("core", 100);
        fake.consumer().refuses = Some(Ec);
        let running = run(&fake, &history);
        sleep(HOUR).await;

        let ph: Vec<Reading> = (0..30).map(|m| reading(Ph, m)).collect();
        assert_eq!(fake.taken(), ph);
        assert_eq!(fake.calls().len(), 1);
        assert_eq!(history.cursor("core").unwrap(), 60);
        let status = running.status();
        assert_eq!(
            (status.state, status.delivered, status.refused),
            (State::Ok, 30, 30)
        );
        assert_eq!(
            status.last_refusal.as_deref(),
            Some("ec: another source owns this quantity")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_reading_refused_twice_in_one_answer_counts_once() {
        let history = history();
        history.insert(&rounds(0..1)).unwrap();
        let fake = Fake::new("core", 100);
        fake.consumer().refuses = Some(Ec);
        fake.consumer().repeats = 3;
        let running = run(&fake, &history);
        sleep(POLL).await;

        let status = running.status();
        assert_eq!(
            (status.state, status.delivered, status.refused),
            (State::Ok, 1, 1)
        );
        assert!(!running.task.is_finished());
    }

    #[tokio::test(start_paused = true)]
    async fn a_revoked_token_is_not_hammered_and_delivery_resumes_when_it_is_accepted_again() {
        let history = history();
        history.insert(&rounds(0..30)).unwrap();
        let fake = Fake::new("core", 50);
        fake.set(Mode::Revoked);
        let running = run(&fake, &history);
        sleep(HOUR).await;

        // Once at the start, then once every HOLD.
        assert!(fake.calls().len() <= 13, "{} attempts", fake.calls().len());
        let status = running.status();
        assert_eq!((status.state, status.lag), (State::Unauthorized, 60));
        assert_eq!(status.last_error.as_deref(), Some("token revoked"));
        assert_eq!(history.cursor("core").unwrap(), 0);

        fake.set(Mode::Up);
        sleep(HOLD).await;
        assert_eq!(fake.taken(), rounds(0..30));
        assert_eq!(running.status().state, State::Ok);
        assert_eq!(history.cursor("core").unwrap(), 60);
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_too_large_is_halved_until_it_fits_and_stays_that_size() {
        let history = history();
        history.insert(&rounds(0..50)).unwrap();
        let fake = Fake::new("core", 80);
        fake.consumer().max = 10;
        let running = run(&fake, &history);
        sleep(HOUR).await;

        assert_eq!(fake.taken(), rounds(0..50));
        let sizes: Vec<usize> = fake.calls().iter().map(Vec::len).collect();
        assert_eq!(sizes[..4], [80, 40, 20, 10]);
        assert!(sizes[4..].iter().all(|&n| n == 10), "{sizes:?}");
        assert_eq!(running.status().state, State::Ok);
    }

    #[tokio::test(start_paused = true)]
    async fn a_poison_reading_is_narrowed_down_and_dropped_alone() {
        let history = history();
        history.insert(&rounds(0..20)).unwrap();
        let fake = Fake::new("core", 16);
        let poison = reading(Ec, 8);
        fake.consumer().chokes_on = Some(poison.clone());
        let running = run(&fake, &history);
        sleep(HOUR).await;

        let rest: Vec<Reading> = rounds(0..20).into_iter().filter(|r| *r != poison).collect();
        assert_eq!(fake.taken(), rest);
        assert_eq!(history.cursor("core").unwrap(), 40);
        let status = running.status();
        assert_eq!(
            (status.state, status.delivered, status.dropped),
            (State::Ok, 39, 1)
        );
        // It was narrowed down, not retried in place.
        assert!(fake.calls().len() < 30, "{} attempts", fake.calls().len());
    }

    #[tokio::test(start_paused = true)]
    async fn a_consumer_that_rejects_everything_costs_a_few_readings_not_the_history() {
        let history = history();
        history.insert(&rounds(0..20)).unwrap();
        let fake = Fake::new("core", 16);
        fake.set(Mode::RejectsAll);
        let running = run(&fake, &history);
        sleep(HOUR).await;

        let status = running.status();
        assert_eq!(
            (status.state, status.dropped),
            (State::Rejected, u64::from(MAX_POISON_RUN))
        );
        assert_eq!(status.last_error.as_deref(), Some("unexpected field"));
        assert_eq!(history.cursor("core").unwrap(), i64::from(MAX_POISON_RUN));
        // Narrowing down, the drops, then once every HOLD.
        assert!(fake.calls().len() <= 25, "{} attempts", fake.calls().len());

        fake.set(Mode::Up);
        sleep(HOLD + POLL).await;
        assert_eq!(fake.taken(), rounds(0..20)[MAX_POISON_RUN as usize..]);
        assert_eq!(running.status().state, State::Ok);
    }

    #[tokio::test(start_paused = true)]
    async fn a_hung_consumer_times_out_and_costs_the_other_publisher_nothing() {
        let history = history();
        history.insert(&rounds(0..30)).unwrap();
        let (hung, healthy) = (Fake::new("hung", 50), Fake::new("healthy", 50));
        hung.set(Mode::Hung);
        let (hung_run, healthy_run) = (run(&hung, &history), run(&healthy, &history));

        sleep(POLL).await;
        assert_eq!(healthy.taken(), rounds(0..30));
        assert_eq!(healthy_run.status().state, State::Ok);

        sleep(HOUR).await;
        assert!(
            hung.calls().len() >= 2,
            "it should have timed out and tried again"
        );
        let status = hung_run.status();
        assert_eq!((status.state, status.lag), (State::BackingOff, 60));
        assert_eq!(status.last_error.as_deref(), Some("no answer within 120 s"));
        assert_eq!(history.cursor("hung").unwrap(), 0);
        assert_eq!(history.cursor("healthy").unwrap(), 60);
    }

    #[tokio::test(start_paused = true)]
    async fn a_cursor_behind_pruned_rows_continues_from_what_remains_and_counts_the_loss() {
        let history = History::open_in_memory(DAY).unwrap();
        let now = start() + 10 * DAY;
        let old = rounds(0..5);
        let recent: Vec<Reading> = rounds(0..3)
            .into_iter()
            .map(|r| Reading {
                ts: r.ts + 10 * DAY,
                ..r
            })
            .collect();
        history.insert(&old).unwrap();
        history.insert(&recent).unwrap();
        history.set_cursor("core", 4).unwrap();
        assert_eq!(history.prune(now).unwrap(), 10);

        let fake = Fake::new("core", 50);
        let running = run(&fake, &history);
        sleep(POLL).await;

        assert_eq!(fake.taken(), recent);
        let status = running.status();
        assert_eq!((status.lost, status.delivered, status.lag), (6, 6, 0));
        assert_eq!(history.cursor("core").unwrap(), 16);
    }

    #[tokio::test(start_paused = true)]
    async fn when_everything_unread_was_pruned_the_loss_is_counted_and_nothing_is_left_waiting() {
        let history = History::open_in_memory(DAY).unwrap();
        history.insert(&rounds(0..5)).unwrap();
        history.set_cursor("core", 4).unwrap();
        assert_eq!(history.prune(start() + 10 * DAY).unwrap(), 10);

        let fake = Fake::new("core", 50);
        let running = run(&fake, &history);
        sleep(POLL).await;

        assert!(fake.calls().is_empty());
        let status = running.status();
        assert_eq!((status.state, status.lost, status.lag), (State::Ok, 6, 0));
        assert_eq!(history.cursor("core").unwrap(), 10);

        // The next reading is delivered, and the loss isn't counted again.
        let next = Reading {
            ts: start() + 10 * DAY,
            ..reading(Ph, 0)
        };
        history.insert(std::slice::from_ref(&next)).unwrap();
        sleep(POLL + POLL).await;
        assert_eq!(fake.taken(), [next]);
        let status = running.status();
        assert_eq!((status.lost, status.delivered, status.lag), (6, 1, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_restart_resumes_from_the_stored_cursor() {
        let history = history();
        history.insert(&rounds(0..10)).unwrap();
        let before = Fake::new("core", 50);
        let running = run(&before, &history);
        sleep(POLL).await;
        assert_eq!(before.taken(), rounds(0..10));
        running.task.abort();

        history.insert(&rounds(10..15)).unwrap();
        let after = Fake::new("core", 50);
        let _running = run(&after, &history);
        sleep(POLL).await;
        assert_eq!(after.taken(), rounds(10..15));
    }

    #[tokio::test(start_paused = true)]
    async fn readings_a_publisher_does_not_want_are_passed_over_not_sent() {
        let history = history();
        let stored = [
            reading(Ph, 0),
            suspect(Ec, 0),
            suspect(Ph, 1),
            reading(Ec, 1),
            suspect(Ph, 2),
            suspect(Ec, 2),
        ];
        history.insert(&stored).unwrap();
        let fake = Fake {
            good_only: true,
            ..Fake::new("core", 4)
        };
        let running = run(&fake, &history);
        sleep(POLL).await;

        assert_eq!(fake.calls(), [vec![reading(Ph, 0), reading(Ec, 1)]]);
        assert_eq!(history.cursor("core").unwrap(), 6);
        let status = running.status();
        assert_eq!((status.delivered, status.lag), (2, 0));
        // They are still in the box's own history.
        assert_eq!(history.after(0, 10).unwrap().len(), 6);
    }

    #[tokio::test(start_paused = true)]
    async fn a_batch_carries_the_calibration_times_and_the_interval() {
        let history = history();
        history.insert(&rounds(0..1)).unwrap();
        history.record_calibration(Ph, "mid", start()).unwrap();
        let fake = Fake::new("core", 50);
        let _running = run(&fake, &history);
        sleep(POLL).await;

        let consumer = fake.consumer();
        assert_eq!(consumer.calibrated, HashMap::from([(Ph, start())]));
        assert_eq!(consumer.interval_s, 60);
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_doubles_to_the_cap_with_at_most_half_cut_by_jitter() {
        let history = history();
        history.insert(&rounds(0..1)).unwrap();
        let fake = Fake::new("core", 50);
        fake.set(Mode::Down);
        let _running = run(&fake, &history);

        // 1 + 2 + 4 + 8 s at the longest: four retries after the first attempt.
        sleep(Duration::from_secs(15)).await;
        let early = fake.calls().len();
        assert!((4..=6).contains(&early), "{early} attempts in 15 s");

        sleep(HOUR).await;
        let late = fake.calls().len();
        sleep(HOUR).await;
        let per_hour = fake.calls().len() - late;
        assert!(
            (60..=120).contains(&per_hour),
            "{per_hour} attempts an hour at the cap"
        );
    }

    #[tokio::test]
    async fn spawn_all_reports_each_configured_publisher() {
        let config: crate::config::Config = "[[probes]]\nsensor = \"ph\"\n\
             [[publishers]]\nkind = \"seedypod\"\nname = \"kitchen\"\nurl = \"http://127.0.0.1:9\"\ntoken = \"t\"\n"
            .parse()
            .unwrap();
        let (status, tasks) = spawn_all(&config.publishers, history(), config.interval_s, None);
        assert_eq!(tasks.len(), 1);
        let all = status.snapshot();
        assert_eq!(
            (all[0].name.as_str(), all[0].kind, all[0].state),
            ("kitchen", "seedypod", State::Ok)
        );
        assert_eq!(
            serde_json::to_value(&all[0]).unwrap()["state"],
            serde_json::json!("ok")
        );
        tasks.iter().for_each(JoinHandle::abort);
    }
}
