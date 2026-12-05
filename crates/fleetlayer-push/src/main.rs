//! `fleetlayer-push --config push.yaml`: the push relay.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;

#[derive(Parser)]
#[command(version, about = "The push relay: holds the Apple and Google push keys and delivers sealed pushes")]
struct Args {
    /// The settings file.
    #[arg(long, env = "FLEETLAYER_PUSH_CONFIG", default_value = "/etc/fleetlayer-push/push.yaml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();
    let config = fleetlayer_push::config::Config::load(&args.config)?;
    let db = fleetlayer_push::open_db(&config.state_dir).await?;
    let stores = fleetlayer_push::Stores::new(&config)?;
    let relay = Arc::new(fleetlayer_push::Relay::new(db.clone(), Box::new(stores), &config)?);
    tokio::spawn(fleetlayer_push::sweep(db));
    let listener = tokio::net::TcpListener::bind(&config.listen).await?;
    tracing::info!("listening on {}", config.listen);
    axum::serve(listener, fleetlayer_push::router(relay).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}
