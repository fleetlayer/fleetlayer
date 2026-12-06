//! The tool keeper (`fleetlayer-node keeper`): a per-user service that runs the stdio servers of shared tools the node
//! keeps for their callers (`reattach_secs`: the shared browser's Playwright MCP, and with it the bridge it starts),
//! so they outlive the node. Every deploy restarts the node; without the keeper each restart ended every agent's
//! browser connection and its tabs.
//!
//! It's a pipe and nothing more. The node decides everything (who may use a tool, the gate, `{session}`, the lazy
//! start, the tools cache, cleanup) and asks the keeper to start a server with the command, arguments, environment
//! (`env_files` contents included) and folder it would have used itself. The keeper:
//!
//! - holds each server's stdin and stdout, and passes whole lines between it and the node's connection;
//! - when that connection ends without a stop (the node went away), keeps the server for its `keepSecs`, reading and
//!   dropping what it writes meanwhile (the caller's call has already failed; nothing of it is kept), and stops it
//!   if no node takes it back in time;
//! - remembers a small value the node gives each server (`meta`: the bridge's focus key, the server's `initialize`
//!   answer), so a restarted node can carry on with it;
//! - keeps all of this in memory only, the environment included: nothing is written to disk.
//!
//! A server whose program was replaced or deleted since it started (a release moved the command to a new binary) is
//! stale: `list` says so, the keeper stops one no connection has, and the node stops one rather than take it back
//! after a restart or keep it for a caller who left, so the caller's next connection starts the new binary.
//!
//! Its socket is `0600` in a `0700` folder, and it answers only connections from its own Unix user (checked on each
//! connection), so only the node beside it (the same user) reaches it. It moves to a new binary (a release replaced
//! `fleetlayer-node`) only when it holds no server.
//!
//! The protocol: each connection sends one JSON line and gets one back; `spawn` and `attach` then carry the server's
//! lines both ways until either side closes.
//!
//! - `{"op":"hello"}` → `{version, pid, servers, stale}`
//! - `{"op":"spawn", tool, caller, command, args, env, cwd, keepSecs, meta}` → `{id, pid}`, then the server's lines
//! - `{"op":"list"}` → `{servers: [{id, tool, caller, pid, meta, attached, stale}]}`
//! - `{"op":"attach", id}` → `{ok: true}`, then the server's lines (refused while another connection has it)
//! - `{"op":"meta", id, meta}` → `{ok: true}`
//! - `{"op":"stop", id}` → `{ok: true}`: the server is stopped (the node is done with it)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

/// The keeper's folder: its socket. Private to the user.
pub fn dir(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/keeper")
}

pub fn socket(home: &Path) -> PathBuf {
    dir(home).join("keeper.sock")
}

/// A server the node asks the keeper to start.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnRequest {
    pub tool: String,
    pub caller: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
    pub cwd: PathBuf,
    /// How long to keep it with no node attached.
    pub keep_secs: u64,
    #[serde(default)]
    pub meta: Value,
}

/// A server the keeper holds, as `list` answers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Held {
    pub id: u64,
    pub tool: String,
    pub caller: String,
    pub pid: u32,
    #[serde(default)]
    pub meta: Value,
    pub attached: bool,
    /// Its program was replaced or deleted since it started.
    #[serde(default)]
    pub stale: bool,
}

// ---------------------------------------------------------------- the keeper

struct Server {
    tool: String,
    caller: String,
    pid: u32,
    meta: Value,
    keep_secs: u64,
    /// Lines for the server's stdin.
    to_stdin: mpsc::UnboundedSender<String>,
    /// Where its output goes while a connection has it.
    out: Option<mpsc::UnboundedSender<String>>,
    /// Counts attaches, so a keep timer started before the last one doesn't stop it.
    generation: u64,
    /// The program it runs, as found when it started, and that file's identity then.
    exe: Option<(PathBuf, (u64, u64))>,
}

impl Server {
    /// Its program isn't the file it started from any more: replaced (a release) or gone.
    fn stale(&self) -> bool {
        self.exe.as_ref().is_some_and(|(p, was)| identity(p) != Some(*was))
    }
}

#[derive(Default)]
struct Keeper {
    servers: Mutex<HashMap<u64, Server>>,
    next: std::sync::atomic::AtomicU64,
}

