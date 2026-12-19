//! Noticing a top-off (ADR 0015). Water added to a hydroponic tank dilutes
//! it at once: conductivity steps down between one reading and the next,
//! where plants taking up nutrients move it over days. Read as drift, the
//! step makes an alarming trend ("down 0.57 over the last hour") out of the
//! most ordinary thing done to a tank. So the box tells the two apart, says
//! the water is settling while it mixes, and counts the trend from where it
//! settled.
//!
//! **The rule.** Only readings the box stands by count. The newest
//! conductivity is held against a baseline: the median of the last
//! [`BASELINE_READINGS`] before it that are between [`BASELINE_MIN_AGE`] and
//! [`BASELINE_MAX_AGE`] older. A fall of [`STEP_FRACTION`] of the baseline,
//! and at least [`STEP_FLOOR`], is a top-off, unless the reading is under
//! [`WET_FLOOR`] (a probe lifted out of the water reads nothing) or the
//! probe was calibrated since the baseline (its scale moved, not the water).
//!
//! **Settling.** The water has settled when [`SETTLE_MIN`] has passed and
//! the conductivity of the last [`STEADY_WINDOW`] spans less than
//! [`STEADY_FRACTION`] of its median (never less than [`STEADY_FLOOR`]); the
//! box stops waiting after [`SETTLE_MAX`]. While it waits it reads fast
//! (ADR 0014), so the mixing can be seen.
//!
//! [`Detector`] is the rule alone, on the readings it is offered and their
//! own timestamps. [`Water`] runs it beside the reading loop and keeps what
//! it finds in the history, where a restart finds it again.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use tokio::sync::watch;

use crate::boost::Boost;
use crate::history::History;
use crate::reading::{Quality, Reading, SensorKind};
use crate::sampler::Latest;

/// How many readings make the baseline.
pub const BASELINE_READINGS: usize = 5;
/// A baseline reading is at least this much older than the newest, so a
/// pour that takes a few readings is still measured from before it began.
pub const BASELINE_MIN_AGE: TimeDelta = TimeDelta::seconds(90);
/// And at most this much older: past it the water has had time to drift.
pub const BASELINE_MAX_AGE: TimeDelta = TimeDelta::minutes(20);
/// A top-off lowers conductivity by at least this share of the baseline…
pub const STEP_FRACTION: f64 = 0.08;
/// …and by at least this much, in mS/cm.
pub const STEP_FLOOR: f64 = 0.1;
/// Under this, in mS/cm, the probe isn't in the water.
pub const WET_FLOOR: f64 = 0.05;
/// The least time a top-off is given to mix.
pub const SETTLE_MIN: TimeDelta = TimeDelta::minutes(10);
/// The stretch of readings that has to agree.
pub const STEADY_WINDOW: TimeDelta = TimeDelta::minutes(10);
/// Agreeing is spanning less than this share of their median…
pub const STEADY_FRACTION: f64 = 0.02;
/// …or less than this, in mS/cm, whichever is more.
pub const STEADY_FLOOR: f64 = 0.03;
/// How long the box waits for the water to settle before it stops waiting.
pub const SETTLE_MAX: TimeDelta = TimeDelta::minutes(45);
/// How long after a top-off the API still names it.
pub const SHOWN_FOR: TimeDelta = TimeDelta::hours(24);
/// The reason the box gives for reading fast while a top-off settles.
pub const BOOST_REASON: &str = "top_off";

/// Where the water stood: conductivity in mS/cm, and pH when the box has it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Levels {
    pub ec: f64,
    pub ph: Option<f64>,
}

/// One top-off. `settled_at` and `after` are `null` while the water is still mixing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct TopOff {
    /// The reading that showed it.
    pub at: DateTime<Utc>,
    pub settled_at: Option<DateTime<Utc>>,
    pub before: Levels,
    /// Where the water came to rest; `null` too when the box stopped waiting.
    pub after: Option<Levels>,
}

