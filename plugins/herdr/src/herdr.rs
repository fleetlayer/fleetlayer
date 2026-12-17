//! herdr's CLI and socket, in herdr's own terms: `agent list`, `tab list`, the `events.subscribe` stream, `tab create`,
//! `tab close`, `agent send-keys` and `agent prompt`. Commands run through herdr's CLI (argv, never a shell). The client
//! contract this follows is in herdr's socket-api docs ("Client contract").
//!
//! First written for Quietdeck (`quietdeck-node/src/orchestrator/herdr.rs`) by the same author, and changed here to
//! speak Fleetlayer's types.

use std::path::{Path, PathBuf};

use fleetlayer_plugin::claude::shown_session;
use fleetlayer_protocol::ext::{self, How, OpenSession, Status};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Deserialize)]
struct Envelope<T> {
    result: T,
}

#[derive(Debug, Deserialize)]
pub struct AgentList {
    agents: Vec<Agent>,
}

#[derive(Debug, Deserialize)]
pub struct Agent {
    agent: Option<String>,
    agent_session: Option<AgentSession>,
    agent_status: Option<String>,
    cwd: Option<String>,
    pane_id: String,
    tab_id: Option<String>,
    workspace_id: Option<String>,
    state_changed_at_unix_ms: Option<i64>,
    /// Newer herdr puts the tab's label on the agent record.
    tab_label: Option<String>,
    /// The pane's metadata tokens: `group` is the project heading it's shown under ([`GROUP_TOKEN`]).
    #[serde(default)]
    tokens: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct AgentSession {
    #[serde(default)]
    kind: Option<String>,
    value: Option<String>,
}

impl AgentSession {
    fn id(self) -> Option<String> {
        session_id(self.kind.as_deref(), self.value?)
    }
}

/// The harness's own session ID from herdr's session reference. Most integrations report the ID (`kind: "id"`); pi's
/// and oh-my-pi's report the session file (`kind: "path"`, `…/2026-11-28T09-27-20-352Z_<id>.jsonl`), whose name ends
/// in the ID, so the session keeps one ID whoever lists it and `pi --session <id>` resumes it.
fn session_id(kind: Option<&str>, value: String) -> Option<String> {
    if kind != Some("path") {
        return Some(value);
    }
    let name = value.rsplit('/').next()?;
    let stem = name.strip_suffix(".jsonl").unwrap_or(name);
    Some(stem.rsplit_once('_').map_or(stem, |(_, id)| id).to_string()).filter(|id| !id.is_empty())
}

#[derive(Debug, Deserialize)]
pub struct TabList {
    tabs: Vec<Tab>,
}

#[derive(Debug, Deserialize)]
struct Tab {
    tab_id: String,
    label: Option<String>,
    #[serde(default)]
    pane_count: Option<u32>,
    #[serde(default)]
    agent_status: Option<String>,
}

/// Why a new tab can't take the name `label`: a tab of that name is open already. A resumed session's tab is named
/// as before, so this is mostly its old tab, left open with a shell after its agent ended, where herdr can start the
/// agent again by itself, beside the resumed one, both on one transcript (sc-8012). None when the name is free.
/// The refusal's text, and its data for a client to act on without reading the text: `{tab, contents, agentStatus,
/// panes}`, `contents` being `shell` (one pane, no agent: safe to close), `panes` (several, no agent) or `agent`.
pub fn name_taken(tabs: &TabList, label: &str) -> Option<(String, Value)> {
    let t = tabs.tabs.iter().find(|t| t.label.as_deref() == Some(label))?;
    let (contents, what) = match (t.agent_status.as_deref(), t.pane_count) {
        (None | Some("unknown"), Some(1) | None) => ("shell", "a shell with no agent running".to_string()),
        (None | Some("unknown"), Some(n)) => ("panes", format!("{n} panes, no agent running")),
        (Some(s), _) => ("agent", format!("an agent there is {s}")),
    };
    let text = format!(
        "a tab named {label} is open in herdr already ({}: {what}). An agent that ran there before can be started \
         again in it, beside a new one, so close it first (herdr tab close {}) and try again",
        t.tab_id, t.tab_id
    );
    let data = serde_json::json!({"tab": t.tab_id, "contents": contents,
        "agentStatus": t.agent_status.as_deref().unwrap_or("unknown"), "panes": t.pane_count});
    Some((text, data))
}

/// The pane metadata token herdr shows a session's group under (a heading in its sidebar, in builds that draw them;
/// any herdr keeps it). Free text, one spelling per group.
pub const GROUP_TOKEN: &str = "group";

/// Whether this herdr takes pane metadata tokens (`pane report-metadata --token`), so a group can be set at all.
/// The agent kinds herdr starts by name (`herdr agent start --kind`), from its own help, so they follow its version.
/// None when it can't say (an older herdr, or it isn't there): starts then name only what a harness plugin offers.
pub async fn agent_kinds(herdr: &str) -> Vec<String> {
    match tokio::process::Command::new(herdr).args(["agent", "start", "--help"]).output().await {
        Ok(out) if out.status.success() => kinds_from_help(&String::from_utf8_lossy(&out.stdout)),
        _ => vec![],
    }
}

/// The `--kind` values in herdr's help: `[possible values: pi, claude, codex, …]`. Only plain names (letters, digits,
/// `-` and `_`): anything else in the list is left out.
pub fn kinds_from_help(help: &str) -> Vec<String> {
    let Some(start) = help.find("[possible values:") else { return vec![] };
    let rest = &help[start + "[possible values:".len()..];
    let Some(end) = rest.find(']') else { return vec![] };
    rest[..end]
        .split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty() && k.len() <= 64)
        .filter(|k| k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') && !k.starts_with('-'))
        .map(str::to_string)
        .collect()
}

pub async fn takes_tokens(herdr: &str) -> bool {
    match tokio::process::Command::new(herdr).args(["pane", "report-metadata", "--help"]).output().await {
        Ok(out) => out.status.success() && String::from_utf8_lossy(&out.stdout).contains("--token"),
        Err(_) => false,
    }
}

/// Show `pane` under `group` (None: under no group, herdr's "other"), as Fleetlayer. herdr's CLI wants the pane before
/// the options; an unchanged value is a no-op there (no event).
pub async fn set_group(herdr: &str, pane: &str, group: Option<&str>) -> anyhow::Result<()> {
    let mut args =
        vec!["pane".to_string(), "report-metadata".into(), pane.into(), "--source".into(), "fleetlayer".into()];
    match group {
        Some(g) => args.extend(["--token".into(), format!("{GROUP_TOKEN}={g}")]),
        None => args.extend(["--clear-token".into(), GROUP_TOKEN.into()]),
    }
    let out = tokio::process::Command::new(herdr)
        .args(&args)
        .output()
        .await
        .map_err(|e| anyhow::anyhow!(spawn_error(herdr, &e)))?;
    if !out.status.success() {
        anyhow::bail!("herdr {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// The group `pane` shows under right now (its `group` token, read fresh with `pane get`), to check before changing it.
pub async fn pane_group(herdr: &str, pane: &str) -> anyhow::Result<Option<String>> {
    let v: Value = run_json(herdr, &["pane", "get", pane]).await?;
    Ok(group_token(&v["result"]["pane"]))
}

/// A pane's `group` token, trimmed; none when it's missing or blank.
fn group_token(pane: &Value) -> Option<String> {
    pane["tokens"][GROUP_TOKEN].as_str().map(str::trim).filter(|g| !g.is_empty()).map(str::to_string)
}

/// herdr's tabs.
pub async fn tabs(herdr: &str) -> anyhow::Result<TabList> {
    run_json(herdr, &["tab", "list"]).await
}

/// One agent session as herdr shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The harness's own session ID; None while it's starting, or when herdr can't read it.
    pub session_id: Option<String>,
    pub harness: String,
    pub pane: String,
    pub tab_id: Option<String>,
    pub tab: Option<String>,
    pub workspace: Option<String>,
    /// Its place in herdr's own order: tabs as `tab list` gives them, panes of one tab as `agent list` does.
    pub order: u32,
    pub cwd: Option<String>,
    pub status: Status,
    pub status_changed_at: Timestamp,
    /// The group (project heading) its pane shows under: the `group` token, set by Fleetlayer or from herdr's menu.
    pub group: Option<String>,
}

/// Why herdr couldn't be run, as a sentence: a missing program says how to point the plugin at it.
pub fn spawn_error(herdr: &str, e: &std::io::Error) -> String {
    if e.kind() != std::io::ErrorKind::NotFound {
        return format!("running {herdr}: {e}");
    }
    let fix = "give the herdr plugin `config: { program: <full path to herdr> }` in node.yaml";
    if herdr.contains('/') {
        format!("there's no herdr at {herdr}: {fix}")
    } else {
        let path = std::env::var("PATH").unwrap_or_default();
        format!("{herdr} isn't on the node's PATH ({path}): {fix}")
    }
}

async fn run_json<T: serde::de::DeserializeOwned>(herdr: &str, args: &[&str]) -> anyhow::Result<T> {
    let out = tokio::process::Command::new(herdr)
        .args(args)
        .output()
        .await
        .map_err(|e| anyhow::anyhow!(spawn_error(herdr, &e)))?;
    if !out.status.success() {
        anyhow::bail!("herdr {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    let env: Envelope<T> =
        serde_json::from_slice(&out.stdout).map_err(|e| anyhow::anyhow!("reading herdr {}: {e}", args.join(" ")))?;
    Ok(env.result)
}

pub fn parse_status(s: Option<&str>) -> Status {
    match s {
        Some("idle") => Status::Idle,
        Some("done") => Status::Done,
        Some("working") => Status::Working,
        Some("blocked") => Status::Blocked,
        _ => Status::Unknown,
    }
}

/// What a pane's foreground said about the session herdr reported for it: pane → (the reported session, the session
/// the pane shows instead, if another). Checked once per pane and reported session, not on every snapshot.
pub type Checked = std::collections::HashMap<String, (String, Option<String>)>;

/// Every agent herdr runs on this machine. Panes that run no agent (a shell) are left out. `claude_sessions` is Claude
/// Code's session registry, which corrects a pane another Claude Code session took over ([`shown_instead`]); `checked`
/// keeps what each pane's foreground said, so each pane is asked once per session herdr reports for it.
pub async fn snapshot(herdr: &str, claude_sessions: &Path, checked: &mut Checked) -> anyhow::Result<Vec<Session>> {
    let agents: AgentList = run_json(herdr, &["agent", "list"]).await?;
    let tabs: TabList = run_json(herdr, &["tab", "list"]).await.unwrap_or(TabList { tabs: vec![] });
    let mut sessions = join(agents, tabs);
    let regs = claude_registrations(claude_sessions).await;
    checked.retain(|pane, _| sessions.iter().any(|s| s.pane == *pane));
    for s in &mut sessions {
        let Some(id) = s.session_id.clone() else {
            // herdr couldn't read the ID: a Claude Code session with a config folder of its own (CLAUDE_CONFIG_DIR),
            // whose transcripts herdr doesn't look in. Named from the registry by the process in its foreground, so
            // it isn't listed twice, once by its ID from its hooks and once as a bare pane (sc-11687). Only a session
            // registered where this plugin reads (`claude_sessions`): its folder's `sessions/` linked to the default
            // one, as such a folder usually is to share the registry.
            if s.harness == "claude" && !regs.is_empty() {
                s.session_id = unnamed(herdr, &s.pane, &regs, checked).await;
            }
            continue;
        };
        if let Some(job) = parked_job(&regs, &id) {
            s.session_id = Some(job);
            continue;
        }
        // No Claude Code session on this machine: nothing could have taken a pane over.
        if regs.is_empty() || is_parked_job(&regs, &id) {
            continue;
        }
        let instead = match checked.get(&s.pane) {
            Some((reported, instead)) if *reported == id => instead.clone(),
            _ => {
                let instead = shown_instead(&regs, &foreground_pids(herdr, &s.pane).await, &id);
                // An ID the registry doesn't know yet may be the pane's own session under its new ID (after `/clear`,
                // herdr can hear it before Claude Code rewrites its registry): asked again on the next snapshot.
                if instead.is_none() || is_registered(&regs, &id) {
                    checked.insert(s.pane.clone(), (id.clone(), instead.clone()));
                }
                instead
            }
        };
        if let Some(own) = instead {
            s.session_id = Some(own);
        }
    }
    Ok(sessions)
}

/// The Claude Code session in the foreground of `pane`, which herdr reported with no ID, asked once for each set of
/// registered sessions (a new one, or one renewed by `/clear`, asks again).
async fn unnamed(herdr: &str, pane: &str, regs: &[Registration], checked: &mut Checked) -> Option<String> {
    let key = unnamed_key(regs);
    if let Some((k, found)) = checked.get(pane)
        && *k == key
    {
        return found.clone();
    }
    let foreground = foreground_pids(herdr, pane).await;
    let found = own_session(regs, &foreground, "");
    // No foreground to go by (herdr restarting, process-info timing out) isn't an answer: asked again next time, not
    // kept until the registry changes.
    if !foreground.is_empty() {
        checked.insert(pane.to_string(), (key, found.clone()));
    }
    found
}

/// What [`unnamed`] keeps its answer under: the registered sessions, so it asks again when they change. Never a
/// session ID, so it can't be mistaken for one herdr reported.
fn unnamed_key(regs: &[Registration]) -> String {
    let mut ids: Vec<&str> = regs.iter().map(|r| r.session_id.as_str()).collect();
    ids.sort_unstable();
    format!("?{}", ids.join(","))
}

// ---------------------------------------------------------------- Claude Code's background sessions

/// One entry of Claude Code's session registry (`<claude dir>/sessions/<pid>.json`): its process, its session ID, and
/// its kind (`interactive`, or `bg` for a background session, which runs in no terminal of its own).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registration {
    pub pid: u32,
    pub session_id: String,
    #[serde(default)]
    pub kind: Option<String>,
    /// The background job this session parked its conversation as (the first characters of the job's session ID).
    #[serde(default)]
    pub parked_job_id: Option<String>,
}

/// Claude Code's directory: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn claude_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home.join(".claude"))
}

/// Every session in Claude Code's registry. A file that isn't one (a `.key` beside it, a half-written file) is skipped.
pub async fn claude_registrations(dir: &Path) -> Vec<Registration> {
    let mut out = vec![];
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else { return out };
    while let Ok(Some(e)) = entries.next_entry().await {
        if e.path().extension().is_none_or(|x| x != "json") {
            continue;
        }
        if let Ok(text) = tokio::fs::read(e.path()).await
            && let Ok(r) = serde_json::from_slice::<Registration>(&text)
        {
            out.push(r);
        }
    }
    out
}

/// Whether `id` is a Claude Code background session. One started from a herdr pane (Claude Code's background jobs,
/// `claude --bg`) inherits the pane's `HERDR_PANE_ID`, so its hooks report it as the pane's agent and herdr's
/// `agent_session` names it in place of the session the person sees there (sc-9125).
pub fn is_background(regs: &[Registration], id: &str) -> bool {
    regs.iter().any(|r| r.session_id == id && r.kind.as_deref() == Some("bg"))
}

/// The session a pane really shows: the Claude Code session, not a background one, whose process is in the pane's
/// foreground; or the background job that session parked its conversation as, which the pane shows instead (sc-9354).
/// `reported` is the ID herdr has for the pane, which may be that job's.
pub fn own_session(regs: &[Registration], foreground: &[u32], reported: &str) -> Option<String> {
    let own = regs.iter().find(|r| foreground.contains(&r.pid) && r.kind.as_deref() != Some("bg"))?;
    let known = regs.iter().map(|r| r.session_id.as_str()).chain([reported]);
    Some(shown_session(&own.session_id, own.parked_job_id.as_deref(), known).to_string())
}

/// Whether Claude Code's registry has a running session `id`.
pub fn is_registered(regs: &[Registration], id: &str) -> bool {
    regs.iter().any(|r| r.session_id == id)
}

/// The session a pane shows when herdr reports `reported` for it but that isn't the Claude Code session in the pane's
/// foreground. Herdr names whichever process last reported from the pane, and every process started there inherits
/// its `HERDR_PANE_ID`: a background session (sc-9125), or a `claude` an agent started from its own shell, which runs
/// in a process group of its own (sc-11054). `None` when `reported` is the pane's own, or when the foreground has no
/// Claude Code session to go by (another harness, a herdr without `pane process-info`).
pub fn shown_instead(regs: &[Registration], foreground: &[u32], reported: &str) -> Option<String> {
    if is_parked_job(regs, reported) {
        return None;
    }
    own_session(regs, foreground, reported).filter(|own| own != reported)
}

/// The job a Claude Code session `id` parked its conversation as, when it did and the job's ID is known: the session
/// a pane herdr names `id` shows now (sc-9354).
pub fn parked_job(regs: &[Registration], id: &str) -> Option<String> {
    let r = regs.iter().find(|r| r.session_id == id && r.kind.as_deref() != Some("bg") && r.parked_job_id.is_some())?;
    let job = shown_session(id, r.parked_job_id.as_deref(), regs.iter().map(|r| r.session_id.as_str()));
    (job != id).then(|| job.to_string())
}

/// Whether `id` is a job some session parked its conversation as: the pane of the session that parked it shows it,
/// so it isn't a background session that took that pane over.
pub fn is_parked_job(regs: &[Registration], id: &str) -> bool {
    regs.iter().any(|r| {
        r.session_id != id
            && r.parked_job_id.as_deref().map(str::trim).is_some_and(|p| !p.is_empty() && id.starts_with(p))
    })
}

/// The processes in a pane's foreground (`pane process-info`, stock herdr 0.9.5 and later): its process group and each
/// process in it. Empty from a herdr without the command, or for a pane that's gone.
pub async fn foreground_pids(herdr: &str, pane: &str) -> Vec<u32> {
    match run_json::<Value>(herdr, &["pane", "process-info", "--pane", pane]).await {
        Ok(v) => pids_of(&v),
        Err(_) => vec![],
    }
}

fn pids_of(v: &Value) -> Vec<u32> {
    let info = v.get("process_info").unwrap_or(v);
    let as_pid = |p: &Value| p.as_u64().and_then(|n| u32::try_from(n).ok());
    let mut pids: Vec<u32> =
        info["foreground_processes"].as_array().into_iter().flatten().filter_map(|p| as_pid(&p["pid"])).collect();
    pids.extend(as_pid(&info["foreground_process_group_id"]));
    pids
}

fn harness(agent: Option<&str>) -> Option<String> {
    match agent {
        None | Some("") | Some("shell") => None,
        Some(a) => Some(a.to_string()),
    }
}

pub fn join(agents: AgentList, tabs: TabList) -> Vec<Session> {
    let mut sessions: Vec<Session> = agents
        .agents
        .into_iter()
        .filter_map(|a| {
            let harness = harness(a.agent.as_deref())?;
            let tab = a.tab_label.or_else(|| {
                let id = a.tab_id.as_deref()?;
                tabs.tabs.iter().find(|t| t.tab_id == id).and_then(|t| t.label.clone())
            });
            Some(Session {
                session_id: a.agent_session.and_then(AgentSession::id),
                harness,
                pane: a.pane_id,
                tab_id: a.tab_id,
                tab,
                workspace: a.workspace_id,
                order: 0,
                cwd: a.cwd,
                status: parse_status(a.agent_status.as_deref()),
                status_changed_at: a
                    .state_changed_at_unix_ms
                    .and_then(|ms| Timestamp::from_millisecond(ms).ok())
                    .unwrap_or_else(Timestamp::now),
                group: a
                    .tokens
                    .get(GROUP_TOKEN)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|g| !g.is_empty())
                    .map(str::to_string),
            })
        })
        .collect();
    // A tab herdr didn't list goes after the listed ones, in the order the agents came.
    let place = |s: &Session| {
        s.tab_id.as_deref().and_then(|id| tabs.tabs.iter().position(|t| t.tab_id == id)).unwrap_or(usize::MAX)
    };
    let mut by_place: Vec<usize> = (0..sessions.len()).collect();
    by_place.sort_by_key(|&i| (place(&sessions[i]), i));
    for (order, i) in by_place.into_iter().enumerate() {
        sessions[i].order = order as u32;
    }
    sessions
}

/// herdr's link that focuses a tab and brings its terminal forward, on this machine's herdr or a saved one.
pub fn open_url(machine: &str, tab: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("machine", machine)
        .append_pair("tab", tab)
        .finish();
    // A literal + is already %2B, so every + left stands for a space.
    format!("herdr://open?{}", query.replace('+', "%20"))
}

/// The auto-continue message herdr's config.toml sets, if any (`[session.auto_continue] message`).
pub fn auto_continue_message(home: &Path) -> Option<String> {
    let dir = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let text = std::fs::read_to_string(dir.join("herdr/config.toml")).ok()?;
    auto_continue_from(&text)
}

fn auto_continue_from(toml_text: &str) -> Option<String> {
    let table: toml::Table = toml::from_str(toml_text).ok()?;
    table.get("session")?.get("auto_continue")?.get("message")?.as_str().map(str::to_string)
}

// ---------------------------------------------------------------- events

/// Status changes for every pane, the two close events, and the lifecycle events after which `agent list` reads
/// differently (a new agent, its session ID arriving, a rename or a move). A herdr that takes these streams every
/// pane's status change.
const SUBSCRIPTIONS: &[&str] = &[
    "pane.agent_status_changed",
    "tab.closed",
    "pane.agent_exited",
    "pane.agent_detected",
    "pane.updated",
    "pane.moved",
    "tab.renamed",
    "tab.moved",
];

/// For a herdr release that wants a pane for `pane.agent_status_changed` and has no `pane.agent_exited` (stock 0.9.5):
/// status changes arrive in `pane.updated` (each carries the pane's `agent_status`), an ended agent as `pane.exited` or
/// `pane.closed`.
const SUBSCRIPTIONS_STOCK: &[&str] = &[
    "tab.closed",
    "pane.agent_detected",
    "pane.updated",
    "pane.exited",
    "pane.closed",
    "pane.moved",
    "tab.created",
    "tab.renamed",
    "tab.moved",
];

/// One herdr event, in the plugin's terms.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Status {
        pane: String,
        status: Status,
    },
    /// A tab closed, with the sessions that were running in it: each by its ID, or `@<pane>` when it had none.
    TabClosed {
        sessions: Vec<String>,
    },
    AgentExited {
        pane: Option<String>,
        session: Option<String>,
        how: How,
    },
    Updated {
        pane: String,
        session: Option<String>,
        tab: Option<String>,
        cwd: Option<String>,
        /// The pane's agent status, when the event carries it (stock herdr reports status changes this way).
        status: Option<Status>,
        /// The pane's group, when the event carries its tokens: `Some(None)` for none.
        group: Option<Option<String>>,
    },
    /// Something `agent list` shows differently now.
    Changed,
    Other,
}

