//! `fleetlayer-relay --config relay.yaml`: the relay. `block` and `unblock` act on a name for abuse reports,
//! `block-client` and `unblock-client` on an address or prefix.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    version,
    about = "The relay: a public https name for a control plane, passing its connections through unread"
)]
struct Args {
    /// The settings file.
    #[arg(long, env = "FLEETLAYER_RELAY_CONFIG", default_value = "/etc/fleetlayer-relay/relay.yaml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Stops a name's connections, within a minute, until it's unblocked. Its key can't claim another name.
    Block {
        /// The name, or its label alone.
        name: String,
        /// Why, kept with it.
        #[arg(long)]
        why: String,
    },
    /// Lets a blocked name connect again.
    Unblock { name: String },
    /// Closes every connection from an address or prefix (`198.51.100.7`, `2001:db8::/48`), within a minute, and
    /// refuses its names, for clients flooding someone's name.
    BlockClient {
        prefix: String,
        /// Why, kept with it.
        #[arg(long)]
        why: String,
    },
    /// Lets a blocked address or prefix in again.
    UnblockClient { prefix: String },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();
    let config = fleetlayer_relay::Config::load(&args.config)?;
    let label = |name: &str| name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    match args.command {
        None => {
            fleetlayer_relay::start(config, true).await?;
            std::future::pending::<()>().await;
        }
        Some(Command::Block { name, why }) => {
            let db = fleetlayer_relay::names::open(&config.dir).await?;
            anyhow::ensure!(
                fleetlayer_relay::names::set_blocked(&db, &label(&name), Some(&why)).await?,
                "no name {name}"
            );
            println!("Blocked {name}. Its tunnel ends within a minute.");
        }
        Some(Command::Unblock { name }) => {
            let db = fleetlayer_relay::names::open(&config.dir).await?;
            anyhow::ensure!(fleetlayer_relay::names::set_blocked(&db, &label(&name), None).await?, "no name {name}");
            println!("Unblocked {name}.");
        }
        Some(Command::BlockClient { prefix, why }) => {
            let db = fleetlayer_relay::names::open(&config.dir).await?;
            let b = fleetlayer_relay::names::Blocked::parse(&prefix)?;
            fleetlayer_relay::names::block_client(&db, b, &why, jiff::Timestamp::now().as_second()).await?;
            println!("Blocked {b}. New connections from it are refused within a minute.");
        }
        Some(Command::UnblockClient { prefix }) => {
            let db = fleetlayer_relay::names::open(&config.dir).await?;
            let b = fleetlayer_relay::names::Blocked::parse(&prefix)?;
            anyhow::ensure!(fleetlayer_relay::names::unblock_client(&db, b).await?, "{b} isn't blocked");
            println!("Unblocked {b}.");
        }
    }
    Ok(())
}
