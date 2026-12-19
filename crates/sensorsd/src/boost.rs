//! Reading faster for a while (ADR 0014). The box reads once an interval, a
//! minute unless changed, which is plenty for water that drifts over hours.
//! While something is happening to the tank (the pump is running, water has
//! just been added) a minute hides what the probes see, so whoever knows can
//! ask for fast readings: every [`FAST`] until a time they name.
//!
//! **Reasons.** Each request carries a reason (`pump`, `top_off`, `manual`),
//! and each reason has its own end: a new request replaces the earlier one
//! with the same reason and leaves the others alone, so the pump's ten
//! minutes can't cut a top-off's half hour short. The box reads fast while
//! any reason holds.
//!
//! **The loop only sees a period.** [`Boost::periods`] is what the reading
//! loop follows: the settings' interval, or the fast one while a reason
//! holds. Fast readings are ordinary readings: stored, charted and published
//! like any other. Nothing is kept across a restart; whoever asked asks again.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

use crate::settings::Interval;

/// How often the box reads while asked to read fast, unless a round of its
/// probes takes longer than that.
pub const FAST: Duration = Duration::from_secs(10);
/// How long one request may ask for.
pub const MAX_FOR: Duration = Duration::from_secs(3600);
/// How long a request that doesn't say gets.
pub const DEFAULT_FOR: Duration = Duration::from_secs(600);
/// The reason of a request that doesn't give one.
pub const DEFAULT_REASON: &str = "manual";
/// The most reasons held at once; nothing sensible asks under more names.
pub const MAX_REASONS: usize = 8;

#[derive(Debug, Clone, Copy)]
struct Hold {
    until: Instant,
    until_at: DateTime<Utc>,
}

struct Inner {
    /// The shortest period a round of this box's probes fits in.
    floor: Duration,
    holds: Mutex<BTreeMap<String, Hold>>,
    /// What the reading loop follows.
    period: watch::Sender<Duration>,
    /// The settings' interval as it is now.
    regular: Interval,
    changed: Notify,
}

/// A cheap clone of the one set of requests the daemon runs on.
#[derive(Clone)]
pub struct Boost(Arc<Inner>);

/// One reason the box is reading fast, and until when.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reason {
    pub reason: String,
    pub until: DateTime<Utc>,
}

/// What the API says about it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    pub active: bool,
    /// Seconds between readings as the loop has it now.
    pub interval_s: u64,
    /// When the last reason ends; `null` when none holds.
    pub until: Option<DateTime<Utc>>,
    pub reasons: Vec<Reason>,
}