fn session_value(v: &Value) -> Option<String> {
    let s = v.get("agent_session")?;
    session_id(s.get("kind").and_then(Value::as_str), s.get("value")?.as_str()?.to_string())
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

// herdr names events with dots when subscribing and with underscores in some payloads; both are accepted.
pub fn parse_event(line: &str) -> Event {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Event::Other };
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    let name = v.get("event").and_then(Value::as_str).unwrap_or_default().replace('.', "_");
    match name.as_str() {
        "pane_agent_status_changed" => match str_field(&data, "pane_id") {
            Some(pane) => {
                Event::Status { pane, status: parse_status(data.get("agent_status").and_then(Value::as_str)) }
            }
            None => Event::Other,
        },
        // An agent with no session ID yet is the unnamed session `@<pane>`: it ended too.
        "tab_closed" => Event::TabClosed {
            sessions: data
                .get("agents")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|agent| {
                            session_value(agent).or_else(|| str_field(agent, "pane_id").map(|p| format!("@{p}")))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        "pane_closed" | "pane_exited" => {
            match str_field(&data, "pane_id").or_else(|| data.get("pane").and_then(|p| str_field(p, "pane_id"))) {
                Some(pane) => Event::AgentExited {
                    pane: Some(pane),
                    session: None,
                    how: How::AgentExited { final_status: None, terminal_closed: name == "pane_closed" },
                },
                None => Event::Changed,
            }
        }
        "pane_agent_exited" => Event::AgentExited {
            pane: str_field(&data, "pane_id"),
            session: session_value(&data),
            how: How::AgentExited {
                final_status: data.get("final_status").and_then(Value::as_str).map(|s| parse_status(Some(s))),
                terminal_closed: data.get("pane_exited").and_then(Value::as_bool).unwrap_or(false),
            },
        },
        "pane_updated" => {
            let pane = data.get("pane").cloned().unwrap_or(Value::Null);
            match str_field(&pane, "pane_id") {
                Some(id) => Event::Updated {
                    pane: id,
                    session: session_value(&pane),
                    tab: str_field(&pane, "tab_label"),
                    cwd: str_field(&pane, "cwd"),
                    status: pane.get("agent_status").and_then(Value::as_str).map(|s| parse_status(Some(s))),
                    group: pane.get("tokens").filter(|t| t.is_object()).map(|t| {
                        t.get(GROUP_TOKEN)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|g| !g.is_empty())
                            .map(str::to_string)
                    }),
                },
                None => Event::Changed,
            }
        }
        "pane_agent_detected" | "pane_moved" | "tab_renamed" | "tab_moved" | "tab_created" => Event::Changed,
        _ => Event::Other,
    }
}

/// herdr's API socket, as `herdr status server` reports it (it knows named sessions and dev builds).
async fn socket_path(herdr: &str) -> anyhow::Result<PathBuf> {
    let out = tokio::process::Command::new(herdr)
        .args(["status", "server"])
        .output()
        .await
        .map_err(|e| anyhow::anyhow!(spawn_error(herdr, &e)))?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|l| l.strip_prefix("socket:").map(|p| PathBuf::from(p.trim())))
        .filter(|_| text.lines().any(|l| l.trim() == "status: running"))
        .ok_or_else(|| anyhow::anyhow!("herdr isn't running"))
}

