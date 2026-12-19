//! The reading loop: one round of readings per interval, published as
//! [`Latest`] on a watch channel for whoever shows current values and then
//! handed to the sink. The loop waits on the probes and the sink and nothing
//! else (AGENTS.md: reading never waits on publishing); a probe that errors
//! or a sink that fails is logged and the next round goes ahead.
//!
//! The sink is a file on an SD card, so a store runs on the blocking pool,
//! not on an async worker, and after `Latest` has gone out: a slow store
//! delays neither the display nor the page. The loop still waits for it, so
//! rounds are stored in the order they were read.
//!
//! A round that overruns the interval (a slow circuit, a calibration holding
//! the bus) is followed by one late round, then the loop is back on its
//! original schedule: missed ticks are skipped, not replayed, so the probes
//! never get a burst of catch-up reads.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::probes::ProbeHandle;
use crate::reading::{Reading, ReadingSink, SensorKind};

/// Where each sensor stands after the last round. A sensor that's failing
/// keeps its last reading, with that reading's own timestamp, next to the
/// error; the error goes when it reads again.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Latest {
    pub readings: HashMap<SensorKind, Reading>,
    pub errors: HashMap<SensorKind, String>,
}

/// Read every `period`, starting at once, until `shutdown` resolves. A round
/// in flight is finished and stored before the loop stops.
pub async fn run(
    probes: ProbeHandle,
    sink: Arc<dyn ReadingSink>,
    period: Duration,
    latest: watch::Sender<Latest>,
    shutdown: impl Future<Output = ()>,
) {
    let (_fixed, periods) = watch::channel(period);
    run_following(probes, sink, periods, latest, shutdown).await
}

