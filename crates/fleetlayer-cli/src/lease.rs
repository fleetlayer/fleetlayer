//! `fleetlayer lease`: leases from the fleet's leases authority (`docs/plugins/leases.md`), a tool its node shares.
//! Each command opens the tool through this node's tools socket, as `fleetlayer mcp` does, so the control plane checks
//! and audits every call, and speaks MCP to it.
//!
//! A lease taken in a session is tied to the session: it ends when the session stops or stays idle too long. One
//! taken by a script (or with `--pid`) is tied to a process: a keeper (`fleetlayer lease keep`, started in the
//! background) holds a connection open to the authority while that process lives, and releases the lease when it
//! exits.

use std::path::Path;
use std::time::Duration;

use clap::Subcommand;
use fleetlayer_protocol::session_list::glob as glob_match;
use serde_json::{Value, json};
use tokio::io::Lines;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// The `_meta` key of the authority's progress notifications that says where each request a call waits on stands
/// (the leases plugin's `serve.rs`).
const LEASES_META: &str = "fleetlayer.dev/leases";

#[derive(Subcommand)]
pub enum KindState {
    /// It starts no lease until it's up again.
    Down {
        kind: String,
        /// Why, in one line ("paused: idle").
        #[arg(long)]
        reason: String,
        #[command(flatten)]
        at: At,
    },
    /// It starts leases again.
    Up {
        kind: String,
        #[command(flatten)]
        at: At,
    },
}

