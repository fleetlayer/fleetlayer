//! What the dashboard shows, read from the control plane's API in one go (`Snapshot`), and typed loosely: a field
//! the control plane leaves out is a default, never an error.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::control::{Control, Failed};

/// Where the fleet comes from.
pub enum Source {
    Control(Control),
    /// A made-up fleet (`fleetlayer-dashboard demo`).
    Demo(crate::demo::Demo),
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node {
    pub name: String,
    pub machine: Option<String>,
    pub user: Option<String>,
    pub version: Option<String>,
    /// Why its version breaks features with the control plane (older than the oldest node version it supports), from
    /// the control plane's node list, when it does.
    pub version_problem: Option<String>,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
    pub online: bool,
    /// Listed only because a session on it is shared with the viewer, who may not see the node itself: its name is all
    /// the control plane says of it (sc-9065). [`Snapshot::from_parts`] leaves these out of `nodes`.
    pub shared: bool,
    /// Its `capacity:` limits from node.yaml, when it sets any: `{limits: {maxSessions, maxSwap, memoryPressure},
    /// sessions, full}`, `full` saying why it has no room for another session (the control plane's `room.rs`).
    pub capacity: Option<serde_json::Value>,
    /// Its sessions' rolling restart from Restart sessions (sc-10469), while it runs and a while after: `{of, done,
    /// current?, skipped, failed?, stopped, ended, yours}`, `yours` when the viewer started it (sc-10491).
    pub restarting: Option<serde_json::Value>,
    #[serde(skip)]
    pub status: Option<NodeStatus>,
}

impl Node {
    pub fn machine(&self) -> &str {
        self.machine.as_deref().unwrap_or(&self.name)
    }

    /// Something to look at: offline, unhealthy, or a plugin with a problem.
    pub fn problem(&self) -> Option<String> {
        if !self.online {
            return Some("offline".into());
        }
        self.status.as_ref().and_then(|s| s.problem.clone())
    }
}

/// A node's own word on how it is (the `node.status` reading).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NodeStatus {
    pub healthy: bool,
    pub problem: Option<String>,
    pub version: Option<String>,
    pub os: Option<String>,
    /// Where it runs (the node's `placement`): the kind of machine, its networks, the ports it listens on.
    pub placement: Option<Placement>,
    pub plugins: Vec<PluginState>,
    /// The projects its sessions are grouped under, in its order (`projects:` in its node.yaml); empty: none.
    pub projects: Vec<String>,
    #[serde(skip)]
    pub at: String,
}