impl TopOff {
    /// Whether the water is still taken to be mixing at `now`. A top-off the
    /// box never saw settle (its conductivity probe stopped answering) stops
    /// counting as settling once the wait is over.
    pub fn settling(&self, now: DateTime<Utc>) -> bool {
        self.settled_at.is_none() && now - self.at < SETTLE_MAX + TimeDelta::minutes(2)
    }
}

/// What a reading changed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    Detected(TopOff),
    Settled(TopOff),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    ts: DateTime<Utc>,
    value: f64,
}

/// The rule, fed one reading at a time.
#[derive(Debug, Default)]
pub struct Detector {
    ec: VecDeque<Sample>,
    ph: VecDeque<Sample>,
    /// The top-off still settling.
    open: Option<TopOff>,
}

fn median(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<f64> = values.into_iter().collect();
    values.sort_by(f64::total_cmp);
    let middle = match values.len() {
        0 => return None,
        n if n % 2 == 1 => values[n / 2],
        n => (values[n / 2 - 1] + values[n / 2]) / 2.0,
    };
    // To the thousandth, as the circuits report: halving two readings leaves 7.529999999999999.
    Some((middle * 1000.0).round() / 1000.0)
}

fn within(
    samples: &VecDeque<Sample>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> impl Iterator<Item = f64> + '_ {
    samples
        .iter()
        .filter(move |s| s.ts >= from && s.ts <= to)
        .map(|s| s.value)
}

impl Detector {
    /// Carry on with a top-off that was settling when the daemon stopped.
    pub fn resume(&mut self, open: TopOff) {
        self.open = Some(open);
    }

    /// Take in a reading from before the daemon started: it is weighed
    /// against, and never itself found to be anything.
    pub fn seed(&mut self, reading: &Reading) {
        self.keep(reading);
    }

    /// Whether the reading is one to go by: not doubted, of the water, and
    /// newer than the last of its sensor.
    fn keep(&mut self, reading: &Reading) -> bool {
        if reading.quality != Quality::Good {
            return false;
        }
        let samples = match reading.sensor {
            SensorKind::Ec => &mut self.ec,
            SensorKind::Ph => &mut self.ph,
            SensorKind::WaterTemp => return false,
        };
        if samples.back().is_some_and(|last| reading.ts <= last.ts) {
            return false;
        }
        samples.push_back(Sample {
            ts: reading.ts,
            value: reading.value,
        });
        let oldest = reading.ts - BASELINE_MAX_AGE.max(STEADY_WINDOW);
        while samples.front().is_some_and(|s| s.ts < oldest) {
            samples.pop_front();
        }
        true
    }

    /// Take a reading in. `calibrated` is when the conductivity probe was
    /// last calibrated. Readings the box doubts, and ones no newer than the
    /// last of their sensor, change nothing.
    pub fn offer(&mut self, reading: &Reading, calibrated: Option<DateTime<Utc>>) -> Option<Change> {
        if !self.keep(reading) || reading.sensor != SensorKind::Ec {
            return None;
        }
        match self.open {
            Some(open) => self.settle(open, reading.ts),
            None => self.detect(calibrated),
        }
    }

    fn detect(&mut self, calibrated: Option<DateTime<Utc>>) -> Option<Change> {
        let newest = *self.ec.back()?;
        let (from, to) = (newest.ts - BASELINE_MAX_AGE, newest.ts - BASELINE_MIN_AGE);
        let before: Vec<Sample> = self
            .ec
            .iter()
            .rev()
            .filter(|s| s.ts >= from && s.ts <= to)
            .take(BASELINE_READINGS)
            .copied()
            .collect();
        let baseline = median(before.iter().map(|s| s.value))?;
        let fell = baseline - newest.value;
        if fell < STEP_FLOOR.max(STEP_FRACTION * baseline) || newest.value < WET_FLOOR {
            return None;
        }
        let since = before.iter().map(|s| s.ts).min()?;
        if calibrated.is_some_and(|at| at >= since) {
            return None;
        }
        let top_off = TopOff {
            at: newest.ts,
            settled_at: None,
            before: Levels {
                ec: baseline,
                ph: median(within(&self.ph, since, to)),
            },
            after: None,
        };
        self.open = Some(top_off);
        Some(Change::Detected(top_off))
    }