#[derive(Subcommand)]
pub enum LeaseCommand {
    /// Take a lease: `fleetlayer lease acquire build-server --reason "cargo test" --wait`. Prints its ID once it's
    /// held (or asking, for a kind the person approves). Release it when you're done. With --wait --json, a first
    /// line gives the request's ID as soon as it's in line (`lease wait <id>` follows it, `lease release <id>`
    /// withdraws it).
    Acquire {
        /// The kind of lease (`fleetlayer lease list` shows them).
        kind: String,
        /// What it's for, in one line: shown to whoever waits behind you, and to the person when it needs approval.
        #[arg(long)]
        reason: String,
        /// What's claimed, as JSON, for kinds that take one (`lease list` shows the values each kind's service takes):
        /// `{"account":"<account>","query":"from:x"}`.
        #[arg(long)]
        payload: Option<String>,
        /// Wait in line (and for approval) until it's held, instead of failing when every slot is taken.
        #[arg(long)]
        wait: bool,
        /// Another kind that would do as well (repeat for more): it takes the first that can start, or with --wait
        /// whichever starts first, and withdraws the rest. `--or docspring-dev` makes a laptop kind extra room.
        #[arg(long = "or", value_name = "KIND")]
        or: Vec<String>,
        /// For a pool: leave out this member (repeat for more), such as a build machine this caller can't use.
        #[arg(long = "exclude", value_name = "MEMBER")]
        exclude: Vec<String>,
        /// Its limit: 30m, 2h (at most the kind's max_ttl; default the kind's ttl).
        #[arg(long)]
        ttl: Option<String>,
        /// Lose it when this session stays idle (or waits on the person) this long (default the kind's idle).
        #[arg(long)]
        idle: Option<String>,
        /// Tie it to this process instead of the session: it's released when the process exits. Default
        /// $FLEETLAYER_LEASE_PID; outside a session, the process that ran this command.
        #[arg(long, env = "FLEETLAYER_LEASE_PID")]
        pid: Option<u32>,
        /// Go ahead of everyone waiting (never ahead of a holder), for work someone is waiting on (a deploy). Only
        /// for callers the leases settings' `priority:` list names; anyone else is refused.
        #[arg(long)]
        priority: bool,
        #[command(flatten)]
        at: At,
    },
    /// End a lease of yours.
    Release {
        /// The lease's ID, from `acquire`.
        id: u64,
        #[command(flatten)]
        at: At,
    },
    /// Every kind of lease, who holds and who waits. The leases that ended lately come too.
    List {
        /// Only this kind's.
        #[arg(long)]
        kind: Option<String>,
        /// Only the leases of this holder (`<tab>@<node>`; `*` matches any run of characters: `*@laptop`).
        #[arg(long)]
        holder: Option<String>,
        /// All leases that ended in the last day. Not only the latest.
        #[arg(long)]
        all: bool,
        #[command(flatten)]
        at: At,
    },
    /// Mark a kind of lease down or up again. While it's down (its machine is paused or away) it starts no lease;
    /// leases it holds run on. The access policy decides (write on service:leases/kind/<kind>).
    Kind {
        #[command(subcommand)]
        state: KindState,
    },
    /// One lease, or how it ended.
    Show {
        id: u64,
        #[command(flatten)]
        at: At,
    },
    /// Whether a lease still holds with its fencing number (`fleetlayer lease show` gives it as `fence`;
    /// `lease run` passes it to its command as $FLEETLAYER_LEASE_FENCE): exits 0 if it does, 1 with why if it has
    /// ended, run out or been given to someone else. Check it just before a write the lease guards, and store the
    /// number with the write so the thing written can refuse an older one.
    Check {
        id: u64,
        /// The lease's fencing number.
        #[arg(long)]
        fence: u64,
        #[command(flatten)]
        at: At,
    },
    /// Wait until a lease of yours that's asking or waiting is held; prints its ID.
    Wait {
        id: u64,
        #[command(flatten)]
        at: At,
    },
    /// Run a command holding a lease, released however the command ends (its exit, a failure, a signal), passing its
    /// exit code through: `fleetlayer lease run build-server -- cargo test`. The way to take a lease for one-shot
    /// work: nothing to release, and no lease left held after it.
    Run {
        /// The kind of lease.
        kind: String,
        /// What it's for, in one line (default: the command).
        #[arg(long)]
        reason: Option<String>,
        /// What's claimed, as JSON, for kinds that take one: a `per:` kind's lock names its thing here
        /// (`{"repo":"fleetlayer/fleetlayer"}`).
        #[arg(long)]
        payload: Option<String>,
        /// Another kind that would do as well (repeat for more).
        #[arg(long = "or", value_name = "KIND")]
        or: Vec<String>,
        /// For a pool: leave out this member (repeat for more), such as a build machine this caller can't use.
        #[arg(long = "exclude", value_name = "MEMBER")]
        exclude: Vec<String>,
        /// Its limit: 30m, 2h (at most the kind's max_ttl; default the kind's max_ttl, since the lease ends when the
        /// command does).
        #[arg(long)]
        ttl: Option<String>,
        /// Go ahead of everyone waiting (never ahead of a holder), for work someone is waiting on (a deploy). Only
        /// for callers the leases settings' `priority:` list names; anyone else is refused.
        #[arg(long)]
        priority: bool,
        #[command(flatten)]
        at: At,
        /// The command and its arguments, after `--`.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Say which values a kind's applier takes for one payload field (the kind's `applier:` service), such as the
    /// mail accounts it can filter: `fleetlayer lease values gmail-filter account personal work`. A request naming
    /// another is refused from then on, before anyone is asked to approve it. Say it again whenever the list changes.
    Values {
        kind: String,
        field: String,
        /// Every value it takes (none: it takes nothing now).
        values: Vec<String>,
        #[command(flatten)]
        at: At,
    },
    /// Say whether a held lease was applied, as the kind's applier service. `--failed "<why>"` ends the
    /// lease with that reason, and its holder is told; without it, the lease is marked applied.
    Applied {
        id: u64,
        /// It couldn't be applied: why, in one line.
        #[arg(long, value_name = "WHY")]
        failed: Option<String>,
        #[command(flatten)]
        at: At,
    },
    /// Keep a process-tied lease while the process lives (started by `acquire` in the background).
    #[command(hide = true)]
    Keep {
        id: u64,
        #[arg(long)]
        pid: u32,
        #[command(flatten)]
        at: At,
    },
}

#[derive(clap::Args, Clone)]
pub struct At {
    /// The leases authority: `<node>` or `<tool>@<node>`. Default $FLEETLAYER_LEASES, else the one `leases` tool this
    /// session may use.
    #[arg(long, env = "FLEETLAYER_LEASES")]
    at: Option<String>,
}

pub async fn run(socket: &Path, command: LeaseCommand, as_json: bool) -> anyhow::Result<()> {
    match command {
        LeaseCommand::Acquire { kind, reason, payload, wait, or, exclude, ttl, idle, pid, priority, at } => {
            let target = if wait { target_waiting(socket, &at).await? } else { target(socket, &at).await? };
            let payload = parse_payload(payload)?;
            let caller = crate::caller();
            let in_session = !caller["sessionId"].is_null() || !caller["address"].is_null();
            // In a session, the lease follows the session unless a process is named. Outside one, it follows the
            // process that ran this command (a script, on-dev); the session's node may not know the session yet, so
            // that's the fallback the authority uses then too.
            let tie = if in_session && pid.is_none() { "session" } else { "process" };
            let pid = pid.unwrap_or_else(std::os::unix::process::parent_id);
            let args = json!({"kind": kind, "reason": reason, "payload": payload, "wait": wait, "ttl": ttl,
                "idle": idle, "tie": tie, "pid": pid, "or": or, "exclude": exclude, "requestKey": request_key(),
                "priority": priority});
            let keeper = (tie == "process").then_some(pid);
            let (v, kept) = take(socket, &target, args, wait, as_json, keeper, keeper).await?;
            let lease = &v["lease"];
            let id = lease["id"].as_u64().ok_or_else(|| anyhow::anyhow!("the authority's answer has no lease: {v}"))?;
            if lease["tie"]["kind"] == "process" && kept != Some(id) {
                if tie == "session" {
                    eprintln!(
                        "Note: this node doesn't know your session, so lease #{id} follows this command's parent \
                         process ({pid}) and is released when it exits. Give --pid <the process doing the work> to \
                         keep it longer."
                    );
                }
                keep_in_background(id, pid, &target)?;
            }
            report(lease, as_json);
            Ok(())
        }
        LeaseCommand::Run { kind, reason, payload, or, exclude, ttl, priority, at, command } => {
            let payload = parse_payload(payload)?;
            let target = target_waiting(socket, &at).await?;
            let reason = reason.unwrap_or_else(|| {
                let c = command.join(" ");
                if c.chars().count() > 120 { format!("{}…", c.chars().take(120).collect::<String>()) } else { c }
            });
            // Tied to this process: if it's killed outright, the keeper releases the lease when it's gone.
            let me = std::process::id();
            // With no --ttl, the kind's longest limit (sc-13055): the lease ends when the command does, so the limit
            // only cuts off a command still running, and a two-hour test run shouldn't lose its machine at the
            // kind's usual ttl. An authority that doesn't know ttlMax gives the kind's ttl.
            let ttl_max = ttl.is_none();
            let args = json!({"kind": kind, "reason": reason, "payload": payload, "wait": true, "ttl": ttl,
                "ttlMax": ttl_max, "idle": Value::Null, "tie": "process", "pid": me, "or": or,
                "exclude": exclude, "requestKey": request_key(), "priority": priority});
            // The script that ran this (on-dev sets $FLEETLAYER_LEASE_PID to itself): killed while this waits, it
            // leaves this process behind, and the request would stay in line and later run a build nobody wants.
            let script = std::env::var("FLEETLAYER_LEASE_PID")
                .ok()
                .and_then(|p| p.trim().parse::<u32>().ok())
                .filter(|p| *p > 1 && *p != me);
            let (v, kept) = take(socket, &target, args, true, as_json, Some(me), script).await?;
            let lease = &v["lease"];
            let id = lease["id"].as_u64().ok_or_else(|| anyhow::anyhow!("the authority's answer has no lease: {v}"))?;
            if lease["phase"] != "held" {
                anyhow::bail!("lease #{id} isn't held ({}): nothing was run", lease["phase"].as_str().unwrap_or("?"));
            }
            if kept != Some(id) {
                keep_in_background(id, me, &target)?;
            }
            // Which lease it holds, so the command knows which member of a pool it got (and so which host).
            let mut env = vec![("FLEETLAYER_LEASE_ID", id.to_string())];
            env.extend(lease["kind"].as_str().map(|k| ("FLEETLAYER_LEASE_KIND", k.to_string())));
            env.extend(lease["pool"].as_str().map(|p| ("FLEETLAYER_LEASE_POOL", p.to_string())));
            // Its fencing number, for a command that writes something the lease guards (`lease check`, sc-9592).
            env.extend(lease["fence"].as_u64().map(|f| ("FLEETLAYER_LEASE_FENCE", f.to_string())));
            // Said on stderr before the lease's limit, and when it passes with the command still running.
            let ends = lease["expiresAt"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
            let warn = ends.map(|end| tokio::spawn(limit_warnings(id, end, command[0].clone())));
            let code = run_holding(&command, &env).await;
            if let Some(w) = warn {
                w.abort();
            }
            let release = call(socket, &target, "release", json!({"id": id}), false);
            if let Err(e) = tokio::time::timeout(Duration::from_secs(10), release)
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer in 10s")))
            {
                eprintln!("Releasing lease #{id}: {e} (it ends anyway now that this process does)");
            }
            std::process::exit(code);
        }
        LeaseCommand::Kind { state } => {
            let (kind, down, reason, at) = match state {
                KindState::Down { kind, reason, at } => (kind, true, Some(reason), at),
                KindState::Up { kind, at } => (kind, false, None, at),
            };
            let target = target(socket, &at).await?;
            let v = call(socket, &target, "kind", json!({"kind": kind, "down": down, "reason": reason}), false).await?;
            if as_json {
                println!("{v}");
            } else if v["changed"] == false {
                eprintln!("{kind} was up already.");
            } else if down {
                eprintln!("{kind} is down: it starts no lease until `fleetlayer lease kind up {kind}`.");
            } else {
                eprintln!("{kind} is up: it starts leases again.");
            }
            Ok(())
        }
        LeaseCommand::Release { id, at } => {
            let target = target(socket, &at).await?;
            call(socket, &target, "release", json!({"id": id}), false).await?;
            if as_json {
                println!("{}", json!({"released": id}));
            } else {
                eprintln!("Released lease #{id}.");
            }
            Ok(())
        }
        LeaseCommand::List { kind, holder, all, at } => {
            let target = target(socket, &at).await?;
            let mut v = call(socket, &target, "list", json!({"kind": kind, "all": all}), false).await?;
            if let Some(h) = &holder {
                only_holder(&mut v, h);
            }
            if as_json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print!("{}", list_text(&v));
            }
            Ok(())
        }
        LeaseCommand::Values { kind, field, values, at } => {
            let target = target(socket, &at).await?;
            let v =
                call(socket, &target, "values", json!({"kind": kind, "field": field, "values": values}), false).await?;
            if as_json {
                println!("{v}");
            } else {
                let takes: Vec<&str> = v["values"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let takes = if takes.is_empty() { "nothing".to_string() } else { takes.join(", ") };
                eprintln!("{kind} leases now take {field}: {takes}.");
            }
            Ok(())
        }
        LeaseCommand::Applied { id, failed, at } => {
            let target = target(socket, &at).await?;
            let args = json!({"id": id, "ok": failed.is_none(), "reason": failed});
            let v = call(socket, &target, "applied", args, false).await?;
            if as_json {
                println!("{v}");
            } else if failed.is_some() {
                eprintln!("Lease #{id} ended: it couldn't be applied. Its holder is told.");
            } else {
                eprintln!("Lease #{id} is marked applied.");
            }
            Ok(())
        }
        LeaseCommand::Show { id, at } => {
            let target = target(socket, &at).await?;
            let v = call(socket, &target, "show", json!({"id": id}), false).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
            Ok(())
        }
        LeaseCommand::Check { id, fence, at } => {
            let target = target(socket, &at).await?;
            let v = call(socket, &target, "check", json!({"id": id, "fence": fence}), false).await?;
            if as_json {
                println!("{v}");
            } else if v["current"] == true {
                println!("Lease #{id} still holds with fencing number {fence}.");
            } else {
                eprintln!("Not current: {}", v["why"].as_str().unwrap_or("the authority didn't say why"));
            }
            if v["current"] != true {
                std::process::exit(1);
            }
            Ok(())
        }
        LeaseCommand::Wait { id, at } => {
            let target = target(socket, &at).await?;
            let v = call(socket, &target, "wait", json!({"id": id}), true).await?;
            report(&v["lease"], as_json);
            Ok(())
        }
        LeaseCommand::Keep { id, pid, at } => {
            let target = target(socket, &at).await?;
            keep(socket, &target, id, pid).await
        }
    }
}

/// A fresh key for one `acquire`: this process, and a nonce from the time.
fn request_key() -> String {
    use sha2::Digest;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let seed = format!("{}:{}:{:p}", std::process::id(), now.as_nanos(), &now);
    let nonce = hex::encode(sha2::Sha256::digest(seed.as_bytes()));
    format!("{}-{}", std::process::id(), &nonce[..12])
}

/// Ask the authority for a lease (`args` as `acquire` takes them), waiting in line when `wait` says so, and asking
/// again through restarts. Stopped while in line (Ctrl-C, a kill), it withdraws the request and exits.
///
/// With `keeper` (a process-tied request: the process it's tied to), a keeper starts as soon as the request is in
/// line, in a process group of its own: it withdraws the request within seconds if that process dies while it waits
/// (a SIGKILL, a crash, a service stopped), and keeps the lease once held. The answer, and the ID it keeps.
async fn take(
    socket: &Path,
    target: &(String, String),
    args: Value,
    wait: bool,
    as_json: bool,
    keeper: Option<u32>,
    watch: Option<u32>,
) -> anyhow::Result<(Value, Option<u64>)> {
    let kept = std::sync::Arc::new(std::sync::Mutex::new(None::<u64>));
    let kept_by = kept.clone();
    // One key for this request, kept across the retries below: the authority answers a retry with the same
    // request (in its place in line, or held if it started meanwhile) instead of queueing another.
    let mut in_line = InLine { as_json, said: None };
    // The IDs of the request in line (once the authority said them: a pool's has one per member), so a Ctrl-C, a
    // kill, or the end of the process it's for withdraws them all.
    let waiting = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let w = waiting.clone();
    // A wait cut off by the authority, its node or the control plane restarting asks again, however long the wait
    // has lasted and however often it's cut off (two deploys in a row: 3 Dec 2026), rather than leaving the script
    // to go without: until the authority answers, or for a day of trying. The authority keeps the request in line for
    // a minute with nobody waiting on it, so the pauses between tries stay well under that.
    let asking = async {
        let began = tokio::time::Instant::now();
        let deadline = began + RECONNECT_FOR;
        let mut backoff = Duration::from_secs(2);
        loop {
            let r = call_following(socket, target, "acquire", args.clone(), |leases| {
                if let Some(id) = in_line.heard(leases) {
                    *w.lock().unwrap() = leases
                        .as_array()
                        .map(|all| all.iter().filter_map(|l| l["id"].as_u64()).collect())
                        .unwrap_or_else(|| vec![id]);
                    let mut k = kept_by.lock().unwrap();
                    if let Some(pid) = keeper
                        && *k != Some(id)
                        && keep_in_background(id, pid, target).is_ok()
                    {
                        *k = Some(id);
                    }
                }
            })
            .await;
            match r {
                Err(e) if wait && transient(&e) && tokio::time::Instant::now() < deadline => {
                    // How long it has gone on, so a blip (a deploy) reads differently from an outage.
                    eprintln!("{e}; asking again in {}s ({} so far)", backoff.as_secs(), so_far(began.elapsed()));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(15));
                }
                other => break other,
            }
        }
    };
    let v = tokio::select! {
        r = asking => r?,
        code = async { tokio::select! { c = stopped() => c, () = gone(watch) => 1 } } => {
            // Stopped while in line (Ctrl-C, a timeout's kill, or the script it waits for was killed): the request
            // leaves the line now, every member of a pool's, rather than after the authority's grace.
            let ids = waiting.lock().unwrap().clone();
            let withdraw = async {
                let mut done = vec![];
                for id in ids {
                    if call(socket, target, "release", json!({"id": id}), false).await.is_ok() {
                        done.push(format!("#{id}"));
                    }
                }
                done
            };
            if let Ok(done) = tokio::time::timeout(Duration::from_secs(10), withdraw).await
                && !done.is_empty()
            {
                eprintln!("Stopped waiting: withdrew lease {}.", done.join(", "));
            }
            std::process::exit(code);
        }
    };
    let kept = *kept.lock().unwrap();
    Ok((v, kept))
}

/// Run `command` to its end and give its exit code: the shell's convention, 128 + the signal, when a signal ended it.
/// A Ctrl-C, SIGTERM or SIGHUP to this process goes on to the command, and this waits for it to end, so the lease is
/// released only once the work has stopped.
/// How long before a `lease run` lease's limit its command's owner hears that it's coming.
const LIMIT_WARNING: Duration = Duration::from_secs(10 * 60);

/// What `lease run` says on stderr while its command outlives the lease: ten minutes before the limit (when the lease
/// was longer than twice that), then once the lease has ended, so the command's owner knows it now runs unleased.
async fn limit_warnings(id: u64, end: jiff::Timestamp, program: String) {
    let left = |now: jiff::Timestamp| {
        Duration::from_millis(u64::try_from(end.as_millisecond() - now.as_millisecond()).unwrap_or(0))
    };
    let at = end.strftime("%H:%M UTC").to_string();
    let first = left(jiff::Timestamp::now());
    if first > 2 * LIMIT_WARNING {
        tokio::time::sleep(first - LIMIT_WARNING).await;
        eprintln!("{}", limit_text(id, &at, &program, false));
    }
    tokio::time::sleep(left(jiff::Timestamp::now())).await;
    eprintln!("{}", limit_text(id, &at, &program, true));
}

/// The warning before a `lease run` lease's limit, or the notice once it has passed.
fn limit_text(id: u64, at: &str, program: &str, ended: bool) -> String {
    if ended {
        format!(
            "fleetlayer: lease #{id} ended at {at}, at its limit. {program} is still running, now without the lease, \
             so another holder may be given the same machine."
        )
    } else {
        format!(
            "fleetlayer: lease #{id} ends at {at}, in 10 minutes, at its limit. {program} keeps running after that, \
             but without the lease."
        )
    }
}

async fn run_holding(command: &[String], env: &[(&str, String)]) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    use tokio::signal::unix::{SignalKind, signal};
    let mut cmd = tokio::process::Command::new(&command[0]);
    cmd.args(&command[1..]);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("can't run {}: {e}", command[0]);
            return 127;
        }
    };
    let (Ok(mut int), Ok(mut term), Ok(mut hup)) =
        (signal(SignalKind::interrupt()), signal(SignalKind::terminate()), signal(SignalKind::hangup()))
    else {
        return child.wait().await.ok().and_then(|s| s.code()).unwrap_or(1);
    };
    let pid = child.id().map(|p| nix::unistd::Pid::from_raw(p as i32));
    let pass = |sig: nix::sys::signal::Signal| {
        if let Some(p) = pid {
            let _ = nix::sys::signal::kill(p, sig);
        }
    };
    let status = loop {
        tokio::select! {
            s = child.wait() => break s,
            _ = int.recv() => pass(nix::sys::signal::Signal::SIGINT),
            _ = term.recv() => pass(nix::sys::signal::Signal::SIGTERM),
            _ = hup.recv() => pass(nix::sys::signal::Signal::SIGHUP),
        }
    };
    match status {
        Ok(s) => s.code().or_else(|| s.signal().map(|n| 128 + n)).unwrap_or(1),
        Err(_) => 1,
    }
}

