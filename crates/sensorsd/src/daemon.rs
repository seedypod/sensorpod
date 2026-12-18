//! Putting the daemon together: what `main` does once it has a config and a
//! bus. Generic over the bus so the same assembly runs on the Pi's and on
//! the fake.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ezo::{Delay, I2cBus};
use tokio::sync::watch;

use crate::api::{self, ApiState};
use crate::config::Config;
use crate::display::{
    self,
    view::{PublisherState, PublisherView},
};
use crate::history::History;
use crate::probes::ProbeHandle;
use crate::publish::{self, State};
use crate::reading::ReadingSink;
use crate::sampler::{self, Latest};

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
    let probes = ProbeHandle::spawn(bus, delay, &config.probes);

    let history = History::open(&config.history.path, config.history.retention())?;
    let sink: Arc<dyn ReadingSink> = Arc::new(history.clone());
    tokio::spawn(prune(history.clone()));

    let (latest_tx, latest) = watch::channel(Latest::default());

    // Each publisher catches up from the history on its own task; none of them
    // touches the loop below. The status is for the API and the display.
    let (publish_status, _publishers) =
        publish::spawn_all(&config.publishers, history.clone(), config.interval_s);

    let (stop_api, api_stopped) = tokio::sync::oneshot::channel::<()>();
    let api_state =
        ApiState::new(&config, history.clone(), latest.clone(), probes.clone()).with_publishers({
            let status = publish_status.clone();
            Arc::new(move || serde_json::json!(status.snapshot()))
        });
    let api = tokio::spawn(api::serve(config.api.listen, api_state, async {
        let _ = api_stopped.await;
    }));

    let display = display::spawn(
        &config,
        latest.clone(),
        history.clone(),
        publisher_views(publish_status.clone()),
    );

    tracing::info!(
        probes = config.probes.len(),
        interval_s = config.interval_s,
        "reading"
    );
    sampler::run(probes, sink, config.interval(), latest_tx, shutdown).await;
    if let Some(display) = display {
        // Long enough for it to leave "stopped" on the panel.
        let _ = tokio::time::timeout(Duration::from_secs(2), display).await;
    }
    drop(stop_api);
    let _ = tokio::time::timeout(API_DRAIN, api).await;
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
        while reads() < 2 {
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
