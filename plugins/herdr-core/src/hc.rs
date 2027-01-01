//! herdr-core, in its own terms: its API over the core's Unix socket, JSON-RPC 2.0 with one message per line (plain
//! mode). Every method and field used here is in herdr-core's published interface (`hc schema`, the OpenRPC document,
//! and its API notes on connecting, events and status).
//!
//! herdr-core's model: a core holds terminals (`t7`), each running one program, and the terminals of the machines it
//! added (`box/t7`). Fleetlayer's session is one agent running in one of this machine's terminals.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fleetlayer_protocol::ext::Status;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// The label every terminal Fleetlayer starts carries, with the tab's name as its value. herdr-core never reads it.
pub const TAB_LABEL: &str = "fleetlayer.tab";

/// Agent programs this plugin recognises in a terminal, by the foreground program's name (or the `app` it reports with
/// OSC 7501). Anything else in a terminal (a shell, an editor, a build) isn't a session.
const HARNESSES: &[&str] =
    &["claude", "codex", "opencode", "pi", "gemini", "crush", "amp", "cursor-agent", "goose", "aider", "droid"];

/// Programs that run a script named by their next argument: the agent is the script (`node …/codex.js`).
const INTERPRETERS: &[&str] = &["node", "bun", "deno", "python", "python3"];

/// How long an ordinary call may take.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);

/// The herdr-core to talk to: its socket.
#[derive(Debug, Clone)]
pub struct Core {
    pub socket: PathBuf,
}

/// What a call can fail with.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// The terminal isn't there (or has finished).
    NotHere(String),
    /// The program waits on a person, so herdr-core refused to type into it.
    Blocked(String),
    /// No core answers at the socket: it isn't running. A normal state, not a failure.
    NoCore(String),
    /// Anything else, as a sentence.
    Other(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::NotHere(m) | Failure::Blocked(m) | Failure::NoCore(m) | Failure::Other(m) => m,
        }
    }
}

/// A JSON-RPC error from the core, sorted by its stable `kind`.
pub fn classify(error: &Value) -> Failure {
    let message = error.get("message").and_then(Value::as_str).unwrap_or("herdr-core refused").to_string();
    match error.pointer("/data/kind").and_then(Value::as_str) {
        Some("not_found" | "finished" | "machine_unknown") => Failure::NotHere(message),
        Some("blocked") => Failure::Blocked(message),
        _ => Failure::Other(message),
    }
}

impl Core {
    /// A new connection, in plain mode.
    pub async fn connect(&self) -> Result<UnixStream, Failure> {
        UnixStream::connect(&self.socket).await.map_err(|e| {
            let at = self.socket.display();
            match e.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
                    Failure::NoCore(format!("no herdr-core is listening at {at}"))
                }
                _ => Failure::Other(format!("connecting to herdr-core at {at}: {e}")),
            }
        })
    }

    /// One request on a connection of its own, answered within [`CALL_TIMEOUT`].
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, Failure> {
        self.call_within(method, params, CALL_TIMEOUT).await
    }

    pub async fn call_within(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, Failure> {
        let mut conn = self.connect().await?;
        let exchange = async {
            let (r, mut w) = conn.split();
            let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            w.write_all(format!("{request}\n").as_bytes()).await?;
            let mut lines = BufReader::new(r).lines();
            while let Some(line) = lines.next_line().await? {
                let v: Value = serde_json::from_str(&line).unwrap_or_default();
                if v.get("id") == Some(&json!(1)) {
                    return Ok::<_, std::io::Error>(Some(v));
                }
            }
            Ok(None)
        };
        let answer = match tokio::time::timeout(timeout, exchange).await {
            Ok(Ok(Some(v))) => v,
            Ok(Ok(None)) => return Err(Failure::Other(format!("herdr-core closed the connection during {method}"))),
            Ok(Err(e)) => return Err(Failure::Other(format!("{method}: {e}"))),
            Err(_) => return Err(Failure::Other(format!("herdr-core didn't answer {method} within {timeout:?}"))),
        };
        match (answer.get("result"), answer.get("error")) {
            (_, Some(e)) => Err(classify(e)),
            (Some(r), None) => Ok(r.clone()),
            (None, None) => Ok(Value::Null),
        }
    }

    /// Every live terminal, here and on the machines this core added, as herdr-core records them.
    pub async fn list(&self) -> Result<Vec<Value>, Failure> {
        let v = self.call("terminal.list", json!({})).await?;
        Ok(v.get("terminals").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// `events.subscribe` on a connection of its own: the snapshot, then the stream that follows it.
    pub async fn subscribe(&self) -> Result<(u64, Vec<Value>, Events), Failure> {
        let mut conn = self.connect().await?;
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "events.subscribe", "params": {}});
        conn.write_all(format!("{request}\n").as_bytes())
            .await
            .map_err(|e| Failure::Other(format!("events.subscribe: {e}")))?;
        let mut lines = BufReader::new(conn).lines();
        let reply = tokio::time::timeout(CALL_TIMEOUT, async {
            while let Some(line) = lines.next_line().await? {
                let v: Value = serde_json::from_str(&line).unwrap_or_default();
                if v.get("id") == Some(&json!(1)) {
                    return Ok::<_, std::io::Error>(Some(v));
                }
            }
            Ok(None)
        })
        .await;
        let reply = match reply {
            Ok(Ok(Some(v))) => v,
            Ok(Ok(None)) => return Err(Failure::Other("herdr-core closed the event stream at once".into())),
            Ok(Err(e)) => return Err(Failure::Other(format!("events.subscribe: {e}"))),
            Err(_) => return Err(Failure::Other("herdr-core didn't answer events.subscribe".into())),
        };
        if let Some(e) = reply.get("error") {
            return Err(classify(e));
        }
        let r = reply.get("result").cloned().unwrap_or_default();
        let seq = r.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let terminals = r.get("terminals").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok((seq, terminals, Events { lines }))
    }
}