/// Resolves with the exit code when this process is told to stop (Ctrl-C, SIGTERM, SIGHUP).
/// When `pid` exits (checked every 2 seconds); never, with none.
async fn gone(pid: Option<u32>) {
    let Some(pid) = pid else { return std::future::pending().await };
    while alive(pid) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    eprintln!("Process {pid}, which this waited for, has exited: leaving the line.");
}

async fn stopped() -> i32 {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut hup)) = (signal(SignalKind::terminate()), signal(SignalKind::hangup())) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => 130,
        _ = term.recv() => 143,
        _ = hup.recv() => 129,
    }
}

/// Telling the caller, once, which request of theirs is in line: a JSON line on stdout with `--json` (so a script can
/// follow it with `lease wait <id>` and withdraw it with `lease release <id>`), else a line on stderr.
struct InLine {
    as_json: bool,
    /// The ID last told.
    said: Option<u64>,
}

impl InLine {
    /// Hear where the requests stand (`[{id, kind, phase, position}]`, from a progress notification); the first
    /// one's ID. Says it when it's new: the first time, and again only if the request was lost and another took its
    /// place.
    fn heard(&mut self, leases: &Value) -> Option<u64> {
        let all = leases.as_array()?;
        let first = all.first()?;
        let id = first["id"].as_u64()?;
        if self.said == Some(id) {
            return Some(id);
        }
        self.said = Some(id);
        if self.as_json {
            let mut line = first.clone();
            if all.len() > 1 {
                line["or"] = Value::Array(all[1..].to_vec());
            }
            println!("{line}");
        } else {
            let others: Vec<String> =
                all[1..].iter().filter_map(|l| l["id"].as_u64()).map(|i| format!("#{i}")).collect();
            let also = if others.is_empty() { String::new() } else { format!(" (and {})", others.join(", ")) };
            eprintln!("In line as lease #{id}{also}: `fleetlayer lease release {id}` withdraws it.");
        }
        Some(id)
    }
}