/// Why a subscription failed.
#[derive(Debug)]
pub enum SubscribeError {
    /// herdr runs but won't stream every pane's events (an older herdr).
    Refused(String),
    /// herdr isn't reachable now.
    Unreachable(String),
}

/// An open subscription.
pub struct Subscription {
    lines: tokio::io::Lines<BufReader<tokio::net::UnixStream>>,
}

impl Subscription {
    /// Every pane's events: the full set, else the set stock herdr takes.
    pub async fn open(herdr: &str) -> Result<Subscription, SubscribeError> {
        match Self::open_with(herdr, SUBSCRIPTIONS).await {
            Err(SubscribeError::Refused(why)) => {
                tracing::debug!("herdr refused the full subscription ({why}); trying the stock set");
                Self::open_with(herdr, SUBSCRIPTIONS_STOCK).await
            }
            other => other,
        }
    }

    async fn open_with(herdr: &str, types: &[&str]) -> Result<Subscription, SubscribeError> {
        let socket = socket_path(herdr).await.map_err(|e| SubscribeError::Unreachable(e.to_string()))?;
        let unreachable = |e: std::io::Error| SubscribeError::Unreachable(e.to_string());
        let mut stream = tokio::net::UnixStream::connect(&socket).await.map_err(unreachable)?;
        let subs: Vec<Value> = types.iter().map(|t| serde_json::json!({"type": t})).collect();
        let req = serde_json::json!({"id": "fleetlayer-herdr", "method": "events.subscribe",
            "params": {"subscriptions": subs}});
        stream.write_all(format!("{req}\n").as_bytes()).await.map_err(unreachable)?;
        let mut lines = BufReader::new(stream).lines();
        let first = lines
            .next_line()
            .await
            .map_err(unreachable)?
            .ok_or_else(|| SubscribeError::Unreachable("herdr hung up".into()))?;
        let v: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
        if v.pointer("/result/type").and_then(Value::as_str) == Some("subscription_started") {
            return Ok(Subscription { lines });
        }
        let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or(&first).to_string();
        Err(SubscribeError::Refused(msg))
    }

    /// The next event; None when herdr closed the stream (it stopped, restarted or handed off).
    pub async fn next(&mut self) -> std::io::Result<Option<Event>> {
        Ok(self.lines.next_line().await?.map(|l| parse_event(&l)))
    }
}

// ---------------------------------------------------------------- acting on sessions

/// What an action on a session can fail with.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// The session isn't running here.
    NotHere(String),
    /// Running, but waiting on a person, so it can't take input now.
    Busy(String),
    /// Anything else, as a sentence.
    Other(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::NotHere(m) | Failure::Busy(m) | Failure::Other(m) => m,
        }
    }
}

/// Whether this herdr's `tab create` takes `--agent` (0 not known yet, 1 yes, 2 no), learnt on the first open and
/// kept for as long as the plugin runs. herdr releases up to 0.9.5 don't take it: they open the tab, then start the
/// agent in it with `herdr agent start`.
static AGENT_FLAG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// What herdr prints for an option it doesn't know.
pub fn unknown_agent_option(stderr: &[u8]) -> bool {
    unknown_option(stderr, "--agent")
}

/// herdr refused an option it doesn't have (`unknown option: --env`).
pub fn unknown_option(stderr: &[u8], option: &str) -> bool {
    String::from_utf8_lossy(stderr).contains(&format!("unknown option: {option}"))
}

async fn herdr_output(herdr: &str, args: &[String]) -> Result<std::process::Output, String> {
    let run = tokio::process::Command::new(herdr).args(args).kill_on_drop(true).output();
    tokio::time::timeout(std::time::Duration::from_secs(120), run)
        .await
        .map_err(|_| "herdr didn't answer within two minutes".to_string())?
        .map_err(|e| spawn_error(herdr, &e))
}

/// What a Claude Code pane that never became ready shows, as a reason anyone can act on: its first-run setup, its
/// login screen, the folder trust question ([`fleetlayer_plugin::claude::waits_for_person`]) or its usage-limit menu.
/// None for anything else (the caller keeps herdr's own message).
pub fn why_not_ready(screen: &str, harness: &str) -> Option<String> {
    if harness != "claude" {
        return None;
    }
    if let Some(why) = fleetlayer_plugin::claude::waits_for_person(screen) {
        return Some(why);
    }
    if let Some(limit) = limit_menu(screen) {
        return Some(format!(
            "Claude Code stopped at its usage-limit menu ({limit}) and didn't get past it: the session's account is \
             full. The account rotator moves sessions to an account with room; answer the menu from the session's \
             page or in its tab (fleetlayer attach)"
        ));
    }
    // The menu a big old session reopens on (sc-13319), read loosely: a reworded one that `summary_menu` no longer
    // takes down still says what stopped the start.
    (screen.contains("Resume from summary") || screen.contains("Resume full session")).then(|| {
        "Claude Code stopped at its menu for resuming a long session (from a summary, or in full) and didn't get past \
         it: answer it in the tab (fleetlayer attach)"
            .into()
    })
}

/// The limit line of Claude Code's usage-limit menu (`You've hit your weekly limit · resets …`), when the screen shows
/// that menu (its first option `1. Stop and wait for limit to reset`, read off Claude Code 2.1.336).
pub fn limit_menu(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().map(|l| l.trim().trim_start_matches('⎿').trim()).collect();
    let menu = lines
        .iter()
        .rposition(|l| l.trim_start_matches('❯').trim().starts_with("1. Stop and wait for limit to reset"))?;
    lines[..menu].iter().rev().find(|l| l.starts_with("You've hit your") && l.contains("limit")).map(|l| l.to_string())
}

/// Whether the screen shows Claude Code's menu for resuming a big old session (sc-13319): "This session is 3d 12h old
/// and 330k tokens", then `❯ 1. Resume from summary (instant, recommended)`, `2. Resume full session as-is` and
/// `3. Don't ask again` (read off Claude Code 2.1.351).
pub fn summary_menu(screen: &str) -> bool {
    let options: Vec<&str> = screen.lines().map(|l| l.trim().trim_start_matches('❯').trim()).collect();
    options.iter().any(|l| l.starts_with("1. Resume from summary"))
        && options.iter().any(|l| l.starts_with("2. Resume full session"))
}

/// A menu a resumed Claude Code session can open on, which a start takes down by pressing 1, named for the log:
/// - the usage-limit menu its last turn ended at (sc-9372), stale once the account rotator has moved it or the limit
///   has reset. 1 is "Stop and wait": it waits for nothing, and the session just takes input again;
/// - the menu for a big old session (sc-13319). 1 is "Resume from summary", the cheaper choice Claude Code recommends.
pub fn resume_menu(screen: &str) -> Option<String> {
    if summary_menu(screen) {
        return Some("its menu for resuming a long session".into());
    }
    limit_menu(screen).map(|limit| format!("its usage-limit menu ({limit})"))
}

