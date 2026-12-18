use std::path::PathBuf;

use clap::Parser;

#[derive(Parser, Debug)]
#[command(name = "sensorsd", version, about = "pH and EC monitor daemon")]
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
}

fn main() {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "sensorsd=info".into()),
        )
        .init();
    tracing::info!(config = %cli.config.display(), check = cli.check, fake_bus = cli.fake_bus, "starting");
    println!("sensorsd: the daemon isn't wired up yet");
}
