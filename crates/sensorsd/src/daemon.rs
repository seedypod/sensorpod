//! Putting the daemon together: what `main` does once it has a config and a
//! bus. Generic over the bus so the same assembly runs on the Pi's and on
//! the fake.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ezo::{Delay, I2cBus};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::api::{self, ApiState};
use crate::boost::Boost;
use crate::config::{Config, Usage};
use crate::display::{
    self,
    view::{PublisherState, PublisherView},
};
use crate::history::History;
use crate::notify::{self, Reporter};
use crate::probes::ProbeHandle;
use crate::publish::{self, State};
use crate::reading::{ReadingSink, SensorKind};
use crate::sampler::{self, Latest};
use crate::settings::Settings;
use crate::water::Water;

const PRUNE_EVERY: Duration = Duration::from_secs(3600);
/// How long requests in flight get to finish when the daemon stops.
const API_DRAIN: Duration = Duration::from_secs(5);

/// What `sensorsd --check` found: a line per probe, and whether all answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub lines: Vec<String>,
    pub ok: bool,
}

/// Ask each configured circuit what it is. No readings are taken and
/// nothing is stored.
pub async fn check<B, D>(config: &Config, bus: B, delay: D) -> CheckReport
where
    B: I2cBus + 'static,
    D: Delay + 'static,
{
    let probes = ProbeHandle::spawn(bus, delay, &config.probes);
    let results = probes.check().await;
    let ok = results.iter().all(|(_, r)| r.is_ok());
    let lines = config
        .probes
        .iter()
        .zip(results)
        .map(|(probe, (sensor, result))| {
            let at = format!("{} at 0x{:02X}", sensor.as_str(), probe.address);
            match result {
                Ok(info) => format!("{at}: ok ({info})"),
                Err(e) => format!("{at}: FAILED: {e}"),
            }
        })
        .collect();
    CheckReport { lines, ok }
}

/// The tasks that live as long as [`run`] and no longer: aborted when it
/// returns, by whichever path, so a caller that keeps its runtime doesn't
/// keep a pruner, publishers and a listener it can't reach. Aborting ends a
/// task at its next await; work it handed to the blocking pool (a prune
/// chunk, a history query) finishes on its own, and a calibration, which the
/// API runs on a task of its own, isn't among these.
#[derive(Default)]
struct Background(Vec<JoinHandle<()>>);

impl Drop for Background {
    fn drop(&mut self) {
        for task in &self.0 {
            task.abort();
        }
    }
}

