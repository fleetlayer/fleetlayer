//! The sync server: `fleetlayer-sync-server <settings.toml>`. Everything it keeps is in the settings' `data_dir`, so
//! moving that folder (with the server stopped) and the settings file moves the server.

use std::net::SocketAddr;
use std::path::PathBuf;

use fleetlayer_sync_server::ServerState;
use fleetlayer_sync_server::config::{Config, DEFAULT_RETENTION, FeatureFlags};
use fleetlayer_sync_server::network::{DEFAULT_MAX_REQUEST, router};
use serde::Deserialize;

/// The settings file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    /// Where it listens, e.g. "127.0.0.1:8445". Put TLS in front of it.
    listen: SocketAddr,
    /// Its index and every version of every document.
    data_dir: PathBuf,
    /// Whether anyone who reaches it may create an account. Off by default.
    #[serde(default)]
    new_accounts: bool,
    /// The most each account may store, in bytes.
    #[serde(default = "default_data_cap")]
    data_cap_bytes: u64,
    /// How many days a version of a file is kept after it's replaced or deleted.
    #[serde(default = "default_history_days")]
    history_days: u64,
    /// The largest request it reads: the largest file it takes, a little more.
    #[serde(default = "default_max_request")]
    max_request_bytes: usize,
}

fn default_data_cap() -> u64 {
    10 * 1024 * 1024 * 1024
}

fn default_history_days() -> u64 {
    DEFAULT_RETENTION.as_secs() / (24 * 60 * 60)
}

fn default_max_request() -> usize {
    DEFAULT_MAX_REQUEST
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    if let Err(err) = run().await {
        eprintln!("fleetlayer-sync-server: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err("usage: fleetlayer-sync-server <settings.toml>".into());
    };
    let text = std::fs::read_to_string(&path).map_err(|err| format!("reading {path}: {err}"))?;
    let settings: Settings = toml::from_str(&text).map_err(|err| format!("{path}: {err}"))?;
    let config = Config {
        features: FeatureFlags { new_accounts: settings.new_accounts, meta_v2: true },
        data_cap: settings.data_cap_bytes,
        retention: std::time::Duration::from_secs(settings.history_days * 24 * 60 * 60),
    };
    if settings.history_days == 0 {
        return Err(format!("{path}: history_days must be at least 1"));
    }
    let state = ServerState::open(&settings.data_dir, config)
        .map_err(|err| format!("opening {}: {err}", settings.data_dir.display()))?;
    let listener = tokio::net::TcpListener::bind(settings.listen)
        .await
        .map_err(|err| format!("listening on {}: {err}", settings.listen))?;
    tokio::spawn(state.clone().keep_pruning());
    tracing::info!(listen = %settings.listen, data_dir = %settings.data_dir.display(), "serving");
    axum::serve(
        listener,
        router(state, settings.max_request_bytes)
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("a SIGTERM handler installs");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    })
    .await
    .map_err(|err| format!("serving: {err}"))
}