/// When a start stops at a [`resume_menu`] with its tab left open, press 1, and count the start as made once the menu
/// has gone and herdr lists the agent ready, within 25 seconds (inside the node's wait for the start). A session that
/// shows one menu after the other gets each pressed once. If the account is still full, the first prompt meets the
/// limit again, and that menu shows as a prompt to answer from anywhere. None when the start stopped anywhere else, or
/// didn't get past it.
async fn past_resume_menu(herdr: &str, harness: &str, stderr: &[u8]) -> Option<(String, Option<String>)> {
    if harness != "claude" {
        return None;
    }
    let v: Value = serde_json::from_slice(stderr).ok()?;
    let err = v.get("error")?;
    if err.get("tab_closed") == Some(&Value::Bool(true)) {
        return None;
    }
    let pane = err.get("pane_id")?.as_str()?.to_string();
    let tab = err.get("tab_id").and_then(Value::as_str).map(str::to_string);
    let mut shown = screen(herdr, &pane, 60, false).await.ok()?;
    resume_menu(&shown)?;
    let mut pressed: Vec<String> = vec![];
    for _ in 0..50 {
        match resume_menu(&shown) {
            // One not pressed yet: a second press of the same menu would answer whatever shows next.
            Some(menu) if !pressed.contains(&menu) => {
                tracing::info!(%pane, "a resumed session opened on {menu}: pressing 1");
                keys(herdr, &pane, &[ext::KeyStep::Key("1".into())]).await.ok()?;
                pressed.push(menu);
            }
            Some(_) => {}
            None => {
                if let Some(ready) = ready_anyway(herdr, harness, tab.as_deref(), Some(&pane)).await {
                    return Some(ready);
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        shown = screen(herdr, &pane, 60, false).await.ok()?;
    }
    None
}

/// herdr's answer when no herdr server runs (the person quit it): `server_not_running`.
pub fn server_not_running(error: &str) -> bool {
    error.contains("server_not_running") || error.contains("no herdr server is running")
}

/// herdr has no workspace to put a tab in (a herdr server that never had a window open).
fn no_workspace(stderr: &[u8]) -> bool {
    let t = String::from_utf8_lossy(stderr);
    t.contains("workspace_not_found") || t.contains("no active workspace")
}

/// Why a start failed, and the kind of screen its agent waits for a person at when that's why
/// (`fleetlayer_plugin::claude::FIRST_RUN` and the others), which its refusal gives in `data.screen` (sc-12890).
#[derive(Debug)]
pub struct OpenError {
    pub message: String,
    pub screen: Option<&'static str>,
}

impl From<String> for OpenError {
    fn from(message: String) -> Self {
        OpenError { message, screen: None }
    }
}

impl From<&str> for OpenError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// herdr's error for a start, with what its pane shows when that explains it ([`why_not_ready`]).
async fn start_error(herdr: &str, harness: &str, stderr: &[u8]) -> OpenError {
    let e = herdr_error(stderr);
    let pane = serde_json::from_slice::<Value>(stderr)
        .ok()
        .and_then(|v| v.pointer("/error/pane_id").and_then(Value::as_str).map(str::to_string));
    let Some(pane) = pane else { return e.into() };
    let shown = screen(herdr, &pane, 60, false).await.unwrap_or_default();
    let screen = (harness == "claude").then(|| fleetlayer_plugin::claude::waiting_screen(&shown)).flatten();
    match why_not_ready(&shown, harness) {
        // herdr leaves a start-up screen's tab open for the person on purpose.
        Some(why) if String::from_utf8_lossy(stderr).contains("agent_startup_screen") => {
            OpenError { message: format!("{why}. The tab is left open for it"), screen }
        }
        Some(why) => OpenError { message: why, screen },
        None => e.into(),
    }
}

/// Open a tab running the agent: answers once the agent takes input, with the new pane and the session ID if the
/// agent reported it already, or with herdr's own message for a start-up screen or a failed start (or what the pane
/// shows, when that says why: a first-run setup, a login screen). A herdr with no workspace gets one first. When herdr
/// stops waiting while the agent is still starting, the start waits on ([`ready_after_slow_start`]).
pub async fn create_tab(herdr: &str, open: &OpenSession) -> Result<(String, Option<String>), OpenError> {
    use std::sync::atomic::Ordering;
    let began = tokio::time::Instant::now();
    if AGENT_FLAG.load(Ordering::Relaxed) == 2 {
        return create_tab_then_start(herdr, open, began).await;
    }
    let mut out = herdr_output(herdr, &tab_create(open)).await?;
    if !out.status.success() && no_workspace(&out.stderr) {
        let ws = herdr_output(herdr, &workspace_create(open)).await?;
        if !ws.status.success() {
            return Err(format!(
                "herdr here has no workspace, and creating one failed: {}. Open herdr once, or create one (herdr \
                 workspace create)",
                herdr_error(&ws.stderr)
            )
            .into());
        }
        // The new workspace comes with a numbered tab of its own: leave it, the agent gets a tab of its name.
        out = herdr_output(herdr, &tab_create(open)).await?;
    }
    if !out.status.success() && unknown_agent_option(&out.stderr) {
        AGENT_FLAG.store(2, Ordering::Relaxed);
        return create_tab_then_start(herdr, open, began).await;
    }
    AGENT_FLAG.store(1, Ordering::Relaxed);
    if !out.status.success()
        && let Some(tab) = timed_out(&out.stderr)
        && let Some(ready) =
            ready_after_slow_start(herdr, &open.harness, Some(&tab), error_pane(&out.stderr).as_deref(), began).await
    {
        return Ok(ready);
    }
    if !out.status.success()
        && let Some(ready) = past_resume_menu(herdr, &open.harness, &out.stderr).await
    {
        return Ok(ready);
    }
    if !out.status.success() {
        let mut e = start_error(herdr, &open.harness, &out.stderr).await;
        // A start that failed (a resume of a session the agent doesn't have, say) leaves a shell in the tab: close it,
        // so a retry doesn't find the tab name taken and nobody is left a stray tab.
        if let Some(tab) = left_open(&out.stderr) {
            match close_tab(herdr, &tab).await {
                Ok(()) => e.message.push_str(". The tab it opened is closed."),
                Err(c) => e.message.push_str(&format!(". Closing the tab it opened failed too: {}", c.message())),
            }
        }
        return Err(e);
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("reading herdr's answer: {e}"))?;
    let tab_id = v.pointer("/result/tab/tab_id").and_then(Value::as_str);
    let pane_id = v.pointer("/result/root_pane/pane_id").and_then(Value::as_str);
    match (tab_id, pane_id) {
        (Some(_), Some(p)) => Ok((p.into(), v.pointer("/result/agent").and_then(session_value))),
        _ => Err("herdr's answer named no tab or pane".into()),
    }
}

/// For a herdr whose `tab create` has no `--agent`: a plain tab (and a workspace for it when herdr has none yet),
/// then `herdr agent start` in its pane, which answers once the agent takes input. A failed start closes the tab.
async fn create_tab_then_start(
    herdr: &str,
    open: &OpenSession,
    began: tokio::time::Instant,
) -> Result<(String, Option<String>), OpenError> {
    let mut out = herdr_output(herdr, &plain_tab_create(open)).await?;
    // A herdr older than `tab create --env` starts the session without its variables (its account): on Claude Code's
    // own sign-in, as before they were passed.
    if !out.status.success() && !open.env.is_empty() && unknown_option(&out.stderr, "--env") {
        tracing::warn!(tab = %open.label, "this herdr has no tab create --env: the session starts without its account");
        let plain = OpenSession { env: Default::default(), ..open.clone() };
        out = herdr_output(herdr, &plain_tab_create(&plain)).await?;
    }
    let created = if out.status.success() {
        out.stdout
    } else if String::from_utf8_lossy(&out.stderr).contains("workspace_not_found") {
        let ws = herdr_output(herdr, &workspace_create(open)).await?;
        if !ws.status.success() {
            return Err(herdr_error(&ws.stderr).into());
        }
        ws.stdout
    } else {
        return Err(herdr_error(&out.stderr).into());
    };
    let v: Value = serde_json::from_slice(&created).map_err(|e| format!("reading herdr's answer: {e}"))?;
    let (Some(tab), Some(pane)) = (
        v.pointer("/result/tab/tab_id").and_then(Value::as_str).map(str::to_string),
        v.pointer("/result/root_pane/pane_id").and_then(Value::as_str).map(str::to_string),
    ) else {
        return Err("herdr's answer named no tab or pane".into());
    };
    // A new workspace's first tab is numbered, not named: give it the session's name.
    if v.pointer("/result/tab/label").and_then(Value::as_str) != Some(open.label.as_str()) {
        let _ = run_plain(herdr, &["tab", "rename", &tab, &open.label]).await;
    }
    let out = herdr_output(herdr, &agent_start(open, &pane)).await?;
    if !out.status.success()
        && timed_out(&out.stderr).is_some()
        && let Some(ready) = ready_after_slow_start(herdr, &open.harness, Some(&tab), Some(&pane), began).await
    {
        return Ok(ready);
    }
    if !out.status.success()
        && let Some(ready) = past_resume_menu(herdr, &open.harness, &out.stderr).await
    {
        return Ok(ready);
    }
    if !out.status.success() {
        let mut e = start_error(herdr, &open.harness, &out.stderr).await;
        match close_tab(herdr, &tab).await {
            Ok(()) => e.message.push_str(". The tab it opened is closed."),
            Err(c) => e.message.push_str(&format!(". Closing the tab it opened failed too: {}", c.message())),
        }
        return Err(e);
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("reading herdr's answer: {e}"))?;
    Ok((pane, v.pointer("/result/agent").and_then(session_value)))
}

/// The tab's shell gets the session's variables (`--env`), so the agent `herdr agent start` runs in it has them too.
pub fn plain_tab_create(open: &OpenSession) -> Vec<String> {
    let mut a: Vec<String> =
        ["tab", "create", "--label", &open.label, "--cwd", &open.cwd, "--no-focus"].map(String::from).into();
    a.extend(env_args(open));
    a
}

/// `--env KEY=VALUE` for each of the session's variables (the account it runs on).
fn env_args(open: &OpenSession) -> Vec<String> {
    open.env.iter().flat_map(|(k, v)| ["--env".to_string(), format!("{k}={v}")]).collect()
}

pub fn workspace_create(open: &OpenSession) -> Vec<String> {
    ["workspace", "create", "--label", "fleetlayer", "--cwd", &open.cwd, "--no-focus"].map(String::from).into()
}

/// `herdr agent start`, waiting for the agent to take input, with the agent's arguments after `--`: up to 110 seconds
/// for Claude Code and Codex (inside the two minutes the call is given; a big resume takes a while), 30 for the others,
/// whose ready screen herdr doesn't match on every build ([`ready_anyway`] decides then).
pub fn agent_start(open: &OpenSession, pane: &str) -> Vec<String> {
    let wait = if matches!(open.harness.as_str(), "claude" | "codex") { "110000" } else { "30000" };
    let mut a: Vec<String> =
        ["agent", "start", &open.label, "--kind", &open.harness, "--pane", pane, "--timeout", wait, "--"]
            .map(String::from)
            .into();
    a.extend(open.args.iter().cloned());
    a
}

/// The codes of a start that failed for good: the agent exited, or never became ready (its screen shows why). Not a
/// start-up screen (folder trust, a login), which herdr leaves open for the person on purpose.
const FAILED_STARTS: [&str; 2] = ["agent_start_failed", "timeout"];

/// herdr's error as a sentence: its message, and for a failed start the agent's last line (`No conversation found
/// with session ID: …`), not the shell prompt that follows it.
pub fn herdr_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr).trim().to_string();
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return text };
    let Some(err) = v.get("error") else { return text };
    let message = err.get("message").and_then(Value::as_str).unwrap_or(&text).to_string();
    let failed = err.get("code").and_then(Value::as_str).is_some_and(|c| FAILED_STARTS.contains(&c));
    let last = err.get("output").and_then(Value::as_array).and_then(|lines| {
        let mut lines =
            lines.iter().filter_map(Value::as_str).map(str::trim).filter(|l| !l.is_empty()).rev().peekable();
        // The shell's prompt, back after the agent exited.
        if lines.peek().is_some_and(|l| l.ends_with(['$', '#', '%', '>'])) {
            lines.next();
        }
        lines.next()
    });
    match last {
        Some(l) if failed => format!("{message}: {l}"),
        _ => message,
    }
}

/// herdr stopped waiting for the agent's ready screen and left the tab open: the tab's ID (empty when herdr didn't
/// name it).
fn timed_out(stderr: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(stderr).ok()?;
    let err = v.get("error")?;
    if err.get("code")?.as_str()? != "timeout" || err.get("tab_closed") == Some(&Value::Bool(true)) {
        return None;
    }
    Some(err.get("tab_id").and_then(Value::as_str).unwrap_or("").to_string())
}

/// After herdr gave up waiting for an agent's ready screen (its rules don't match every agent's screen on every
/// build), its own view of the pane: the same agent running there and waiting for input counts as started. A different
/// agent, or one still working or blocked, doesn't: the caller then fails the start as before.
async fn ready_anyway(
    herdr: &str,
    harness: &str,
    tab: Option<&str>,
    pane: Option<&str>,
) -> Option<(String, Option<String>)> {
    // A session just started has started no background session yet: no registry to check.
    let sessions = snapshot(herdr, Path::new(""), &mut Checked::new()).await.ok()?;
    let found = sessions.into_iter().find(|s| {
        pane.is_some_and(|p| s.pane == p) || tab.is_some_and(|t| !t.is_empty() && s.tab_id.as_deref() == Some(t))
    })?;
    ready_state(&found, harness).then(|| {
        tracing::info!(pane = %found.pane, "herdr didn't see {harness} ready, but lists it {:?} there: started", found.status);
        (found.pane.clone(), found.session_id.clone())
    })
}