/// herdr-core's socket: `socket` from the plugin's config, else `HC_SOCKET`, else the `socket` setting in herdr-core's
/// config file, else its default place for the session (`HC_SESSION`, else `default`): under `$XDG_RUNTIME_DIR`, else
/// `/run/user/<uid>` when that exists, else the session's state folder.
pub fn socket_path(home: &Path, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(s) = env("HC_SOCKET").filter(|s| !s.is_empty()) {
        return PathBuf::from(s);
    }
    let config_home =
        env("XDG_CONFIG_HOME").filter(|d| !d.is_empty()).map_or_else(|| home.join(".config"), PathBuf::from);
    let config = std::fs::read_to_string(config_home.join("herdr-core/config.toml")).unwrap_or_default();
    if let Some(s) = config_socket(&config) {
        return crate::expand_home(home, PathBuf::from(s));
    }
    let session = env("HC_SESSION").filter(|s| !s.is_empty()).unwrap_or_else(|| "default".into());
    let file = format!("{session}.sock");
    if let Some(run) = env("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(run).join("herdr-core").join(file);
    }
    if let Some(run) = user_runtime_dir().filter(|d| d.is_dir()) {
        return run.join("herdr-core").join(file);
    }
    let state =
        env("XDG_STATE_HOME").filter(|d| !d.is_empty()).map_or_else(|| home.join(".local/state"), PathBuf::from);
    state.join("herdr-core").join(&session).join(file)
}

/// `/run/user/<uid>`, where there's a `/proc` to learn the uid from (Linux).
fn user_runtime_dir() -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    Some(PathBuf::from(format!("/run/user/{uid}")))
}

/// A top-level `socket = "…"` in herdr-core's config.toml (before any `[table]`).
pub fn config_socket(toml: &str) -> Option<String> {
    for line in toml.lines().map(str::trim) {
        if line.starts_with('[') {
            return None;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if key.trim() != "socket" {
            continue;
        }
        let value = value.split(" #").next().unwrap_or_default().trim();
        let inner = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))?;
        return (!inner.is_empty()).then(|| inner.to_string());
    }
    None
}

// ---------------------------------------------------------------- what herdr-core answers

/// A terminal record, as much of it as this plugin reads.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct Terminal {
    pub address: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub foreground: Option<Foreground>,
    #[serde(default)]
    pub status: Option<Record>,
    #[serde(default)]
    pub records: BTreeMap<String, Record>,
    #[serde(default)]
    pub status_ms: Option<i64>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
}

impl Terminal {
    pub fn from_value(v: &Value) -> Option<Terminal> {
        serde_json::from_value(v.clone()).ok()
    }

    /// On this machine: not a terminal on a machine this core added (`box/t7`).
    pub fn is_local(&self) -> bool {
        !self.address.contains('/')
    }
}