impl Keeper {
    fn list(&self) -> Vec<Held> {
        let s = self.servers.lock().expect("servers");
        let mut v: Vec<Held> = s
            .iter()
            .map(|(id, x)| Held {
                id: *id,
                tool: x.tool.clone(),
                caller: x.caller.clone(),
                pid: x.pid,
                meta: x.meta.clone(),
                attached: x.out.is_some(),
                stale: x.stale(),
            })
            .collect();
        v.sort_by_key(|h| h.id);
        v
    }

    /// Stop the stale servers no connection has: nothing is waiting on them, and whoever comes back for one starts the
    /// new binary instead.
    fn stop_stale_idle(&self) {
        let idle: Vec<u64> = self
            .servers
            .lock()
            .expect("servers")
            .iter()
            .filter(|(_, x)| x.out.is_none() && x.stale())
            .map(|(id, _)| *id)
            .collect();
        for id in idle {
            tracing::info!(id, "a kept server's program was replaced: stopping it");
            self.stop(id);
        }
    }

    fn stop(&self, id: u64) {
        if let Some(s) = self.servers.lock().expect("servers").remove(&id) {
            kill(s.pid);
        }
    }

    /// The connection that had server `id` ended without stopping it: keep it for its `keepSecs`.
    fn detached(self: &Arc<Self>, id: u64, generation: u64) {
        let keep = {
            let mut s = self.servers.lock().expect("servers");
            let Some(x) = s.get_mut(&id).filter(|x| x.generation == generation) else { return };
            x.out = None;
            x.keep_secs
        };
        tracing::info!(id, secs = keep, "the node's connection ended: keeping the server for it to come back");
        let k = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(keep)).await;
            let stale = k
                .servers
                .lock()
                .expect("servers")
                .get(&id)
                .is_some_and(|x| x.generation == generation && x.out.is_none());
            if stale {
                tracing::info!(id, "nobody took the server back in time: stopping it");
                k.stop(id);
            }
        });
    }
}

fn kill(pid: u32) {
    if pid > 0 {
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), nix::sys::signal::Signal::SIGTERM);
    }
}

async fn reply<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> bool {
    w.write_all(format!("{v}\n").as_bytes()).await.is_ok() && w.flush().await.is_ok()
}

