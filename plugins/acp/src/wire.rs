//! What the plugin and the host say to each other over the host's socket: JSON-RPC 2.0, one message a line, as
//! between the node and its plugins. Both programs are this crate's, released together; the host says its version in
//! `hello`, and a plugin that finds another version still talks to it (the fields only grow) and reports the
//! difference while it lasts.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod method {
    /// Plugin → host: `{}` → [`HostInfo`].
    pub const HELLO: &str = "_fleetlayer.dev/acp/hello";
    /// Plugin → host: [`Start`] → `{sessionId}`.
    pub const START: &str = "_fleetlayer.dev/acp/start";
    /// Plugin → host: `{}` → `{sessions: [SessionView]}`, the live ones and those that ended (kept for resuming).
    pub const LIST: &str = "_fleetlayer.dev/acp/list";
    /// Plugin → host: [`Prompt`] → `{done}`: `said` (a turn started with it) or `queued`.
    pub const PROMPT: &str = "_fleetlayer.dev/acp/prompt";
    /// Plugin → host: `{sessionId}` → `{}`; busy when no turn runs.
    pub const CANCEL: &str = "_fleetlayer.dev/acp/cancel";
    /// Plugin → host: `{sessionId}` → `{}`: stop the turn and send what's queued as the next one.
    pub const SEND_NOW: &str = "_fleetlayer.dev/acp/send_now";
    /// Plugin → host: [`Answer`] → `{}`.
    pub const ANSWER: &str = "_fleetlayer.dev/acp/answer";
    /// Plugin → host: `{sessionId, messageId}` → `{done, text?}`: `withdrawn` with the message's text, or `nothing`
    /// when it isn't queued.
    pub const WITHDRAW: &str = "_fleetlayer.dev/acp/withdraw";
    /// Plugin → host: `{sessionId}` → `{}`: stop the agent; the session stays resumable.
    pub const CLOSE: &str = "_fleetlayer.dev/acp/close";
    /// Host → plugin: `{}`: something about the sessions changed; list them again.
    pub const CHANGED: &str = "_fleetlayer.dev/acp/changed";
}

/// One agent as the node's config names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpec {
    /// The harness name sessions are started with (`gemini-acp`).
    pub name: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// The agent's session mode to set after it starts (`session/set_mode`), when the person picked one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub agent: AgentSpec,
    /// Absolute.
    pub cwd: String,
    /// The tab's name.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<fleetlayer_protocol::ext::McpServer>,
    /// Load this stored session (`session/load`) instead of making a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub session_id: String,
    pub text: String,
    /// Who: `person:<handle>` for a person's words; absent for a message (its text names the sender).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub session_id: String,
    /// The prompt's ID ([`Permission::id`]).
    pub prompt: String,
    /// One of its options' `optionId`.
    pub option_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Idle,
    Working,
    /// Waiting on a permission prompt.
    Blocked,
    Ended,
}

/// A `session/request_permission` the agent waits on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Permission {
    /// New for every request.
    pub id: String,
    pub at: Timestamp,
    /// The tool call it's about, as ACP gives it (`toolCallId`, `title`, `kind`, `rawInput`...).
    pub tool_call: Value,
    /// ACP's options: `{optionId, name, kind}` (`allow_once`, `allow_always`, `reject_once`, `reject_always`).
    pub options: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queued {
    pub text: String,
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub session_id: String,
    pub agent: String,
    pub label: String,
    pub cwd: String,
    pub state: State,
    pub state_changed_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<Permission>,
    #[serde(default)]
    pub queue: Vec<Queued>,
    /// The copy of its conversation the host writes (`fleetlayer-jsonl`).
    pub transcript: String,
    /// The agent can load it again after it ends (`loadSession`).
    pub loadable: bool,
    /// Who started the running turn, when a person or a message did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Ended>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ended {
    pub at: Timestamp,
    /// In words: `closed`, `the agent exited (status 1)`, `the host stopped`.
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub version: String,
    pub pid: u32,
    pub started_at: Timestamp,
    /// How many agents run now.
    pub alive: usize,
    /// The last time the host started an agent: when, and why it failed if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_start: Option<LastStart>,
    /// The binary it runs from has been replaced since it started: since when. It moves to the new one once no turn
    /// runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade_waiting_since: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastStart {
    pub at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The host's folder: its socket, its record of sessions and their transcripts. Private to the user (0700).
pub fn host_dir(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".local/state/fleetlayer/acp")
}

pub fn socket_path(home: &std::path::Path) -> std::path::PathBuf {
    host_dir(home).join("host.sock")
}
