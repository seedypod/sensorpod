//! Putting the daemon together: what `main` does once it has a config and a
//! bus. Generic over the bus so the same assembly runs on the Pi's and on
//! the fake.

use std::future::Future;
use std::sync::Arc;

use ezo::{Delay, I2cBus};
use tokio::sync::watch;

use crate::config::Config;
use crate::probes::ProbeHandle;
use crate::reading::{Reading, ReadingSink};
use crate::sampler::{self, Latest};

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

    // SEAM (history): open `History` at `config.history.path` with
    // `config.history.retention()` here and pass it as the sink in place of `LogSink`.
    let sink: Arc<dyn ReadingSink> = Arc::new(LogSink);

    let (latest_tx, _latest) = watch::channel(Latest::default());

    // SEAM (API): spawn the HTTP server on `config.api.listen` with the history,
    // `_latest` and a clone of `probes` (calibration goes through the handle).

    // SEAM (publishers): spawn one task per `config.publishers` entry, each
    // catching up from the history on its own; none of them touches this loop.

    // SEAM (display): when `config.display.enabled`, spawn it on `_latest`.

    tracing::info!(
        probes = config.probes.len(),
        interval_s = config.interval_s,
        "reading"
    );
    sampler::run(probes, sink, config.interval(), latest_tx, shutdown).await;
    tracing::info!("stopped");
    Ok(())
}

/// Stands in for the history until it's wired in: readings go to the log.
struct LogSink;

impl ReadingSink for LogSink {
    fn store(&self, readings: &[Reading]) -> anyhow::Result<()> {
        for r in readings {
            tracing::info!(
                sensor = r.sensor.as_str(),
                value = r.value,
                unit = r.sensor.unit(),
                quality = ?r.quality,
                ts = %r.ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "reading"
            );
        }
        Ok(())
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
                    "ph at 0x63: ok (?I,pH,2.14)".into(),
                    "ec at 0x64: ok (?I,EC,2.16)".into()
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
        assert_eq!(report.lines[0], "ph at 0x63: ok (?I,pH,2.14)");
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
        let daemon = tokio::spawn(run(config(TWO_PROBES), bus.clone(), bus.delay(), async {
            let _ = stopped.await;
        }));

        let reads = || bus.commands().iter().filter(|(_, c)| c == "R").count();
        while reads() < 2 {
            tokio::task::yield_now().await;
        }
        stop.send(()).unwrap();
        daemon.await.unwrap().unwrap();
    }
}
