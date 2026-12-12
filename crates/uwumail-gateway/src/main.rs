//! UwUMail Gateway: a fixed public address for a UwUMail server at home.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use uwumail_gateway::GatewayConfig;
use uwumail_gateway::config::{INSTALLED_CONFIG, LogFormat, config_file};
use uwumail_gateway::logs::{KEPT_LINES, LogQueue};
use uwumail_gateway::state::State;

#[derive(Debug, Parser)]
#[command(
    name = "uwumail-gateway",
    version,
    about = "UwUMail Gateway: a fixed public address for a UwUMail server at home (=^･ω･^=)"
)]
struct Cli {
    /// Path to the TOML configuration [default: /etc/uwumail-gateway/gateway.toml if it exists].
    /// Environment variables (UWUMAIL_GATEWAY_*) override it.
    #[arg(long, short, global = true, env = "UWUMAIL_GATEWAY_CONFIG")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the gateway (the default).
    Serve,
    /// Show the pairing code for the UwUMail server.
    Code,
    /// Forget the paired server so another one can pair. The running gateway disconnects it.
    Unpair,
    /// Check the configuration and exit.
    CheckConfig,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let file = config_file(cli.config, Path::new(INSTALLED_CONFIG));
    let config = match GatewayConfig::load(file.as_deref()) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("(╥﹏╥) {err:#}");
            return ExitCode::FAILURE;
        }
    };
    let command = cli.command.unwrap_or(Command::Serve);
    let logs = init_logging(&config, matches!(command, Command::Serve));

    let result = match command {
        Command::Serve => serve(config, logs).await,
        Command::Code => show_code(&config),
        Command::Unpair => unpair(&config).await,
        Command::CheckConfig => config.validate().map(|()| println!("The configuration looks good (=^･ω･^=)")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("(╥﹏╥) {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn init_logging(config: &GatewayConfig, serving: bool) -> Option<Arc<LogQueue>> {
    // Commands only print what matters; the gateway logs at the configured level.
    let level = if serving { config.log.level.as_str() } else { "warn" };
    // rustls warns whenever a client names an IP address where the hostname belongs, which is
    // what scanners do all day; nothing is wrong then.
    let quiet = "rustls::msgs::handshake=error";
    let filter =
        EnvFilter::try_new(format!("{level},{quiet}")).unwrap_or_else(|_| EnvFilter::new(format!("info,{quiet}")));
    let output = match config.log.format {
        LogFormat::Json => tracing_subscriber::fmt::layer().json().with_target(false).boxed(),
        LogFormat::Text => tracing_subscriber::fmt::layer()
            .with_target(false)
            .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
            .boxed(),
    };
    // What the gateway says while it runs also goes to the server, for its portal and its logs.
    let logs = serving.then(|| LogQueue::new(KEPT_LINES));
    tracing_subscriber::registry().with(filter).with(output).with(logs.as_ref().map(LogQueue::layer)).init();
    logs
}

async fn serve(config: GatewayConfig, logs: Option<Arc<LogQueue>>) -> anyhow::Result<()> {
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "UwUMail Gateway is waking up (=^･ω･^=)");
    let (shutdown, shutdown_rx) = watch::channel(false);
    let running = uwumail_gateway::start_with_logs(config, shutdown_rx, logs).await?;
    tracing::info!(fingerprint = %running.fingerprint, "ready ✉");
    wait_for_signal().await;
    tracing::info!("shutting down, see you soon");
    let _ = shutdown.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(10), running.wait()).await;
    Ok(())
}

fn show_code(config: &GatewayConfig) -> anyhow::Result<()> {
    let state = State::open(&config.state_dir)?;
    if let Some(pairing) = state.pairing()? {
        println!("This gateway is paired with {}.", pairing.hostname);
        println!("To pair another server instead: uwumail-gateway unpair");
        return Ok(());
    }
    let (Some(identity), Some(token)) = (state.identity()?, state.token()?) else {
        anyhow::bail!("there is no pairing code yet: start the gateway first (systemctl start uwumail-gateway)");
    };
    let port = config.tunnel.parse::<SocketAddr>().map(|address| address.port())?;
    let Some(code) = uwumail_gateway::pairing_code(&config.public_addresses(), port, &identity, &token) else {
        anyhow::bail!("found no public address for this gateway: set public_addresses in the configuration");
    };
    println!("Enter this pairing code on your UwUMail server under Settings → Network:\n\n  {code}\n");
    Ok(())
}

async fn unpair(config: &GatewayConfig) -> anyhow::Result<()> {
    let state = State::open(&config.state_dir)?;
    match state.pairing()? {
        Some(pairing) => {
            state.remove_pairing()?;
            state.remove_token()?;
            println!("Forgot {}. The running gateway disconnects it in a moment.", pairing.hostname);
        }
        None => println!("No server was paired."),
    }
    // The running gateway makes the new code; give it a moment so it can be shown right away.
    for _ in 0..10 {
        if state.token()?.is_some() {
            return show_code(config);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    println!("Start the gateway, then show the new pairing code with: uwumail-gateway code");
    Ok(())
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).expect("installing the SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