/// What runs in a terminal now: its foreground process group's leader.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct Foreground {
    #[serde(default)]
    pub pid: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub cwd: String,
}

/// One OSC 7501 record: the program's own words.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub app: String,
}

fn base(p: &str) -> String {
    let name = Path::new(p).file_name().map_or_else(|| p.to_string(), |n| n.to_string_lossy().into_owned());
    let name = [".mjs", ".cjs", ".js", ".py"]
        .iter()
        .fold(name, |n, ext| n.strip_suffix(ext).map_or(n.clone(), str::to_string));
    match name.to_ascii_lowercase().as_str() {
        "claude-code" | "claude code" => "claude".into(),
        n => n.to_string(),
    }
}

/// Shells: an agent that exited back to one may leave its last status report behind, which doesn't make the shell an
/// agent.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu", "pwsh", "elvish", "xonsh"];

/// The agent a terminal runs: its foreground program (the script, for an interpreter) when that's an agent, else the
/// app its root status record names, unless a shell is in the foreground.
pub fn harness(t: &Terminal) -> Option<String> {
    let known = |n: String| HARNESSES.contains(&n.as_str()).then_some(n);
    if let Some(fg) = &t.foreground {
        let first = fg.argv.first().map_or_else(|| base(&fg.name), |a| base(a.trim_start_matches('-')));
        if SHELLS.contains(&first.as_str()) {
            return None;
        }
        let program = match fg.argv.as_slice() {
            [first, script, ..] if INTERPRETERS.contains(&base(first).as_str()) => Some(base(script)),
            [first, ..] => Some(base(first)),
            [] => None,
        };
        if let Some(h) = program.and_then(known).or_else(|| known(base(&fg.name))) {
            return Some(h);
        }
    }
    t.status.as_ref().map(|r| base(&r.app)).and_then(known)
}

/// A terminal's status from its records: blocked anywhere wins (a person is needed), then the root record's word.
/// `error` is a finished turn that failed, so it reads as `done`; a word herdr-core's programs add later is unknown.
pub fn status(t: &Terminal) -> Status {
    let mut every = t.status.iter().chain(t.records.values());
    if every.any(|r| r.state == "blocked") {
        return Status::Blocked;
    }
    let word = match &t.status {
        Some(root) => root.state.as_str(),
        None if t.records.values().any(|r| r.state == "working") => "working",
        None => "",
    };
    match word {
        "idle" => Status::Idle,
        "working" => Status::Working,
        "done" | "error" => Status::Done,
        _ => Status::Unknown,
    }
}

/// A title as a tab name: trimmed, without one leading status glyph followed by a space (`✳ `, a spinner frame).
pub fn clean_title(title: &str) -> Option<String> {
    let t = title.trim();
    let t = match t.split_once(' ') {
        Some((glyph, rest))
            if glyph.chars().count() == 1 && glyph.chars().all(|c| !c.is_ascii() && !c.is_alphanumeric()) =>
        {
            rest.trim()
        }
        _ => t,
    };
    (!t.is_empty()).then(|| t.to_string())
}

/// One agent in one of this machine's terminals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub address: String,
    pub harness: String,
    /// The harness's own session ID, when it's known (Claude Code's, from its session registry).
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub status: Status,
    pub status_changed_at: Option<Timestamp>,
    pub tab: String,
}

/// The agent a live terminal of this machine runs, or None (a shell, a build, a finished terminal, another machine's).
pub fn agent(t: &Terminal, regs: &[Registration]) -> Option<Agent> {
    if t.state != "live" || !t.is_local() {
        return None;
    }
    let harness = harness(t)?;
    let cwd = t.foreground.as_ref().map(|f| f.cwd.clone()).filter(|c| !c.is_empty());
    Some(Agent {
        address: t.address.clone(),
        session_id: claude_session(&harness, t, regs),
        cwd: cwd.or_else(|| Some(t.cwd.clone()).filter(|c| !c.is_empty())),
        status: status(t),
        status_changed_at: t.status_ms.and_then(|ms| Timestamp::from_millisecond(ms).ok()),
        tab: tab_name(t),
        harness,
    })
}