/// Where a node runs, as it reports it in `node.status`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Placement {
    /// `machine`, `vm` or `container`.
    pub kind: String,
    pub engine: Option<String>,
    pub provider: Option<String>,
    /// The machine a VM or container runs on, as node.yaml names it.
    pub host: Option<String>,
    pub networks: Vec<PlacedNetwork>,
    pub listening: Vec<Listening>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PlacedNetwork {
    /// `tailnet`, `vpn`, `lan` or `public`.
    pub kind: String,
    pub interface: String,
    pub cidr: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Listening {
    pub port: u16,
    /// `all`, or the kind of the one network it's bound to.
    pub on: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PluginState {
    pub name: String,
    pub enabled: bool,
    pub state: String,
    pub since: Option<String>,
    pub reason: Option<String>,
    pub version: Option<String>,
    pub roles: Vec<String>,
    pub restarts: u32,
    pub problem: Option<String>,
    pub services: Vec<String>,
    /// Where people open the services your own proxy routes, by name (`address` in the plugin's config).
    pub addresses: std::collections::BTreeMap<String, String>,
}

impl PluginState {
    /// `ok`, `warn` or `bad`, for its dot.
    pub fn health(&self) -> &'static str {
        if !self.enabled {
            return "off";
        }
        match self.state.as_str() {
            "running" if self.problem.is_none() => "ok",
            "running" | "starting" | "restarting" => "warn",
            _ => "bad",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Session {
    pub session_id: String,
    pub manager: Option<String>,
    pub harness_plugin: Option<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
    pub updated_at: Option<String>,
    pub meta: SessionMeta,
    pub ended: Option<Value>,
    pub node: String,
    pub summary: Option<Value>,
    /// The session, plugin or shell that started it (`{subject, kind, via, at}`), when the control plane recorded it.
    pub parent: Option<Value>,
    /// Its tier for usage-aware pausing (1 pauses first), when it has one.
    pub usage_tier: Option<u8>,
    /// Paused for usage: `{since, until, why}`.
    pub paused_for_usage: Option<Value>,
    /// Who shared it with the viewer, when they see it only through a share (its node isn't theirs to see).
    pub shared_by: Option<String>,
    /// Its latest move to another Claude account (`{at, by}`), while the control plane keeps it (sc-12966).
    pub moved: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionMeta {
    pub harness: Option<String>,
    pub tab: Option<String>,
    pub status: Option<String>,
    pub status_changed_at: Option<String>,
    pub running: Option<bool>,
    pub human_attached: Option<bool>,
    pub prompt: Option<Value>,
    /// Questions its agent asked without stopping (`fleetlayer ask`, sc-10149): every plugin's forms, oldest first.
    /// Read one by one ([`Session::forms`]), so one the dashboard can't read never hides the session.
    pub forms: Option<Vec<Value>>,
    /// The project its node groups it under (sc-9141), when the node has `projects:`.
    pub project: Option<String>,
    /// The messages waiting in its queue, oldest first (`[{text, at, from?, messageId?}]`), when the harness says.
    pub queued: Option<Vec<Value>>,
    /// Why it should be restarted to pick up a change (a newer Claude Code, Fleetlayer's MCP tools), in words.
    pub restart_needed: Option<Vec<String>>,
    /// What its harness and node can do from elsewhere (`{say, prompts: {answer: {only, multiQuestion, …}}, …}`).
    pub capabilities: Option<Value>,
    /// The model it uses now (`{name, id?, value?}`), when its harness says.
    pub model: Option<Value>,
    /// What it left running when its turn ended (`[{kind, id, description, status}]`, Claude Code's background
    /// shells and agents), as of that end.
    pub background: Option<Vec<Value>>,
    /// Its current or last turn: what started it and when (`{cause, at, from?, detail}`), when its harness says.
    pub turn: Option<Value>,
}

impl Session {
    pub fn name(&self) -> String {
        self.meta.tab.clone().or_else(|| self.title.clone()).unwrap_or_else(|| short_id(&self.session_id))
    }

    pub fn address(&self) -> String {
        format!("{}@{}", self.name(), self.node)
    }

    pub fn is_live(&self) -> bool {
        self.ended.as_ref().is_none_or(Value::is_null) && self.meta.running != Some(false)
    }

    /// `blocked` (waiting on a person), `working`, `limited` (stopped at its usage limit until an account has room:
    /// nobody's to answer, sc-12808), `idle`, `done` or `unknown`.
    pub fn status(&self) -> &str {
        if let Some(p) = self.meta.prompt.as_ref().filter(|p| !p.is_null()) {
            if fleetlayer_protocol::ext::is_usage_limit_prompt(p) {
                return "limited";
            }
            return "blocked";
        }
        let status = self.meta.status.as_deref().unwrap_or("unknown");
        // Waiting for nothing but the person's answer to a question it asked (`fleetlayer ask`): it needs them, not
        // idle (sc-12390). One still working on something else is working.
        if matches!(status, "idle" | "done") && !self.forms().is_empty() {
            return "blocked";
        }
        status
    }

    /// When its current turn started, while it works: the working line counts from it.
    pub fn working_since(&self) -> Option<&str> {
        (self.status() == "working").then(|| self.meta.turn.as_ref()?["at"].as_str()).flatten()
    }

    /// Why its transcript, messages and approvals can't reach Fleetlayer: its machine runs no plugin for its harness
    /// (`capabilities.missingPlugin`, sc-12591).
    pub fn missing_plugin(&self) -> Option<&str> {
        self.meta.capabilities.as_ref()?.get("missingPlugin")?.as_str().filter(|s| !s.is_empty())
    }

    /// What it left running in the background when its last turn ended, by description: a finished turn isn't
    /// finished work while one of these still runs (sc-12024).
    pub fn background_running(&self) -> Vec<&str> {
        self.meta
            .background
            .iter()
            .flatten()
            .filter(|b| b["status"].as_str().is_none_or(|s| s == "running"))
            .map(|b| b["description"].as_str().filter(|d| !d.trim().is_empty()).unwrap_or("A task"))
            .collect()
    }

    /// The summary's one sentence, without a leading "The session" or "This session": every line on the page is
    /// about a session, so the words are noise (older summaries were told to say "the session").
    pub fn sentence(&self) -> Option<String> {
        let s = self.summary.as_ref()?.get("sentence")?.as_str()?;
        Some(without_session_prefix(s))
    }

    /// `started by planning@laptop` (or resumed, handed off from), when it has a recorded parent.
    pub fn parent_line(&self) -> Option<String> {
        let p = self.parent.as_ref()?;
        let who = who_plain(p["subject"].as_str()?);
        Some(match p["via"].as_str() {
            Some("handoff") => format!("handed off from {who}"),
            // `session switch`: the same work, in another agent, still owed to whoever started it.
            Some("switch") => format!("switched to {} for {who}", self.harness()),
            _ => format!("started by {who}"),
        })
    }

    /// `shared by dana`, when it was shared with the viewer.
    pub fn share_line(&self) -> Option<String> {
        self.shared_by.as_ref().map(|by| format!("shared by {by}"))
    }

    pub fn harness(&self) -> &str {
        self.meta.harness.as_deref().or(self.harness_plugin.as_deref()).unwrap_or("agent")
    }

    /// The model it uses now, as its harness shows it (`Opus 5.5`), when known.
    pub fn model_name(&self) -> Option<&str> {
        self.meta.model.as_ref()?["name"].as_str().filter(|n| !n.is_empty())
    }

    /// Its forms that read cleanly, oldest first.
    pub fn forms(&self) -> Vec<fleetlayer_protocol::forms::Form> {
        self.meta.forms.iter().flatten().filter_map(|f| serde_json::from_value(f.clone()).ok()).collect()
    }

    /// The kind of prompt it's stopped on (`permission`, `question`...), when it's stopped on one.
    pub fn prompt_kind(&self) -> Option<&str> {
        self.meta.prompt.as_ref().filter(|p| !p.is_null())?["kind"].as_str()
    }

    /// What it's blocked on, in a few words.
    pub fn prompt_line(&self) -> Option<String> {
        let Some(p) = self.meta.prompt.as_ref().filter(|p| !p.is_null()) else {
            // A question it asked, while that's all it waits on: its title, or its first question.
            if self.status() != "blocked" {
                return None;
            }
            let f = self.forms().into_iter().next()?;
            return f.title.or_else(|| Some(f.questions.first()?.question.clone()));
        };
        use fleetlayer_protocol::copy::prompt;
        Some(match p["kind"].as_str() {
            Some("permission") => prompt::wants_to_run(p["tool"]["name"].as_str().unwrap_or("a tool")),
            Some("plan") => prompt::HAS_PLAN.into(),
            _ => p["questions"][0]["question"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| prompt::HAS_QUESTION.into()),
        })
    }
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Event {
    pub id: i64,
    pub channel: String,
    pub kind: String,
    pub subject: Option<String>,
    pub summary: String,
    pub source: String,
    pub at: i64,
    pub deliveries: Value,
}

impl Event {
    pub fn delivered_to(&self) -> Vec<String> {
        match &self.deliveries {
            Value::Array(a) => a
                .iter()
                .filter(|d| d["ok"].as_bool() != Some(false))
                .filter_map(|d| d["target"].as_str().map(str::to_string))
                .collect(),
            _ => vec![],
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Approval {
    pub id: String,
    /// The request in plain words, from access control.
    pub line: String,
    pub from: String,
    pub verb: String,
    pub to: String,
    pub status: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub detail: Option<String>,
    /// For a sensitive tool's request: what the agent wrote, apart from `detail`, which Fleetlayer wrote (sc-9039).
    pub agent_detail: Option<String>,
    pub once: bool,
    /// Approved only by the person's own Touch ID, Face ID or passkey on it, never a plain click (a call a tool always
    /// asks about, such as a 1Password reveal).
    #[serde(default)]
    pub strong: bool,
    /// Whether the viewer may decide it: only the fleet's admins do; anyone else sees their own requests, read-only.
    /// Left out, it's no.
    pub may_decide: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowRole {
    pub role: String,
    pub state: String,
    pub ends_at: Option<i64>,
    pub id: Option<String>,
    pub longest_ms: i64,
    /// Whether the viewer may close it: the fleet's admins. Left out, it's no.
    pub may_close: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowRecord {
    pub id: String,
    pub role: String,
    pub requested_by: String,
    pub opened_at: i64,
    pub ends_at: i64,
    pub closed_at: Option<i64>,
    pub closed_by: Option<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Reading {
    pub kind: String,
    pub key: String,
    pub node: String,
    pub at: String,
    pub data: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tool {
    pub name: String,
    pub node: String,
    pub online: bool,
    pub description: Option<String>,
    pub allow: Vec<String>,
    pub not_offered: Option<String>,
}

/// A device's key that approves requests with Touch ID or Face ID (`docs/approvals.md`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApproverKey {
    pub id: String,
    pub handle: String,
    pub name: String,
    pub node: String,
    pub status: String,
    pub sign_fingerprint: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    /// A first key approves nothing until then (milliseconds).
    pub usable_at: Option<i64>,
}

/// How the signed-in person is told of shares and mentions (`GET /v1/me/notifications`), per kind (`shared`,
/// `mentioned`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Notifications {
    pub kinds: BTreeMap<String, NotifyKind>,
}

/// One kind's routes (`slack`, `email`), or `["default"]` with `chosen: false` while they never chose.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NotifyKind {
    pub chosen: bool,
    pub routes: Vec<String>,
}

/// Who may use what across the fleet (`GET /v1/access`): a row per node, a column per kind of reach and per shared
/// thing, each cell as the access policy decides it now.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AccessMap {
    pub columns: Vec<AccessColumn>,
    pub rows: Vec<AccessRow>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AccessColumn {
    pub key: String,
    pub label: String,
    /// `sessions`, `tool`, `command` or `pages`.
    pub kind: String,
    pub node: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AccessRow {
    pub node: String,
    pub decided_as: String,
    pub sessions: usize,
    pub untrusted: bool,
    pub cells: BTreeMap<String, AccessCell>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AccessCell {
    /// `allowed`, `ask`, `some` or `denied`.
    pub state: String,
    pub allowed: usize,
    pub ask: usize,
    pub total: usize,
}

/// A webhook endpoint (`GET /v1/endpoints`): never its address or secrets, only what it is and how it's protected.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Endpoint {
    pub label: String,
    pub channel: String,
    pub event_count: i64,
    pub last_event_at: Option<i64>,
    /// The sender signs each delivery and the control plane checks it.
    pub signed: bool,
    pub config: EndpointConfig,
}

/// A subject whose events reached no subscriber in the last day (`GET /v1/endpoints`' `unheard`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Unheard {
    pub channel: String,
    pub subject: Option<String>,
    pub events: i64,
    /// How many of them signalled trouble.
    pub troubles: i64,
    pub last_kind: String,
    /// Where the last one went instead: a channel's or the fleet's fallback, or nowhere.
    pub fallback: Option<String>,
    pub last_at: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EndpointConfig {
    /// `github`, `sentry`, `circleci`, `alertmanager`, `generic`; none reads each delivery by its shape.
    pub reader: Option<String>,
}

/// A link to a web service Fleetlayer doesn't run, added on the Services page.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Link {
    pub name: String,
    pub url: String,
    pub description: Option<String>,
    pub added_by: String,
}

/// Whether a service answers its health check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    Up,
    Down(String),
    /// No check (a link, a sign-in client, a plugin service the gateway doesn't route).
    Unchecked,
}

/// One web service the fleet runs or uses, from whatever Fleetlayer knows of it.
#[derive(Debug, Clone)]
pub struct Service {
    /// Its name, as the policy says it (`service:<name>`).
    pub name: String,
    /// The address people open, when one is known.
    pub address: Option<String>,
    /// The node and machine that run it, and the plugin that announced it, when Fleetlayer runs it.
    pub node: Option<String>,
    pub machine: Option<String>,
    pub plugin: Option<String>,
    pub health: Health,
    /// People sign in to it with Fleetlayer's sign-in (it's one of the sign-in service's clients).
    pub signs_in: bool,
    /// Added by hand on the Services page: Fleetlayer doesn't run it.
    pub link: bool,
    /// Its address comes from a link added by hand (`link`, or one the fleet runs that nothing else gave an address):
    /// an admin can remove it.
    pub linked: bool,
    pub description: Option<String>,
}

/// Everything the pages show, read at one moment.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// The control plane refused the fleet read (the token turned down), rather than failing or being away: a problem
    /// at once for the health check, where a restart waits its grace (sc-11879).
    pub fleet_refused: bool,
    pub nodes: Vec<Node>,
    pub sessions: Vec<Session>,
    pub events: Vec<Event>,
    pub approvals: Vec<Approval>,
    /// The approvals that hold for a while now (`/v1/approvals?held=1`), which the Access page revokes (sc-10504).
    pub held: Vec<Approval>,
    pub windows: Vec<WindowRole>,
    pub window_history: Vec<WindowRecord>,
    pub readings: Vec<Reading>,
    pub tools: Vec<Tool>,
    /// Links to services Fleetlayer doesn't run (`/v1/links`).
    pub links: Vec<Link>,
    /// The devices that approve requests with Touch ID or Face ID (`/v1/approver_keys`).
    pub approver_keys: Vec<ApproverKey>,
    /// The signed-in person's notification settings; None for the login key's holder, or a control plane without them.
    pub notifications: Option<Notifications>,
    /// Nodes with no owner, which nobody signed in reads (`GET /v1/nodes/ownerless`): for the dashboard's admins.
    pub ownerless: Vec<String>,
    /// What couldn't be read, per part (`fleet`, `events`...), in words.
    pub errors: BTreeMap<&'static str, String>,
    /// Burn rates and forecasts (`GET /v1/usage/trend`, `trend.rs`), fetched for the Usage page only.
    pub usage_trend: Option<Value>,
    /// The webhook endpoints (`GET /v1/endpoints`), fetched for the Architecture page only.
    pub endpoints: Vec<Endpoint>,
    /// The subjects nobody heard in the last day (`GET /v1/endpoints`), for the Architecture page.
    pub unheard: Vec<Unheard>,
    /// The access map (`GET /v1/access`), fetched for the Architecture page's Access layout only; None without it (a
    /// viewer who isn't an admin, or a control plane without it).
    pub access: Option<AccessMap>,
    /// Needs you's Done list (`GET /v1/todo/done`, sc-11953), fetched for Needs you only; None from a control plane
    /// without it.
    pub done: Option<Vec<crate::todo::done::Done>>,
    /// Needs you's `limits` items (`GET /v1/todo`, sc-13059): sessions at their usage limit that the overflow
    /// account's extra usage could pay for, to choose. Read only while a session is at its limit.
    pub limits: Vec<serde_json::Value>,
}

impl Snapshot {
    /// Machines, each with its nodes (one per Unix user), in name order.
    pub fn machines(&self) -> Vec<(String, Vec<&Node>)> {
        let mut m: BTreeMap<String, Vec<&Node>> = BTreeMap::new();
        for n in &self.nodes {
            m.entry(n.machine().to_string()).or_default().push(n);
        }
        m.into_iter().collect()
    }

    /// The project headings for these sessions, in order: each node's own order (`node.status`), merged; then any
    /// other project a session is under (one a person chose), by name; then `Other` last.
    pub fn project_order(&self, sessions: &[&Session]) -> Vec<String> {
        const OTHER: &str = "Other";
        let mut order: Vec<String> = vec![];
        for n in &self.nodes {
            for p in n.status.iter().flat_map(|s| s.projects.iter()) {
                if p != OTHER && !order.contains(p) {
                    order.push(p.clone());
                }
            }
        }
        let mut extra: Vec<String> = sessions
            .iter()
            .filter_map(|x| x.meta.project.clone())
            .filter(|p| p != OTHER && !order.contains(p))
            .collect();
        extra.sort();
        extra.dedup();
        order.extend(extra);
        order.retain(|p| sessions.iter().any(|x| x.meta.project.as_deref() == Some(p)));
        if sessions.iter().any(|x| x.meta.project.as_deref().is_none_or(|p| p == OTHER)) {
            order.push(OTHER.to_string());
        }
        order
    }

    pub fn live_sessions(&self) -> impl Iterator<Item = &Session> {
        self.sessions.iter().filter(|s| s.is_live())
    }

    /// The live sessions on nodes the viewer can't see: shared with them (sc-9065). Whatever the control plane says of
    /// those nodes, they're in no machine.
    pub fn shared_sessions(&self) -> Vec<&Session> {
        self.live_sessions().filter(|x| !self.nodes.iter().any(|n| n.name == x.node)).collect()
    }

    pub fn sessions_on(&self, node: &str) -> Vec<&Session> {
        self.live_sessions().filter(|s| s.node == node).collect()
    }

    pub fn tools_on(&self, node: &str) -> Vec<&Tool> {
        self.tools.iter().filter(|t| t.node == node).collect()
    }

    pub fn pending_approvals(&self) -> Vec<&Approval> {
        self.approvals.iter().filter(|a| a.status == "pending").collect()
    }

    pub fn open_windows(&self) -> Vec<&WindowRole> {
        self.windows.iter().filter(|w| w.state == "open").collect()
    }

    /// Plugins with a problem, as `(node, plugin, problem)`, from both `node.status` and `plugin.status`.
    pub fn plugin_problems(&self) -> Vec<(String, String, String)> {
        let mut out: BTreeMap<(String, String), String> = BTreeMap::new();
        for n in &self.nodes {
            if let Some(s) = &n.status {
                for p in &s.plugins {
                    if p.health() == "bad" || p.health() == "warn" {
                        let why = p.problem.clone().or_else(|| p.reason.clone()).unwrap_or_else(|| p.state.clone());
                        out.insert((n.name.clone(), p.name.clone()), why);
                    }
                }
            }
        }
        for r in self.readings.iter().filter(|r| r.kind == "plugin.status") {
            if let Some(p) = r.data["problem"].as_str() {
                out.entry((r.node.clone(), r.key.clone())).or_insert_with(|| p.to_string());
            }
        }
        out.into_iter().map(|((n, p), w)| (n, p, w)).collect()
    }

    /// Every web service, merged by name from what Fleetlayer knows: each gateway's routes (with the address people use
    /// and its health check), the services node plugins announce, the sign-in service and its clients, and the links
    /// added by hand. In name order.
    pub fn services(&self) -> Vec<Service> {
        let mut out: BTreeMap<String, Service> = BTreeMap::new();
        let machine_of = |node: &str| self.nodes.iter().find(|n| n.name == node).map(|n| n.machine().to_string());
        let blank = |name: &str| Service {
            name: name.to_string(),
            address: None,
            node: None,
            machine: None,
            plugin: None,
            health: Health::Unchecked,
            signs_in: false,
            link: false,
            linked: false,
            description: None,
        };
        // What each gateway routes.
        for r in self.readings.iter().filter(|r| r.kind == "gateway.services") {
            for g in r.data["services"].as_array().into_iter().flatten() {
                let Some(name) = g["name"].as_str() else { continue };
                let s = out.entry(name.to_string()).or_insert_with(|| blank(name));
                s.address = g["address"].as_str().map(str::to_string).or(s.address.take());
                s.node = Some(r.node.clone());
                s.machine = machine_of(&r.node);
                if let Some(p) = g["source"].as_str().filter(|p| *p != "listed") {
                    s.plugin = Some(p.to_string());
                }
                s.health = match (g["up"].as_bool(), g["error"].as_str()) {
                    (Some(true), _) => Health::Up,
                    (Some(false), e) => Health::Down(e.unwrap_or("its health check fails").to_string()),
                    (None, _) => Health::Unchecked,
                };
            }
            if let Some(page) = r.data["statusPage"].as_str() {
                let s = out.entry("fleetlayer".into()).or_insert_with(|| blank("fleetlayer"));
                s.address = Some(page.to_string());
                s.node = Some(r.node.clone());
                s.machine = machine_of(&r.node);
                s.plugin = Some("gateway".into());
                s.health = Health::Up;
                s.description = Some("The gateway's status page: what's running and where alerts go".into());
            }
        }
        // What node plugins announce (even when no gateway routes it).
        for n in &self.nodes {
            for p in n.status.iter().flat_map(|s| s.plugins.iter()).filter(|p| p.enabled) {
                for name in &p.services {
                    let s = out.entry(name.clone()).or_insert_with(|| blank(name));
                    if s.node.is_none() {
                        s.node = Some(n.name.clone());
                        s.machine = Some(n.machine().to_string());
                    }
                    if s.plugin.is_none() {
                        s.plugin = Some(p.name.clone());
                    }
                    if s.address.is_none() {
                        s.address = p.addresses.get(name).cloned();
                    }
                    if s.health == Health::Unchecked && p.health() == "bad" {
                        s.health = Health::Down(
                            p.problem.clone().or_else(|| p.reason.clone()).unwrap_or_else(|| p.state.clone()),
                        );
                    }
                }
            }
        }
        // The sign-in service and the services that sign in through it.
        for r in self.readings.iter().filter(|r| r.kind == "signin.clients") {
            if let Some(issuer) = r.data["issuer"].as_str() {
                let s = out.entry("signin".into()).or_insert_with(|| blank("signin"));
                s.address.get_or_insert_with(|| issuer.to_string());
            }
            for c in r.data["clients"].as_array().into_iter().flatten() {
                let Some(name) = c["name"].as_str() else { continue };
                let s = out.entry(name.to_string()).or_insert_with(|| blank(name));
                s.signs_in = true;
                if s.address.is_none() {
                    s.address = c["address"].as_str().map(str::to_string);
                }
            }
        }
        // Links added by hand: a service of their own, or the address of one the fleet runs that nothing else gave.
        for l in &self.links {
            let s = out.entry(l.name.clone()).or_insert_with(|| blank(&l.name));
            if s.address.is_none() {
                s.link = s.node.is_none();
                s.linked = true;
                s.address = Some(l.url.clone());
            }
            if s.description.is_none() {
                s.description = l.description.clone();
            }
        }
        out.into_values().collect()
    }

    /// What a signed-in person who isn't one of the dashboard's admins sees: no machines nobody owns. Their requests,
    /// role windows and approver keys are the control plane's answer for them already (only their own, read-only).
    pub fn for_non_admin(&self) -> Snapshot {
        let mut s = Snapshot { ownerless: vec![], ..self.clone() };
        s.errors.remove("machines nobody owns");
        s
    }

    /// Add `/v1/links`'s answer.
    pub fn with_links(mut self, links: Result<Value, Failed>) -> Snapshot {
        match links {
            Ok(v) => self.links = serde_json::from_value(v["links"].clone()).unwrap_or_default(),
            Err(e) => {
                self.errors.insert("links", e.to_string());
            }
        }
        self
    }

    pub fn with_held(mut self, held: Result<Value, Failed>) -> Snapshot {
        match held {
            Ok(v) => self.held = serde_json::from_value(v["approvals"].clone()).unwrap_or_default(),
            Err(e) => {
                self.errors.insert("standing approvals", e.to_string());
            }
        }
        self
    }

    pub fn with_approver_keys(mut self, keys: Result<Value, Failed>) -> Snapshot {
        match keys {
            Ok(v) => self.approver_keys = serde_json::from_value(v["keys"].clone()).unwrap_or_default(),
            Err(e) => {
                self.errors.insert("approver keys", e.to_string());
            }
        }
        self
    }

    pub fn with_notifications(mut self, n: Option<Result<Value, Failed>>) -> Snapshot {
        match n {
            Some(Ok(v)) => self.notifications = serde_json::from_value(v).ok(),
            None => {}
            Some(Err(e)) => {
                self.errors.insert("notification settings", e.to_string());
            }
        }
        self
    }

    fn attach_status(&mut self) {
        for r in self.readings.iter().filter(|r| r.kind == "node.status") {
            if let Some(n) = self.nodes.iter_mut().find(|n| n.name == r.key && n.name == r.node)
                && let Ok(mut s) = serde_json::from_value::<NodeStatus>(r.data.clone())
            {
                s.at = r.at.clone();
                n.status = Some(s);
            }
        }
    }

    /// Build from the API's answers (also what the demo hands over).
    pub fn from_parts(
        fleet: Result<Value, Failed>,
        events: Result<Value, Failed>,
        approvals: Result<Value, Failed>,
        windows: Result<Value, Failed>,
        readings: Result<Value, Failed>,
        tools: Result<Value, Failed>,
    ) -> Snapshot {
        let mut s = Snapshot::default();
        fn take<T: serde::de::DeserializeOwned>(
            errors: &mut BTreeMap<&'static str, String>,
            part: &'static str,
            r: &Result<Value, Failed>,
            key: &str,
        ) -> Vec<T> {
            match r {
                Ok(v) => serde_json::from_value(v[key].clone()).unwrap_or_else(|e| {
                    errors.insert(part, format!("{part}: {e}"));
                    vec![]
                }),
                Err(e) => {
                    errors.insert(part, e.to_string());
                    vec![]
                }
            }
        }
        s.fleet_refused = matches!(fleet, Err(Failed::Unauthorized(_)));
        let e = &mut s.errors;
        s.nodes = take(e, "fleet", &fleet, "nodes");
        // A shared session's node is no machine of theirs: its sessions show as shared, not under it.
        s.nodes.retain(|n: &Node| !n.shared);
        s.sessions = take(e, "fleet", &fleet, "sessions");
        s.events = take(e, "events", &events, "events");
        s.approvals = take(e, "approvals", &approvals, "approvals");
        s.windows = take(e, "windows", &windows, "roles");
        s.window_history = take(e, "windows", &windows, "windows");
        s.readings = take(e, "readings", &readings, "readings");
        s.tools = take(e, "tools", &tools, "tools");
        s.attach_status();
        s
    }
}

/// The newest snapshot for each viewer, so several people (and the live refresh) don't each cost the control plane a
/// round of calls. What a viewer may read differs per person (sc-8662): the fleet, the events and the readings are read
/// as each signed-in person (`Fleetlayer-Person`, so the control plane answers with what they may read), and so are
/// the requests, role windows and approver keys (an admin's all, anyone else's own, sc-8671); the tools are only those
/// on the nodes in their fleet. The rest (tools, links, the machines nobody owns) is read once;
/// [`Snapshot::for_non_admin`] says what of it a viewer who isn't an admin sees.
///
/// A page never waits on the control plane while a snapshot is kept for its viewer (Nathan, 9 Dec 2026: Needs you took
/// 5-10 s whenever the last read was more than a few seconds old, while the plane's fleet read took 1-5 s). Past
/// [`FRESH`] the kept one is shown and [`Cache::refresher`] reads a new one in the background; only a viewer with
/// nothing kept (the first page after the dashboard starts) waits for a read. After an action ([`Cache::forget`]) a
/// page waits up to [`AFTER_ACTION`] for that read, so it shows the change, and a request decided here shows decided
/// at once ([`Cache::decided`]). A read that can't reach the control plane while a good snapshot is kept for that viewer
/// (a restart) keeps the good one for up to [`OUTAGE`], so a routine restart never blanks a page; a refusal replaces it
/// at once. The refresher reads every viewer's snapshot through one queue, one at a time: fine for a household, but
/// with many viewers on a slow control plane a person's refresh waits behind others'.
///
/// The snapshots are held only while one is looked up or put back, never while one is read from the control plane: a
/// refresh that takes seconds never holds up a person's action that can go on what's kept ([`Cache::kept`], sc-10605).
pub struct Cache {
    shared: Mutex<Option<(Instant, Shared)>>,
    /// By person ID; None for the login key's holder, who reads with the token's own rights.
    per_person: Mutex<std::collections::HashMap<Option<String>, Kept>>,
    /// One read of the control plane at a time: viewers who ask together wait for it and take what it read.
    refresh: Mutex<()>,
    /// Bumped by [`Cache::forget`]: a read that began before it isn't kept, since it may show what was just changed.
    generation: std::sync::atomic::AtomicU64,
    /// Viewers whose snapshot [`Cache::refresher`] should read again, and the ones asked for and not read yet.
    wants: tokio::sync::mpsc::UnboundedSender<Option<String>>,
    wanted: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<Option<String>>>>,
    asked: std::sync::Mutex<std::collections::HashSet<Option<String>>>,
    /// Whether [`Cache::refresher`] runs: without it (a test's dashboard), a stale snapshot is read again in place.
    background: std::sync::atomic::AtomicBool,
    /// Wakes a page waiting after an action when a read is put back.
    read_done: tokio::sync::Notify,
    /// Requests decided here, by ID (approved or not) and when: shown decided until a read shows them so, however slow
    /// that read is.
    decided: std::sync::Mutex<std::collections::HashMap<String, (bool, Instant)>>,
    /// The dashboard's own node, which opens the sealed summaries in a signed-in person's fleet (sc-10505).
    node: std::sync::OnceLock<fleetlayer_plugin::Peer>,
}

impl Default for Cache {
    fn default() -> Cache {
        let (wants, wanted) = tokio::sync::mpsc::unbounded_channel();
        Cache {
            shared: Mutex::default(),
            per_person: Mutex::default(),
            refresh: Mutex::default(),
            generation: Default::default(),
            wants,
            wanted: Mutex::new(Some(wanted)),
            asked: Default::default(),
            background: Default::default(),
            read_done: tokio::sync::Notify::new(),
            decided: Default::default(),
            node: std::sync::OnceLock::new(),
        }
    }
}

/// A viewer's snapshot, when it was read, whether something changed since ([`Cache::forget`]), and since when reads
/// of their fleet have found the control plane unreachable while this one was kept instead.
struct Kept {
    at: Instant,
    snap: std::sync::Arc<Snapshot>,
    changed: bool,
    failing_since: Option<Instant>,
}

/// The parts read once for every viewer.
#[derive(Clone)]
struct Shared {
    tools: Result<Value, Failed>,
    links: Result<Value, Failed>,
    ownerless: Result<Value, Failed>,
}

/// How old a snapshot may be and still be shown without asking for a new one.
const FRESH: Duration = Duration::from_secs(3);

/// Viewers' snapshots kept at most: a person who stopped looking is dropped when the next one is made.
const KEPT: usize = 64;

/// How long an action can go on a kept snapshot ([`Cache::kept`]).
const KEPT_FOR: Duration = Duration::from_secs(60);

/// How long a snapshot is shown while a new one is read in the background.
const STALE_FOR: Duration = Duration::from_secs(10 * 60);

/// How long a page after an action waits for the read that shows it: longer than a read takes when the control plane
/// is slow (1-5 s on 9 Dec 2026, sc-11652). A decided request shows decided at once whatever the wait
/// ([`Cache::decided`]).
const AFTER_ACTION: Duration = Duration::from_secs(6);

/// How long failing reads keep the last good snapshot before a page says the control plane can't be reached.
const OUTAGE: Duration = Duration::from_secs(30);

/// How a page's snapshot was found, for its `Server-Timing`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// Read within [`FRESH`].
    Fresh,
    /// Older, shown while a new one is read in the background.
    Stale,
    /// Read for this page: nothing was kept, or it waited after an action.
    Read,
}

impl Found {
    pub fn word(self) -> &'static str {
        match self {
            Found::Fresh => "fresh",
            Found::Stale => "stale",
            Found::Read => "read",
        }
    }
}

impl Cache {
    /// The snapshot `person` (their ID; None: the login key's holder) may see.
    pub async fn get(&self, source: &Source, person: Option<&str>) -> std::sync::Arc<Snapshot> {
        self.get_found(source, person).await.0
    }

    /// [`Cache::get`], and how it was found.
    pub async fn get_found(&self, source: &Source, person: Option<&str>) -> (std::sync::Arc<Snapshot>, Found) {
        let (snap, found) = self.find(source, person).await;
        (self.with_decided(snap), found)
    }

    /// A request decided here: shown decided from now on, until a read shows it so or a minute has passed.
    pub fn decided(&self, id: &str, approved: bool) {
        let mut d = self.decided.lock().unwrap_or_else(|e| e.into_inner());
        d.retain(|_, (_, at)| at.elapsed() < KEPT_FOR);
        d.insert(id.to_string(), (approved, Instant::now()));
    }

    /// `snap` with the requests decided here shown decided, when a read hasn't caught up with them yet.
    fn with_decided(&self, snap: std::sync::Arc<Snapshot>) -> std::sync::Arc<Snapshot> {
        let mut d = self.decided.lock().unwrap_or_else(|e| e.into_inner());
        d.retain(|_, (_, at)| at.elapsed() < KEPT_FOR);
        if !snap.approvals.iter().any(|a| a.status == "pending" && d.contains_key(&a.id)) {
            return snap;
        }
        let mut s = (*snap).clone();
        for a in s.approvals.iter_mut().filter(|a| a.status == "pending") {
            if let Some((approved, _)) = d.get(&a.id) {
                a.status = if *approved { "approved" } else { "denied" }.into();
            }
        }
        std::sync::Arc::new(s)
    }

    async fn find(&self, source: &Source, person: Option<&str>) -> (std::sync::Arc<Snapshot>, Found) {
        let key = person.map(str::to_string);
        if let Some(s) = self.within(&key, FRESH).await {
            return (s, Found::Fresh);
        }
        if self.background.load(std::sync::atomic::Ordering::SeqCst) {
            let kept = {
                let per = self.per_person.lock().await;
                per.get(&key).filter(|k| k.at.elapsed() < STALE_FOR).map(|k| (k.snap.clone(), k.changed))
            };
            if let Some((snap, changed)) = kept {
                // Registered before asking, so a read put back in between still wakes the wait below.
                let done = self.read_done.notified();
                tokio::pin!(done);
                done.as_mut().enable();
                self.ask(&key);
                if !changed {
                    return (snap, Found::Stale);
                }
                let waited = tokio::time::timeout(AFTER_ACTION, async {
                    loop {
                        done.as_mut().await;
                        if let Some(s) = self.unchanged(&key).await {
                            return s;
                        }
                        done.set(self.read_done.notified());
                        done.as_mut().enable();
                    }
                })
                .await;
                return match waited {
                    Ok(s) => (s, Found::Read),
                    Err(_) => (snap, Found::Stale),
                };
            }
        }
        let _one = self.refresh.lock().await;
        // Read by whoever held the lock before us.
        if let Some(s) = self.within(&key, FRESH).await {
            return (s, Found::Fresh);
        }
        (self.read(source, key).await, Found::Read)
    }

    /// Ask [`Cache::refresher`] to read `key`'s snapshot again, once however many pages ask.
    fn ask(&self, key: &Option<String>) {
        if self.asked.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone()) {
            let _ = self.wants.send(key.clone());
        }
    }

    /// Read the snapshots pages ask for ([`Cache::get`]) in the background, one at a time, for as long as the
    /// dashboard runs. Started once with the server; pages wait on a read only while it isn't running.
    pub async fn refresher(app: std::sync::Arc<crate::web::App>) {
        let Some(mut wanted) = app.cache.wanted.lock().await.take() else { return };
        app.cache.background.store(true, std::sync::atomic::Ordering::SeqCst);
        // Should this ever stop (a panic), pages go back to reading for themselves rather than showing what's kept.
        struct Stopped<'a>(&'a Cache);
        impl Drop for Stopped<'_> {
            fn drop(&mut self) {
                self.0.background.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _stopped = Stopped(&app.cache);
        while let Some(key) = wanted.recv().await {
            app.cache.asked.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            let _one = app.cache.refresh.lock().await;
            if app.cache.within(&key, FRESH).await.is_none() || app.cache.unchanged(&key).await.is_none() {
                app.cache.read(&app.source, key).await;
            }
        }
    }

    /// The snapshot kept for `key` when nothing changed since it was read.
    async fn unchanged(&self, key: &Option<String>) -> Option<std::sync::Arc<Snapshot>> {
        let per = self.per_person.lock().await;
        per.get(key).filter(|k| !k.changed && k.at.elapsed() < STALE_FOR).map(|k| k.snap.clone())
    }

    /// Read `key`'s snapshot from the control plane and keep it; the caller holds `refresh`. A read that couldn't reach
    /// the control plane for the fleet (a restart) keeps that viewer's good snapshot for up to [`OUTAGE`] and answers
    /// with it; a refusal (their access taken away) replaces it at once.
    async fn read(&self, source: &Source, key: Option<String>) -> std::sync::Arc<Snapshot> {
        let generation = self.generation.load(std::sync::atomic::Ordering::SeqCst);
        let (s, down) = self.fetch(source, key.as_deref()).await;
        let s = std::sync::Arc::new(s);
        let mut per = self.per_person.lock().await;
        per.retain(|_, k| k.at.elapsed() < STALE_FOR);
        if down && let Some(good) = per.get_mut(&key).filter(|k| !k.snap.errors.contains_key("fleet")) {
            let started = *good.failing_since.get_or_insert_with(Instant::now);
            if started.elapsed() < OUTAGE {
                tracing::info!(failing_for = ?started.elapsed(), "the fleet can't be read: showing the last snapshot");
                let good = good.snap.clone();
                drop(per);
                self.read_done.notify_waiters();
                return good;
            }
        }
        if self.generation.load(std::sync::atomic::Ordering::SeqCst) == generation {
            if per.len() >= KEPT && !per.contains_key(&key) {
                // The one who looked longest ago makes room.
                let oldest = per.iter().min_by_key(|(_, k)| k.at).map(|(k, _)| k.clone());
                oldest.map(|o| per.remove(&o));
            }
            per.insert(key, Kept { at: Instant::now(), snap: s.clone(), changed: false, failing_since: None });
        }
        drop(per);
        self.read_done.notify_waiters();
        s
    }

    /// One round of calls to the control plane for `person`'s snapshot, and whether the fleet's read failed because the
    /// control plane couldn't be reached (rather than refused it).
    async fn fetch(&self, source: &Source, person: Option<&str>) -> (Snapshot, bool) {
        match source {
            Source::Control(c) => {
                let mine = async {
                    tokio::join!(
                        c.get_for("/v1/fleet", person),
                        // The events are read only for the pages that show them (`App::with_events`): asked as a
                        // person, the control plane reads its last thousand with their bodies to choose them, and
                        // every page's refresh asked for them (8 Dec 2026: the plane at two cores on that query).
                        async { Ok::<Value, Failed>(serde_json::json!({"events": []})) },
                        c.get_for("/v1/readings", person),
                        c.get_for("/v1/approvals", person),
                        c.get_for("/v1/windows", person),
                        c.get_for("/v1/approver_keys", person),
                        c.get_for("/v1/approvals?held=1", person),
                        // Only a signed-in person has settings of their own.
                        async {
                            match person {
                                Some(_) => Some(c.get_for("/v1/me/notifications", person).await),
                                None => None,
                            }
                        },
                    )
                };
                let ((mut fleet, events, readings, approvals, windows, keys, held, notify), shared) =
                    tokio::join!(mine, self.shared(c));
                // A signed-in person's sealed summaries, opened by the dashboard's own node where they're sealed to it
                // (sc-10505): the control plane answered which sessions they may read, and holds only the envelopes.
                if let (Ok(f), Some(person), Some(peer)) = (fleet.as_mut(), person, self.node.get()) {
                    crate::through_node::open_summaries(peer, f, person).await;
                }
                let down = matches!(fleet, Err(Failed::Down(_)));
                let mut s = Snapshot::from_parts(fleet, events, approvals, windows, readings, shared.tools)
                    .with_links(shared.links)
                    .with_approver_keys(keys)
                    .with_held(held)
                    .with_notifications(notify);
                match &shared.ownerless {
                    Ok(v) => s.ownerless = serde_json::from_value(v["nodes"].clone()).unwrap_or_default(),
                    Err(e) => {
                        s.errors.insert("machines nobody owns", e.to_string());
                    }
                }
                if person.is_some() {
                    // A tool is shared by a node: shown only where the control plane showed the node to them.
                    let nodes: std::collections::HashSet<String> = s.nodes.iter().map(|n| n.name.clone()).collect();
                    s.tools.retain(|t| nodes.contains(&t.node));
                }
                (s, down)
            }
            Source::Demo(d) => (d.snapshot(), false),
        }
    }

    /// The dashboard's node, set once at start: sealed summaries are opened through it from then on.
    pub fn open_through(&self, peer: fleetlayer_plugin::Peer) {
        let _ = self.node.set(peer);
    }

    /// The snapshot kept for `person` (as [`Cache::get`] names them), however old within [`KEPT_FOR`], without reading
    /// the control plane or waiting for a read in progress: for an action that can go on what the person was shown.
    pub async fn kept(&self, person: Option<&str>) -> Option<std::sync::Arc<Snapshot>> {
        self.within(&person.map(str::to_string), KEPT_FOR).await
    }

    /// [`Cache::kept`] without waiting: None while a read holds the cache (rarely, and only for a moment), for drawing
    /// the page around what was just read.
    pub fn kept_now(&self, person: Option<&str>) -> Option<std::sync::Arc<Snapshot>> {
        let per = self.per_person.try_lock().ok()?;
        per.get(&person.map(str::to_string)).filter(|k| k.at.elapsed() < KEPT_FOR).map(|k| k.snap.clone())
    }

    async fn within(&self, key: &Option<String>, age: Duration) -> Option<std::sync::Arc<Snapshot>> {
        let per = self.per_person.lock().await;
        per.get(key).filter(|k| k.at.elapsed() < age).map(|k| k.snap.clone())
    }

    async fn shared(&self, c: &Control) -> Shared {
        let mut last = self.shared.lock().await;
        if let Some((at, s)) = last.as_ref()
            && at.elapsed() < FRESH
        {
            return s.clone();
        }
        let (tools, links, ownerless) =
            tokio::join!(c.get("/v1/tools"), c.get("/v1/links"), c.get("/v1/nodes/ownerless"));
        let s = Shared { tools, links, ownerless };
        *last = Some((Instant::now(), s.clone()));
        s
    }

    /// How many times [`Cache::forget`] has run.
    #[cfg(test)]
    pub fn forgotten(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Something changed (an action): every kept snapshot is read again before it's shown fresh, and a page waits a
    /// moment for that read ([`AFTER_ACTION`]). They're kept meanwhile, so a page never waits longer than that.
    pub async fn forget(&self) {
        self.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.shared.lock().await = None;
        for k in self.per_person.lock().await.values_mut() {
            k.changed = true;
            k.at = k.at.checked_sub(FRESH).unwrap_or(k.at);
        }
    }
}

/// Who did something, in words: a machine's own shell (`-@laptop`) is "a shell on laptop", never the raw `-@` form
/// (Nathan, 10 Dec 2026); anyone else stays as given.
/// "from a shell on laptop" for a handoff a shell made (`-@laptop`); None for a session, which is named as itself.
pub fn from_shell(by: &str) -> Option<String> {
    by.starts_with("-@").then(|| format!("from {}", who_plain(by)))
}

pub fn who_plain(who: &str) -> String {
    match who.strip_prefix("-@") {
        Some(node) => format!("a shell on {node}"),
        None => who.to_string(),
    }
}

#[cfg(test)]
impl Cache {
    /// Make every kept snapshot `by` older, as if the page had stopped refreshing that long ago.
    pub(crate) async fn age(&self, by: Duration) {
        for k in self.per_person.lock().await.values_mut() {
            k.at = k.at.checked_sub(by).unwrap_or(k.at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A session waiting for nothing but the person's answer to a question it asked needs them: "Needs you", with the
    /// question, never "Idle" under it (sc-12390). One still working stays working; one with no question stays idle.
    #[test]
    fn a_session_waiting_on_its_question_needs_the_person() {
        let form = json!([{"id": "q_dk3p", "version": 1, "plugin": "questions", "title": "Add a deploy key for edge",
            "askedAt": "2026-12-15T09:00:00Z", "questions": [{"header": "Deploy key", "kind": "done",
            "question": "Create a deploy key", "options": [{"label": "Done"}]}]}]);
        let session = |status: &str, forms: Option<Value>| -> Session {
            let mut v = json!({"sessionId": "f4e2", "meta": {"status": status, "tab": "deploy"}});
            if let Some(f) = forms {
                v["meta"]["forms"] = f;
            }
            serde_json::from_value(v).unwrap()
        };
        for status in ["idle", "done"] {
            let x = session(status, Some(form.clone()));
            assert_eq!(x.status(), "blocked", "{status}");
            assert_eq!(x.prompt_line().as_deref(), Some("Add a deploy key for edge"));
        }
        let mut untitled = form.clone();
        untitled[0]["title"] = Value::Null;
        assert_eq!(session("idle", Some(untitled)).prompt_line().as_deref(), Some("Create a deploy key"));
        let working = session("working", Some(form));
        assert_eq!((working.status(), working.prompt_line()), ("working", None));
        assert_eq!(session("idle", None).status(), "idle");
    }

    /// An action goes on what's kept while a read of the control plane is in progress, and a stale snapshot is kept
    /// for it up to a minute (sc-10605).
    #[tokio::test]
    async fn a_kept_snapshot_never_waits_for_a_refresh() {
        let cache = Cache::default();
        let snap = std::sync::Arc::new(Snapshot::default());
        cache.per_person.lock().await.insert(
            Some("p".into()),
            Kept { at: Instant::now(), snap: snap.clone(), changed: false, failing_since: None },
        );
        cache.age(Duration::from_secs(30)).await;
        let reading = cache.refresh.lock().await;
        let kept = tokio::time::timeout(Duration::from_millis(200), cache.kept(Some("p"))).await;
        assert!(kept.expect("no wait for the read in progress").is_some_and(|k| std::sync::Arc::ptr_eq(&k, &snap)));
        assert!(cache.within(&Some("p".into()), FRESH).await.is_none(), "too old for a page");
        drop(reading);
        cache.age(Duration::from_secs(31)).await;
        assert!(cache.kept(Some("p")).await.is_none(), "kept a minute at most");

        // A forget moves the generation on, so a read begun before it isn't kept; one after it is.
        let source = Source::Demo(crate::demo::Demo::new());
        let generation = cache.generation.load(std::sync::atomic::Ordering::SeqCst);
        cache.forget().await;
        assert_ne!(cache.generation.load(std::sync::atomic::Ordering::SeqCst), generation);
        cache.get(&source, Some("p")).await;
        assert!(cache.kept(Some("p")).await.is_some(), "a read after the forget is kept");
    }

    /// A fake control plane whose fleet read answers with one node (`OK`), hangs (`HANG`), fails (`FAIL`, a 500) or
    /// refuses (`REFUSE`, a 403) for the person named `mode_for` (everyone while it's empty), with one pending request,
    /// and how many fleet reads it has had.
    const OK: u8 = 0;
    const HANG: u8 = 1;
    const FAIL: u8 = 2;
    const REFUSE: u8 = 3;

    struct Plane {
        mode: std::sync::atomic::AtomicU8,
        mode_for: std::sync::Mutex<String>,
        reads: std::sync::atomic::AtomicUsize,
    }

    async fn plane() -> (std::sync::Arc<crate::web::App>, std::sync::Arc<Plane>) {
        use axum::routing::get;
        let p = std::sync::Arc::new(Plane { mode: OK.into(), mode_for: Default::default(), reads: 0.into() });
        let p1 = p.clone();
        let router = axum::Router::new()
            .route(
                "/v1/fleet",
                get(move |h: axum::http::HeaderMap| async move {
                    p1.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let who = h.get("fleetlayer-person").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                    let only = p1.mode_for.lock().unwrap().clone();
                    let mode = if only.is_empty() || only == who {
                        p1.mode.load(std::sync::atomic::Ordering::SeqCst)
                    } else {
                        OK
                    };
                    match mode {
                        HANG => {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                            (axum::http::StatusCode::OK, axum::Json(json!({})))
                        }
                        FAIL => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, axum::Json(json!({}))),
                        REFUSE => (axum::http::StatusCode::FORBIDDEN, axum::Json(json!({"message": "no"}))),
                        _ => {
                            (axum::http::StatusCode::OK, axum::Json(json!({"nodes": [{"name": "n1"}], "sessions": []})))
                        }
                    }
                }),
            )
            .route(
                "/v1/approvals",
                get(|| async { axum::Json(json!({"approvals": [{"id": "r1", "status": "pending"}]})) }),
            )
            .fallback(|| async { axum::Json(json!({})) });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
        let c = Control::new(&url, "t").unwrap();
        let app = crate::web::App::new(Source::Control(c), crate::auth::Auth::open(), None, vec![]);
        (std::sync::Arc::new(app), p)
    }

    fn set(p: &Plane, mode: u8) {
        p.mode.store(mode, std::sync::atomic::Ordering::SeqCst);
    }

    fn reads(p: &Plane) -> usize {
        p.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Needs you took 5-10 s whenever its snapshot was more than a few seconds old (Nathan, 9 Dec 2026): a page with a
    /// snapshot kept shows it at once, however slow the control plane, and the refresher reads a new one behind it.
    #[tokio::test]
    async fn a_page_never_waits_on_a_slow_control_plane() {
        let (app, p) = plane().await;
        tokio::spawn(Cache::refresher(app.clone()));
        while !app.cache.background.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Nothing kept: the first page reads.
        let (s, found) = app.cache.get_found(&app.source, None).await;
        assert_eq!((found, s.nodes.len()), (Found::Read, 1));

        // Kept but old, and the control plane hangs: shown at once, and a read is asked for behind it.
        set(&p, HANG);
        app.cache.age(Duration::from_secs(5)).await;
        let fast = tokio::time::timeout(Duration::from_millis(300), app.cache.get_found(&app.source, None));
        let (s, found) = fast.await.expect("a page doesn't wait on a hanging control plane");
        assert_eq!((found, s.nodes.len()), (Found::Stale, 1));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(reads(&p), 2, "the refresher reads in the background");

        // Several pages at once ask for one read between them.
        for _ in 0..5 {
            app.cache.get_found(&app.source, None).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(reads(&p), 2, "one read in progress and at most one asked for behind it");

        // After an action, a page waits a moment for the read that shows it, and no longer.
        app.cache.forget().await;
        let started = Instant::now();
        let (s, found) = app.cache.get_found(&app.source, None).await;
        assert!(started.elapsed() < AFTER_ACTION + Duration::from_millis(500), "{:?}", started.elapsed());
        assert_eq!((found, s.nodes.len()), (Found::Stale, 1));
    }

    /// After an action, the page waits for the read that shows it when the control plane answers.
    #[tokio::test]
    async fn a_page_after_an_action_shows_the_new_read() {
        let (app, p) = plane().await;
        tokio::spawn(Cache::refresher(app.clone()));
        while !app.cache.background.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        app.cache.get_found(&app.source, None).await;
        app.cache.forget().await;
        let (_, found) = app.cache.get_found(&app.source, None).await;
        assert_eq!((found, reads(&p)), (Found::Read, 2));
        let (_, found) = app.cache.get_found(&app.source, None).await;
        assert_eq!((found, reads(&p)), (Found::Fresh, 2));
    }

    /// The page after deciding a request shows it decided, however slow the control plane is.
    #[tokio::test]
    async fn a_decided_request_shows_decided_at_once() {
        let (app, p) = plane().await;
        tokio::spawn(Cache::refresher(app.clone()));
        while !app.cache.background.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let (s, _) = app.cache.get_found(&app.source, None).await;
        assert_eq!(s.pending_approvals().len(), 1);
        set(&p, HANG);
        app.cache.decided("r1", true);
        app.cache.forget().await;
        app.cache.age(Duration::from_secs(5)).await;
        let (s, _) = app.cache.get_found(&app.source, None).await;
        assert!(s.pending_approvals().is_empty(), "shown decided while the read hangs");
        assert_eq!(s.approvals[0].status, "approved");
    }

    /// A deploy restarting the control plane never blanks a page: reads that can't reach it keep that viewer's last
    /// good snapshot for [`OUTAGE`], then the page says the fleet can't be read, and the first good read clears it
    /// (Nathan saw "Can't reach the control plane" on Needs you after a 12 s restart, 9 Dec 2026). Each viewer has
    /// their own clock, so another's good reads never stretch it.
    #[tokio::test]
    async fn a_restart_keeps_the_last_snapshot_until_a_real_outage() {
        let (app, p) = plane().await;
        let get = |who: &'static str| app.cache.get(&app.source, Some(who));
        assert!(!get("a").await.errors.contains_key("fleet"));
        assert!(!get("b").await.errors.contains_key("fleet"));
        *p.mode_for.lock().unwrap() = "a".into();
        set(&p, FAIL);
        app.cache.age(Duration::from_secs(5)).await;
        let s = get("a").await;
        assert!(!s.errors.contains_key("fleet") && s.nodes.len() == 1, "kept through a few seconds of failures");
        assert!(!get("b").await.errors.contains_key("fleet"), "b reads fine meanwhile");
        let since = |who: &str| app.cache.per_person.try_lock().unwrap()[&Some(who.to_string())].failing_since;
        assert!(since("a").is_some(), "b's good read doesn't reset a's clock");

        app.cache.per_person.lock().await.get_mut(&Some("a".to_string())).unwrap().failing_since =
            Instant::now().checked_sub(OUTAGE + Duration::from_secs(1));
        app.cache.age(Duration::from_secs(5)).await;
        assert!(get("a").await.errors.contains_key("fleet"), "past the outage, the page says so");

        set(&p, OK);
        app.cache.age(Duration::from_secs(5)).await;
        assert!(!get("a").await.errors.contains_key("fleet"), "it recovers by itself");
        assert!(since("a").is_none());
    }

    /// A refusal (the viewer's access taken away) is never ridden out: their next page shows no fleet.
    #[tokio::test]
    async fn a_refused_read_replaces_the_snapshot_at_once() {
        let (app, p) = plane().await;
        assert_eq!(app.cache.get(&app.source, Some("a")).await.nodes.len(), 1);
        assert_eq!(app.cache.get(&app.source, Some("b")).await.nodes.len(), 1);
        *p.mode_for.lock().unwrap() = "a".into();
        set(&p, REFUSE);
        app.cache.age(Duration::from_secs(5)).await;
        let a = app.cache.get(&app.source, Some("a")).await;
        assert!(a.errors.contains_key("fleet") && a.nodes.is_empty(), "{:?}", a.errors);
        assert_eq!(app.cache.get(&app.source, Some("b")).await.nodes.len(), 1);
    }

    #[test]
    fn a_node_gets_its_status_and_problems_come_from_both_readings() {
        let s = Snapshot::from_parts(
            Ok(json!({"nodes": [{"name": "laptop", "machine": "laptop", "online": true}], "sessions": [
                {"sessionId": "s1", "node": "laptop", "meta": {"tab": "api", "status": "working"}},
                {"sessionId": "s2", "node": "laptop", "meta": {"tab": "old"}, "ended": {"at": "x"}},
                {"sessionId": "s3", "node": "laptop", "meta": {"tab": "q", "status": "idle",
                    "prompt": {"kind": "permission", "tool": {"name": "Bash"}}}}]})),
            Ok(json!({"events": []})),
            Ok(
                json!({"approvals": [{"id": "a1", "status": "pending", "from": "x@laptop", "verb": "use_tool", "to": "browser@laptop"}]}),
            ),
            Ok(json!({"roles": [{"role": "ops", "state": "open", "longestMs": 1}], "windows": []})),
            Ok(json!({"readings": [
                {"kind": "node.status", "key": "laptop", "node": "laptop", "at": "t",
                 "data": {"healthy": false, "problem": "plugin herdr is restarting", "plugins": [
                    {"name": "herdr", "enabled": true, "state": "restarting", "reason": "exited"}]}},
                {"kind": "plugin.status", "key": "cookies", "node": "laptop", "at": "t", "data": {"problem": "no access"}}]})),
            Ok(json!({"tools": []})),
        );
        assert!(s.errors.is_empty(), "{:?}", s.errors);
        assert_eq!(s.nodes[0].status.as_ref().unwrap().plugins[0].health(), "warn");
        assert_eq!(s.plugin_problems().len(), 2);
        assert_eq!(s.live_sessions().count(), 2);
        assert_eq!(s.sessions[2].status(), "blocked");
        assert_eq!(s.sessions[2].prompt_line().as_deref(), Some("Wants to run Bash"));
        assert_eq!(s.pending_approvals().len(), 1);
        assert_eq!(s.open_windows().len(), 1);
    }

    #[test]
    fn services_merge_the_gateway_s_routes_plugins_sign_in_clients_and_links() {
        let s = Snapshot::from_parts(
            Ok(json!({"nodes": [{"name": "edge", "machine": "vps", "online": true}], "sessions": []})),
            Ok(json!({"events": []})),
            Ok(json!({"approvals": []})),
            Ok(json!({"roles": [], "windows": []})),
            Ok(json!({"readings": [
                {"kind": "gateway.services", "key": "edge", "node": "edge", "at": "t", "data": {
                    "statusPage": "https://fleetlayer.fleet.example",
                    "services": [
                        {"name": "pages", "address": "https://pages.fleet.example", "source": "pages", "up": true},
                        {"name": "deck", "address": "https://deck.fleet.example", "source": "listed", "up": false,
                         "error": "connection refused"}]}},
                {"kind": "node.status", "key": "edge", "node": "edge", "at": "t", "data": {"healthy": true, "plugins": [
                    {"name": "ai-auth", "enabled": true, "state": "running", "services": ["hub"]},
                    {"name": "ai-auth", "enabled": true, "state": "running", "services": ["routed"],
                     "addresses": {"routed": "https://routed.example.com"}},
                    {"name": "cron", "enabled": true, "state": "running", "services": ["jobs"]}]}},
                {"kind": "signin.clients", "key": "clients", "node": "edge", "at": "t", "data": {
                    "issuer": "https://signin.fleet.example",
                    "clients": [{"name": "pages", "address": "https://pages.fleet.example"},
                                {"name": "grafana", "address": "https://grafana.example.com"}]}}]})),
            Ok(json!({"tools": []})),
        )
        .with_links(Ok(
            json!({"links": [{"name": "wiki", "url": "https://wiki.example.com", "description": "The handbook"},
                             {"name": "jobs", "url": "https://jobs.example.com"},
                             {"name": "pages", "url": "https://elsewhere.example.com"}]}),
        ));
        let all = s.services();
        let get = |n: &str| all.iter().find(|x| x.name == n).unwrap_or_else(|| panic!("no {n}: {all:?}"));
        let pages = get("pages");
        assert_eq!(
            (pages.address.as_deref(), pages.plugin.as_deref(), pages.machine.as_deref()),
            (Some("https://pages.fleet.example"), Some("pages"), Some("vps"))
        );
        assert!(pages.signs_in && pages.health == Health::Up);
        assert_eq!(get("deck").health, Health::Down("connection refused".into()));
        assert_eq!(get("deck").plugin, None, "listed in gateway.yaml, not a plugin's");
        assert_eq!((get("hub").plugin.as_deref(), get("hub").address.as_deref()), (Some("ai-auth"), None));
        assert_eq!(get("signin").address.as_deref(), Some("https://signin.fleet.example"));
        assert!(get("grafana").signs_in && get("grafana").node.is_none());
        assert!(get("wiki").link && get("wiki").description.as_deref() == Some("The handbook"));
        assert_eq!(get("fleetlayer").plugin.as_deref(), Some("gateway"));
        let routed = get("routed");
        assert_eq!(routed.address.as_deref(), Some("https://routed.example.com"), "its own proxy routes it");
        assert!(routed.node.is_some() && !routed.link);
        let jobs = get("jobs");
        assert_eq!(jobs.address.as_deref(), Some("https://jobs.example.com"), "a link gives it its address");
        assert!(jobs.node.is_some() && !jobs.link && jobs.linked, "still the fleet's, not a link, but removable");
        assert!(!pages.linked, "the link beside the gateway's address isn't used");
        assert_eq!(pages.address.as_deref(), Some("https://pages.fleet.example"), "the gateway's address wins");
        let names: Vec<&str> = all.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["deck", "fleetlayer", "grafana", "hub", "jobs", "pages", "routed", "signin", "wiki"]);
    }

    #[test]
    fn a_request_or_window_that_doesn_t_say_who_may_act_is_read_only() {
        let a: Approval = serde_json::from_value(json!({"id": "a1", "status": "pending"})).unwrap();
        assert!(!a.may_decide);
        let w: WindowRole = serde_json::from_value(json!({"role": "ops", "state": "open"})).unwrap();
        assert!(!w.may_close);
    }

    #[test]
    fn a_control_plane_that_refuses_says_so_per_part() {
        let s = Snapshot::from_parts(
            Err(Failed::Refused("a read or admin token is needed".into())),
            Ok(json!({"events": []})),
            Ok(json!({"approvals": []})),
            Ok(json!({"roles": [], "windows": []})),
            Ok(json!({"readings": []})),
            Ok(json!({"tools": []})),
        );
        assert_eq!(s.errors.get("fleet").map(String::as_str), Some("a read or admin token is needed"));
    }

    #[test]
    fn a_shared_session_on_a_hidden_node_is_shared_not_a_machine() {
        let s = Snapshot::from_parts(
            Ok(json!({"nodes": [{"name": "laptop", "machine": "laptop", "online": true},
                                {"name": "dana-mac", "shared": true}], "sessions": [
                {"sessionId": "s1", "node": "laptop", "meta": {"tab": "api", "status": "working"}},
                {"sessionId": "s2", "node": "dana-mac", "meta": {"tab": "review", "status": "idle"}, "sharedBy": "dana"}]})),
            Ok(json!({"events": []})),
            Ok(json!({"approvals": []})),
            Ok(json!({"roles": [], "windows": []})),
            Ok(json!({"readings": []})),
            Ok(json!({"tools": []})),
        );
        assert_eq!(s.nodes.len(), 1, "no machine for a shared node");
        assert_eq!(s.machines().len(), 1);
        let shared = s.shared_sessions();
        assert_eq!(shared.len(), 1);
        assert_eq!(
            (shared[0].address(), shared[0].share_line()),
            ("review@dana-mac".into(), Some("shared by dana".into()))
        );
        assert!(s.sessions_on("laptop").iter().all(|x| x.shared_by.is_none()));
    }

    #[test]
    fn a_switched_session_says_so_and_who_it_still_works_for() {
        let s: Session = serde_json::from_value(serde_json::json!({"sessionId": "n", "node": "laptop",
            "meta": {"harness": "codex", "tab": "worker"},
            "parent": {"subject": "planning@laptop", "via": "switch"}}))
        .unwrap();
        assert_eq!(s.parent_line().as_deref(), Some("switched to codex for planning@laptop"));
    }

    #[test]
    fn a_handoff_from_a_machines_shell_says_a_shell_on_it() {
        let s: Session = serde_json::from_value(serde_json::json!({"sessionId": "n", "node": "laptop",
            "meta": {"harness": "claude", "tab": "worker"},
            "parent": {"subject": "-@laptop", "via": "handoff"}}))
        .unwrap();
        assert_eq!(s.parent_line().as_deref(), Some("handed off from a shell on laptop"));
    }
}

/// `s` without a leading "The session" or "This session" (and an "is" or a comma after it), its first letter
/// capitalised.
pub fn without_session_prefix(s: &str) -> String {
    let t = s.trim_start();
    let lower = t.to_lowercase();
    let Some(rest) = ["the session", "this session"].iter().find_map(|p| {
        let rest = lower.starts_with(p).then(|| &t[p.len()..])?;
        let rest = rest.strip_prefix("'s").unwrap_or(rest);
        rest.starts_with([' ', ':', ',']).then_some(rest)
    }) else {
        return s.to_string();
    };
    let rest = rest.trim_start_matches([',', ':', ' ']);
    let rest = rest.strip_prefix("is ").unwrap_or(rest);
    let mut c = rest.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod session_prefix_tests {
    use super::without_session_prefix as w;

    #[test]
    fn drops_the_session_prefix() {
        assert_eq!(w("The session fixed the sticky header (sc-1)."), "Fixed the sticky header (sc-1).");
        assert_eq!(w("This session is waiting on CI."), "Waiting on CI.");
        assert_eq!(w("The session's PR is merged."), "PR is merged.");
        assert_eq!(w("the session: done."), "Done.");
        assert_eq!(w("Session view bugs fixed."), "Session view bugs fixed.");
        assert_eq!(w("The sessions list was redesigned."), "The sessions list was redesigned.");
        assert_eq!(w("The session"), "The session");
    }
}
