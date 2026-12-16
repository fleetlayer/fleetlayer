//! `fleetlayer inbox`: what reached this session, for an agent that reads its own messages (a session of the inbox
//! plugin, such as a hosted assistant with a shell). Each item prints once, oldest first: a line of JSON with --json,
//! otherwise its text under a line naming who it's from. `--follow` keeps reading, each read waiting on the node up to
//! 20 seconds for something new: never a poll of its own. Where it got to is kept in a file, so a follower that
//! restarts starts after the last item it printed. `fleetlayer inbox report` says how the agent is, and what it did.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Subcommand};
use serde_json::{Value, json};

/// How long each read waits on the node for something new.
const WAIT_S: u64 = 20;
/// The longest pause before trying again when the node can't be reached.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

#[derive(Args)]
pub struct InboxArgs {
    #[command(subcommand)]
    command: Option<InboxCommand>,
    /// Keep going: print each new item as it arrives (a JSON line each with --json).
    #[arg(long)]
    follow: bool,
    /// Start after this item's number.
    #[arg(long)]
    after: Option<u64>,
}

#[derive(Subcommand)]
enum InboxCommand {
    /// Say how this session is, so the fleet shows it (working while you act on a message, idle when you're done),
    /// and what you did, for the session's transcript.
    Report {
        /// working, idle or blocked (waiting on a person).
        status: String,
        /// What you did or said, kept in this session's transcript.
        #[arg(long)]
        note: Option<String>,
    },
}

/// Where this session's reads got to.
fn cursor_file(session: &str) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("fleetlayer/inbox-cursor").join(session))
}

fn read_cursor(path: Option<&Path>) -> Option<u64> {
    std::fs::read_to_string(path?).ok()?.trim().parse().ok()
}

fn write_cursor(path: Option<&Path>, n: u64) {
    let Some(path) = path else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, n.to_string()).and_then(|()| std::fs::rename(&tmp, path)).is_err() {
        eprintln!("fleetlayer inbox: couldn't keep where reading got to in {}", path.display());
    }
}

/// One item as a person or an agent reads it.
fn show(item: &Value) -> String {
    let from = item["from"]["label"].as_str();
    let kind = item["kind"].as_str().unwrap_or("message");
    let head = match (kind, from) {
        ("say", _) => "Your person says:".to_string(),
        (_, Some(f)) => format!("{} from {f}:", if kind == "message" { "Message" } else { "Event" }),
        _ => format!("{kind}:"),
    };
    format!("[{}] {head}\n{}\n", item["n"], item["text"].as_str().unwrap_or_default())
}

async fn connect(socket: &Path) -> std::io::Result<(fleetlayer_plugin::Peer, tokio::task::JoinHandle<()>)> {
    let stream = tokio::net::UnixStream::connect(socket).await?;
    let (r, w) = stream.into_split();
    Ok(fleetlayer_plugin::connect(r, w, std::sync::Arc::new(crate::NoRequests)))
}

pub async fn run(socket: &Path, args: InboxArgs, as_json: bool) -> anyhow::Result<()> {
    let caller = crate::caller();
    if let Some(InboxCommand::Report { status, note }) = args.command {
        let status = match status.as_str() {
            "working" | "idle" | "blocked" => status,
            other => anyhow::bail!("{other} isn't a status: say working, idle or blocked"),
        };
        let (peer, _task) = connect(socket).await.map_err(|e| {
            anyhow::anyhow!("can't reach the node at {} ({e}). Is fleetlayer-node running?", socket.display())
        })?;
        let _: Value = crate::ask(&peer, "node/session_report", &json!({"status": status, "note": note, "caller": caller}))
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.message))?;
        if as_json {
            crate::to_stdout(format_args!("{}\n", json!({"reported": status})));
        }
        return Ok(());
    }
    let cursor = caller["sessionId"].as_str().and_then(cursor_file);
    let mut after = args.after.or_else(|| read_cursor(cursor.as_deref()));
    let mut backoff = Duration::from_secs(2);
    let mut peer = None;
    loop {
        if peer.is_none() {
            match connect(socket).await {
                Ok(p) => peer = Some(p),
                Err(e) if args.follow => {
                    trouble(as_json, &format!("can't reach the node at {} ({e})", socket.display()));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    continue;
                }
                Err(e) => {
                    anyhow::bail!("can't reach the node at {} ({e}). Is fleetlayer-node running?", socket.display())
                }
            }
        }
        let Some((p, _task)) = &peer else { continue };
        let wait = if args.follow { WAIT_S } else { 0 };
        let page: Value =
            match crate::ask(p, "node/inbox", &json!({"after": after, "wait": wait, "caller": caller})).await {
                Ok(v) => v,
                // Refused (not a session that reads its own inbox): trying again won't change it.
                Err(e) if e.code == fleetlayer_protocol::rpc::code::REFUSED => anyhow::bail!("{}", e.message),
                Err(e) if args.follow => {
                    trouble(as_json, &e.message);
                    peer = None;
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    continue;
                }
                Err(e) => anyhow::bail!("{}", e.message),
            };
        backoff = Duration::from_secs(2);
        if page["missed"].as_bool() == Some(true) {
            let why = "some items may have been missed: dropped before they were read (the inbox keeps 1,000, for 14 \
                       days), or the inbox lost its place";
            if as_json {
                crate::to_stdout(format_args!("{}\n", json!({"missed": true, "why": why})));
            } else {
                eprintln!("fleetlayer inbox: {why}");
            }
        }
        let items = page["items"].as_array().cloned().unwrap_or_default();
        for item in &items {
            if as_json {
                crate::to_stdout(format_args!("{item}\n"));
            } else {
                crate::to_stdout(format_args!("{}\n", show(item)));
            }
            if let Some(n) = item["n"].as_u64() {
                after = Some(n);
                write_cursor(cursor.as_deref(), n);
            }
        }
        // Further on (nothing new past dropped items), or back (the inbox lost its numbering and said so): either way,
        // read on from where it says.
        let back = page["missed"].as_bool() == Some(true);
        if let Some(next) = page["next"].as_u64().filter(|n| Some(*n) > after || back) {
            after = Some(next);
            write_cursor(cursor.as_deref(), next);
        }
        // Read everything there was: one more read only if the page was full, or when following.
        if !args.follow && items.len() < 50 {
            return Ok(());
        }
    }
}

fn trouble(as_json: bool, why: &str) {
    if as_json {
        crate::to_stdout(format_args!("{}\n", json!({"error": why})));
    } else {
        eprintln!("fleetlayer inbox: {why}; trying again");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_reads_with_who_sent_it() {
        let m = json!({"n": 3, "kind": "message", "from": {"label": "assistant@mashas-vm"}, "text": "Done."});
        assert_eq!(show(&m), "[3] Message from assistant@mashas-vm:\nDone.\n");
        assert_eq!(show(&json!({"n": 4, "kind": "say", "text": "Hi"})), "[4] Your person says:\nHi\n");
    }

    #[test]
    fn the_cursor_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b");
        assert_eq!(read_cursor(Some(&path)), None);
        write_cursor(Some(&path), 7);
        assert_eq!(read_cursor(Some(&path)), Some(7));
    }
}