/// Run the daemon until `shutdown` resolves.
pub async fn run<B, D>(
    config: Config,
    bus: B,
    delay: D,
    shutdown: impl Future<Output = ()>,
) -> anyhow::Result<()>
where
    B: I2cBus + 'static,
    D: Delay + 'static,
{
    // What the page has changed is laid over the config file before anything reads it.
    let mut config = config;
    let settings = Settings::open(&config);
    settings.apply(&mut config);
    let from_page = settings.view().from_page;
    if !from_page.is_empty() {
        tracing::info!(
            settings = from_page.join(", "),
            "settings changed from the page take the place of the config file's"
        );
    }

    let probes = ProbeHandle::spawn(bus, delay, &config.probes);

    let history = History::open(&config.history.path, config.history.retention())?;
    if let Some(dir) = config.history.path.parent() {
        crate::addresses::remember_in(dir);
    }
    let sink: Arc<dyn ReadingSink> = Arc::new(history.clone());
    let mut background = Background::default();
    background.0.push(tokio::spawn(prune(history.clone())));

    let (latest_tx, latest) = watch::channel(Latest::default());

    // Each publisher catches up from the history on its own task; none of them
    // touches the loop below. The status is for the API and the display.
    let (publish_status, publishers) = publish::spawn_all(
        &config.publishers,
        history.clone(),
        settings.interval(),
        Some(config.api.listen.port()),
    );
    background.0.extend(publishers);

    // The reading loop follows the interval through this, so it can be asked to read
    // faster for a while (ADR 0014).
    let boost = Boost::new(settings.interval(), config.min_interval_s());
    background
        .0
        .push(tokio::spawn(boost.clone().run(settings.interval_changes())));

    // A tank of nutrients gets a watch for water going in (ADR 0015); it reads what the
    // loop publishes and never touches the probes.
    let water = Water::default();
    let dilutes =
        config.usage == Usage::Hydroponics && config.probes.iter().any(|p| p.sensor == SensorKind::Ec);
    // Slack, when the config has a webhook (ADR 0016): what the watch finds, and the day's summary.
    let (found, changes) = tokio::sync::mpsc::unbounded_channel();
    let mut reporter = None;
    if let Some(slack) = &config.notify.slack {
        match notify::spawn(slack) {
            Ok((notifier, sending)) => {
                background.0.push(sending);
                let sensors: Vec<SensorKind> = config.probes.iter().map(|p| p.sensor).collect();
                let report = Reporter::new(
                    notifier,
                    history.clone(),
                    settings.clone(),
                    config.usage,
                    &sensors,
                    latest.clone(),
                );
                background
                    .0
                    .push(tokio::spawn(report.clone().run(changes, slack.daily())));
                reporter = Some(report);
            }
            Err(e) => tracing::error!("Slack can't be used: {e:#}"),
        }
    }
    if dilutes {
        background.0.push(tokio::spawn(water.clone().run(
            latest.clone(),
            history.clone(),
            boost.clone(),
            move |change| {
                let _ = found.send(change);
            },
        )));
    }

    let (stop_api, api_stopped) = tokio::sync::oneshot::channel::<()>();
    let api_state = ApiState::new(&config, history.clone(), latest.clone(), probes.clone())
        .with_settings(settings.clone())
        .with_boost(boost.clone())
        .with_water(water)
        .with_reporter(reporter)
        .with_publishers({
            let status = publish_status.clone();
            Arc::new(move || serde_json::json!(status.snapshot()))
        });
    if let Err(e) = history.record_interval(chrono::Utc::now(), config.interval_s) {
        tracing::warn!("noting the reading interval in the history: {e:#}");
    }
    background
        .0
        .push(tokio::spawn(api_state.clone().watch_calibration()));
    // Checks for a newer build, and installs one if the config says to, by asking the root
    // helper (ADR 0011). On its own task; a box without the helper does nothing here.
    background.0.push(tokio::spawn(api_state.updater().run()));
    let mut api = tokio::spawn(api::serve(config.api.listen, api_state, async {
        let _ = api_stopped.await;
    }));

    let display = display::spawn(
        &config,
        latest.clone(),
        history.clone(),
        publisher_views(publish_status.clone()),
        settings.interval(),
    );

    tracing::info!(
        probes = config.probes.len(),
        interval_s = config.interval_s,
        "reading"
    );
    sampler::run_following(probes, sink, boost.periods(), latest_tx, shutdown).await;
    if let Some(display) = display {
        // Long enough for it to leave "stopped" on the panel.
        let _ = tokio::time::timeout(Duration::from_secs(2), display).await;
    }
    drop(stop_api);
    // Requests still in flight after the drain are cut off with the rest.
    let _ = tokio::time::timeout(API_DRAIN, &mut api).await;
    background.0.push(api);
    drop(background);
    tracing::info!("stopped");
    Ok(())
}

/// What the display shows for each publisher, asked at every redraw.
fn publisher_views(status: publish::Status) -> display::PublisherSource {
    Box::new(move || {
        status
            .snapshot()
            .into_iter()
            .map(|p| {
                let state = match p.state {
                    State::Ok if p.lag == 0 => PublisherState::UpToDate,
                    State::Ok => PublisherState::Behind(p.lag),
                    State::Unauthorized => PublisherState::Failing("token refused".into()),
                    _ => PublisherState::Failing(p.last_error.unwrap_or_else(|| "failing".into())),
                };
                PublisherView { name: p.name, state }
            })
            .collect()
    })
}

