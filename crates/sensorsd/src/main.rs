use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use ezo::fake::{FakeBus, Timing};
use ezo::{Delay, I2cBus, StdDelay};
use sensorsd::config::{Config, ConfigError, ProbeConfig, DEFAULT_HISTORY_PATH};
use sensorsd::daemon;
use tokio::signal::unix::{signal, SignalKind};

#[derive(Parser, Debug)]
#[command(name = "sensorsd", version = sensorsd::version::BUILD, about = "pH and EC monitor daemon")]
struct Cli {
    /// Path to the TOML config.
    #[arg(long, default_value = "/etc/sensorsd/config.toml")]
    config: PathBuf,
    /// Validate the config, talk to each circuit, and exit.
    #[arg(long)]
    check: bool,
    /// Run against a simulated bus instead of the Pi's (for development).
    #[arg(long)]
    fake_bus: bool,
    /// With --fake-bus, start the configured publishers anyway: they post the simulated
    /// readings as if they were real. Only for testing against a development seedypod.
    #[arg(long, requires = "fake_bus")]
    publish: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "sensorsd=info".into()),
        )
        .init();

    match start(&cli).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("sensorsd: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn start(cli: &Cli) -> anyhow::Result<ExitCode> {
    let config = Config::load(&cli.config).map_err(|e| match e {
        ConfigError::Invalid(problems) => {
            anyhow::anyhow!(
                "{} needs fixing:\n  - {}",
                cli.config.display(),
                problems.join("\n  - ")
            )
        }
        ConfigError::Parse(e) => anyhow::anyhow!("{}: {e}", cli.config.display()),
        unreadable => anyhow::anyhow!("{unreadable}"),
    })?;

    if cli.fake_bus {
        let (config, bus) = simulated(cli, config)?;
        return go(cli, config, bus, StdDelay).await;
    }

    #[cfg(feature = "hardware")]
    {
        let bus = ezo::hw::RppalI2c::open(ezo::hw::PI_BUS)
            .map_err(|e| anyhow::anyhow!("opening the Pi's I²C bus (/dev/i2c-1): {e}"))?;
        go(cli, config, bus, StdDelay).await
    }
    #[cfg(not(feature = "hardware"))]
    anyhow::bail!(
        "this build can't reach an I²C bus (it was built without the `hardware` feature); \
         run it with --fake-bus for a simulated one"
    )
}

/// What `--fake-bus` runs on: a circuit per configured probe, as slow as the
/// real ones, and no publishers unless `--publish` asks for them, so made-up
/// readings stay on this machine. They are stored as `good`, and a later
/// start on the real bus would publish whatever the history holds, so the
/// installed service's history is refused.
fn simulated(cli: &Cli, mut config: Config) -> anyhow::Result<(Config, FakeBus)> {
    if !cli.check && config.history.path == Path::new(DEFAULT_HISTORY_PATH) {
        anyhow::bail!(
            "--fake-bus won't store simulated readings in {DEFAULT_HISTORY_PATH}, the installed service's \
             history, where the publishers would later send them on as real; point `[history] path` in {} \
             somewhere else",
            cli.config.display()
        );
    }
    let bus = config
        .probes
        .iter()
        .fold(FakeBus::new().with_timing(Timing::WallClock), |bus, probe| {
            bus.with_circuit(ProbeConfig::circuit(probe.sensor), probe.address)
        });
    if cli.publish {
        tracing::warn!(
            publishers = config.publishers.len(),
            "--fake-bus --publish: simulated readings are sent to the configured publishers"
        );
    } else if !config.publishers.is_empty() {
        tracing::warn!(
            publishers = config.publishers.len(),
            "--fake-bus: the configured publishers are not started, simulated readings are not sent anywhere"
        );
        config.publishers.clear();
    }
    Ok((config, bus))
}

async fn go<B, D>(cli: &Cli, config: Config, bus: B, delay: D) -> anyhow::Result<ExitCode>
where
    B: I2cBus + 'static,
    D: Delay + 'static,
{
    if cli.check {
        println!("{}: ok", cli.config.display());
        let report = daemon::check(&config, bus, delay).await;
        for line in &report.lines {
            println!("{line}");
        }
        return Ok(if report.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    tracing::info!(config = %cli.config.display(), fake_bus = cli.fake_bus, "starting");
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let shutdown = async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        tracing::info!("stopping");
    };
    daemon::run(config, bus, delay, shutdown).await?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TANK: &str = "[[probes]]\nsensor = \"ph\"\n[[probes]]\nsensor = \"ec\"\naddress = 101\n\
                        [[publishers]]\nkind = \"seedypod\"\nname = \"tank\"\n\
                        url = \"http://seedypod.local:3000\"\ntoken = \"t\"\n";

    fn cli(flags: &[&str]) -> Cli {
        Cli::try_parse_from([&["sensorsd"], flags].concat()).unwrap()
    }

    fn elsewhere() -> Config {
        format!("[history]\npath = \"/tmp/sensorsd-dev/history.db\"\n{TANK}")
            .parse()
            .unwrap()
    }

    #[test]
    fn the_fake_bus_has_the_configured_circuits_and_publishes_nowhere() {
        let config = elsewhere();
        assert_eq!(config.publishers.len(), 1);

        let (config, mut bus) = simulated(&cli(&["--fake-bus"]), config).unwrap();
        assert!(config.publishers.is_empty());
        assert_eq!(config.probes.len(), 2);
        assert!(bus.write(99, b"i").is_ok());
        assert!(bus.write(101, b"i").is_ok());
        assert!(bus.write(100, b"i").is_err(), "nothing was configured there");
    }

    #[test]
    fn the_fake_bus_refuses_the_installed_services_history() {
        let config: Config = TANK.parse().unwrap();
        assert_eq!(config.history.path, Path::new(DEFAULT_HISTORY_PATH));

        for flags in [&["--fake-bus"][..], &["--fake-bus", "--publish"]] {
            let refused = simulated(&cli(flags), config.clone()).err().unwrap().to_string();
            assert!(refused.contains("[history] path"), "{refused}");
        }
        // --check stores nothing, so it runs on any config.
        assert!(simulated(&cli(&["--fake-bus", "--check"]), config).is_ok());
    }

    #[test]
    fn publish_keeps_the_publishers_and_is_only_for_the_fake_bus() {
        let (config, _bus) = simulated(&cli(&["--fake-bus", "--publish"]), elsewhere()).unwrap();
        assert_eq!(config.publishers.len(), 1);

        let alone = Cli::try_parse_from(["sensorsd", "--publish"]).unwrap_err();
        assert_eq!(alone.kind(), clap::error::ErrorKind::MissingRequiredArgument);
    }
}