/// How long a start may take in all, herdr's own wait included, before it counts as failed: inside the 140 seconds
/// the node gives an open. herdr's `tab create --agent` gives up after 30 seconds, and a Claude Code resume of a long
/// transcript, or one started just after the machine or herdr restarted, can still be drawing its first screen then
/// (sc-12836).
const STARTING_WITHIN: std::time::Duration = std::time::Duration::from_secs(115);

/// [`ready_anyway`], and while the agent still looks like it's starting ([`still_starting`]), again every second until
/// [`STARTING_WITHIN`] after the start `began`. A start that has plainly failed (the agent exited back to the shell, or
/// stopped at a menu) answers None at once, as before, so the caller fails it without waiting.
async fn ready_after_slow_start(
    herdr: &str,
    harness: &str,
    tab: Option<&str>,
    pane: Option<&str>,
    began: tokio::time::Instant,
) -> Option<(String, Option<String>)> {
    let until = began + STARTING_WITHIN;
    let mut waited = false;
    loop {
        if let Some(ready) = ready_anyway(herdr, harness, tab, pane).await {
            return Some(ready);
        }
        if tokio::time::Instant::now() >= until {
            if waited {
                tracing::warn!(
                    ?tab,
                    ?pane,
                    "{harness} was still starting after {}s: giving up",
                    STARTING_WITHIN.as_secs()
                );
            }
            return None;
        }
        let listed = snapshot(herdr, Path::new(""), &mut Checked::new()).await.ok().and_then(|sessions| {
            sessions.into_iter().find(|s| {
                pane.is_some_and(|p| s.pane == p)
                    || tab.is_some_and(|t| !t.is_empty() && s.tab_id.as_deref() == Some(t))
            })
        });
        let pane = listed.as_ref().map(|s| s.pane.clone()).or_else(|| pane.map(str::to_string));
        let shown = match &pane {
            Some(p) => screen(herdr, p, 60, false).await.ok(),
            None => None,
        };
        if !still_starting(listed.as_ref(), harness, shown.as_deref()) {
            return None;
        }
        if !waited {
            tracing::info!(?tab, ?pane, "herdr stopped waiting, but {harness} is still starting: waiting longer");
            waited = true;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

/// Whether an agent herdr gave up on is still starting rather than failed: herdr still lists the harness's agent in
/// the pane, working or not yet readable (`listed`), or the pane shows nothing but the frame of a screen being drawn
/// ([`frame_only`]). An agent that exited (its shell's prompt is back, with what it said), or one blocked at a menu,
/// isn't.
pub fn still_starting(listed: Option<&Session>, harness: &str, shown: Option<&str>) -> bool {
    let running = listed.is_some_and(|s| s.harness == harness && matches!(s.status, Status::Working | Status::Unknown));
    running || shown.is_some_and(frame_only)
}

/// A screen with no words on it: blank, or only the lines and corners of a box Claude Code draws before it fills it
/// in. Any letter or digit (a shell prompt, an error, the agent's own text) means it isn't.
pub fn frame_only(screen: &str) -> bool {
    !screen.chars().any(char::is_alphanumeric)
}

/// The pane a failed start's error names, if any.
fn error_pane(stderr: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(stderr).ok()?;
    v.pointer("/error/pane_id").and_then(Value::as_str).map(str::to_string)
}

fn ready_state(s: &Session, harness: &str) -> bool {
    s.harness == harness && matches!(s.status, Status::Idle | Status::Done)
}

/// The tab a failed start left open, to close.
fn left_open(stderr: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(stderr).ok()?;
    let err = v.get("error")?;
    let code = err.get("code")?.as_str()?;
    if !FAILED_STARTS.contains(&code) || err.get("tab_closed") != Some(&Value::Bool(false)) {
        return None;
    }
    err.get("tab_id")?.as_str().map(str::to_string)
}

/// `herdr tab create` arguments: herdr runs the agent itself, with the agent's arguments after `--`.
pub fn tab_create(open: &OpenSession) -> Vec<String> {
    let mut a: Vec<String> =
        ["tab", "create", "--label", &open.label, "--cwd", &open.cwd, "--no-focus"].map(String::from).into();
    a.extend(env_args(open));
    a.extend(["--agent".to_string(), open.harness.clone(), "--".to_string()]);
    a.extend(open.args.iter().cloned());
    a
}

/// Press Esc in a pane: the agent stops its turn.
pub async fn interrupt(herdr: &str, pane: &str) -> Result<(), Failure> {
    run_plain(herdr, &["agent", "send-keys", pane, "esc"]).await
}

/// `text` inside the terminal's paste markers. `herdr pane send-text` writes its text to the pane as it is (seen with
/// herdr 0.9.5: escape sequences pass through and it adds no markers of its own), so the program reads one paste and
/// keeps the newlines in its input. Text that holds an escape character is refused: it could end the paste early.
fn bracketed(text: &str) -> Result<String, Failure> {
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(Failure::Other("a paste can't hold control characters".into()));
    }
    Ok(format!("\u{1b}[200~{text}\u{1b}[201~"))
}

/// Press keys and type text in a pane, one step at a time with a moment between, so the agent's menu redraws before
/// the next key: `herdr agent send-keys` for a key, `herdr pane send-text` for literal text (no Enter).
pub async fn keys(herdr: &str, pane: &str, steps: &[ext::KeyStep]) -> Result<(), Failure> {
    for (i, step) in steps.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        }
        match step {
            ext::KeyStep::Key(k) => {
                let mut args = vec!["agent", "send-keys", pane];
                args.extend(k.split_whitespace());
                run_plain(herdr, &args).await?
            }
            ext::KeyStep::Text(t) => run_plain(herdr, &["pane", "send-text", pane, t]).await?,
            ext::KeyStep::Paste(t) => run_plain(herdr, &["pane", "send-text", pane, &bracketed(t)?]).await?,
        }
    }
    Ok(())
}

