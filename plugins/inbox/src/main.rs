//! fleetlayer-inbox: an agent that runs outside any terminal, such as a hosted assistant with a shell of its own, as a
//! Fleetlayer session. What reaches the session waits in a queue here until the agent reads it with `fleetlayer inbox
//! --follow`; the agent says how it is, and what it did, with `fleetlayer inbox report`. Every other command works as
//! for any session, with `FLEETLAYER_SESSION_ID` set to the session's ID.

mod plugin;
mod queue;

use std::sync::Arc;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FLEETLAYER_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    if std::env::args().len() > 1 {
        eprintln!("usage: fleetlayer-inbox    (a Fleetlayer node starts it as a plugin)");
        std::process::exit(2);
    }
    fleetlayer_plugin::serve_stdio(Arc::new(plugin::Shared(Arc::new(plugin::Plugin::default())))).await
}