    fn settle(&mut self, open: TopOff, now: DateTime<Utc>) -> Option<Change> {
        let waited = now - open.at;
        if waited < SETTLE_MIN {
            return None;
        }
        let from = (now - STEADY_WINDOW).max(open.at);
        let recent: Vec<f64> = within(&self.ec, from, now).collect();
        let middle = median(recent.iter().copied())?;
        let span =
            recent.iter().copied().fold(f64::MIN, f64::max) - recent.iter().copied().fold(f64::MAX, f64::min);
        let steady = recent.len() >= 3 && span < STEADY_FLOOR.max(STEADY_FRACTION * middle);
        if !steady && waited < SETTLE_MAX {
            return None;
        }
        let settled = TopOff {
            settled_at: Some(now),
            after: steady.then(|| Levels {
                ec: middle,
                ph: median(within(&self.ph, from, now)),
            }),
            ..open
        };
        self.open = None;
        // What was read before it settled is no baseline for the next one.
        self.ec.retain(|s| s.ts >= from);
        Some(Change::Settled(settled))
    }
}

#[derive(Default)]
struct Shared {
    last: Mutex<Option<TopOff>>,
    /// The newest reading the watch has weighed.
    seen: Mutex<Option<DateTime<Utc>>>,
}

/// The newest top-off, for the API. A cheap clone of the one the daemon runs on.
#[derive(Clone, Default)]
pub struct Water(Arc<Shared>);

impl Water {
    /// The newest top-off, while it is worth naming.
    pub fn top_off(&self, now: DateTime<Utc>) -> Option<TopOff> {
        let last = *self.0.last.lock().unwrap_or_else(|e| e.into_inner());
        last.filter(|top_off| now - top_off.at < SHOWN_FOR)
    }