/// What a lease that started says. One tied to a process ends by itself when that process exits (a script's, such as
/// `scripts/on-dev`): it says so, rather than asking to be released, which read as if it would stay held.
fn held_line(lease: &Value) -> String {
    let id = &lease["id"];
    let (kind, until) = (lease["kind"].as_str().unwrap_or("?"), lease["expiresAt"].as_str().unwrap_or("?"));
    let tie = &lease["tie"];
    if tie["kind"] == "process" {
        let by = tie["pid"].as_u64().map(|p| format!("process {p}")).unwrap_or_else(|| "the process".into());
        return format!(
            "Holding {kind} lease #{id} until {by} exits ({until} at the latest); it's released then, or with fleetlayer lease release {id}"
        );
    }
    let mut line = if lease["sessionLong"] == true {
        format!(
            "Holding {kind} lease #{id} for as long as this session works: it ends when the session stops, or when it's \
             been blocked on a prompt for hours. Release it when you're done: fleetlayer lease release {id}"
        )
    } else {
        format!(
            "Holding {kind} lease #{id} until {until} at the latest. Release it when you're done: fleetlayer lease release {id}"
        )
    };
    if let Some(f) = lease["fence"].as_u64() {
        line.push_str(&format!(
            "\nIts fencing number is {f}: fleetlayer lease check {id} --fence {f} before a write it guards."
        ));
    }
    // The request asked for longer idle than the kind allows: it was clipped, and the holder should know.
    if let (Some(asked), Some(got)) = (lease["idleAskedSecs"].as_i64(), lease["idleSecs"].as_i64()) {
        line.push_str(&format!(
            "\n(--idle {} min is more than {kind} allows: it's released after {} min idle)",
            asked / 60,
            got / 60
        ));
    }
    line
}