/// Drop readings past retention, at start and then hourly. Off the loop's
/// path: a long first prune only delays the next prune.
async fn prune(history: History) {
    let mut tick = tokio::time::interval(PRUNE_EVERY);
    loop {
        tick.tick().await;
        let history = history.clone();
        match tokio::task::spawn_blocking(move || history.prune(chrono::Utc::now())).await {
            Ok(Ok(0)) => {}
            Ok(Ok(rows)) => tracing::info!(rows, "pruned history past retention"),
            Ok(Err(e)) => tracing::warn!("pruning history: {e:#}"),
            Err(e) => tracing::warn!("pruning history: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use ezo::fake::FakeBus;
    use ezo::EzoKind;

    use super::*;

    fn config(text: &str) -> Config {
        text.parse().unwrap()
    }

    const TWO_PROBES: &str = "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\n";

    #[tokio::test]
    async fn check_passes_when_every_circuit_answers_as_configured() {
        let bus = FakeBus::ph_and_ec();
        let report = check(&config(TWO_PROBES), bus.clone(), bus.delay()).await;
        assert_eq!(
            report,
            CheckReport {
                lines: vec![
                    "ph at 0x63: ok (?i,pH,2.14)".into(),
                    "ec at 0x64: ok (?i,EC, 2.16)".into()
                ],
                ok: true,
            }
        );
        assert!(bus.commands().iter().all(|(_, c)| c == "i"));
    }

    #[tokio::test]
    async fn check_fails_and_says_which_probe_when_one_does_not_answer() {
        let bus = FakeBus::ph_and_ec();
        bus.set_offline(0x64, true);
        let report = check(&config(TWO_PROBES), bus.clone(), bus.delay()).await;
        assert!(!report.ok);
        assert_eq!(report.lines[0], "ph at 0x63: ok (?i,pH,2.14)");
        assert_eq!(report.lines[1], "ec at 0x64: FAILED: I²C bus: no ACK from 0x64");
    }

    #[tokio::test]
    async fn check_fails_on_the_wrong_circuit_at_an_address() {
        // Both circuits left at each other's address.
        let bus = FakeBus::new()
            .with_circuit(EzoKind::Ec, 0x63)
            .with_circuit(EzoKind::Ph, 0x64);
        let report = check(&config(TWO_PROBES), bus.clone(), bus.delay()).await;
        assert!(!report.ok);
        assert!(
            report.lines[0].starts_with("ph at 0x63: FAILED:"),
            "{:?}",
            report.lines
        );
        assert!(report.lines[0].contains("expected pH"), "{:?}", report.lines);
    }

    #[tokio::test]
    async fn background_tasks_end_when_the_daemon_lets_go_of_them() {
        struct Flag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Flag(ended.clone());
        let forever = tokio::spawn(async move {
            let _held = flag;
            std::future::pending::<()>().await;
        });
        let finished = tokio::spawn(async {});

        let background = Background(vec![forever, finished]);
        tokio::task::yield_now().await;
        assert!(!ended.load(std::sync::atomic::Ordering::SeqCst));
        drop(background);
        let patience = std::time::Instant::now();
        while !ended.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(patience.elapsed() < Duration::from_secs(10), "still running");
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn run_reads_until_told_to_stop() {
        let bus = FakeBus::ph_and_ec();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let text = format!(
            "{TWO_PROBES}[history]\npath = {:?}\n[api]\nlisten = \"127.0.0.1:0\"\n",
            path.to_str().unwrap()
        );
        let daemon = tokio::spawn(run(config(&text), bus.clone(), bus.delay(), async {
            let _ = stopped.await;
        }));

        let reads = || bus.commands().iter().filter(|(_, c)| c == "R").count();
        let patience = std::time::Instant::now();
        while reads() < 2 {
            if daemon.is_finished() {
                panic!("the daemon stopped before it read: {:?}", daemon.await);
            }
            assert!(patience.elapsed() < Duration::from_secs(30), "no readings");
            tokio::task::yield_now().await;
        }
        stop.send(()).unwrap();
        daemon.await.unwrap().unwrap();

        let stored = History::open(&path, Duration::from_secs(86_400))
            .unwrap()
            .latest()
            .unwrap();
        assert_eq!(stored.len(), 2);
    }
}