/// As [`run`], at whatever period `periods` holds. When it changes (the
/// interval was changed from the page), the schedule starts over from that
/// moment: the next round is one new period away, however long the old one
/// had left, so a shorter interval is felt at once and a longer one never
/// brings a round forward.
pub async fn run_following(
    probes: ProbeHandle,
    sink: Arc<dyn ReadingSink>,
    mut periods: watch::Receiver<Duration>,
    latest: watch::Sender<Latest>,
    shutdown: impl Future<Output = ()>,
) {
    let schedule = |period: Duration, first: tokio::time::Instant| {
        let mut ticks = tokio::time::interval_at(first, period);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        ticks
    };
    let mut ticks = schedule(*periods.borrow_and_update(), tokio::time::Instant::now());
    // Whoever could change the period may have gone; the loop reads on at the last one.
    let mut following = true;
    tokio::pin!(shutdown);
    let mut state = Latest::default();

    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break,
            changed = periods.changed(), if following => {
                match changed {
                    Ok(()) => {
                        let period = *periods.borrow_and_update();
                        tracing::info!(interval_s = period.as_secs(), "reading interval changed");
                        ticks = schedule(period, tokio::time::Instant::now() + period);
                    }
                    Err(_) => following = false,
                }
                continue;
            }
            _ = ticks.tick() => {}
        }

        let mut readings = Vec::new();
        for result in probes.read_all().await {
            match result {
                Ok(reading) => {
                    tracing::debug!(
                        sensor = reading.sensor.as_str(),
                        value = reading.value,
                        quality = ?reading.quality,
                        "read"
                    );
                    if state.errors.remove(&reading.sensor).is_some() {
                        tracing::info!(sensor = reading.sensor.as_str(), "probe is reading again");
                    }
                    state.readings.insert(reading.sensor, reading.clone());
                    readings.push(reading);
                }
                Err(e) => {
                    let (sensor, error) = (e.sensor(), e.to_string());
                    // Once per change, not once per round, while a probe stays down.
                    if state.errors.get(&sensor) != Some(&error) {
                        tracing::warn!(sensor = sensor.as_str(), %error, "probe read failed");
                    }
                    state.errors.insert(sensor, error);
                }
            }
        }

        latest.send_replace(state.clone());
        if !readings.is_empty() {
            let sink = sink.clone();
            let stored = tokio::task::spawn_blocking(move || sink.store(&readings)).await;
            if let Err(e) = stored.unwrap_or_else(|e| Err(anyhow::anyhow!(e))) {
                tracing::error!(error = format!("{e:#}"), "storing readings failed; carrying on");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    use ezo::fake::{FakeBus, Fault};
    use tokio::sync::oneshot;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::probes::testing::*;
    use crate::reading::Quality;
    use SensorKind::{Ec, Ph};

    const BOX: [SensorKind; 2] = [Ph, Ec];
    const MINUTE: Duration = Duration::from_secs(60);

    #[derive(Default)]
    struct Recorder {
        rounds: Mutex<Vec<Vec<Reading>>>,
        failing: AtomicBool,
        refused: AtomicUsize,
        /// A card that has stopped answering: stores wait while this is set.
        stuck: AtomicBool,
    }

    impl ReadingSink for Recorder {
        fn store(&self, readings: &[Reading]) -> anyhow::Result<()> {
            while self.stuck.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            if self.failing.load(Ordering::SeqCst) {
                self.refused.fetch_add(1, Ordering::SeqCst);
                anyhow::bail!("disk full");
            }
            self.rounds.lock().unwrap().push(readings.to_vec());
            Ok(())
        }
    }

    impl Recorder {
        fn rounds(&self) -> Vec<Vec<SensorKind>> {
            let rounds = self.rounds.lock().unwrap();
            rounds
                .iter()
                .map(|r| r.iter().map(|r| r.sensor).collect())
                .collect()
        }
    }

    struct Loop {
        bus: FakeBus,
        probes: ProbeHandle,
        sink: Arc<Recorder>,
        latest: watch::Receiver<Latest>,
        stop: Option<oneshot::Sender<()>>,
        task: JoinHandle<()>,
    }

    fn start_loop(bus: FakeBus, probes: ProbeHandle) -> Loop {
        let sink = Arc::new(Recorder::default());
        let (tx, latest) = watch::channel(Latest::default());
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(run(probes.clone(), sink.clone(), MINUTE, tx, async {
            let _ = stopped.await;
        }));
        Loop {
            bus,
            probes,
            sink,
            latest,
            stop: Some(stop),
            task,
        }
    }

    fn the_box() -> Loop {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);
        start_loop(bus, probes)
    }

    /// Wait for something the bus thread does without parking the runtime: a
    /// parked runtime with paused time jumps its clock to the next tick, and
    /// these tests move the clock themselves.
    async fn until(mut done: impl FnMut() -> bool) {
        let patience = std::time::Instant::now();
        while !done() {
            assert!(patience.elapsed() < Duration::from_secs(10), "nothing happened");
            tokio::task::yield_now().await;
        }
    }

    impl Loop {
        async fn next_round(&mut self) -> Latest {
            until(|| self.latest.has_changed().unwrap()).await;
            self.latest.borrow_and_update().clone()
        }

        /// The rounds stored, once there are `rounds` of them: a round's
        /// readings are published before its store has finished.
        async fn stored(&self, rounds: usize) -> Vec<Vec<SensorKind>> {
            until(|| self.sink.rounds().len() >= rounds).await;
            self.sink.rounds()
        }

        /// Let the loop do whatever it's going to do at the current time,
        /// then count the reads so far: a command behind any read the loop
        /// started proves that read has finished.
        async fn reads(&self) -> usize {
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            let probes = self.probes.clone();
            let behind = tokio::spawn(async move { probes.check().await });
            until(|| behind.is_finished()).await;
            self.bus.commands().iter().filter(|(_, c)| c == "R").count()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn reads_at_once_and_then_every_interval() {
        let mut l = the_box();

        let first = l.next_round().await;
        assert_eq!(first.readings.len(), 2);
        assert!(first.errors.is_empty());
        assert_eq!(l.reads().await, 2);

        tokio::time::advance(MINUTE - Duration::from_millis(1)).await;
        assert_eq!(l.reads().await, 2, "nothing before the interval is up");
        assert!(!l.latest.has_changed().unwrap());

        tokio::time::advance(Duration::from_millis(1)).await;
        l.next_round().await;
        assert_eq!(l.reads().await, 4);

        tokio::time::advance(MINUTE).await;
        l.next_round().await;
        assert_eq!(l.reads().await, 6);
        assert_eq!(l.stored(3).await, [BOX, BOX, BOX]);
    }

    #[tokio::test(start_paused = true)]
    async fn readings_carry_the_time_each_probe_was_read() {
        let mut l = the_box();
        l.bus.set_value(PH, 6.4);

        let first = l.next_round().await;
        // The bus clock moves 900 ms with each read, and in the first round 300 ms
        // with each command of first contact (one for pH, three for EC); the
        // loop adds nothing of its own.
        assert_eq!(first.readings[&Ph].ts, start() + Duration::from_millis(1200));
        assert_eq!(first.readings[&Ec].ts, start() + Duration::from_millis(3000));
        assert_eq!(first.readings[&Ph].value, 6.4);
        assert_eq!(first.readings[&Ph].quality, Quality::Good);

        tokio::time::advance(MINUTE).await;
        let second = l.next_round().await;
        assert_eq!(second.readings[&Ph].ts, start() + Duration::from_millis(3900));

        l.stored(2).await;
        let stored = l.sink.rounds.lock().unwrap().clone();
        assert_eq!(
            stored[0],
            [first.readings[&Ph].clone(), first.readings[&Ec].clone()]
        );
        assert_eq!(stored[1][0], second.readings[&Ph]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_that_errors_is_reported_while_the_other_still_reads() {
        let mut l = the_box();
        l.bus.fail_next(PH, Fault::Busy);
        l.bus.fail_next(PH, Fault::Busy);

        let first = l.next_round().await;
        assert_eq!(
            first.errors,
            HashMap::from([(Ph, "EZO: still processing".to_owned())])
        );
        assert_eq!(first.readings.keys().collect::<Vec<_>>(), [&Ec]);
        assert_eq!(l.stored(1).await, [vec![Ec]]);

        tokio::time::advance(MINUTE).await;
        let second = l.next_round().await;
        assert!(second.errors.is_empty());
        assert_eq!(second.readings.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_offline_circuit_recovers_when_it_comes_back() {
        let mut l = the_box();
        let before = l.next_round().await;

        l.bus.set_offline(EC, true);
        for _ in 0..3 {
            tokio::time::advance(MINUTE).await;
            let down = l.next_round().await;
            assert!(down.errors[&Ec].contains("no ACK from 0x64"), "{:?}", down.errors);
            assert_eq!(
                down.readings[&Ec], before.readings[&Ec],
                "the last reading stays, with its own time"
            );
            assert!(down.readings[&Ph].ts > before.readings[&Ph].ts);
        }

        l.bus.set_offline(EC, false);
        tokio::time::advance(MINUTE).await;
        let back = l.next_round().await;
        assert!(back.errors.is_empty());
        assert!(back.readings[&Ec].ts > before.readings[&Ec].ts);
        assert_eq!(
            l.stored(5).await,
            [vec![Ph, Ec], vec![Ph], vec![Ph], vec![Ph], vec![Ph, Ec]]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn with_every_probe_down_nothing_is_stored_and_the_loop_keeps_going() {
        let mut l = the_box();
        l.bus.set_offline(PH, true);
        l.bus.set_offline(EC, true);

        let down = l.next_round().await;
        assert_eq!(down.errors.len(), 2);
        assert!(down.readings.is_empty());
        assert!(l.sink.rounds().is_empty());

        l.bus.set_offline(PH, false);
        l.bus.set_offline(EC, false);
        tokio::time::advance(MINUTE).await;
        assert_eq!(l.next_round().await.readings.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failing_sink_does_not_stop_the_loop() {
        let mut l = the_box();
        l.sink.failing.store(true, Ordering::SeqCst);

        let first = l.next_round().await;
        assert_eq!(first.readings.len(), 2, "current values are still published");
        tokio::time::advance(MINUTE).await;
        l.next_round().await;
        until(|| l.sink.refused.load(Ordering::SeqCst) == 2).await;
        assert!(l.sink.rounds().is_empty());

        l.sink.failing.store(false, Ordering::SeqCst);
        tokio::time::advance(MINUTE).await;
        l.next_round().await;
        assert_eq!(l.stored(1).await, [BOX]);
        assert_eq!(l.reads().await, 6);
    }

    #[tokio::test(start_paused = true)]
    async fn current_values_go_out_before_a_slow_store_finishes() {
        let mut l = the_box();
        l.sink.stuck.store(true, Ordering::SeqCst);

        let first = l.next_round().await;
        assert_eq!(first.readings.len(), 2);
        assert!(l.sink.rounds().is_empty(), "the store is still stuck");

        // The next round waits for it, so rounds are stored in the order they were read.
        tokio::time::advance(MINUTE).await;
        assert_eq!(l.reads().await, 2);
        assert!(!l.latest.has_changed().unwrap());

        l.sink.stuck.store(false, Ordering::SeqCst);
        let second = l.next_round().await;
        assert!(second.readings[&Ph].ts > first.readings[&Ph].ts);
        assert_eq!(l.stored(2).await, [BOX, BOX]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_round_is_not_followed_by_a_burst() {
        // A clock the test can hold, to keep the bus thread inside a read.
        let held = Arc::new((Mutex::new(true), std::sync::Condvar::new()));
        let waiting = Arc::new(AtomicBool::new(false));
        let bus = fake_bus(&BOX);
        let (gate, flag) = (held.clone(), waiting.clone());
        let clock = move || {
            flag.store(true, Ordering::SeqCst);
            let (lock, opened) = &*gate;
            drop(opened.wait_while(lock.lock().unwrap(), |held| *held).unwrap());
            start()
        };
        let probes = ProbeHandle::spawn_with(bus.clone(), bus.delay(), &probe_configs(&BOX), clock, || true);
        let mut l = start_loop(bus, probes);

        // The first round is stuck for three and a half intervals.
        until(|| waiting.load(Ordering::SeqCst)).await;
        tokio::time::advance(MINUTE * 3 + MINUTE / 2).await;
        *held.0.lock().unwrap() = false;
        held.1.notify_all();

        // One late round follows it, not the three that were missed. Counted
        // in the sink: the channel only keeps the latest of two quick rounds.
        l.stored(2).await;
        assert_eq!(l.reads().await, 4);
        l.latest.borrow_and_update();

        // Then it's back on the original schedule: the next round is at 4 minutes.
        tokio::time::advance(MINUTE / 2 - Duration::from_millis(1)).await;
        assert_eq!(l.reads().await, 4);
        tokio::time::advance(Duration::from_millis(1)).await;
        l.next_round().await;
        assert_eq!(l.reads().await, 6);
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_interval_takes_over_from_the_moment_it_is_set() {
        let bus = fake_bus(&BOX);
        let probes = handle(&bus, &BOX);
        let sink = Arc::new(Recorder::default());
        let (tx, latest) = watch::channel(Latest::default());
        let (period, periods) = watch::channel(MINUTE);
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(run_following(probes.clone(), sink.clone(), periods, tx, async {
            let _ = stopped.await;
        }));
        let mut l = Loop {
            bus,
            probes,
            sink,
            latest,
            stop: Some(stop),
            task,
        };
        l.next_round().await;
        assert_eq!(l.reads().await, 2);

        // Twenty seconds in, the interval becomes thirty seconds: the next round is thirty from now.
        tokio::time::advance(Duration::from_secs(20)).await;
        period.send(Duration::from_secs(30)).unwrap();
        assert_eq!(l.reads().await, 2, "changing it reads nothing by itself");
        tokio::time::advance(Duration::from_secs(29)).await;
        assert_eq!(l.reads().await, 2);
        tokio::time::advance(Duration::from_secs(1)).await;
        l.next_round().await;
        assert_eq!(l.reads().await, 4);
        tokio::time::advance(Duration::from_secs(30)).await;
        l.next_round().await;
        assert_eq!(l.reads().await, 6);

        // Longer again: nothing for the whole of the new interval.
        period.send(MINUTE * 5).unwrap();
        assert_eq!(l.reads().await, 6);
        tokio::time::advance(MINUTE * 5 - Duration::from_secs(1)).await;
        assert_eq!(l.reads().await, 6);
        tokio::time::advance(Duration::from_secs(1)).await;
        l.next_round().await;
        assert_eq!(l.reads().await, 8);

        // With nobody left to change it, the loop reads on.
        drop(period);
        tokio::time::advance(MINUTE * 5).await;
        l.next_round().await;
        assert_eq!(l.reads().await, 10);
    }

    #[tokio::test(start_paused = true)]
    async fn stops_on_the_shutdown_signal() {
        let mut l = the_box();
        l.next_round().await;

        l.stop.take().unwrap().send(()).unwrap();
        until(|| l.task.is_finished()).await;
        tokio::time::advance(MINUTE * 5).await;
        assert_eq!(l.reads().await, 2);
        assert!(
            l.latest.has_changed().is_err(),
            "the loop has let go of the channel"
        );
    }
}