/// The ID on stdout (for `id=$(fleetlayer lease acquire …)`), the rest on stderr.
/// `--payload`, which must be JSON: null when absent.
fn parse_payload(p: Option<String>) -> anyhow::Result<Value> {
    match p {
        Some(p) => serde_json::from_str(&p).map_err(|e| anyhow::anyhow!("--payload isn't JSON: {e}")),
        None => Ok(Value::Null),
    }
}

fn report(lease: &Value, as_json: bool) {
    if as_json {
        println!("{lease}");
        return;
    }
    let id = &lease["id"];
    match lease["phase"].as_str() {
        Some("held") => eprintln!("{}", held_line(lease)),
        Some("asking") => eprintln!(
            "Lease #{id} waits for approval ({}). You'll get a message when it starts; `fleetlayer lease wait {id}` \
             waits for it here.",
            lease["approval"].as_str().unwrap_or("asking the access policy")
        ),
        other => eprintln!("Lease #{id} is {}.", other.unwrap_or("?")),
    }
    println!("{id}");
}

/// The authority's tool and node, `(tool, node)`.
async fn target(socket: &Path, at: &At) -> anyhow::Result<(String, String)> {
    ride_through(|| find_tool(socket, at.at.as_deref(), "leases", "leases authority", "FLEETLAYER_LEASES")).await
}

/// How long a lease command keeps trying through a restart (the control plane's or the authority's node's) before it
/// fails: a deploy's restart is about 12 seconds (sc-9875).
const RIDE_THROUGH: Duration = Duration::from_secs(60);

/// Run `f`, trying again with backoff for up to [`RIDE_THROUGH`] while it fails in passing ([`transient`]), saying so
/// on stderr. Only for what's safe to do twice: finding the authority, opening a connection, reading.
async fn ride_through<T, F, Fut>(mut f: F) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let began = tokio::time::Instant::now();
    let mut backoff = Duration::from_secs(1);
    loop {
        match f().await {
            Err(e) if transient(&e) && began.elapsed() + backoff < RIDE_THROUGH => {
                eprintln!("{e}; trying again in {}s ({} so far)", backoff.as_secs(), so_far(began.elapsed()));
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(10));
            }
            Err(e) if transient(&e) => {
                anyhow::bail!(
                    "{e}. Still failing after {}s: the control plane or the leases authority's node is \
                    unreachable; try again in a minute",
                    began.elapsed().as_secs()
                )
            }
            r => return r,
        }
    }
}

/// How long a waiting command keeps looking for an authority that isn't there (its node redeploying): long enough
/// for a restart, short enough that a fleet with no authority at all hears so the same hour.
const FIND_FOR: Duration = Duration::from_secs(10 * 60);

/// [`target`] for a command that waits anyway: an authority missing for a moment (its node restarting, so no node
/// shares the tool) is looked for again rather than failing the wait, which would send the caller to the back of the
/// line (cigen-agents, 5 Dec 2026).
async fn target_waiting(socket: &Path, at: &At) -> anyhow::Result<(String, String)> {
    let began = tokio::time::Instant::now();
    let deadline = began + FIND_FOR;
    let mut backoff = Duration::from_secs(2);
    loop {
        match target(socket, at).await {
            Err(e) if transient(&e) && tokio::time::Instant::now() < deadline => {
                eprintln!("{e}; looking again in {}s ({} so far)", backoff.as_secs(), so_far(began.elapsed()));
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(15));
            }
            other => break other,
        }
    }
}

/// The node sharing tool `name` that this session may use, or the one `at` names (`<node>` or `<tool>@<node>`):
/// `(tool, node)`. `what` and `env` name it in errors.
pub(crate) async fn find_tool(
    socket: &Path,
    at: Option<&str>,
    name: &str,
    what: &str,
    env: &str,
) -> anyhow::Result<(String, String)> {
    if let Some(a) = at {
        return Ok(match a.rsplit_once('@') {
            Some((tool, node)) => (tool.to_string(), node.to_string()),
            None => (name.to_string(), a.to_string()),
        });
    }
    let stream = tokio::net::UnixStream::connect(socket).await.map_err(|e| {
        anyhow::anyhow!("can't reach the node at {} ({e}). Is fleetlayer-node running?", socket.display())
    })?;
    let (r, w) = stream.into_split();
    let (peer, _task) = fleetlayer_plugin::connect(r, w, std::sync::Arc::new(crate::NoRequests));
    let v: Value = crate::ask(&peer, "node/me", &json!({"caller": crate::caller()})).await?;
    let found: Vec<(String, String)> = v["me"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let (tool, node) = t["name"].as_str()?.rsplit_once('@')?;
            (tool == name).then(|| (tool.to_string(), node.to_string()))
        })
        .collect();
    match &found[..] {
        [one] => Ok(one.clone()),
        [] => anyhow::bail!(
            "no {what} found: no node shares a `{name}` tool this session may use (`fleetlayer me` lists \
             them). Name it with --at <node> or ${env}"
        ),
        many => anyhow::bail!(
            "several nodes share a `{name}` tool ({}): choose one with --at <node> or ${env}",
            many.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// An open MCP connection to the authority's tool.
struct Conn {
    lines: Lines<BufReader<OwnedReadHalf>>,
    w: OwnedWriteHalf,
    next: u64,
    /// `<tool> authority`, for errors.
    authority: String,
}

async fn open(socket: &Path, target: &(String, String)) -> anyhow::Result<Conn> {
    open_as(socket, target, "fleetlayer lease").await
}

/// Open the connection, trying again a few times when the way there failed in passing ([`transient`]: the node or the
/// control plane restarting, or the proxy in front of it answering 502, 503 or 504).
async fn open_as(socket: &Path, target: &(String, String), client: &str) -> anyhow::Result<Conn> {
    ride_through(|| open_once(socket, target, client)).await
}

async fn open_once(socket: &Path, (tool, node): &(String, String), client: &str) -> anyhow::Result<Conn> {
    let tools = socket.with_extension("tools.sock");
    let stream = tokio::net::UnixStream::connect(&tools)
        .await
        .map_err(|e| anyhow::anyhow!("can't reach the node's tools socket {} ({e})", tools.display()))?;
    let (r, mut w) = stream.into_split();
    let c = crate::caller();
    let req = json!({"tool": tool, "node": node, "sessionId": c["sessionId"], "address": c["address"],
        "why": std::env::var("FLEETLAYER_WHY").ok()});
    w.write_all(format!("{req}\n").as_bytes()).await?;
    let mut lines = BufReader::new(r).lines();
    let first = tokio::time::timeout(crate::OPEN_WAIT, lines.next_line())
        .await
        .map_err(|_| anyhow::anyhow!("{tool}@{node} didn't answer within {}s", crate::OPEN_WAIT.as_secs()))??
        .ok_or_else(|| anyhow::anyhow!("the node closed the tools socket"))?;
    let answer: Value = serde_json::from_str(&first).unwrap_or_default();
    if let Some(e) = answer["error"].as_str() {
        anyhow::bail!("{tool}@{node}: {e}");
    }
    let mut conn = Conn { lines, w, next: 1, authority: format!("{tool} authority") };
    conn.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": client, "version": env!("CARGO_PKG_VERSION")}}),
        |_: &Value| {},
    )
    .await?;
    conn.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await?;
    Ok(conn)
}

impl Conn {
    async fn send(&mut self, v: Value) -> anyhow::Result<()> {
        self.w.write_all(format!("{v}\n").as_bytes()).await?;
        self.w.flush().await?;
        Ok(())
    }

    /// One request; progress notifications' params go to `on_progress` while it waits.
    async fn request(
        &mut self,
        method: &str,
        params: Value,
        mut on_progress: impl FnMut(&Value),
    ) -> anyhow::Result<Value> {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await?;
        while let Some(line) = self.lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if v["method"] == "notifications/progress" {
                on_progress(&v["params"]);
                continue;
            }
            // A request from the server (a ping): answer it.
            if v.get("method").is_some() {
                if let Some(rid) = v.get("id") {
                    self.send(json!({"jsonrpc": "2.0", "id": rid, "result": {}})).await?;
                }
                continue;
            }
            if v["id"] != json!(id) {
                continue;
            }
            if let Some(e) = v.get("error") {
                anyhow::bail!("{}", e["message"].as_str().unwrap_or("the authority refused the call"));
            }
            return Ok(v["result"].clone());
        }
        anyhow::bail!("the {} went away (its node or the control plane may be restarting)", self.authority)
    }

    /// One tool call; its JSON answer, or its error text as an error. With `progress`, its progress messages go to
    /// stderr and where its requests stand (the `fleetlayer.dev/leases` meta) to `on_leases`.
    async fn call(
        &mut self,
        name: &str,
        args: Value,
        progress: bool,
        mut on_leases: impl FnMut(&Value),
    ) -> anyhow::Result<Value> {
        let r = self
            .request("tools/call", json!({"name": name, "arguments": args, "_meta": {"progressToken": 1}}), |p| {
                if progress {
                    if let Some(m) = p["message"].as_str() {
                        eprintln!("{m}");
                    }
                    if let Some(l) = p["_meta"].get(LEASES_META) {
                        on_leases(l);
                    }
                }
            })
            .await?;
        let text = r["content"][0]["text"].as_str().unwrap_or("").to_string();
        if r["isError"] == true {
            anyhow::bail!("{text}");
        }
        Ok(if r["structuredContent"].is_object() {
            r["structuredContent"].clone()
        } else {
            serde_json::from_str(&text)?
        })
    }
}