/// Pass lines between a connection and server `id` until the connection ends.
async fn pipe(
    keeper: Arc<Keeper>,
    id: u64,
    lines: tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>,
    mut w: tokio::net::unix::OwnedWriteHalf,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let (to_stdin, generation) = {
        let mut s = keeper.servers.lock().expect("servers");
        let Some(x) = s.get_mut(&id) else { return };
        x.out = Some(tx);
        x.generation += 1;
        (x.to_stdin.clone(), x.generation)
    };
    let mut lines = lines;
    let up = async {
        while let Ok(Some(line)) = lines.next_line().await {
            if to_stdin.send(line).is_err() {
                break;
            }
        }
    };
    let down = async {
        while let Some(line) = rx.recv().await {
            if w.write_all(format!("{line}\n").as_bytes()).await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        () = up => {}
        () = down => {}
    }
    keeper.detached(id, generation);
}

/// Where `command` is: itself when it names a path, else the first match on `PATH` (the server's own, else the
/// keeper's).
fn program(command: &str, path: Option<&str>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    if command.contains('/') {
        return Some(PathBuf::from(command));
    }
    let path = path.map(str::to_string).or_else(|| std::env::var("PATH").ok())?;
    std::env::split_paths(&path)
        .map(|d| d.join(command))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

async fn spawn(keeper: &Arc<Keeper>, r: SpawnRequest) -> Result<(u64, u32), String> {
    let exe = program(&r.command, r.env.get("PATH").map(String::as_str))
        .and_then(|p| identity(&p).map(|i| (r.cwd.join(&p), i)));
    let mut child = tokio::process::Command::new(&r.command)
        .args(&r.args)
        .envs(&r.env)
        .current_dir(&r.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting {}: {e}", r.command))?;
    let pid = child.id().unwrap_or(0);
    let (mut stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let id = keeper.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let (to_stdin, mut stdin_rx) = mpsc::unbounded_channel::<String>();
    keeper.servers.lock().expect("servers").insert(
        id,
        Server {
            tool: r.tool.clone(),
            caller: r.caller.clone(),
            pid,
            meta: r.meta,
            keep_secs: r.keep_secs,
            to_stdin,
            out: None,
            generation: 0,
            exe,
        },
    );
    tracing::info!(id, pid, tool = %r.tool, caller = %r.caller, "started a server");
    if let Some(stderr) = stderr {
        let tool = r.tool.clone();
        tokio::spawn(async move {
            let mut l = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = l.next_line().await {
                tracing::info!(tool = %tool, "stderr: {line}");
            }
        });
    }
    tokio::spawn(async move {
        let Some(stdin) = stdin.as_mut() else { return };
        while let Some(line) = stdin_rx.recv().await {
            if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break;
            }
        }
    });
    let k = keeper.clone();
    tokio::spawn(async move {
        if let Some(stdout) = stdout {
            let mut l = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = l.next_line().await {
                // To the node's connection when one has it; dropped otherwise (nobody waits for it now).
                let out = k.servers.lock().expect("servers").get(&id).and_then(|x| x.out.clone());
                if let Some(out) = out {
                    let _ = out.send(line);
                }
            }
        }
        let status = child.wait().await;
        tracing::info!(id, tool = %r.tool, "the server ended ({status:?})");
        // Gone: its connection, if any, closes (its sender is dropped with the entry).
        k.servers.lock().expect("servers").remove(&id);
    });
    Ok((id, pid))
}

async fn connection(keeper: Arc<Keeper>, stream: UnixStream) {
    // Only this Unix user: the node beside the keeper.
    let me = nix::unistd::getuid().as_raw();
    if stream.peer_cred().map(|c| c.uid()).ok() != Some(me) {
        tracing::warn!("refused a connection from another user");
        return;
    }
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    let Ok(Some(first)) = lines.next_line().await else { return };
    let req: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
    let id = req["id"].as_u64().unwrap_or(0);
    match req["op"].as_str().unwrap_or_default() {
        "hello" => {
            let (n, stale) = {
                let s = keeper.servers.lock().expect("servers");
                (s.len(), s.values().filter(|x| x.stale()).count())
            };
            reply(
                &mut w,
                &json!({"version": env!("CARGO_PKG_VERSION"), "pid": std::process::id(), "servers": n, "stale": stale}),
            )
            .await;
        }
        "list" => {
            reply(&mut w, &json!({"servers": keeper.list()})).await;
        }
        "meta" => {
            let ok =
                keeper.servers.lock().expect("servers").get_mut(&id).map(|x| x.meta = req["meta"].clone()).is_some();
            reply(&mut w, &json!({"ok": ok})).await;
        }
        "stop" => {
            keeper.stop(id);
            reply(&mut w, &json!({"ok": true})).await;
        }
        "spawn" => match serde_json::from_value::<SpawnRequest>(req) {
            Ok(r) => match spawn(&keeper, r).await {
                Ok((id, pid)) => {
                    if reply(&mut w, &json!({"id": id, "pid": pid})).await {
                        pipe(keeper, id, lines, w).await;
                    } else {
                        keeper.stop(id);
                    }
                }
                Err(e) => {
                    reply(&mut w, &json!({"error": e})).await;
                }
            },
            Err(e) => {
                reply(&mut w, &json!({"error": e.to_string()})).await;
            }
        },
        "attach" => {
            let free = keeper.servers.lock().expect("servers").get(&id).map(|x| x.out.is_none());
            match free {
                Some(true) => {
                    if reply(&mut w, &json!({"ok": true})).await {
                        pipe(keeper, id, lines, w).await;
                    }
                }
                Some(false) => {
                    reply(&mut w, &json!({"error": "another connection has that server"})).await;
                }
                None => {
                    reply(&mut w, &json!({"error": "no such server"})).await;
                }
            }
        }
        op => {
            reply(&mut w, &json!({"error": format!("unknown op {op:?}")})).await;
        }
    }
}

/// The binary the service starts: what its path names now, to see a release replace it.
fn identity(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

/// Run the keeper until it's stopped, or until it moves to a new binary while it holds no server.
pub async fn run(home: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = dir(home);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let path = socket(home);
    if UnixStream::connect(&path).await.is_ok() {
        anyhow::bail!("another keeper already answers on {}", path.display());
    }
    let _ = std::fs::remove_file(&path);
    let listener = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    tracing::info!(socket = %path.display(), version = env!("CARGO_PKG_VERSION"), "the tool keeper is listening");
    let keeper = Arc::new(Keeper::default());
    let launched = std::env::args_os().next().map(PathBuf::from).filter(|p| p.is_absolute());
    let was = launched.as_deref().and_then(identity);
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            c = listener.accept() => {
                if let Ok((stream, _)) = c {
                    tokio::spawn(connection(keeper.clone(), stream));
                }
            }
            _ = tick.tick() => {
                keeper.stop_stale_idle();
                let replaced = match (&launched, was) {
                    (Some(p), Some(w)) => identity(p).is_some_and(|now| now != w),
                    _ => false,
                };
                if replaced && keeper.servers.lock().expect("servers").is_empty() {
                    tracing::info!("the binary was replaced and no server is held: restarting onto it");
                    return Ok(());
                }
            }
            _ = term.recv() => {
                tracing::info!("stopping: the servers stop with the keeper");
                for h in keeper.list() {
                    keeper.stop(h.id);
                }
                return Ok(());
            }
        }
    }
}

// ---------------------------------------------------------------- the node's side

static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

/// Servers running a replaced program for longer than [`STALE_FOR`]: the replacement isn't happening.
static STALE: Mutex<Option<String>> = Mutex::new(None);

/// How long a server may run a replaced program before the node's health says so: it's replaced when its caller's
/// connection ends, which for an agent that stays connected can take a while.
const STALE_FOR: Duration = Duration::from_secs(6 * 3600);

/// Kept servers go to the keeper unless `FLEETLAYER_KEEPER=off` (the node then runs them itself, and a restart ends
/// them, as before).
pub fn wanted() -> bool {
    std::env::var("FLEETLAYER_KEEPER").map_or(true, |v| v != "off")
}

/// The keeper couldn't be used for a server: a problem in the node's health until it can again, where its service
/// is set up (a node run by hand, or a test's, runs its servers itself without saying so).
pub fn unreachable(home: &Path, e: &str) {
    if !service_file(home).exists() {
        return;
    }
    *PROBLEM.lock().unwrap_or_else(|p| p.into_inner()) = Some(format!(
        "the tool keeper isn't answering ({e}): shared browsers run in the node, so its next restart ends their tabs. \
         `fleetlayer-node install` sets the keeper up"
    ));
}

/// Why the keeper can't be used, if it can't now; or that servers have run a replaced program for too long.
pub fn problem() -> Option<String> {
    PROBLEM.lock().unwrap_or_else(|p| p.into_inner()).clone().or_else(|| STALE.lock().unwrap_or_else(|p| p.into_inner()).clone())
}

/// What `n` servers on a replaced program since `since` mean for the node's health at `now`.
fn stale_problem(n: u64, since: Option<tokio::time::Instant>, now: tokio::time::Instant) -> Option<String> {
    since.filter(|s| n > 0 && now.duration_since(*s) >= STALE_FOR).map(|_| {
        format!(
            "{n} shared tool server(s) the keeper runs still run a program a release replaced, after {} hours: their \
             callers stay connected. Restarting the node hands them the new one",
            STALE_FOR.as_secs() / 3600
        )
    })
}

fn clear_problem() {
    *PROBLEM.lock().unwrap_or_else(|p| p.into_inner()) = None;
}

/// The keeper answers `hello`, trying for up to `within` (it may still be starting: its service was just set up, or
/// the machine just booted). Never remembers a failure: each call tries again.
pub async fn reachable(home: &Path, within: Duration) -> Result<(), String> {
    let until = tokio::time::Instant::now() + within;
    let mut wait = Duration::from_millis(100);
    loop {
        match ask(home, &json!({"op": "hello"})).await {
            Ok(_) => return Ok(()),
            Err(e) if tokio::time::Instant::now() + wait >= until => return Err(e),
            Err(_) => {
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(2));
            }
        }
    }
}

/// While the node runs, where the keeper's service is set up: look every `every` whether it answers. A problem
/// clears as soon as it does (until then the node's health says so), and `on_back` runs each time it comes back after
/// failing (the node takes back the servers it kept).
pub async fn watch<F, Fut>(home: PathBuf, every: Duration, on_back: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let mut failing = false;
    let mut stale_since = None;
    loop {
        if service_file(&home).exists() {
            match reachable(&home, Duration::from_secs(5)).await {
                Ok(()) => {
                    clear_problem();
                    let n = hello(&home).await.ok().and_then(|v| v["stale"].as_u64()).unwrap_or(0);
                    let now = tokio::time::Instant::now();
                    stale_since = if n == 0 { None } else { stale_since.or(Some(now)) };
                    *STALE.lock().unwrap_or_else(|p| p.into_inner()) = stale_problem(n, stale_since, now);
                    if failing {
                        tracing::info!("the tool keeper answers again");
                        on_back().await;
                    }
                    failing = false;
                }
                Err(e) => {
                    if !failing {
                        tracing::warn!("the tool keeper isn't answering: {e}");
                    }
                    unreachable(&home, &e);
                    failing = true;
                }
            }
        } else {
            clear_problem();
        }
        tokio::time::sleep(every).await;
    }
}

/// One request on a connection of its own, answered with one line.
async fn ask(home: &Path, req: &Value) -> Result<(Value, UnixStream), String> {
    let mut stream = UnixStream::connect(socket(home)).await.map_err(|e| format!("the tool keeper: {e}"))?;
    stream.write_all(format!("{req}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    // A byte at a time up to the end of the line: what follows it is the server's, and stays in the stream.
    let read = async {
        use tokio::io::AsyncReadExt;
        let mut line = Vec::new();
        loop {
            let b = stream.read_u8().await.map_err(|e| e.to_string())?;
            if b == b'\n' {
                return Ok::<_, String>(String::from_utf8_lossy(&line).into_owned());
            }
            line.push(b);
            if line.len() > 1 << 20 {
                return Err("the tool keeper's answer is too long".to_string());
            }
        }
    };
    let line = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .map_err(|_| "the tool keeper didn't answer".to_string())??;
    let v: Value = serde_json::from_str(&line).map_err(|e| format!("the tool keeper's answer: {e}"))?;
    if let Some(e) = v["error"].as_str() {
        return Err(e.to_string());
    }
    Ok((v, stream))
}

/// The keeper answers: its version, how many servers it holds and how many of those are stale.
pub async fn hello(home: &Path) -> Result<Value, String> {
    ask(home, &json!({"op": "hello"})).await.map(|(v, _)| v)
}

pub async fn list(home: &Path) -> Result<Vec<Held>, String> {
    let (v, _) = ask(home, &json!({"op": "list"})).await?;
    serde_json::from_value(v["servers"].clone()).map_err(|e| e.to_string())
}

/// Whether server `id`'s program was replaced or deleted since it started. Unknown (the keeper doesn't answer, or no
/// longer holds it) reads as not: the caller keeps what it has.
pub async fn stale(home: &Path, id: u64) -> bool {
    list(home).await.is_ok_and(|held| held.iter().any(|h| h.id == id && h.stale))
}

#[cfg(test)]
pub async fn set_meta(home: &Path, id: u64, meta: &Value) -> Result<(), String> {
    ask(home, &json!({"op": "meta", "id": id, "meta": meta})).await.map(|_| ())
}

pub async fn stop(home: &Path, id: u64) -> Result<(), String> {
    ask(home, &json!({"op": "stop", "id": id})).await.map(|_| ())
}

/// A server's lines, through the keeper.
pub struct Piped {
    pub id: u64,
    pub pid: u32,
    pub out: Box<dyn AsyncRead + Unpin + Send>,
    pub input: Box<dyn AsyncWrite + Unpin + Send>,
}

fn piped(id: u64, pid: u32, stream: UnixStream) -> Piped {
    let (r, w) = stream.into_split();
    Piped { id, pid, out: Box::new(r), input: Box::new(w) }
}

pub async fn spawn_server(home: &Path, r: &SpawnRequest) -> Result<Piped, String> {
    let mut req = serde_json::to_value(r).map_err(|e| e.to_string())?;
    req["op"] = json!("spawn");
    let (v, stream) = ask(home, &req).await?;
    let id = v["id"].as_u64().ok_or("the tool keeper gave no server ID")?;
    clear_problem();
    Ok(piped(id, v["pid"].as_u64().unwrap_or(0) as u32, stream))
}

pub async fn attach(home: &Path, id: u64) -> Result<Piped, String> {
    let (_, stream) = ask(home, &json!({"op": "attach", "id": id})).await?;
    Ok(piped(id, 0, stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(caller: &str, keep: u64) -> SpawnRequest {
        SpawnRequest {
            tool: "t".into(),
            caller: caller.into(),
            command: "cat".into(),
            args: vec![],
            env: HashMap::new(),
            cwd: "/".into(),
            keep_secs: keep,
            meta: json!({"key": "k1"}),
        }
    }

    async fn line(r: &mut (dyn AsyncRead + Unpin + Send)) -> String {
        let mut b = BufReader::new(r);
        let mut s = String::new();
        tokio::time::timeout(Duration::from_secs(5), b.read_line(&mut s)).await.unwrap().unwrap();
        s
    }

    /// A copy of `cat` in `dir`, as a release would install a tool's program, and the request to start it.
    fn installed(dir: &Path, caller: &str) -> (PathBuf, SpawnRequest) {
        let bin = dir.join("srv");
        install(&program("cat", None).unwrap(), &bin);
        (bin.clone(), SpawnRequest { command: bin.display().to_string(), ..cat(caller, 60) })
    }

    /// Copied by a child process, never written by this one: a test thread forking while this process held the file
    /// open for writing would leave that descriptor in its child, and running it fails with ETXTBSY.
    fn install(from: &Path, to: &Path) {
        assert!(std::process::Command::new("install").arg(from).arg(to).status().unwrap().success());
    }

    /// A release puts a new file where the program was.
    fn replace(bin: &Path) {
        let next = bin.with_extension("new");
        install(bin, &next);
        std::fs::rename(&next, bin).unwrap();
    }

    /// A server whose program a release replaced is stale: `list` and `hello` say so, and the keeper stops it once no
    /// connection has it, never while one does (sc-10362).
    #[tokio::test]
    async fn a_server_on_a_replaced_program_is_stopped_once_nobody_has_it() {
        crate::test_watchdog::watch();
        let home = tempfile::tempdir().unwrap();
        let h = home.path().to_path_buf();
        let task = tokio::spawn(async move { run(&h).await });
        for _ in 0..100 {
            if hello(home.path()).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (bin, req) = installed(home.path(), "a@n");
        let mut p = spawn_server(home.path(), &req).await.unwrap();
        p.input.write_all(b"one\n").await.unwrap();
        assert_eq!(line(&mut *p.out).await, "one\n");
        assert!(!list(home.path()).await.unwrap()[0].stale);
        assert!(!stale(home.path(), p.id).await);
        replace(&bin);
        assert!(list(home.path()).await.unwrap()[0].stale);
        assert!(stale(home.path(), p.id).await);
        assert_eq!(hello(home.path()).await.unwrap()["stale"], 1);
        // Removed altogether counts too.
        std::fs::remove_file(&bin).unwrap();
        assert!(stale(home.path(), p.id).await);
        // Still in use: kept, and it still answers.
        p.input.write_all(b"two\n").await.unwrap();
        assert_eq!(line(&mut *p.out).await, "two\n");
        task.abort();

        // Nobody has it: stopped at the keeper's next look; a fresh one isn't.
        let keeper = Arc::new(Keeper::default());
        let (bin, req) = installed(home.path(), "b@n");
        let (old, _) = spawn(&keeper, req.clone()).await.unwrap();
        replace(&bin);
        let (new, _) = spawn(&keeper, req).await.unwrap();
        keeper.stop_stale_idle();
        let left: Vec<u64> = keeper.list().iter().map(|h| h.id).collect();
        assert_eq!(left, [new], "the stale one ({old}) stopped, the new one kept");
        keeper.stop(new);
    }

    #[test]
    fn servers_on_a_replaced_program_trouble_the_health_only_after_a_while() {
        let t0 = tokio::time::Instant::now();
        assert_eq!(stale_problem(0, None, t0), None);
        assert_eq!(stale_problem(2, Some(t0), t0 + STALE_FOR - Duration::from_secs(1)), None);
        assert!(stale_problem(2, Some(t0), t0 + STALE_FOR).unwrap().starts_with("2 shared tool server(s)"));
        // A program named without a path is found on the server's PATH, else not at all.
        let dir = tempfile::tempdir().unwrap();
        installed(dir.path(), "c@n");
        let path = dir.path().display().to_string();
        assert_eq!(program("srv", Some(&path)), Some(dir.path().join("srv")));
        assert_eq!(program("srv", Some("/nonexistent")), None);
        assert_eq!(program("./x", None), Some(PathBuf::from("./x")));
    }

    /// A server outlives the connection that started it, is taken back with its meta, keeps running for its
    /// `keepSecs` only, and stops when asked. Nothing written while no connection had it reaches the next one.
    #[tokio::test]
    async fn a_server_outlives_its_connection_and_is_taken_back() {
        crate::test_watchdog::watch();
        {
            let home = tempfile::tempdir().unwrap();
            let h = home.path().to_path_buf();
            let task = tokio::spawn(async move { run(&h).await });
            for _ in 0..100 {
                if hello(home.path()).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let mut p = spawn_server(home.path(), &cat("a@n", 60)).await.unwrap();
            p.input.write_all(b"one\n").await.unwrap();
            assert_eq!(line(&mut *p.out).await, "one\n");
            let pid = p.pid;
            // Another connection can't have it while this one does.
            assert!(attach(home.path(), p.id).await.is_err());
            drop(p);
            tokio::time::sleep(Duration::from_millis(100)).await;
            let held = list(home.path()).await.unwrap();
            assert_eq!(held.len(), 1);
            assert_eq!((held[0].pid, held[0].attached, held[0].meta["key"].as_str()), (pid, false, Some("k1")));
            set_meta(home.path(), held[0].id, &json!({"key": "k1", "init": {"v": 1}})).await.unwrap();
            let mut p = attach(home.path(), held[0].id).await.unwrap();
            p.input.write_all(b"two\n").await.unwrap();
            assert_eq!(line(&mut *p.out).await, "two\n", "the same process, nothing old first");
            assert_eq!(list(home.path()).await.unwrap()[0].meta["init"]["v"], 1);
            stop(home.path(), held[0].id).await.unwrap();
            assert!(list(home.path()).await.unwrap().is_empty());

            // Not taken back within its keepSecs: stopped.
            let p = spawn_server(home.path(), &cat("b@n", 0)).await.unwrap();
            drop(p);
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(list(home.path()).await.unwrap().is_empty());
            task.abort();
        }
    }
}

// ---------------------------------------------------------------- its service

const PLIST: &str = include_str!("../../../deploy/dev.fleetlayer.keeper.plist");
const UNIT: &str = include_str!("../../../deploy/fleetlayer-keeper.service");
const LABEL: &str = "dev.fleetlayer.keeper";

fn label() -> String {
    fleetlayer_protocol::local::launchd_label("keeper", fleetlayer_protocol::local::instance().as_deref())
}

fn unit_name() -> String {
    fleetlayer_protocol::local::systemd_unit("keeper", fleetlayer_protocol::local::instance().as_deref())
}

fn service_file(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/LaunchAgents").join(format!("{}.plist", label()))
    } else {
        home.join(".config/systemd/user").join(unit_name())
    }
}

pub fn render(template: &str, bin: &Path, path: &str, log: &Path) -> String {
    let mut out = template
        .replace("{{BIN}}", &bin.display().to_string())
        .replace("{{PATH}}", path)
        .replace("{{LOG}}", &log.display().to_string());
    if fleetlayer_protocol::local::instance().is_some() {
        out = out.replace(LABEL, &label());
    }
    out
}

/// A tool whose servers are kept for their callers: the keeper is wanted.
pub fn needed(cfg: &crate::config::NodeConfig) -> bool {
    wanted() && cfg.tools.iter().any(|t| t.reattach_secs > 0 && t.url.is_none())
}

fn run_cmd(cmd: &mut std::process::Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{cmd:?}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// Set the keeper's service up, or take it away, to match the config: each time the node starts, and from `install`.
/// A running keeper is never restarted from here (it would end the servers it holds): it moves to a new binary by
/// itself once it holds none. `FLEETLAYER_KEEPER=manual` leaves services alone (a test runs the keeper itself).
pub fn reconcile(home: &Path, cfg: &crate::config::NodeConfig) -> Result<(), String> {
    use std::process::Command;
    // Only for a node that runs as a service itself (`install`): a node run by hand or by a test sets up no services.
    if std::env::var("FLEETLAYER_KEEPER").is_ok_and(|v| v == "manual") || !crate::service::installed(home) {
        return Ok(());
    }
    let file = service_file(home);
    if !needed(cfg) {
        if file.exists() {
            if cfg!(target_os = "macos") {
                let _ = Command::new("launchctl")
                    .args(["bootout", &format!("gui/{}/{}", nix::unistd::getuid(), label())])
                    .output();
            } else {
                let _ = Command::new("systemctl").args(["--user", "disable", "--now", &unit_name()]).output();
            }
            std::fs::remove_file(&file).map_err(|e| e.to_string())?;
            tracing::info!("removed the tool keeper's service: no tool keeps its servers");
        }
        return Ok(());
    }
    let bin = crate::service::stable_bin().map_err(|e| e.to_string())?;
    let path = fleetlayer_protocol::local::service_path(
        &std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into()),
        home,
    );
    let log = home.join("Library/Logs/fleetlayer-keeper.log");
    let text = render(if cfg!(target_os = "macos") { PLIST } else { UNIT }, &bin, &path, &log);
    let changed = std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str());
    if changed {
        std::fs::create_dir_all(file.parent().expect("a service file has a folder")).map_err(|e| e.to_string())?;
        std::fs::write(&file, &text).map_err(|e| e.to_string())?;
        tracing::info!(file = %file.display(), "wrote the tool keeper's service");
    }
    if cfg!(target_os = "macos") {
        let domain = format!("gui/{}", nix::unistd::getuid());
        let loaded = Command::new("launchctl")
            .args(["print", &format!("{domain}/{}", label())])
            .output()
            .is_ok_and(|o| o.status.success());
        if !loaded {
            run_cmd(Command::new("launchctl").args(["bootstrap", &domain]).arg(&file))?;
        }
    } else {
        if fleetlayer_protocol::local::instance().is_some() {
            run_cmd(Command::new("systemctl").args(["--user", "link", "--force"]).arg(&file))?;
        }
        if changed {
            run_cmd(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
        }
        run_cmd(Command::new("systemctl").args(["--user", "enable", "--now", &unit_name()]))?;
    }
    // Started a moment ago: give it a few seconds to listen (the node's watch takes it up whenever it does).
    let socket = socket(home);
    for _ in 0..50 {
        if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(test)]
mod service_tests {
    use super::*;

    /// A keeper that starts after the node's first look (its service had just been set up, 3 Dec 2026 on
    /// agents-presence): the problem clears as soon as it answers, and the node takes back what it kept. A failure is
    /// never remembered past the next look.
    #[tokio::test]
    async fn a_keeper_that_starts_late_is_taken_up_when_it_answers() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        // Its service is set up (so it's needed), but it isn't listening yet.
        let file = service_file(&home);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "x").unwrap();
        let backs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let b = backs.clone();
        let watcher = tokio::spawn(watch(home.clone(), Duration::from_millis(100), move || {
            let b = b.clone();
            async move {
                b.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }));
        for _ in 0..200 {
            if problem().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(problem().is_some(), "not answering: a problem");
        let h = home.clone();
        let keeper = tokio::spawn(async move { run(&h).await });
        for _ in 0..400 {
            if problem().is_none() && backs.load(std::sync::atomic::Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(problem().is_none(), "answering now: no problem");
        assert_eq!(backs.load(std::sync::atomic::Ordering::SeqCst), 1, "what it kept is taken back once");
        watcher.abort();
        keeper.abort();
    }

    #[test]
    fn templates_fill_every_placeholder() {
        for t in [PLIST, UNIT] {
            let out = render(t, Path::new("/opt/fl/fleetlayer-node"), "/usr/bin:/bin", Path::new("/tmp/k.log"));
            assert!(!out.contains("{{"), "{out}");
            assert!(out.contains("/opt/fl/fleetlayer-node") && out.contains("keeper") && out.contains("/usr/bin:/bin"));
        }
    }
}
