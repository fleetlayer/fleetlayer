//! fleetlayer-acp: any agent that speaks the Agent Client Protocol over stdio (Gemini CLI, Zed's claude-code-acp,
//! codex-acp, goose, OpenCode) as a Fleetlayer session with no terminal, a person's choice per start or per role.
//!
//! - `fleetlayer-acp serve` is the host (`host.rs`): a per-user service that runs the agents and outlives the node.
//! - `fleetlayer-acp` with no arguments is the node's plugin (`plugin.rs`), which talks to the host over its socket.

mod agent;
mod host;
mod plugin;
mod transcript;
mod wire;

use std::sync::Arc;

fn usage() -> ! {
    eprintln!("usage: fleetlayer-acp          (a Fleetlayer node starts it as a plugin)");
    eprintln!("       fleetlayer-acp serve    (the agent host, run as a user service)");
    std::process::exit(2);
}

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => fleetlayer_plugin::serve_stdio(Arc::new(plugin::Shared(Arc::new(plugin::Plugin::default())))).await,
        ["serve"] => {
            let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
            if let Err(e) = host::serve(&home).await {
                eprintln!("fleetlayer-acp: {e:#}");
                std::process::exit(1);
            }
        }
        _ => usage(),
    }
}