/// One tool call on a fresh connection, for another command built on a shared tool (`fleetlayer presence`).
pub(crate) async fn call_tool(
    socket: &Path,
    target: &(String, String),
    client: &str,
    name: &str,
    args: Value,
) -> anyhow::Result<Value> {
    let mut conn = open_as(socket, target, client).await?;
    conn.call(name, args, false, |_| {}).await
}

/// [`call_tool`], with the tool's progress messages on stderr while it runs (`fleetlayer machines create --wait`).
pub(crate) async fn call_tool_progress(
    socket: &Path,
    target: &(String, String),
    client: &str,
    name: &str,
    args: Value,
) -> anyhow::Result<Value> {
    let mut conn = open_as(socket, target, client).await?;
    conn.call(name, args, true, |_| {}).await
}

async fn call(
    socket: &Path,
    target: &(String, String),
    name: &str,
    args: Value,
    progress: bool,
) -> anyhow::Result<Value> {
    // A read, or setting a kind down or up, is asked again when the connection broke before the answer (a restart).
    if matches!(name, "list" | "show" | "check" | "kind") {
        return ride_through(|| async {
            let mut conn = open(socket, target).await?;
            conn.call(name, args.clone(), progress, |_| {}).await
        })
        .await;
    }
    let mut conn = open(socket, target).await?;
    conn.call(name, args, progress, |_| {}).await
}

/// [`call`] with progress, where `on_leases` hears where the call's requests stand.
async fn call_following(
    socket: &Path,
    target: &(String, String),
    name: &str,
    args: Value,
    on_leases: impl FnMut(&Value),
) -> anyhow::Result<Value> {
    let mut conn = open(socket, target).await?;
    conn.call(name, args, true, on_leases).await
}

/// Start the keeper detached, in a process group of its own (so a Ctrl-C to the script's group doesn't stop it
/// before it can release), with no output (so `id=$(…)` returns at once).
fn keep_in_background(id: u64, pid: u32, (tool, node): &(String, String)) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["lease", "keep", &id.to_string(), "--pid", &pid.to_string(), "--at", &format!("{tool}@{node}")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    if let Some(s) = std::env::args_os().zip(std::env::args_os().skip(1)).find(|(a, _)| a == "--socket").map(|(_, b)| b)
    {
        cmd.arg("--socket").arg(s);
    }
    cmd.spawn().map_err(|e| anyhow::anyhow!("starting the lease's keeper: {e}"))?;
    Ok(())
}

/// Keep only `pattern`'s leases (`*` matches any run of characters) in a `list` answer: held, waiting, asking and
/// ended alike.
fn only_holder(v: &mut Value, pattern: &str) {
    let keep = |l: &Value| l["holder"].as_str().is_some_and(|h| glob_match(pattern, h));
    let filter = |a: &mut Value| {
        if let Some(list) = a.as_array_mut() {
            list.retain(keep);
        }
    };
    for k in v["kinds"].as_array_mut().into_iter().flatten() {
        for part in ["held", "waiting", "asking"] {
            filter(&mut k[part]);
        }
    }
    filter(&mut v["ended"]);
}

/// How long a wait cut off by restarts keeps asking again: as long as anyone would wait for a slot.
const RECONNECT_FOR: Duration = Duration::from_secs(24 * 3600);

/// How long a retry has gone on, in the unit that reads best: `40s`, `3m 10s`, `1h 5m`.
fn so_far(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {}s", s / 60, s % 60),
        _ => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

/// The authority couldn't be reached or went away mid-call: worth asking again.
fn transient(e: &anyhow::Error) -> bool {
    let m = e.to_string();
    [
        "went away",
        // The authority's node restarting: for a moment no node shares the leases tool.
        "no leases authority found",
        // The authority's plugin restarting mid-wait (its node redeployed): it drops the call before answering.
        "closed the connection without an answer",
        "can't reach",
        "didn't answer",
        "isn't linked",
        // The control plane back before the authority's node has linked again (a control-plane restart, 4 Dec 2026).
        "is offline",
        "closed the tools socket",
        "stopped waiting",
        // The authority's own node restarting (a deploy): its plugin not up yet, or the connection cut mid-read.
        "isn't running",
        "Connection reset",
        "Broken pipe",
        // The control plane, or the proxy in front of it, restarting for longer than the node retries.
        "502 Bad Gateway",
        "503 Service Unavailable",
        "504 Gateway Timeout",
    ]
    .iter()
    .any(|s| m.contains(s))
}

pub fn alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else { return false };
    let exists = match nix::sys::signal::kill(nix::unistd::Pid::from_raw(raw), None) {
        Ok(()) => true,
        Err(e) => e == nix::errno::Errno::EPERM,
    };
    exists && !zombie(pid)
}