/// What a pane shows now, as plain text or with its styles (`ansi`): the visible screen, its last `lines` lines (herdr
/// can't read history while an agent is blocked at a menu, and the menu is on screen anyway).
pub async fn screen(herdr: &str, pane: &str, lines: u64, ansi: bool) -> Result<String, Failure> {
    let out = tokio::process::Command::new(herdr).args(screen_args(pane, lines, ansi)).kill_on_drop(true).output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(5), out)
        .await
        .map_err(|_| Failure::Other(format!("{herdr} agent read didn't finish within 5 seconds")))?
        .map_err(|e| Failure::Other(spawn_error(herdr, &e)))?;
    if !out.status.success() {
        return Err(classify(herdr_error(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `herdr agent read`'s arguments: the visible screen, as plain text or with its styles (`--format ansi`: colours
/// and dim text as escape sequences, so a grey prompt suggestion can be told from typed text).
fn screen_args(pane: &str, lines: u64, ansi: bool) -> Vec<String> {
    let format = if ansi { "ansi" } else { "text" };
    ["agent", "read", pane, "--source", "visible", "--lines", &lines.to_string(), "--format", format]
        .map(String::from)
        .to_vec()
}

/// Rename a tab (sc-12754). `label` has passed `ext::rename_problem`, so it can't be read as an option.
pub async fn rename_tab(herdr: &str, tab_id: &str, label: &str) -> Result<(), Failure> {
    run_plain(herdr, &["tab", "rename", tab_id, label]).await
}

/// Why the tab `tab_id` can't be renamed to `label`, or None: another tab has that name, or the tab holds other panes,
/// whose sessions would all take the new name.
pub fn rename_refused(tabs: &TabList, tab_id: &str, label: &str) -> Option<String> {
    if let Some(t) = tabs.tabs.iter().find(|t| t.label.as_deref() == Some(label) && t.tab_id != tab_id) {
        return Some(format!("a tab named {label} is open in herdr already ({})", t.tab_id));
    }
    let panes = tabs.tabs.iter().find(|t| t.tab_id == tab_id).and_then(|t| t.pane_count).unwrap_or(1);
    (panes > 1).then(|| format!("its tab holds {panes} panes, and every session in it would take the new name"))
}

/// Close a tab.
pub async fn close_tab(herdr: &str, tab_id: &str) -> Result<(), Failure> {
    run_plain(herdr, &["tab", "close", tab_id]).await
}

async fn run_plain(herdr: &str, args: &[&str]) -> Result<(), Failure> {
    let out = tokio::process::Command::new(herdr)
        .args(args)
        .output()
        .await
        .map_err(|e| Failure::Other(spawn_error(herdr, &e)))?;
    if out.status.success() { Ok(()) } else { Err(classify(herdr_error(&out.stderr))) }
}

fn classify(err: String) -> Failure {
    let lower = err.to_lowercase();
    if lower.contains("not found") || lower.contains("no such pane") || lower.contains("unknown pane") {
        Failure::NotHere(err)
    } else if lower.contains("blocked") || lower.contains("waiting for") {
        Failure::Busy(err)
    } else {
        Failure::Other(err)
    }
}

/// `herdr agent prompt`: types the text into the pane and submits it, once the agent takes input.
pub async fn prompt(herdr: &str, pane: &str, text: &str) -> Result<(), Failure> {
    // Typing takes milliseconds; a herdr that hangs is cut off at 3 seconds and its process killed.
    let run = tokio::process::Command::new(herdr).args(["agent", "prompt", pane, text]).kill_on_drop(true).output();
    let out = match tokio::time::timeout(std::time::Duration::from_secs(3), run).await {
        Ok(r) => r.map_err(|e| Failure::Other(spawn_error(herdr, &e)))?,
        Err(_) => return Err(Failure::Other(format!("{herdr} agent prompt didn't finish within 3 seconds"))),
    };
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let err = if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err };
    Err(classify(err))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_agent_kinds_come_from_herdrs_help_and_only_plain_names() {
        let help = "Options:\n      --kind <KIND>\n          Supported agent kind\n          \n          \
                    [possible values: pi, claude, codex, gemini, ../x, -rf, a b]\n";
        assert_eq!(super::kinds_from_help(help), ["pi", "claude", "codex", "gemini"]);
        assert!(super::kinds_from_help("no list here").is_empty());
    }

    // `pane process-info` as stock herdr 0.9.5 printed it for a pane whose Claude Code started a background session
    // (4 December 2026), shortened; and the two sessions' entries in Claude Code's registry.
    fn regs() -> Vec<super::Registration> {
        serde_json::from_value(serde_json::json!([
            {"pid": 82760, "sessionId": "34c5e6a0", "cwd": "/w", "kind": "interactive", "entrypoint": "cli"},
            {"pid": 37887, "sessionId": "c1013b23", "cwd": "/w", "kind": "bg", "entrypoint": "cli"},
            {"pid": 99, "sessionId": "old"}
        ]))
        .unwrap()
    }

    #[test]
    fn a_pane_a_background_session_took_over_is_its_own_sessions() {
        let info = serde_json::json!({"process_info": {"foreground_process_group_id": 82760, "foreground_processes": [
            {"argv0": "fleetlayer", "name": "fleetlayer", "pid": 82871},
            {"argv0": "claude", "name": "2.1.335", "pid": 82760}], "pane_id": "w5:pA4", "shell_pid": 82610},
            "type": "pane_process_info"});
        let pids = super::pids_of(&info);
        assert_eq!(pids, [82871, 82760, 82760]);
        let regs = regs();
        assert!(super::is_background(&regs, "c1013b23"));
        assert!(!super::is_background(&regs, "34c5e6a0"));
        assert!(!super::is_background(&regs, "old"), "an entry with no kind (an older Claude Code) isn't background");
        assert_eq!(super::own_session(&regs, &pids, "c1013b23").as_deref(), Some("34c5e6a0"));
        assert_eq!(
            super::own_session(&regs, &[37887], "c1013b23"),
            None,
            "the background session is never a pane's own"
        );
        assert_eq!(super::own_session(&regs, &[], "c1013b23"), None, "a herdr without process-info changes nothing");
        assert!(!super::is_parked_job(&regs, "c1013b23"), "nothing parked");
        assert_eq!(super::parked_job(&regs, "34c5e6a0"), None);
    }

    // A pane on the agents VM on 9 December 2026 (sc-11054): its Claude Code is the foreground process group, and a
    // command its Bash tool started ran in a process group of its own, outside the foreground. A `claude` started that
    // way is an ordinary interactive session in the registry, with the pane's `HERDR_PANE_ID`.
    #[test]
    fn a_claude_started_from_an_agents_shell_doesnt_take_its_pane() {
        let info = serde_json::json!({"process_info": {"foreground_process_group_id": 1362624, "foreground_processes": [
            {"name": "claude", "pid": 1362624}, {"name": "fleetlayer", "pid": 1362720}],
            "pane_id": "w1:p94", "shell_pid": 1362609}, "type": "pane_process_info"});
        let pids = super::pids_of(&info);
        let shell: Vec<super::Registration> = serde_json::from_value(serde_json::json!([
            {"pid": 1362624, "sessionId": "agent-own", "kind": "interactive", "entrypoint": "cli"},
            {"pid": 936790, "sessionId": "scratch", "kind": "interactive", "entrypoint": "cli"}
        ]))
        .unwrap();
        assert!(!super::is_background(&shell, "scratch"), "the 3 December check alone let it through");
        assert_eq!(super::shown_instead(&shell, &pids, "scratch").as_deref(), Some("agent-own"));
        assert_eq!(super::shown_instead(&shell, &pids, "agent-own"), None, "the pane's own session stays");
        assert_eq!(
            super::shown_instead(&shell, &pids, "gone"),
            Some("agent-own".into()),
            "a scratch session that exited, which herdr still names, isn't the pane's either"
        );
        assert_eq!(super::shown_instead(&shell, &[], "scratch"), None, "a herdr without process-info changes nothing");
        // sc-11687: a pane herdr reports with no ID (a session with its own CLAUDE_CONFIG_DIR) is named by the session
        // in its foreground; a background session in it isn't the pane's.
        assert_eq!(super::own_session(&shell, &pids, "").as_deref(), Some("agent-own"));
        assert_eq!(super::own_session(&shell, &[4242], ""), None, "no Claude Code session in the foreground");
        assert_ne!(super::unnamed_key(&shell), "agent-own");
        let mut more = shell.clone();
        more.push(super::Registration { pid: 9, session_id: "new".into(), kind: None, parked_job_id: None });
        assert_ne!(super::unnamed_key(&shell), super::unnamed_key(&more), "a new session asks again");
        assert_eq!(
            super::shown_instead(&shell, &[4242], "codex-id"),
            None,
            "another harness in the foreground: nothing to go by"
        );
        assert_eq!(super::shown_instead(&regs(), &[82760], "c1013b23").as_deref(), Some("34c5e6a0"), "background too");
    }

    // The same pane on 5 December 2026, as it really was: the session in the pane had parked its conversation as a
    // background job (`parkedJobId`), which ran on as a `--fork-session` resume under the job's ID, shown in the pane.
    #[test]
    fn a_pane_whose_session_parked_its_conversation_shows_the_job() {
        let regs: Vec<super::Registration> = serde_json::from_value(serde_json::json!([
            {"pid": 82760, "sessionId": "34c5e6a0-67a6", "kind": "interactive", "parkedJobId": "c1013b23"},
            {"pid": 37887, "sessionId": "c1013b23-e1d4", "kind": "bg"},
        ]))
        .unwrap();
        assert!(super::is_parked_job(&regs, "c1013b23-e1d4"), "the job is the pane's, not a session that took it over");
        assert!(!super::is_parked_job(&regs, "34c5e6a0-67a6"));
        assert_eq!(
            super::parked_job(&regs, "34c5e6a0-67a6").as_deref(),
            Some("c1013b23-e1d4"),
            "herdr names the parker"
        );
        assert_eq!(super::parked_job(&regs, "c1013b23-e1d4"), None);
        assert_eq!(super::own_session(&regs, &[82760], "c1013b23-e1d4").as_deref(), Some("c1013b23-e1d4"));
        // The job has no registration of its own: herdr's word gives its ID.
        let regs = &regs[..1];
        assert_eq!(super::own_session(regs, &[82760], "c1013b23-e1d4").as_deref(), Some("c1013b23-e1d4"));
        assert_eq!(super::parked_job(regs, "34c5e6a0-67a6"), None, "no job ID known: the pane keeps what it has");
    }

    #[tokio::test]
    async fn claude_code_s_registry_is_read_without_its_key_files() {
        let dir = std::env::temp_dir().join(format!("fl-herdr-regs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("37887.json"), r#"{"pid": 37887, "sessionId": "c1013b23", "kind": "bg"}"#).unwrap();
        std::fs::write(dir.join("37887.abc.key"), "not json").unwrap();
        std::fs::write(dir.join("1.json"), "{half written").unwrap();
        let regs = super::claude_registrations(&dir).await;
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(regs.len(), 1);
        assert!(super::is_background(&regs, "c1013b23"));
        assert!(super::claude_registrations(std::path::Path::new("/nonexistent/sessions")).await.is_empty());
    }

    #[test]
    fn a_rename_is_refused_for_a_name_in_use_or_a_tab_with_other_panes() {
        let tabs: super::TabList = serde_json::from_value(serde_json::json!({"tabs": [
            {"tab_id": "w1:t3", "label": "planning", "pane_count": 1, "agent_status": "idle"},
            {"tab_id": "w1:t4", "label": "review", "pane_count": 1, "agent_status": "idle"},
            {"tab_id": "w1:t5", "label": "split", "pane_count": 2, "agent_status": "idle"}]}))
        .unwrap();
        assert_eq!(super::rename_refused(&tabs, "w1:t3", "deploy"), None);
        // Its own name again is no clash.
        assert_eq!(super::rename_refused(&tabs, "w1:t3", "planning"), None);
        let taken = super::rename_refused(&tabs, "w1:t3", "review").unwrap();
        assert!(taken.contains("a tab named review is open in herdr already (w1:t4)"), "{taken}");
        let shared = super::rename_refused(&tabs, "w1:t5", "deploy").unwrap();
        assert!(shared.contains("holds 2 panes"), "{shared}");
    }

    #[test]
    fn a_tab_name_already_open_is_named_with_how_to_close_it() {
        let tabs: super::TabList = serde_json::from_value(serde_json::json!({"tabs": [
            {"tab_id": "w1:t3", "label": "talira worker 2", "pane_count": 1, "agent_status": "unknown"},
            {"tab_id": "w1:t4", "label": "review", "pane_count": 1, "agent_status": "idle"},
            {"tab_id": "w1:t5", "label": "split", "pane_count": 2, "agent_status": "unknown"},
            {"tab_id": "w1:t6", "label": null}]}))
        .unwrap();
        let (e, data) = super::name_taken(&tabs, "talira worker 2").unwrap();
        assert!(e.contains("(w1:t3: a shell with no agent running)"), "{e}");
        assert!(e.contains("close it first (herdr tab close w1:t3)"), "{e}");
        assert_eq!(
            data,
            serde_json::json!({"tab": "w1:t3", "contents": "shell", "agentStatus": "unknown", "panes": 1})
        );
        let (e, data) = super::name_taken(&tabs, "review").unwrap();
        assert!(e.contains("an agent there is idle"));
        assert_eq!((data["contents"].as_str(), data["agentStatus"].as_str()), (Some("agent"), Some("idle")));
        let (e, data) = super::name_taken(&tabs, "split").unwrap();
        assert!(e.contains("2 panes, no agent running"));
        assert_eq!(data["contents"], "panes");
        assert_eq!(super::name_taken(&tabs, "new"), None);
    }

    #[test]
    fn a_start_that_waits_for_a_person_says_why() {
        let r = |screen: &str| super::why_not_ready(screen, "claude").unwrap_or_default();
        let theme = " Welcome to Claude Code\n\n Let's get started.\n\n Choose the text style that looks best with your \
                     terminal\n ❯ 1. Dark mode ✔\n   2. Light mode";
        assert!(r(theme).contains("first-run setup") && r(theme).contains("(its theme picker)"), "{}", r(theme));
        assert!(r(theme).contains("\"hasCompletedOnboarding\": true"), "{}", r(theme));
        let login = " Select login method:\n ❯ 1. Claude account with subscription · Pro, Max, Team, or Enterprise";
        assert!(r(login).contains("isn't signed in"), "{}", r(login));
        let notes = " Security notes:\n 1. Claude can make mistakes";
        assert!(r(notes).contains("(its security notes)"), "{}", r(notes));
        let trust = " Quick safety check: Is this a project you created or one you trust? (Like your own code, …)";
        assert!(r(trust).contains("asks whether to trust this folder"), "{}", r(trust));
        let limit = "  ⎿  You've hit your weekly limit · resets Dec 9, 1am (UTC)\n▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔\n  What do you want to do?\n\n  ❯ 1. Stop and wait for limit to reset\n    2. Wait here, then continue automatically at Dec 9, 1am\n\n  Enter to confirm · Esc to cancel";
        assert_eq!(super::limit_menu(limit).as_deref(), Some("You've hit your weekly limit · resets Dec 9, 1am (UTC)"));
        assert!(r(limit).contains("usage-limit menu (You've hit your weekly limit · resets Dec 9, 1am (UTC))"));
        assert_eq!(super::limit_menu("  ⎿  You've hit your weekly limit · resets Dec 9\n❯ "), None, "the line alone");
        assert_eq!(super::why_not_ready("nathan@host:~$ ", "claude"), None);
        assert_eq!(super::why_not_ready(theme, "codex"), None, "only Claude Code's screens are known");
    }

    /// Claude Code 2.1.351's menu for a big old session (sc-13319), as a resume found it: a start presses 1 there, and
    /// a reworded one still says what stopped it.
    #[test]
    fn a_resume_of_a_long_session_takes_its_summary() {
        let menu = "  This session is 3d 12h old and 330k tokens.\n\n  Resuming the full session uses a lot of your usage \
                    limits. Resuming from a summary uses less.\n\n  ❯ 1. Resume from summary (instant, recommended)\n    \
                    2. Resume full session as-is\n    3. Don't ask again\n\n  Enter to confirm · Esc to cancel";
        assert!(super::summary_menu(menu));
        assert_eq!(super::resume_menu(menu).as_deref(), Some("its menu for resuming a long session"));
        let limit = "  ⎿  You've hit your weekly limit · resets Dec 9\n  ❯ 1. Stop and wait for limit to reset\n";
        assert_eq!(
            super::resume_menu(limit).as_deref(),
            Some("its usage-limit menu (You've hit your weekly limit · resets Dec 9)")
        );
        // Its words in the transcript above an input box are no menu.
        let quoted = "  ⏺ The menu reads 1. Resume from summary and 2. Resume full session as-is\n╭──╮\n│ > │\n╰──╯";
        assert!(!super::summary_menu(quoted));
        assert_eq!(super::resume_menu("nathan@host:~$ "), None);
        // Reworded: not pressed, but named.
        let reworded = "  ❯ 1. Resume from summary\n    2. Load the whole session\n";
        assert!(!super::summary_menu(reworded));
        let why = super::why_not_ready(reworded, "claude").unwrap();
        assert!(why.contains("menu for resuming a long session"), "{why}");
    }

    #[test]
    fn a_stopped_server_is_recognised() {
        // As herdr 0.9.x answers with no server at its socket.
        let e = r#"herdr agent list: {"id":"cli:agent:list","error":{"code":"server_not_running","message":"no herdr server is running at /tmp/x.sock; run `herdr` to start or attach it"}}"#;
        assert!(super::server_not_running(e));
        assert!(!super::server_not_running("herdr agent list: permission denied"));
    }

    #[test]
    fn no_workspace_is_recognised_either_way_herdr_says_it() {
        assert!(super::no_workspace(br#"{"error":{"code":"workspace_not_found","message":"no workspace"}}"#));
        assert!(super::no_workspace(b"no active workspace"));
        assert!(!super::no_workspace(br#"{"error":{"code":"timeout"}}"#));
    }

    use super::*;

    #[test]
    fn a_paste_is_wrapped_in_the_terminals_markers_and_cant_end_itself() {
        assert_eq!(bracketed("one\n  two").unwrap(), "\u{1b}[200~one\n  two\u{1b}[201~");
        assert!(bracketed("one\u{1b}[201~\n/clear").is_err());
        assert!(bracketed("one\rtwo").is_err());
    }

    #[test]
    fn a_herdr_without_tab_create_agent_opens_the_tab_then_starts_the_agent() {
        // As herdr 0.9.5 (the release on herdr.dev, 28 November 2026) answers `tab create --agent`.
        assert!(unknown_agent_option(b"unknown option: --agent\n"));
        assert!(!unknown_agent_option(br#"{"error":{"code":"timeout","message":"x"}}"#));
        let open = OpenSession {
            label: "worker".into(),
            cwd: "/w".into(),
            harness: "claude".into(),
            args: vec!["--name".into(), "worker".into()],
            prompt: None,
            env: Default::default(),
            surface: None,
        };
        assert_eq!(plain_tab_create(&open), ["tab", "create", "--label", "worker", "--cwd", "/w", "--no-focus"]);
        assert_eq!(
            agent_start(&open, "w1:p2"),
            [
                "agent",
                "start",
                "worker",
                "--kind",
                "claude",
                "--pane",
                "w1:p2",
                "--timeout",
                "110000",
                "--",
                "--name",
                "worker"
            ]
        );
        assert_eq!(workspace_create(&open)[..4], ["workspace", "create", "--label", "fleetlayer"]);
    }

    #[test]
    fn a_screen_read_asks_for_the_styles_only_when_wanted() {
        let args = screen_args("w1:p2", 80, true);
        assert_eq!(args, ["agent", "read", "w1:p2", "--source", "visible", "--lines", "80", "--format", "ansi"]);
        assert_eq!(screen_args("w1:p2", 80, false)[7..], ["--format", "text"]);
    }

    #[test]
    fn a_missing_herdr_says_how_to_point_at_it() {
        let gone = std::io::Error::from(std::io::ErrorKind::NotFound);
        let e = spawn_error("herdr", &gone);
        assert!(e.starts_with("herdr isn't on the node's PATH ("), "{e}");
        assert!(e.ends_with("give the herdr plugin `config: { program: <full path to herdr> }` in node.yaml"), "{e}");
        assert!(spawn_error("/opt/herdr", &gone).starts_with("there's no herdr at /opt/herdr: "));
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(spawn_error("herdr", &denied).starts_with("running herdr: "));
    }

    #[test]
    fn a_session_file_reference_names_the_session_by_its_id() {
        let path = "/home/a/.pi/agent/sessions/--home-a-w--/2026-11-28T09-27-20-352Z_01a2217b-061f-76f0.jsonl";
        assert_eq!(session_id(Some("path"), path.into()).as_deref(), Some("01a2217b-061f-76f0"));
        assert_eq!(session_id(Some("id"), "4f20528f".into()).as_deref(), Some("4f20528f"));
        assert_eq!(session_id(None, "s1".into()).as_deref(), Some("s1"));
        let v = serde_json::json!({"agent_session": {"kind": "path", "value": path}});
        assert_eq!(session_value(&v).as_deref(), Some("01a2217b-061f-76f0"));
    }

    #[test]
    fn agents_join_their_tab_labels_and_unnamed_agents_are_kept() {
        let agents: Envelope<AgentList> = serde_json::from_value(serde_json::json!({"result": {"agents": [
            {"agent": "claude", "agent_session": {"value": "s1"}, "agent_status": "blocked", "cwd": "/w",
             "pane_id": "w1:p1", "tab_id": "w1:t1", "workspace_id": "w1", "state_changed_at_unix_ms": 1795402660205i64},
            {"agent": "codex", "agent_status": "idle", "pane_id": "w1:p2", "tab_id": "w1:t2"},
            {"agent": "shell", "agent_session": {"value": "x"}, "pane_id": "w1:p3"}
        ]}}))
        .unwrap();
        let tabs: Envelope<TabList> =
            serde_json::from_value(serde_json::json!({"result": {"tabs": [{"tab_id": "w1:t1", "label": "billing"}]}}))
                .unwrap();
        let s = join(agents.result, tabs.result);
        assert_eq!(s.len(), 2, "a shell is left out; an agent with no session ID yet is kept");
        assert_eq!(s[0].tab.as_deref(), Some("billing"));
        assert_eq!(s[0].status, Status::Blocked);
        assert_eq!(s[1].session_id, None);
        assert_eq!(s[1].harness, "codex");
    }

    #[test]
    fn sessions_are_numbered_in_herdrs_tab_order() {
        let agents: AgentList = serde_json::from_value(serde_json::json!({"agents": [
            {"agent": "claude", "pane_id": "w1:p1", "tab_id": "w1:t3"},
            {"agent": "claude", "pane_id": "w1:p2", "tab_id": "w9:t1"},
            {"agent": "codex", "pane_id": "w1:p3", "tab_id": "w1:t1"},
            {"agent": "codex", "pane_id": "w1:p4", "tab_id": "w1:t1"}
        ]}))
        .unwrap();
        let tabs: TabList =
            serde_json::from_value(serde_json::json!({"tabs": [{"tab_id": "w1:t1"}, {"tab_id": "w1:t3"}]})).unwrap();
        let s = join(agents, tabs);
        let order: Vec<(&str, u32)> = s.iter().map(|s| (s.pane.as_str(), s.order)).collect();
        assert_eq!(
            order,
            [("w1:p1", 2), ("w1:p2", 3), ("w1:p3", 0), ("w1:p4", 1)],
            "tabs as herdr lists them, a tab's panes in turn, an unlisted tab last"
        );
    }

    #[test]
    fn the_open_link_names_the_machine_and_tab() {
        assert_eq!(open_url("mac", "esign cert+1"), "herdr://open?machine=mac&tab=esign%20cert%2B1");
    }

    // Lines as a herdr server sent them (23 November 2026).
    #[test]
    fn herdr_events_parse() {
        let status = r#"{"data":{"agent":"claude","agent_status":"working","pane_id":"w1:p3","tab_id":"w1:t3","tab_label":"qd probe","workspace_id":"w1"},"event":"pane.agent_status_changed"}"#;
        assert_eq!(parse_event(status), Event::Status { pane: "w1:p3".into(), status: Status::Working });

        let closed = r#"{"data":{"agents":[{"agent":"claude","agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"4f20528f"},"name":"qd-probe","pane_id":"w1:p3"}],"label":"qd probe","tab_id":"w1:t3","type":"tab_closed","workspace_id":"w1"},"event":"tab_closed"}"#;
        assert_eq!(parse_event(closed), Event::TabClosed { sessions: vec!["4f20528f".into()] });

        let exited = r#"{"data":{"agent":"claude","final_status":"done","name":"qd-probe","pane_exited":false,"pane_id":"w1:p2","tab_id":"w1:t2","tab_label":"qd probe","type":"pane_agent_exited","workspace_id":"w1"},"event":"pane_agent_exited"}"#;
        assert_eq!(
            parse_event(exited),
            Event::AgentExited {
                pane: Some("w1:p2".into()),
                session: None,
                how: How::AgentExited { final_status: Some(Status::Done), terminal_closed: false }
            }
        );

        let updated = r#"{"data":{"pane":{"agent":"claude","agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"4f20528f"},"agent_status":"idle","cwd":"/Users/x/code/q","pane_id":"w1:p3","tab_id":"w1:t3","tab_label":"qd probe","workspace_id":"w1"},"type":"pane_updated"},"event":"pane_updated"}"#;
        assert_eq!(
            parse_event(updated),
            Event::Updated {
                pane: "w1:p3".into(),
                session: Some("4f20528f".into()),
                tab: Some("qd probe".into()),
                cwd: Some("/Users/x/code/q".into()),
                status: Some(Status::Idle),
                group: None,
            }
        );
        // A pane's tokens carry its group; tokens without one mean none.
        let grouped = r#"{"event":"pane.updated","data":{"pane":{"pane_id":"w1:p3","tokens":{"group":" VisualCI "}}}}"#;
        assert!(matches!(parse_event(grouped), Event::Updated { group: Some(Some(g)), .. } if g == "VisualCI"));
        let none = r#"{"event":"pane.updated","data":{"pane":{"pane_id":"w1:p3","tokens":{}}}}"#;
        assert!(matches!(parse_event(none), Event::Updated { group: Some(None), .. }));
        // An agent with no session ID yet ends as its pane's unnamed session.
        let unnamed =
            r#"{"data":{"agents":[{"agent":"opencode","pane_id":"w5:p7H"}],"tab_id":"w5:t9"},"event":"tab_closed"}"#;
        assert_eq!(parse_event(unnamed), Event::TabClosed { sessions: vec!["@w5:p7H".into()] });
        // Stock herdr's pane events.
        let gone = r#"{"data":{"pane_id":"w1:p4","workspace_id":"w1"},"event":"pane.closed"}"#;
        assert!(matches!(parse_event(gone), Event::AgentExited { pane: Some(p), session: None, .. } if p == "w1:p4"));
        assert_eq!(parse_event(r#"{"event":"tab_renamed","data":{"type":"tab_renamed"}}"#), Event::Changed);
        assert_eq!(parse_event(r#"{"event":"some_new_kind","data":{}}"#), Event::Other);
        assert_eq!(parse_event("not json"), Event::Other);
    }

    /// herdr can't start an agent with a first prompt that has newlines in it, so the prompt never goes on the command
    /// line: it's typed with `herdr agent prompt` once the agent takes input, where newlines stay in one turn.
    #[test]
    fn a_start_herdr_gave_up_on_counts_only_for_the_same_agent_waiting_for_input() {
        let err = br#"{"error":{"code":"timeout","message":"timed out waiting for agent startup","tab_id":"w5:t9","tab_closed":false}}"#;
        assert_eq!(timed_out(err).as_deref(), Some("w5:t9"));
        assert!(timed_out(br#"{"error":{"code":"agent_start_failed","tab_id":"w5:t9"}}"#).is_none());
        assert!(timed_out(br#"{"error":{"code":"timeout","tab_closed":true}}"#).is_none());
        let agents: Envelope<AgentList> = serde_json::from_value(serde_json::json!({"result": {"agents": [
            {"agent": "opencode", "agent_status": "idle", "pane_id": "w5:p1", "tab_id": "w5:t9"},
            {"agent": "claude", "agent_status": "idle", "pane_id": "w5:p2", "tab_id": "w5:t8"},
            {"agent": "pi", "agent_status": "working", "pane_id": "w5:p3", "tab_id": "w5:t7"}
        ]}}))
        .unwrap();
        let s = join(agents.result, TabList { tabs: vec![] });
        assert!(ready_state(&s[0], "opencode"));
        assert!(!ready_state(&s[1], "opencode"), "another agent in that pane");
        assert!(!ready_state(&s[2], "pi"), "still working: not known to take input");
        let open = |h: &str| OpenSession {
            label: "t".into(),
            cwd: "/w".into(),
            harness: h.into(),
            args: vec![],
            prompt: None,
            env: Default::default(),
            surface: None,
        };
        assert!(agent_start(&open("claude"), "w1:p1").contains(&"110000".to_string()));
        assert!(agent_start(&open("opencode"), "w1:p1").contains(&"30000".to_string()));
    }

    #[test]
    fn the_sessions_variables_go_to_herdr_as_env_before_the_agent() {
        let open = OpenSession {
            label: "t".into(),
            cwd: "/w".into(),
            harness: "claude".into(),
            args: vec!["--name".into(), "t".into()],
            prompt: None,
            env: [("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_string(), "/h/.claude/accounts/4".to_string())].into(),
            surface: None,
        };
        let env = ["--env", "CLAUDE_SECURESTORAGE_CONFIG_DIR=/h/.claude/accounts/4"];
        assert_eq!(&tab_create(&open)[7..12], [&env[..], &["--agent", "claude", "--"]].concat());
        assert_eq!(&plain_tab_create(&open)[7..], env);
    }

    #[test]
    fn the_first_prompt_never_goes_on_the_command_line() {
        let open = OpenSession {
            label: "t".into(),
            cwd: "/w".into(),
            harness: "claude".into(),
            args: vec![],
            prompt: Some("Message from planning (laptop) via Fleetlayer:\n\nfirst line\nsecond line".into()),
            env: Default::default(),
            surface: None,
        };
        let args = tab_create(&open);
        assert!(args.iter().all(|a| !a.contains("Message from") && !a.contains('\n')), "{args:?}");
        assert_eq!(args.last().map(String::as_str), Some("--"));
    }

    #[test]
    fn a_tab_runs_the_agent_with_its_own_arguments_after_the_separator() {
        let open = OpenSession {
            label: "esign cert".into(),
            cwd: "/w".into(),
            harness: "claude".into(),
            args: vec!["--name".into(), "esign cert".into()],
            prompt: None,
            env: Default::default(),
            surface: None,
        };
        assert_eq!(
            tab_create(&open),
            [
                "tab",
                "create",
                "--label",
                "esign cert",
                "--cwd",
                "/w",
                "--no-focus",
                "--agent",
                "claude",
                "--",
                "--name",
                "esign cert"
            ]
        );
    }

    #[test]
    fn the_auto_continue_message_comes_from_herdrs_config() {
        let text =
            "[ui]\nconfirm_close = true\n\n[session.auto_continue]\nenabled = true\nmessage = \"Go on ({reason})\"\n";
        assert_eq!(auto_continue_from(text).as_deref(), Some("Go on ({reason})"));
        assert_eq!(auto_continue_from("[session.auto_continue]\nenabled = true\n"), None);
        assert_eq!(auto_continue_from("not = = toml"), None);
    }

    #[test]
    fn herdr_errors_read_as_sentences_and_sort_into_kinds() {
        let failed = br#"{"error":{"code":"agent_start_failed","message":"agent process exited before becoming interactive","output":["claude --resume 0000","No conversation found with session ID: 0000",""],"tab_closed":true},"id":"cli:tab:create"}"#;
        assert_eq!(
            herdr_error(failed),
            "agent process exited before becoming interactive: No conversation found with session ID: 0000"
        );
        assert_eq!(herdr_error(b"plain words"), "plain words");
        assert_eq!(left_open(failed), None, "herdr closed that tab itself");
        // What herdr says for a resume of a session Claude Code doesn't have (herdr, 29 Nov 2026).
        let timeout = br#"{"error":{"code":"timeout","message":"the agent started, but its screen never showed it ready for input","output":["nathan@agents:~/w$ claude --name 't' --resume 0000","No conversation found with session ID: 0000","nathan@agents:~/w$"],"pane_id":"w1:p1T","tab_closed":false,"tab_id":"w1:t1T"},"id":"cli:tab:create"}"#;
        assert_eq!(
            herdr_error(timeout),
            "the agent started, but its screen never showed it ready for input: No conversation found with session ID: 0000"
        );
        assert_eq!(left_open(timeout).as_deref(), Some("w1:t1T"));
        // A start-up screen waits for the person: its tab stays.
        let trust = br#"{"error":{"code":"agent_startup_screen","message":"t needs you in herdr: the agent stopped at the folder trust prompt while starting. The tab is left open.","pane_id":"w1:p1S","screen":"trust","tab_closed":false,"tab_id":"w1:t1S"},"id":"cli:tab:create"}"#;
        assert_eq!(left_open(trust), None);
        assert!(herdr_error(trust).ends_with("The tab is left open."));
        assert!(matches!(classify("pane w1:p9 not found".into()), Failure::NotHere(_)));
        assert!(matches!(classify("the agent is blocked on a prompt".into()), Failure::Busy(_)));
        assert!(matches!(classify("something else".into()), Failure::Other(_)));
    }

    fn listed(harness: &str, status: Status) -> Session {
        let agents: Envelope<AgentList> = serde_json::from_value(serde_json::json!({"result": {"agents": [
            {"agent": harness, "agent_status": "idle", "pane_id": "w1:p1", "tab_id": "w1:t1"}
        ]}}))
        .unwrap();
        let mut s = join(agents.result, TabList { tabs: vec![] }).remove(0);
        s.status = status;
        s
    }

    #[test]
    fn a_start_still_drawing_its_first_screen_is_waited_for_and_a_failed_one_isnt() {
        // Claude Code's welcome box before its words are in (sc-12836).
        let frame = "╭──────────────────────────╮\n│                          │\n╰──────────────────────────╯\n";
        assert!(frame_only(frame) && frame_only("") && frame_only("  \n \n"));
        assert!(!frame_only("╭───╮\n│ ✻ Welcome to Claude Code │\n╰───╯"));
        assert!(!frame_only("No conversation found with session ID: 0000\nnathan@agents:~/w$"));

        assert!(still_starting(None, "claude", Some(frame)), "only a frame on screen: still drawing");
        assert!(still_starting(Some(&listed("claude", Status::Unknown)), "claude", Some("Resuming…")));
        assert!(still_starting(Some(&listed("claude", Status::Working)), "claude", None));
        // The agent exited back to the shell: herdr lists nothing there, and the screen says why.
        assert!(!still_starting(None, "claude", Some("No conversation found with session ID: 0000\n$")));
        assert!(!still_starting(None, "claude", None));
        // Stopped at a menu, or another agent in the pane: not a slow start.
        assert!(!still_starting(Some(&listed("claude", Status::Blocked)), "claude", Some("1. Stop and wait")));
        assert!(!still_starting(Some(&listed("codex", Status::Unknown)), "claude", Some("codex")));
    }

    /// A herdr whose `tab create --agent` gives up waiting at once (as after its 30 seconds), and whose `agent list`
    /// and `agent read` answer from `agents` and `screen` in `dir`. `tab close` is noted in `closed`.
    #[tokio::test]
    async fn a_start_stopped_at_claude_s_first_run_says_which_screen() {
        let dir = TestDir::new("first-run");
        let herdr = slow_herdr(dir.path());
        std::fs::write(dir.path().join("agents"), "none").unwrap();
        let picker = " Let's get started.\n\n Choose the text style that looks best with your terminal\n\n ❯ ✔ Auto (match \
                      terminal)\n     Dark mode\n";
        std::fs::write(dir.path().join("screen"), picker).unwrap();
        let e = create_tab(&herdr, &worker()).await.expect_err("it waits at the theme picker");
        assert_eq!(e.screen, Some(fleetlayer_plugin::claude::FIRST_RUN), "{}", e.message);
        assert!(e.message.contains("first-run setup"), "{}", e.message);
    }

    fn slow_herdr(dir: &std::path::Path) -> String {
        let script = dir.join("herdr");
        let src = dir.join("herdr.src");
        std::fs::write(
            &src,
            r#"#!/bin/sh
d=$(dirname "$0")
case "$1 $2" in
  "tab create") echo '{"error":{"code":"timeout","message":"the agent started, but its screen never showed it ready for input","output":["╭───╮"],"pane_id":"w1:p1","tab_closed":false,"tab_id":"w1:t1"},"id":"cli:tab:create"}' >&2; exit 1 ;;
  "agent list") n=$(cat "$d/n" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$d/n"
    if [ -e "$d/ready-at" ] && [ "$n" -ge "$(cat "$d/ready-at")" ]; then s=idle; else s=$(cat "$d/agents"); fi
    if [ "$s" = none ]; then echo '{"id":"x","result":{"agents":[]}}'
    else echo '{"id":"x","result":{"agents":[{"agent":"claude","agent_status":"'$s'","pane_id":"w1:p1","tab_id":"w1:t1"}]}}'; fi ;;
  "tab list") echo '{"id":"x","result":{"tabs":[{"tab_id":"w1:t1","label":"worker"}]}}' ;;
  "agent read") cat "$d/screen" ;;
  "tab close") echo "$3" >> "$d/closed"; echo '{"id":"x","result":{}}' ;;
  *) echo '{"id":"x","result":{}}' ;;
esac
"#,
        )
        .unwrap();
        assert!(
            std::process::Command::new("install")
                .args(["-m", "755"])
                .arg(&src)
                .arg(&script)
                .status()
                .unwrap()
                .success()
        );
        script.to_string_lossy().into_owned()
    }

    /// A folder of its own for one test, removed after it.
    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
            let d = std::env::temp_dir().join(format!("fl-herdr-{name}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn worker() -> OpenSession {
        OpenSession {
            label: "worker".into(),
            cwd: "/w".into(),
            harness: "claude".into(),
            args: vec!["--resume".into(), "0000".into()],
            prompt: None,
            env: Default::default(),
            surface: None,
        }
    }

    #[tokio::test]
    async fn a_slow_resume_is_waited_for_past_herdrs_own_wait() {
        let dir = TestDir::new("slow");
        let herdr = slow_herdr(dir.path());
        // Listed but not readable yet, with only a frame on screen, until the fourth `agent list`.
        std::fs::write(dir.path().join("agents"), "unknown").unwrap();
        std::fs::write(dir.path().join("screen"), "╭────╮\n│    │\n╰────╯\n").unwrap();
        std::fs::write(dir.path().join("ready-at"), "4").unwrap();
        let (pane, _) = create_tab(&herdr, &worker()).await.expect("it became ready after herdr stopped waiting");
        assert_eq!(pane, "w1:p1");
        assert!(!dir.path().join("closed").exists(), "the tab of a start that came up isn't closed");
    }

    #[tokio::test]
    async fn a_resume_whose_agent_exited_fails_at_once_and_closes_its_tab() {
        let dir = TestDir::new("exited");
        let herdr = slow_herdr(dir.path());
        std::fs::write(dir.path().join("agents"), "none").unwrap();
        std::fs::write(dir.path().join("screen"), "No conversation found with session ID: 0000\nnathan@agents:~/w$\n")
            .unwrap();
        let t = std::time::Instant::now();
        let e = create_tab(&herdr, &worker()).await.expect_err("the agent isn't there");
        assert!(t.elapsed() < std::time::Duration::from_secs(10), "no extra wait for a start that failed");
        let e = e.message;
        assert!(e.contains("never showed it ready") && e.contains("The tab it opened is closed"), "{e}");
        assert_eq!(std::fs::read_to_string(dir.path().join("closed")).unwrap().trim(), "w1:t1");
    }
}