    /// The stored readings went, and what was made of them with them.
    pub fn forget(&self) {
        *self.0.last.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Have the API name `top_off` as the newest.
    pub fn show(&self, top_off: TopOff) {
        *self.0.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(top_off);
    }

    /// Watch each round of readings for a top-off, for as long as the daemon
    /// runs. Starts from the last half hour of the history, so a restart in
    /// the middle of one changes nothing.
    /// `tell` hears of each top-off as it is noticed and as it settles.
    pub async fn run(
        self,
        mut latest: watch::Receiver<Latest>,
        history: History,
        boost: Boost,
        tell: impl Fn(Change) + Send + 'static,
    ) {
        let mut detector = Detector::default();
        let mut open = None;
        let now = Utc::now();
        let mut since = now - BASELINE_MAX_AGE.max(STEADY_WINDOW);
        match history.newest_top_off() {
            Ok(Some((id, top_off))) => {
                self.show(top_off);
                if top_off.settling(now) {
                    detector.resume(top_off);
                    open = Some(id);
                }
                // What was read before it settled is no baseline for the next one.
                let rested = top_off.settled_at.map_or(top_off.at, |at| at - STEADY_WINDOW);
                since = since.max(rested.max(top_off.at));
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("reading the last top-off from the history: {e:#}"),
        }
        for sensor in [SensorKind::Ph, SensorKind::Ec] {
            match history.range(sensor, since, now, 10_000) {
                Ok(readings) => readings.iter().for_each(|reading| detector.seed(reading)),
                Err(e) => tracing::warn!("reading the last half hour for the top-off watch: {e:#}"),
            }
        }

        loop {
            let round = latest.borrow_and_update().clone();
            // pH first, so a round's pH is in hand when its conductivity is weighed.
            for sensor in [SensorKind::Ph, SensorKind::Ec] {
                let Some(reading) = round.readings.get(&sensor) else {
                    continue;
                };
                let calibrated = (sensor == SensorKind::Ec)
                    .then(|| history.last_calibrated().ok())
                    .flatten()
                    .and_then(|all| all.get(&SensorKind::Ec).copied());
                let change = detector.offer(reading, calibrated);
                match change {
                    Some(Change::Detected(top_off)) => {
                        tracing::info!(
                            ec_before = top_off.before.ec,
                            ec = reading.value,
                            "top-off detected; reading fast while it settles"
                        );
                        self.show(top_off);
                        boost.request(
                            BOOST_REASON,
                            SETTLE_MAX.to_std().unwrap_or(Duration::ZERO),
                            Utc::now(),
                        );
                        open = history
                            .record_top_off(&top_off)
                            .map_err(|e| tracing::warn!("keeping the top-off in the history: {e:#}"))
                            .ok();
                    }
                    Some(Change::Settled(top_off)) => {
                        tracing::info!(
                            ec_after = top_off.after.map(|after| after.ec),
                            "the top-off has settled"
                        );
                        self.show(top_off);
                        boost.request(BOOST_REASON, Duration::ZERO, Utc::now());
                        if let Some(id) = open.take() {
                            if let Err(e) = history.settle_top_off(id, &top_off) {
                                tracing::warn!("keeping where the top-off settled: {e:#}");
                            }
                        }
                    }
                    None => {}
                }
                if let Some(change) = change {
                    tell(change);
                }
                let mut seen = self.0.seen.lock().unwrap_or_else(|e| e.into_inner());
                *seen = (*seen).max(Some(reading.ts));
            }
            if latest.changed().await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        "2026-12-18T10:00:00Z".parse::<DateTime<Utc>>().unwrap() + TimeDelta::seconds(seconds)
    }

    fn reading(sensor: SensorKind, seconds: i64, value: f64) -> Reading {
        Reading {
            sensor,
            value,
            ts: at(seconds),
            quality: Quality::Good,
            flag: None,
        }
    }

    /// Offer conductivity readings `every` seconds apart from `start`, and return what changed, with when.
    fn feed(detector: &mut Detector, start: i64, every: i64, values: &[f64]) -> Vec<(i64, Change)> {
        values
            .iter()
            .enumerate()
            .filter_map(|(i, value)| {
                let t = start + i as i64 * every;
                detector
                    .offer(&reading(SensorKind::Ec, t, *value), None)
                    .map(|change| (t, change))
            })
            .collect()
    }

    #[test]
    fn plain_water_into_the_tank_is_a_top_off_at_the_first_reading_after() {
        // The first box, 2026-12-18: a minute apart, 3.07 then 2.50, pH 7.8 then 7.2.
        let mut d = Detector::default();
        for minute in 0..10 {
            assert_eq!(d.offer(&reading(SensorKind::Ph, minute * 60, 7.8), None), None);
            assert_eq!(
                d.offer(&reading(SensorKind::Ec, minute * 60 + 1, 3.07), None),
                None
            );
        }
        d.offer(&reading(SensorKind::Ph, 600, 7.2), None);
        let change = d.offer(&reading(SensorKind::Ec, 601, 2.5), None);
        assert_eq!(
            change,
            Some(Change::Detected(TopOff {
                at: at(601),
                settled_at: None,
                before: Levels {
                    ec: 3.07,
                    ph: Some(7.8)
                },
                after: None,
            }))
        );

        // Ten minutes of agreeing readings later it has settled, at what they agree on.
        let mut changes = Vec::new();
        for minute in 11..=21 {
            d.offer(&reading(SensorKind::Ph, minute * 60, 7.21), None);
            changes.extend(d.offer(&reading(SensorKind::Ec, minute * 60 + 1, 2.52), None));
        }
        assert_eq!(
            changes,
            [Change::Settled(TopOff {
                at: at(601),
                settled_at: Some(at(1201)),
                before: Levels {
                    ec: 3.07,
                    ph: Some(7.8)
                },
                after: Some(Levels {
                    ec: 2.52,
                    ph: Some(7.21)
                }),
            })]
        );

        // And the old level is no baseline: nothing more is found in the steady water.
        assert_eq!(feed(&mut d, 1320, 60, &[2.52; 30]), []);
    }

    #[test]
    fn a_level_between_two_readings_is_given_to_the_thousandth() {
        assert_eq!(median([7.53, 7.531]), Some(7.531));
        assert_eq!(median([7.529, 7.531]), Some(7.53));
        assert_eq!(median([2.434]), Some(2.434));
        assert_eq!(median([]), None);
    }

    #[test]
    fn drift_and_a_pump_run_are_not_top_offs() {
        // A day's worth of uptake squeezed into two hours: 3.0 down to 2.4, a little each minute.
        let mut d = Detector::default();
        let drift: Vec<f64> = (0..120).map(|m| 3.0 - 0.005 * f64::from(m)).collect();
        assert_eq!(feed(&mut d, 0, 60, &drift), []);

        // The pump stirs the tank: under one percent either way, as measured on the first box.
        let mut d = Detector::default();
        let wobble: Vec<f64> = (0..60)
            .map(|m| 2.0 * (1.0 + 0.009 * f64::from(m % 3 - 1)))
            .collect();
        assert_eq!(feed(&mut d, 0, 60, &wobble), []);

        // Nutrients going in raise it; that is not this.
        let mut d = Detector::default();
        feed(&mut d, 0, 60, &[1.2; 10]);
        assert_eq!(feed(&mut d, 600, 60, &[1.8; 10]), []);
    }

    #[test]
    fn a_small_fall_needs_to_be_a_tenth_of_a_millisiemens_and_eight_percent() {
        let fell = |from: f64, to: f64| {
            let mut d = Detector::default();
            feed(&mut d, 0, 60, &[from; 6]);
            !feed(&mut d, 360, 60, &[to]).is_empty()
        };
        assert!(fell(2.0, 1.83));
        assert!(!fell(2.0, 1.85), "7.5 % is short of eight");
        assert!(fell(0.9, 0.79));
        assert!(!fell(0.9, 0.81), "10 % of a weak tank, but under 0.1 mS/cm");
    }

    #[test]
    fn a_probe_lifted_out_of_the_water_is_not_a_top_off() {
        let mut d = Detector::default();
        feed(&mut d, 0, 60, &[2.0; 6]);
        assert_eq!(feed(&mut d, 360, 60, &[0.0, 0.01, 0.0]), []);
    }

    #[test]
    fn a_calibration_since_the_baseline_is_a_change_of_scale_not_of_water() {
        let mut d = Detector::default();
        feed(&mut d, 0, 60, &[2.0; 6]);
        // Calibrated four minutes in: the readings before are on the old scale.
        let after = reading(SensorKind::Ec, 360, 1.6);
        assert_eq!(d.offer(&after, Some(at(240))), None);

        // One from long before the baseline says nothing about it.
        let mut d = Detector::default();
        feed(&mut d, 0, 60, &[2.0; 6]);
        assert!(matches!(
            d.offer(&after, Some(at(-86_400))),
            Some(Change::Detected(_))
        ));
    }

    #[test]
    fn doubted_readings_and_ones_out_of_order_count_for_nothing() {
        let mut d = Detector::default();
        feed(&mut d, 0, 60, &[2.0; 6]);
        let mut doubted = reading(SensorKind::Ec, 360, 1.0);
        doubted.quality = Quality::Suspect;
        assert_eq!(d.offer(&doubted, None), None);
        // The same round seen twice, as the loop republishes a failing probe's last reading.
        assert_eq!(d.offer(&reading(SensorKind::Ec, 300, 1.0), None), None);
        assert_eq!(feed(&mut d, 420, 60, &[2.0; 5]), []);
    }

    #[test]
    fn a_pour_read_every_ten_seconds_is_one_top_off() {
        // Read fast because the pump is running: the fall takes a minute and a half.
        let mut d = Detector::default();
        feed(&mut d, 0, 10, &[3.0; 30]);
        let pour: Vec<f64> = (1..=9).map(|n| 3.0 - 0.07 * f64::from(n)).collect();
        let mut found = feed(&mut d, 300, 10, &pour);
        found.extend(feed(&mut d, 390, 10, &[2.37; 120]));
        assert_eq!(found.len(), 2, "{found:?}");
        let (when, Change::Detected(top_off)) = found[0] else {
            panic!("{found:?}")
        };
        // Found once the fall passes eight percent, measured from before the pour began.
        assert_eq!((when, top_off.before.ec), (330, 3.0));
        let (_, Change::Settled(settled)) = found[1] else {
            panic!("{found:?}")
        };
        // Ten minutes after the last of the pour.
        assert_eq!(settled.settled_at, Some(at(380 + 600)));
        assert_eq!(settled.after.map(|after| after.ec), Some(2.37));
    }

    #[test]
    fn water_that_keeps_moving_is_waited_for_and_then_given_up_on() {
        let mut d = Detector::default();
        feed(&mut d, 0, 60, &[3.0; 6]);
        assert_eq!(feed(&mut d, 360, 60, &[2.5]).len(), 1);
        // Still falling a little each minute: no ten minutes agree.
        let falling: Vec<f64> = (1..=50).map(|m| 2.5 - 0.02 * f64::from(m)).collect();
        let changes = feed(&mut d, 420, 60, &falling);
        assert_eq!(changes.len(), 1, "{changes:?}");
        let (when, Change::Settled(top_off)) = changes[0] else {
            panic!("{changes:?}")
        };
        assert_eq!(when, 360 + 45 * 60);
        assert_eq!((top_off.settled_at, top_off.after), (Some(at(when)), None));
    }

    #[test]
    fn a_second_pour_while_settling_is_the_same_top_off() {
        let mut d = Detector::default();
        feed(&mut d, 0, 60, &[3.0; 6]);
        feed(&mut d, 360, 60, &[2.6; 8]);
        // More water eight minutes in: the wait starts over from there, in effect.
        let changes = feed(&mut d, 840, 60, &[2.2; 12]);
        assert_eq!(changes.len(), 1, "{changes:?}");
        let (when, Change::Settled(top_off)) = changes[0] else {
            panic!("{changes:?}")
        };
        assert_eq!((top_off.before.ec, top_off.after.map(|a| a.ec)), (3.0, Some(2.2)));
        assert!(when >= 840 + 120, "three agreeing readings at the least: {when}");
    }

    #[test]
    fn a_top_off_stops_counting_as_settling_when_the_wait_is_over() {
        let top_off = TopOff {
            at: at(0),
            settled_at: None,
            before: Levels { ec: 3.0, ph: None },
            after: None,
        };
        assert!(top_off.settling(at(60)));
        assert!(top_off.settling(at(46 * 60)));
        assert!(!top_off.settling(at(48 * 60)));
        let settled = TopOff {
            settled_at: Some(at(700)),
            ..top_off
        };
        assert!(!settled.settling(at(701)));
    }

    /// The watch as the daemon runs it, on a history of its own. Readings are
    /// stamped from half an hour ago, a minute apart, as if they had just come in.
    struct Tank {
        water: Water,
        history: History,
        boost: Boost,
        told: Arc<Mutex<Vec<Change>>>,
        rounds: watch::Sender<Latest>,
        began: DateTime<Utc>,
    }

    fn tank_on(history: History) -> Tank {
        let (rounds, latest) = watch::channel(Latest::default());
        let boost = Boost::new(crate::settings::Interval::from(60), 4);
        let water = Water::default();
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = {
            let told = told.clone();
            move |change| told.lock().unwrap().push(change)
        };
        tokio::spawn(water.clone().run(latest, history.clone(), boost.clone(), tell));
        Tank {
            water,
            history,
            boost,
            told,
            rounds,
            // To the second: the history keeps milliseconds.
            began: DateTime::from_timestamp(Utc::now().timestamp() - 1800, 0).unwrap(),
        }
    }

    impl Tank {
        /// One round at `minute`, stored and published as the loop does.
        async fn round(&self, minute: i64, ph: f64, ec: f64) {
            let ts = self.began + TimeDelta::minutes(minute);
            let readings = [(SensorKind::Ph, ph), (SensorKind::Ec, ec)].map(|(sensor, value)| Reading {
                sensor,
                value,
                ts,
                quality: Quality::Good,
                flag: None,
            });
            self.history.insert(&readings).unwrap();
            self.rounds.send_replace(Latest {
                readings: readings.into_iter().map(|r| (r.sensor, r)).collect(),
                errors: Default::default(),
            });
            // Until the watch has taken the round in.
            let patience = std::time::Instant::now();
            while !self.seen(ts) {
                assert!(
                    patience.elapsed() < Duration::from_secs(10),
                    "the watch never took the round"
                );
                tokio::task::yield_now().await;
            }
        }

        fn seen(&self, ts: DateTime<Utc>) -> bool {
            *self.water.0.seen.lock().unwrap() >= Some(ts)
        }
    }

    #[tokio::test]
    async fn the_watch_keeps_a_top_off_reads_fast_while_it_settles_and_survives_a_restart() {
        let history = History::open_in_memory(Duration::from_secs(86_400)).unwrap();
        let tank = tank_on(history.clone());
        for minute in 0..6 {
            tank.round(minute, 7.8, 3.07).await;
        }
        assert_eq!(tank.water.top_off(Utc::now()), None);
        assert!(!tank.boost.view().active);

        tank.round(6, 7.2, 2.5).await;
        let found = tank.water.top_off(Utc::now()).expect("a top-off");
        assert_eq!(
            found.before,
            Levels {
                ec: 3.07,
                ph: Some(7.8)
            }
        );
        assert!(found.settling(Utc::now()));
        assert_eq!(tank.boost.view().reasons[0].reason, BOOST_REASON);
        let (id, kept) = history.newest_top_off().unwrap().expect("kept in the history");
        assert_eq!((kept.at, kept.settled_at), (found.at, None));
        assert_eq!(*tank.told.lock().unwrap(), [Change::Detected(found)]);

        // The daemon restarts in the middle of it: the watch carries on from the history.
        let tank = Tank {
            began: tank.began,
            ..tank_on(history.clone())
        };
        for minute in 7..=16 {
            tank.round(minute, 7.2, 2.5).await;
        }
        let settled = tank.water.top_off(Utc::now()).unwrap();
        assert_eq!(
            settled.after,
            Some(Levels {
                ec: 2.5,
                ph: Some(7.2)
            })
        );
        assert!(!settled.settling(Utc::now()));
        assert!(!tank.boost.view().active);
        assert_eq!(history.newest_top_off().unwrap(), Some((id, settled)));
        assert_eq!(*tank.told.lock().unwrap(), [Change::Settled(settled)]);

        // And again once it has settled: the level before it is not found a second time.
        let tank = Tank {
            began: tank.began,
            ..tank_on(history.clone())
        };
        for minute in 17..20 {
            tank.round(minute, 7.2, 2.5).await;
        }
        assert_eq!(history.newest_top_off().unwrap(), Some((id, settled)));
        assert_eq!(*tank.told.lock().unwrap(), []);
    }
}