/// An exited process its parent hasn't reaped yet: signals still reach it, but it does nothing more, so a lease tied
/// to it is let go at once rather than when the parent gets round to it. (Linux only: elsewhere, never.)
fn zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        // The state follows the command name, which is in parentheses and may itself contain them.
        .and_then(|s| s.rsplit_once(')').map(|(_, rest)| rest.trim_start().starts_with('Z')))
        .unwrap_or(false)
}

/// Keep a process-tied lease while `pid` lives: hold it over one connection, reconnecting when that drops; release
/// it when the process exits; stop when the lease ends.
async fn keep(socket: &Path, target: &(String, String), mut id: u64, pid: u32) -> anyhow::Result<()> {
    let mut backoff = Duration::from_secs(2);
    loop {
        if !alive(pid) {
            let _ = call(socket, target, "release", json!({"id": id}), false).await;
            return Ok(());
        }
        let holding = id;
        let held = async move {
            let mut conn = open(socket, target).await?;
            conn.call("hold", json!({"id": holding}), false, |_| {}).await
        };
        tokio::pin!(held);
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let out = loop {
            tokio::select! {
                r = &mut held => break Some(r),
                _ = tick.tick() => if !alive(pid) { break None },
            }
        };
        match out {
            // The process exited: the connection drops with `held`, and the lease is released.
            None => continue,
            // The lease ended (released elsewhere, expired).
            Some(Ok(_)) => return Ok(()),
            Some(Err(e)) => {
                let m = e.to_string();
                // Cut off longer than the authority's grace while the process still works: take a lease again (in
                // line, if someone took the slot meanwhile) and keep that one.
                if m.contains("the process holding it went away") && alive(pid) {
                    match reclaim(socket, target, id, pid).await {
                        Ok(new) => {
                            id = new;
                            backoff = Duration::from_secs(2);
                            continue;
                        }
                        Err(_) => {
                            tokio::time::sleep(backoff).await;
                            backoff = (backoff * 2).min(Duration::from_secs(30));
                            continue;
                        }
                    }
                }
                if m.contains("has ended") || m.contains("no lease #") || m.contains("only its own node") {
                    return Ok(());
                }
                // A blip (the node or control plane restarting): try again within the authority's grace.
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

/// A new lease like the one that ended (same kind, payload and reason), tied to the same process; its ID once held.
async fn reclaim(socket: &Path, target: &(String, String), old: u64, pid: u32) -> anyhow::Result<u64> {
    let v = call(socket, target, "show", json!({"id": old}), false).await?;
    let e = &v["ended"];
    let args = json!({"kind": e["kind"], "reason": e["reason"], "payload": e["payload"], "wait": true,
        "tie": "process", "pid": pid});
    let v = call(socket, target, "acquire", args, false).await?;
    v["lease"]["id"].as_u64().ok_or_else(|| anyhow::anyhow!("no lease in the answer"))
}

/// `fleetlayer lease list` for people and agents.
fn list_text(v: &Value) -> String {
    use std::fmt::Write;
    let mut o = String::new();
    if let Some(a) = v["authority"].as_str() {
        let _ = writeln!(o, "Leases at {a}:");
    }
    let kinds = v["kinds"].as_array().cloned().unwrap_or_default();
    if kinds.is_empty() {
        let _ = writeln!(o, "No kinds of lease are set up.");
    }
    let line = |l: &Value| -> String {
        let since = l["startedAt"].as_str().or(l["requestedAt"].as_str()).unwrap_or("?");
        let payload = l.get("payload").filter(|p| !p.is_null()).map(|p| format!(" {p}")).unwrap_or_default();
        let priority = if l["priority"] == true { " (priority)" } else { "" };
        format!(
            "#{} {}{priority} since {since}: {}{payload}",
            l["id"],
            l["holder"].as_str().unwrap_or("?"),
            l["reason"].as_str().unwrap_or("")
        )
    };
    for k in &kinds {
        let held = k["held"].as_array().map_or(0, Vec::len);
        let slots = match k["slots"].as_u64() {
            Some(n) => format!("{held} of {n} slots held"),
            None => format!("{held} held"),
        };
        let approval = if k["approval"] == true { ", each payload approved once" } else { "" };
        let _ = writeln!(
            o,
            "{}: {slots} (ttl {}, idle {}{approval})",
            k["name"].as_str().unwrap_or("?"),
            k["ttl"].as_str().unwrap_or("?"),
            k["idle"].as_str().unwrap_or("?")
        );
        if let Some(d) = k.get("down").filter(|d| d.is_object()) {
            let _ = writeln!(
                o,
                "  down since {} by {}: {} (starts nobody)",
                d["since"].as_str().unwrap_or("?"),
                d["by"].as_str().unwrap_or("?"),
                d["reason"].as_str().unwrap_or("")
            );
        }
        // What its service takes, per payload field.
        for (field, values) in k["accepts"].as_object().into_iter().flatten() {
            let values: Vec<&str> = values.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let values = if values.is_empty() { "nothing at the moment".to_string() } else { values.join(", ") };
            let _ = writeln!(o, "  {field}: {values}");
        }
        // A kind that admits by headroom: whether its machine has room now, and why not.
        if let Some(a) = k.get("admit").filter(|a| a.is_object()) {
            let machine = a["machine"].as_str().unwrap_or("?");
            let _ = match a["why"].as_str() {
                Some(why) => writeln!(o, "  no room, starts nobody: {why}"),
                None if a["room"] == true => writeln!(o, "  room on {machine}"),
                None => writeln!(o, "  {machine}'s room not read yet, starts nobody"),
            };
        }
        for key in ["held", "waiting", "asking"] {
            for l in k[key].as_array().into_iter().flatten() {
                let extra = match key {
                    "held" => match l["expiresAt"].as_str() {
                        Some(t) => format!(" (until {t})"),
                        None => " (while its session works)".to_string(),
                    },
                    "asking" => l["approval"].as_str().map(|a| format!(" ({a})")).unwrap_or_default(),
                    _ => String::new(),
                };
                let _ = writeln!(o, "  {key:<8} {}{extra}", line(l));
            }
        }
    }
    for p in v["pools"].as_array().into_iter().flatten() {
        let members: Vec<String> = p["members"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                let down = if m["down"] == true { ", down" } else { "" };
                format!("{} (tier {}{down})", m["kind"].as_str().unwrap_or("?"), m["tier"])
            })
            .collect();
        let _ = writeln!(
            o,
            "Pool {}: {}; a higher tier after {} each",
            p["name"].as_str().unwrap_or("?"),
            members.join(", "),
            p["overflowAfter"].as_str().unwrap_or("?")
        );
    }
    let ended = v["ended"].as_array().cloned().unwrap_or_default();
    if !ended.is_empty() {
        let _ = writeln!(o, "Ended lately:");
        for e in &ended {
            let _ = writeln!(
                o,
                "  #{} {} {} at {}: {}",
                e["id"],
                e["kind"].as_str().unwrap_or("?"),
                e["holder"].as_str().unwrap_or("?"),
                e["endedAt"].as_str().unwrap_or("?"),
                e["why"].as_str().unwrap_or("?").replace('_', " ")
            );
        }
    }
    o
}

#[cfg(test)]
mod tests {
    /// `lease run`'s words before and at its limit name the lease, the time and the program (sc-13055).
    #[test]
    fn lease_run_says_when_its_lease_ends_with_the_command_still_running() {
        let soon = super::limit_text(78229, "08:24 UTC", "scripts/on-dev", false);
        assert_eq!(
            soon,
            "fleetlayer: lease #78229 ends at 08:24 UTC, in 10 minutes, at its limit. scripts/on-dev keeps running after that, but without the lease."
        );
        let gone = super::limit_text(78229, "08:24 UTC", "scripts/on-dev", true);
        assert!(gone.contains("ended at 08:24 UTC") && gone.contains("now without the lease"), "{gone}");
    }

    use super::*;

    /// `lease run`'s command: its exit code passes through, a signal's as 128 + the signal, a missing program as 127.
    /// An exited child nobody has reaped is a zombie: still signalable, but not alive for a lease.
    #[test]
    fn a_list_keeps_only_the_holders_asked_for() {
        assert!(glob_match("*@laptop", "build@laptop") && !glob_match("*@laptop", "build@server"));
        assert!(glob_match("a*c*e", "abcde") && !glob_match("a*c*e", "abde") && glob_match("x", "x"));
        let mut v = json!({"kinds": [{"name": "k", "held": [{"holder": "a@laptop"}, {"holder": "b@server"}],
            "waiting": [{"holder": "c@laptop"}], "asking": []}], "ended": [{"holder": "d@server"}]});
        only_holder(&mut v, "*@laptop");
        assert_eq!(v["kinds"][0]["held"], json!([{"holder": "a@laptop"}]));
        assert_eq!(v["kinds"][0]["waiting"].as_array().unwrap().len(), 1);
        assert_eq!(v["ended"], json!([]));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_zombie_isnt_alive() {
        let mut c = std::process::Command::new("true").spawn().unwrap();
        let pid = c.id();
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !zombie(pid) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(pid), "exited, not yet reaped");
        c.wait().unwrap();
        assert!(alive(std::process::id()));
    }

    #[tokio::test]
    async fn a_run_passes_its_commands_exit_code_through() {
        let args = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(run_holding(&args(&["true"]), &[]).await, 0);
        // The command learns which lease it holds (a pool's member: its host).
        let env = [("FLEETLAYER_LEASE_KIND", "rented".to_string())];
        assert_eq!(run_holding(&args(&["sh", "-c", "[ \"$FLEETLAYER_LEASE_KIND\" = rented ]"]), &env).await, 0);
        assert_eq!(run_holding(&args(&["sh", "-c", "exit 7"]), &[]).await, 7);
        assert_eq!(run_holding(&args(&["sh", "-c", "kill -TERM $$"]), &[]).await, 128 + 15);
        assert_eq!(run_holding(&args(&["/no/such/program"]), &[]).await, 127);
    }

    /// A lease tied to a process (a script's build slot) says it ends when the process does, not "release it".
    #[test]
    fn a_process_tied_lease_says_it_ends_with_its_process() {
        let lease = json!({"id": 7, "kind": "build-server-light", "expiresAt": "2026-12-01T01:00:00Z",
            "tie": {"kind": "process", "pid": 4242}});
        let line = held_line(&lease);
        assert!(line.contains("until process 4242 exits") && line.contains("released then"), "{line}");
        assert!(!line.contains("when you're done"), "{line}");
        let session = json!({"id": 8, "kind": "gmail-filter", "expiresAt": "2026-12-02T00:00:00Z",
            "tie": {"kind": "session"}});
        assert!(held_line(&session).contains("Release it when you're done: fleetlayer lease release 8"));
        // A session-long one (its kind's `ttl: session`) has no time to give: it lasts while the session works.
        let long = json!({"id": 9, "kind": "gmail-filter", "sessionLong": true, "tie": {"kind": "session"}});
        let line = held_line(&long);
        assert!(line.contains("for as long as this session works") && !line.contains('?'), "{line}");
    }

    #[test]
    fn a_retry_says_how_long_it_has_gone_on() {
        assert_eq!(so_far(Duration::from_secs(40)), "40s");
        assert_eq!(so_far(Duration::from_secs(190)), "3m 10s");
        assert_eq!(so_far(Duration::from_secs(3900)), "1h 5m");
    }

    #[test]
    fn a_503_on_the_way_to_the_authority_is_tried_again() {
        // What a node answers when the control plane's proxy restarts for longer than it retries.
        let t = |m: &str| transient(&anyhow::anyhow!("{m}"));
        assert!(t("leases@agents: HTTP error: 503 Service Unavailable"));
        assert!(t("leases@agents: HTTP error: 502 Bad Gateway"));
        // The authority's own node restarting under a waiting `lease run` (a deploy, sc-8644).
        assert!(t("plugin leases isn't running"));
        assert!(t("Connection reset by peer (os error 104)"));
        assert!(t("Broken pipe (os error 32)"));
        // The authority's plugin dropping a wait as it restarts (sc-8800, seen 2 Dec 2026).
        assert!(t("leases@agents: the leases authority closed the connection without an answer"));
        // The control plane restarted and the authority's node hasn't linked again yet (4 Dec 2026): a waiting
        // `acquire --wait` gave up here, after printing its in-line line.
        assert!(t("leases@agents: node agents is offline, so plugin leases can't be reached now"));
        assert!(!t("leases@agents: refused by the access policy"));
        assert!(!t("leases@agents: HTTP error: 404 Not Found"));
    }

    #[test]
    fn the_request_in_line_is_told_once_until_another_takes_its_place() {
        let mut said = InLine { as_json: true, said: None };
        let at = |id: u64, pos: u64| json!([{"id": id, "kind": "talira-landing", "phase": "waiting", "position": pos}]);
        assert_eq!(said.heard(&at(1498, 2)), Some(1498));
        assert_eq!(said.said, Some(1498));
        // The same request after a retry (it moved up the line): known already.
        assert_eq!(said.heard(&at(1498, 1)), Some(1498));
        // Lost (the authority's grace ran out) and asked for again: the new ID.
        assert_eq!(said.heard(&at(1502, 3)), Some(1502));
        assert_eq!(said.heard(&json!(null)), None);
    }

    #[test]
    fn each_acquire_has_its_own_request_key() {
        let (a, b) = (request_key(), request_key());
        assert_ne!(a, b);
        assert!(a.starts_with(&format!("{}-", std::process::id())), "{a}");
    }
}