/// Whether `reason` is a plain identifier: lower-case letters, digits, `-` and `_`.
pub fn plain_reason(reason: &str) -> bool {
    !reason.is_empty()
        && reason.len() <= 32
        && reason
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

impl Boost {
    /// Nothing asked for: the loop reads at the settings' interval. `floor_s`
    /// is the shortest interval a round fits in (`Config::min_interval_s`).
    pub fn new(regular: Interval, floor_s: u64) -> Self {
        Self(Arc::new(Inner {
            floor: Duration::from_secs(floor_s),
            holds: Mutex::default(),
            period: watch::channel(regular.duration()).0,
            regular,
            changed: Notify::new(),
        }))
    }

    /// The period the reading loop follows.
    pub fn periods(&self) -> watch::Receiver<Duration> {
        self.0.period.subscribe()
    }

    /// Seconds between readings as they are due now.
    pub fn interval_s(&self) -> u64 {
        self.due().0.as_secs()
    }

    /// The period as it should be now, and when the next reason ends. Reasons
    /// that have ended are dropped.
    fn due(&self) -> (Duration, Option<Instant>) {
        let now = Instant::now();
        let next = {
            let mut holds = self.holds();
            holds.retain(|_, hold| hold.until > now);
            holds.values().map(|hold| hold.until).min()
        };
        let regular = self.0.regular.duration();
        match next {
            Some(_) => (regular.min(FAST.max(self.0.floor)), next),
            None => (regular, None),
        }
    }

    fn holds(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Hold>> {
        self.0.holds.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Read fast for `length` from `now` for `reason`, in place of whatever
    /// that reason had asked for before; a zero `length` ends it. `false`
    /// when this would be one reason too many.
    pub fn request(&self, reason: &str, length: Duration, now: DateTime<Utc>) -> bool {
        {
            let mut holds = self.holds();
            let length = length.min(MAX_FOR);
            if length.is_zero() {
                holds.remove(reason);
            } else {
                if !holds.contains_key(reason) && holds.len() >= MAX_REASONS {
                    return false;
                }
                holds.insert(
                    reason.to_owned(),
                    Hold {
                        until: Instant::now() + length,
                        until_at: now + chrono::TimeDelta::from_std(length).unwrap_or_default(),
                    },
                );
            }
        }
        self.settle();
        self.0.changed.notify_one();
        true
    }

    pub fn view(&self) -> View {
        let interval_s = self.interval_s();
        let mut reasons: Vec<Reason> = self
            .holds()
            .iter()
            .map(|(reason, hold)| Reason {
                reason: reason.clone(),
                until: hold.until_at,
            })
            .collect();
        reasons.sort_by(|a, b| a.until.cmp(&b.until).then_with(|| a.reason.cmp(&b.reason)));
        View {
            active: !reasons.is_empty(),
            interval_s,
            until: reasons.last().map(|r| r.until),
            reasons,
        }
    }

    /// Give the loop its period. Returns when the next reason ends.
    fn settle(&self) -> Option<Instant> {
        let (period, next) = self.due();
        let was = *self.0.period.borrow();
        if self
            .0
            .period
            .send_if_modified(|held| std::mem::replace(held, period) != period)
        {
            tracing::info!(
                interval_s = period.as_secs(),
                was_s = was.as_secs(),
                "reading {}",
                if next.is_some() {
                    "faster for a while"
                } else {
                    "at the regular interval again"
                }
            );
        }
        next
    }

    /// Keep the loop's period right as the settings' interval changes
    /// (`changes` says when) and as each reason's time comes up, for as long
    /// as the daemon runs.
    pub async fn run(self, mut changes: watch::Receiver<Duration>) {
        let mut following = true;
        loop {
            let next = self.settle();
            tokio::select! {
                changed = changes.changed(), if following => {
                    // Whoever could change the interval has gone; it stays as it is.
                    following = changed.is_ok();
                }
                _ = self.0.changed.notified() => {}
                _ = async { tokio::time::sleep_until(next.unwrap_or_else(Instant::now)).await }, if next.is_some() => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    fn at() -> DateTime<Utc> {
        "2026-12-18T10:00:00Z".parse().unwrap()
    }

    /// A box on a minute whose probes fit in four seconds, with its task
    /// running. `set` changes the interval as a save from the page would.
    fn started() -> (Boost, impl Fn(u64), watch::Receiver<Duration>) {
        on(60, 4)
    }

    fn on(interval_s: u64, floor_s: u64) -> (Boost, impl Fn(u64), watch::Receiver<Duration>) {
        let interval = Interval::from(interval_s);
        let (changed, changes) = watch::channel(interval.duration());
        let boost = Boost::new(interval.clone(), floor_s);
        tokio::spawn(boost.clone().run(changes));
        let periods = boost.periods();
        let set = move |seconds: u64| {
            interval.set(seconds);
            changed.send_replace(Duration::from_secs(seconds));
        };
        (boost, set, periods)
    }

    async fn idle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_reads_fast_until_its_time_is_up() {
        let (boost, _set, mut periods) = started();
        assert_eq!(boost.interval_s(), 60);
        assert!(!boost.view().active);

        assert!(boost.request("pump", Duration::from_secs(300), at()));
        assert!(periods.has_changed().unwrap());
        assert_eq!(*periods.borrow_and_update(), FAST);
        let view = boost.view();
        assert!(view.active);
        assert_eq!(view.interval_s, 10);
        assert_eq!(view.until, Some(at() + chrono::TimeDelta::seconds(300)));
        assert_eq!(view.reasons[0].reason, "pump");

        tokio::time::advance(Duration::from_secs(299)).await;
        idle().await;
        assert_eq!(boost.interval_s(), 10);
        tokio::time::advance(Duration::from_secs(1)).await;
        idle().await;
        assert_eq!(boost.interval_s(), 60);
        assert_eq!(*periods.borrow_and_update(), MINUTE);
        assert_eq!(
            boost.view(),
            View {
                active: false,
                interval_s: 60,
                until: None,
                reasons: vec![]
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_reason_replaces_itself_and_leaves_the_others() {
        let (boost, _set, _periods) = started();
        boost.request("top_off", Duration::from_secs(1800), at());
        boost.request("pump", Duration::from_secs(900), at());
        // The pump stopped: ten more minutes for it, and the top-off's half hour stands.
        boost.request("pump", Duration::from_secs(600), at());
        let view = boost.view();
        assert_eq!(
            view.reasons.iter().map(|r| r.reason.as_str()).collect::<Vec<_>>(),
            ["pump", "top_off"]
        );
        assert_eq!(view.until, Some(at() + chrono::TimeDelta::seconds(1800)));

        tokio::time::advance(Duration::from_secs(600)).await;
        idle().await;
        assert_eq!(boost.view().reasons.len(), 1);
        assert_eq!(boost.interval_s(), 10);
        tokio::time::advance(Duration::from_secs(1200)).await;
        idle().await;
        assert_eq!(boost.interval_s(), 60);
    }

    #[tokio::test(start_paused = true)]
    async fn zero_ends_a_reason_at_once() {
        let (boost, _set, _periods) = started();
        boost.request("manual", Duration::from_secs(600), at());
        assert_eq!(boost.interval_s(), 10);
        boost.request("manual", Duration::ZERO, at());
        assert_eq!(boost.interval_s(), 60);
        assert!(!boost.view().active);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_is_capped_at_an_hour() {
        let (boost, _set, _periods) = started();
        boost.request("pump", Duration::from_secs(86_400), at());
        assert_eq!(boost.view().until, Some(at() + chrono::TimeDelta::seconds(3600)));
    }

    #[tokio::test(start_paused = true)]
    async fn fast_is_never_slower_than_the_regular_interval_nor_shorter_than_a_round() {
        // Already reading every 5 s: asking changes nothing.
        let (boost, _set, _periods) = on(5, 4);
        boost.request("pump", MINUTE, at());
        assert_eq!(boost.interval_s(), 5);
        assert!(boost.view().active);

        // Three compensated probes need 15 s a round: fast is 15 s, not 10.
        let (slow, _set, mut periods) = on(60, 15);
        slow.request("pump", MINUTE, at());
        assert_eq!(slow.interval_s(), 15);
        assert_eq!(*periods.borrow_and_update(), Duration::from_secs(15));
    }

    #[tokio::test(start_paused = true)]
    async fn the_regular_interval_is_followed_through_a_request() {
        let (boost, set, mut periods) = started();
        set(300);
        idle().await;
        assert_eq!(*periods.borrow_and_update(), Duration::from_secs(300));

        boost.request("pump", MINUTE, at());
        set(30);
        idle().await;
        assert_eq!(*periods.borrow_and_update(), FAST, "still fast");
        tokio::time::advance(MINUTE).await;
        idle().await;
        assert_eq!(boost.interval_s(), 30);
        assert_eq!(
            *periods.borrow_and_update(),
            Duration::from_secs(30),
            "back to the interval as it is now"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn one_reason_too_many_is_refused() {
        let (boost, _set, _periods) = started();
        for n in 0..MAX_REASONS {
            assert!(boost.request(&format!("r{n}"), MINUTE, at()));
        }
        assert!(!boost.request("another", MINUTE, at()));
        assert!(
            boost.request("r0", MINUTE, at()),
            "a held reason can always be renewed"
        );
        tokio::time::advance(MINUTE).await;
        idle().await;
        assert!(boost.request("another", MINUTE, at()));
    }

    #[test]
    fn reasons_are_plain_identifiers() {
        assert!(plain_reason("pump"));
        assert!(plain_reason("top_off"));
        assert!(!plain_reason(""));
        assert!(!plain_reason("Pump"));
        assert!(!plain_reason("the pump"));
        assert!(!plain_reason(&"a".repeat(33)));
    }
}