/// The session's name in the fleet: the tab Fleetlayer opened it as, else the terminal's name, else the title the
/// agent gave it, else its address.
pub fn tab_name(t: &Terminal) -> String {
    let given = |s: &Option<String>| s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    given(&t.labels.get(TAB_LABEL).cloned())
        .or_else(|| given(&t.name))
        .or_else(|| clean_title(&t.title))
        .unwrap_or_else(|| t.address.clone())
}

// ---------------------------------------------------------------- Claude Code's session registry

pub use fleetlayer_plugin::claude::{Registration, registrations as claude_registrations};

/// Claude Code registers every interactive session in `<claude dir>/sessions/<pid>.json`, with its process and its
/// session ID: the terminal's foreground program, or the program it started with.
pub fn claude_session(harness: &str, t: &Terminal, regs: &[Registration]) -> Option<String> {
    if harness != "claude" {
        return None;
    }
    let fg = t.foreground.as_ref().and_then(|f| u32::try_from(f.pid).ok());
    let r = regs.iter().find(|r| Some(r.pid) == fg || Some(r.pid) == t.pid)?;
    // A session that parked its conversation as a background job shows the job (sc-9354).
    let known = regs.iter().map(|r| r.session_id.as_str());
    Some(fleetlayer_plugin::claude::shown_session(&r.session_id, r.parked_job_id.as_deref(), known).to_string())
}

// ---------------------------------------------------------------- events

/// One notification on the event stream.
#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    /// A fact changed: `kind` is herdr-core's event type (`status`, `finished`, …).
    Event {
        seq: u64,
        kind: String,
        terminal: String,
        data: Value,
    },
    Heartbeat {
        seq: u64,
    },
    /// This subscriber fell behind: a fresh snapshot replaces what it had.
    Missed {
        seq: u64,
        terminals: Vec<Value>,
    },
    Other,
}

pub fn parse_note(line: &str) -> Note {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Note::Other };
    let p = v.get("params").cloned().unwrap_or_default();
    let seq = p.get("seq").and_then(Value::as_u64).unwrap_or(0);
    match v.get("method").and_then(Value::as_str) {
        Some("event") => match (p.get("type").and_then(Value::as_str), p.get("terminal").and_then(Value::as_str)) {
            (Some(kind), Some(terminal)) => Note::Event {
                seq,
                kind: kind.into(),
                terminal: terminal.into(),
                data: p.get("data").cloned().unwrap_or_default(),
            },
            _ => Note::Other,
        },
        Some("heartbeat") => Note::Heartbeat { seq },
        Some("missed") => {
            Note::Missed { seq, terminals: p.get("terminals").and_then(Value::as_array).cloned().unwrap_or_default() }
        }
        _ => Note::Other,
    }
}

/// Apply one event to a terminal's record (`None`: it isn't known), as herdr-core's API notes say to. Answers the
/// record after it, or None when the terminal went.
pub fn apply(record: Option<Value>, kind: &str, data: &Value) -> Option<Value> {
    let merge = |mut r: Value, extra: &[(&str, Value)]| {
        if let (Some(obj), Some(d)) = (r.as_object_mut(), data.as_object()) {
            for (k, v) in d {
                obj.insert(k.clone(), v.clone());
            }
            for (k, v) in extra {
                obj.insert((*k).to_string(), v.clone());
            }
        }
        r
    };
    match kind {
        "created" | "restarted" => Some(data.clone()),
        "removed" => None,
        "lost" => record.map(|r| merge(r, &[("pid", Value::Null), ("foreground", Value::Null)])),
        "finished" => record.map(|r| merge(r, &[("state", json!("finished")), ("foreground", Value::Null)])),
        "foreground" => record.map(|mut r| {
            r["foreground"] = data.clone();
            r
        }),
        "labels" => match data.get("record") {
            Some(whole) if !whole.is_null() => Some(whole.clone()),
            _ => record.map(|mut r| {
                r["labels"] = data.get("labels").cloned().unwrap_or_default();
                r
            }),
        },
        // status, title, size, keep, turn: their fields replace the record's.
        _ => record.map(|r| merge(r, &[])),
    }
}

/// A running event stream.
pub struct Events {
    lines: tokio::io::Lines<BufReader<UnixStream>>,
}

impl Events {
    /// The next notification; None when the stream ended (the core stopped or restarted).
    pub async fn next(&mut self) -> std::io::Result<Option<Note>> {
        Ok(self.lines.next_line().await?.map(|l| parse_note(&l)))
    }
}
