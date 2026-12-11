//! Tools on another machine. A node can share a stdio tool, such as an MCP server that drives the person's own
//! browser on their laptop, with sessions on other nodes:
//!
//! ```yaml
//! tools:
//!   - name: browser
//!     command: npx
//!     args: ["@playwright/mcp@0.0.86", "--extension", "--background", "--session-name", "{session}"]
//!     token_file: ~/.config/fleetlayer/browser-token   # Fleetlayer for Chrome's browser tool token
//!     allow: ["*@agents"]          # who may use it: <tab>@<node> patterns. Nobody when empty.
//! ```
//!
//! A remote MCP server can be shared the same way, with `url:` in place of `command:` and its credentials in files
//! that only this node's Unix user can read (`crate::mcp_http`); with `check_calls: true` each tool call is checked
//! with the control plane first (`crate::gate`). That's the MCP gate: `docs/access-control.md`.
//!
//! A session elsewhere uses it as its MCP server: `fleetlayer mcp browser@laptop`. That connects to its own node's
//! `node.tools.sock`; the node asks the control plane (`link/tool_open`), which checks access and asks this node to start
//! the tool (`link/tool_serve`) with `{session}` replaced by the caller's tab (`{caller}` by `<tab>@<node>`). Both nodes then open a WebSocket to
//! `/v1/stream/<id>` and the control plane joins them. One process per connection; it's killed when either side
//! closes.

use std::collections::HashMap;
use std::sync::Arc;

#[path = "tools_calls.rs"]
mod calls;
use std::time::Duration;

use fleetlayer_protocol::link::{self as l, ToolOpen, ToolOpened, ToolServe};

/// The environment variable a shared MCP server started by the node finds its `always_ask:` tools in (comma-separated;
/// empty when the gate is off or names none).
pub const ALWAYS_ASK_ENV: &str = "FLEETLAYER_ALWAYS_ASK";
use fleetlayer_protocol::rpc::RpcError;
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::Node;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolConfig {
    pub name: String,
    /// One line for agents choosing a tool (`fleetlayer me` shows it): "Nathan's Chrome, signed in to his sites".
    #[serde(default)]
    pub description: Option<String>,
    /// The program to start (a stdio MCP server), or empty with `url:`.
    #[serde(default)]
    pub command: String,
    /// A remote MCP server (Streamable HTTP) instead of a program: `https://executor.example/mcp`.
    #[serde(default)]
    pub url: Option<String>,
    /// Headers sent to `url` (not secrets: those go in `header_files` or `bearer_file`).
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Headers whose values are read from files when a connection opens (0600 files of this node's Unix user).
    #[serde(default)]
    pub header_files: HashMap<String, std::path::PathBuf>,
    /// A file holding a bearer token for `url`: sent as `Authorization: Bearer <token>`.
    #[serde(default)]
    pub bearer_file: Option<std::path::PathBuf>,
    /// Check every tool call with the control plane before the server sees it: decided as verb `call` on
    /// `tool:<name>/<target>@<node>` by the policy file, audited with its caller, and held for the person's approval
    /// when an `ask:` rule matches (`crate::gate`).
    #[serde(default)]
    pub check_calls: bool,
    /// Argument rules: for a tool name, JSON pointers whose values become more of the call's target (`*` for each
    /// item of a list). Executor: `{call: ["/calls/*/path"]}`, so a call is `call/tools.google.gmail.send`.
    #[serde(default)]
    pub call_targets: std::collections::BTreeMap<String, Vec<String>>,
    /// For a tool in `call_targets`, a prefix its server reads each value with or without: the gate adds it where it's
    /// missing, so one spelling reaches the policy (sc-10696). Executor: `{call: "tools."}`, so `google.gmail.send`
    /// is checked as `call/tools.google.gmail.send`, like the spelling with the prefix.
    #[serde(default)]
    pub target_prefix: std::collections::BTreeMap<String, String>,
    /// MCP tools whose every call is put to the person, whatever the policy allows (a `deny:` rule still refuses):
    /// the 1Password plugin's `[reveal]`. Needs `check_calls: true`.
    #[serde(default)]
    pub always_ask: Vec<String>,
    /// For a shared browser: more origins it refuses, besides the fleet's own (`browser_guard.rs`), such as another
    /// fleet's sign-in service.
    #[serde(default)]
    pub refuse_origins: Vec<String>,
    /// For a shared browser: let agents use the fleet's own pages (its control plane, sign-in service and dashboard)
    /// in the person's browser, where they'd act as the person on Fleetlayer itself. Off unless the person writes it.
    #[serde(default)]
    pub allow_fleet_pages: bool,
    /// Redact credential-shaped text (a Slack or GitHub token, a JWT, a private key, a long random string) from the
    /// tool's results before the agent gets them, as `[REDACTED <kind>]` (`browser_redact.rs`, sc-9775). Default: on
    /// for a shared browser, off for other tools. `false` turns it off.
    #[serde(default)]
    pub redact_tokens: Option<bool>,
    /// It acts as you (your signed-in sites, your files): granting it to someone else's agents then takes a strong
    /// approval (Touch ID, Face ID or a passkey, held for one request) or a policy rule with `confirm_sensitive: true`
    /// (sc-9039).
    /// Default: on for a shared browser (Playwright MCP) and for shared folders that allow upload or delete, off for
    /// everything else. `false` turns it off.
    #[serde(default)]
    pub sensitive: Option<bool>,
    /// What the person is shown when it's sensitive, in place of Fleetlayer's "<tool> acts as <owner>: their signed-in
    /// sites and files. Only give it to agents you'd trust with that."
    #[serde(default)]
    pub warning: Option<String>,
    /// How long a call that waits for the person is held before the agent is told it's still waiting (seconds,
    /// default 120).
    #[serde(default)]
    pub approval_wait: Option<u64>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Environment variables read from files when the tool starts (a token in a 0600 file, never in node.yaml).
    #[serde(default)]
    pub env_files: HashMap<String, std::path::PathBuf>,
    /// For a shared browser: the file holding Fleetlayer for Chrome's browser tool token (a 0600 file). The node hands
    /// it to Playwright MCP under the name Playwright reads, so people never see that name. Same as `env_files:
    /// { PLAYWRIGHT_MCP_EXTENSION_TOKEN: … }`, which keeps working.
    #[serde(default)]
    pub token_file: Option<std::path::PathBuf>,
    /// `<tab>@<node>` patterns (`*` as a wildcard) that may use it. Nobody when empty.
    #[serde(default)]
    pub allow: Vec<String>,
    /// For an MCP server: which of its own tools callers may use (`tools/call` by name, `*` as a wildcard).
    #[serde(default)]
    pub tools: Option<ToolFilter>,
    /// Offer it only while this node's link to the control plane goes out from one of these networks (CIDR, such as
    /// `192.168.1.0/24`): a laptop's browser only while the laptop is at home. Empty: on any network.
    /// `fleetlayer tools enable <name> --for 2h` opts in anywhere for a while.
    #[serde(default)]
    pub networks: Vec<String>,
    /// For an MCP server: tool calls made when a connection ends, before the server is stopped, so it cleans up after
    /// the session, and when the node stops. Only after the caller made a tool call: a server may start what the
    /// cleanup means to close at its first call (Playwright MCP connects to Chrome and opens a tab). Sent one at a time,
    /// each waiting for its reply; `repeat` makes a call again until it errors. Playwright MCP in extension mode: `[{name: browser_tabs, arguments: {action: close, index: 0}, repeat: 50}]`.
    #[serde(default)]
    pub on_close: Vec<OnClose>,
    /// Tool calls that run the `on_close` cleanup instead of reaching the server, answered as done. Playwright MCP in
    /// extension mode: `[browser_close]`, which only disconnects there, so a caller that "closes" first leaves its
    /// tabs open and the cleanup at disconnect no longer sees them.
    #[serde(default)]
    pub close_with: Vec<String>,
    /// How long, in seconds, a stdio server a caller used outlives that caller's connection (default 600; 0: not at
    /// all). A connection that ends because a link dropped (a restart of either node or the control plane, a rollout)
    /// comes back within that time: it takes the same server over, with its browser tabs as they were, instead of a
    /// new one, and the `on_close` cleanup runs only once nobody has come back by then.
    #[serde(default = "reattach_default")]
    pub reattach_secs: u64,
    /// For a stdio MCP server: start it at the caller's first tool call, answering `initialize` and `tools/list` from
    /// what it answered last time (`lazy.rs`), not when the caller connects. Sessions connect at launch whether or not
    /// they'll use the tool. Default true; false starts it on connect.
    #[serde(default = "yes")]
    pub lazy: bool,
    /// The directory the tool runs in. Default: an empty directory of its own
    /// (`~/.local/state/fleetlayer/tools/<name>`), never the node's, since tools often confine file access to it.
    #[serde(default)]
    pub cwd: Option<std::path::PathBuf>,
    /// For a shared browser: offer agents `browser_fill_secret`, which types a password from the person's 1Password
    /// into the agent's page without the agent seeing it, released by the source's `fill` tool after a strong approval
    /// (sc-9572, docs/plugins/1password.md "Fill a sign-in form").
    #[serde(default)]
    pub fill_secret: Option<FillSecret>,
}

/// `fill_secret:` on a shared browser.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FillSecret {
    /// The 1Password source's reveal tool that releases values to type: `1password@<node>`.
    pub via: String,
}

/// A tool call to make when a connection ends: a name (no arguments), or `{name, arguments}`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum OnClose {
    Name(String),
    Call {
        name: String,
        #[serde(default)]
        arguments: Value,
        /// Make the call up to this many times, stopping at the first error (close tab 0 until there's none left).
        #[serde(default)]
        repeat: Option<u32>,
    },
}

impl OnClose {
    fn call(&self) -> (String, Value, u32) {
        match self {
            OnClose::Name(n) => (n.clone(), serde_json::json!({}), 1),
            OnClose::Call { name, arguments, repeat } => (
                name.clone(),
                if arguments.is_null() { serde_json::json!({}) } else { arguments.clone() },
                repeat.unwrap_or(1).clamp(1, 1000),
            ),
        }
    }
}

impl ToolConfig {
    /// Whether the settings make sense together: a program or a URL, and the rest of what each takes.
    pub fn check(&self) -> Result<(), String> {
        match (&self.url, self.command.is_empty()) {
            (Some(_), false) => return Err("give command: or url:, not both".into()),
            (None, true) => return Err("give command: (a program) or url: (a remote MCP server)".into()),
            (Some(u), true) => {
                let parsed = reqwest::Url::parse(u).map_err(|e| format!("url {u}: {e}"))?;
                // The token goes with every request: in the clear only to this machine.
                let host = parsed.host_str().unwrap_or_default();
                let loopback = host == "localhost"
                    || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
                match parsed.scheme() {
                    "https" => {}
                    "http" if loopback => {}
                    "http" => {
                        return Err(format!("url {u}: https, or http only to this machine (127.0.0.1, localhost)"));
                    }
                    _ => return Err(format!("url {u}: only https (or http to this machine)")),
                }
                if !self.args.is_empty()
                    || !self.env.is_empty()
                    || !self.env_files.is_empty()
                    || self.token_file.is_some()
                {
                    return Err("args, env, env_files and token_file are for a program, not a url".into());
                }
            }
            (None, false) => {
                if !self.headers.is_empty() || !self.header_files.is_empty() || self.bearer_file.is_some() {
                    return Err("headers, header_files and bearer_file are for a url, not a program".into());
                }
            }
        }
        if self.storage_caps() {
            return Err("Playwright MCP's storage capability (--caps storage, PLAYWRIGHT_MCP_CAPS) reads and writes every \
                        cookie in the browser: never share it as a tool. The cookies plugin reads a site's cookies with \
                        the person's approval instead (docs/plugins/cookies.md)"
                .into());
        }
        if !self.always_ask.is_empty() && !self.check_calls {
            return Err("always_ask names calls for the gate to put to the person: set check_calls: true".into());
        }
        if let Some(f) = &self.fill_secret {
            if !self.is_browser() {
                return Err("fill_secret is for a shared browser (Playwright MCP)".into());
            }
            if !f.via.rsplit_once('@').is_some_and(|(t, n)| !t.is_empty() && !n.is_empty()) {
                return Err(format!("fill_secret.via {:?}: the 1Password source's tool, <tool>@<node>", f.via));
            }
        }
        if !self.call_targets.is_empty() && !self.check_calls {
            return Err("call_targets name calls for the gate to check: set check_calls: true".into());
        }
        for (name, pointers) in &self.call_targets {
            if pointers.is_empty() || pointers.iter().any(|p| !p.starts_with('/')) {
                return Err(format!("call_targets.{name}: JSON pointers, each starting with /"));
            }
        }
        for (name, prefix) in &self.target_prefix {
            if !self.call_targets.contains_key(name) {
                return Err(format!("target_prefix.{name}: only for a tool in call_targets"));
            }
            if prefix.is_empty() || !prefix.chars().all(|c| c.is_ascii_alphanumeric() || "._-/:".contains(c)) {
                return Err(format!("target_prefix.{name}: letters, digits and . _ / : - only"));
            }
        }
        Ok(())
    }

    /// Whether it's sensitive: `sensitive:` when the config says, else on for a shared browser and for shared folders
    /// that allow upload or delete.
    pub fn sensitive(&self) -> bool {
        self.sensitive
            .unwrap_or_else(|| self.is_browser() || crate::me::folders(self).iter().any(|f| f.upload || f.delete))
    }

    /// Whether credential-shaped text is redacted from its results: `redact_tokens:` when the config says, else on for
    /// a shared browser.
    pub fn redacts_tokens(&self) -> bool {
        self.redact_tokens.unwrap_or_else(|| self.is_browser())
    }

    /// A shared browser: Playwright MCP, by its package or program name, or by the `PLAYWRIGHT_MCP_` settings it reads.
    pub fn is_browser(&self) -> bool {
        let named =
            |s: &str| ["@playwright/mcp", "playwright-mcp", "mcp-server-playwright"].iter().any(|n| s.contains(n));
        named(&self.command)
            || self.args.iter().any(|a| named(a))
            || self.env.keys().chain(self.env_files.keys()).any(|k| k.starts_with("PLAYWRIGHT_MCP_"))
            || self.token_file.is_some()
    }

    /// Playwright MCP started with its `storage` capability, which offers every cookie of the browser to whoever
    /// calls it: `--caps=storage`, `--caps storage` (in a list with others too) or `PLAYWRIGHT_MCP_CAPS`.
    fn storage_caps(&self) -> bool {
        let has = |v: &str| v.split(',').any(|c| c.trim() == "storage");
        let mut args = self.args.iter();
        while let Some(a) = args.next() {
            if let Some(v) = a.strip_prefix("--caps=") {
                if has(v) {
                    return true;
                }
            } else if a == "--caps" && args.next().is_some_and(|v| has(v)) {
                return true;
            }
        }
        self.env.get("PLAYWRIGHT_MCP_CAPS").is_some_and(|v| has(v))
            || self.env_files.contains_key("PLAYWRIGHT_MCP_CAPS")
    }

    fn wait(&self) -> Duration {
        self.approval_wait.map(Duration::from_secs).unwrap_or(crate::gate::DEFAULT_WAIT).min(Duration::from_secs(600))
    }
}

/// The variable Playwright MCP reads the extension's token from; `token_file:` fills it.
const EXTENSION_TOKEN_ENV: &str = "PLAYWRIGHT_MCP_EXTENSION_TOKEN";

/// A variable's value from its file: trimmed, and without a `NAME=` in front, which the extension's Copy button gave
/// before it copied the bare token (a file pasted from it made every connection ask for approval).
fn file_value(var: &str, contents: &str) -> String {
    let value = contents.trim();
    value.strip_prefix(var).and_then(|v| v.strip_prefix('=')).unwrap_or(value).trim().to_string()
}

/// `~/x` in a setting means this node user's home.
fn expand(node: &Node, p: &std::path::Path) -> std::path::PathBuf {
    match p.strip_prefix("~") {
        Ok(rest) => node.home.join(rest),
        Err(_) => p.to_path_buf(),
    }
}

/// `PLAYWRIGHT_MCP_EXECUTABLE_PATH` with a leading `~/` expanded, and Fleetlayer's Chrome opener written when it
/// names it (`fleetlayer_protocol::local::OPEN_CHROME_SCRIPT`, the setup in `docs/guides/browser.md`). Answers whether
/// it names the opener.
fn open_chrome(home: &std::path::Path, value: &mut String) -> Result<bool, String> {
    if let Some(rest) = value.strip_prefix("~/") {
        *value = home.join(rest).display().to_string();
    }
    let opener = fleetlayer_protocol::local::open_chrome_path(home);
    let ours = std::path::Path::new(value.as_str()) == opener;
    if ours {
        fleetlayer_protocol::local::ensure_open_chrome(&opener)
            .map_err(|e| format!("writing Fleetlayer's Chrome opener {}: {e}", opener.display()))?;
    }
    Ok(ours)
}

/// The tool the node adds to a shared browser that goes through its bridge (`browser_bridge.rs`): it brings the
/// caller's current tab to the front. The tabs otherwise open and work behind what the person is doing.
pub const FOCUS_TOOL: &str = "browser_focus";
/// The tool the node adds to a shared browser with `fill_secret:` (sc-9572).
pub const FILL_TOOL: &str = "browser_fill_secret";
/// Playwright MCP's tools that can read a filled password back (the page's own code, or the sign-in request's body).
/// `browser_find` searches the page, field values included, with a pattern: a yes or no that never shows the value.
pub const FILL_READERS: [&str; 5] = [
    "browser_evaluate",
    "browser_network_request",
    "browser_network_requests",
    "browser_console_messages",
    "browser_find",
];

/// The definition of `browser_fill_secret`, as agents see it.
fn fill_definition(wait: Duration) -> Value {
    serde_json::json!({
        "name": FILL_TOOL,
        "title": "Type a password from 1Password",
        "description": format!("Type a password from the person's 1Password into a password field on your page, without \
            you ever seeing it. Give the field (element and ref from your latest snapshot), the password's op:// \
            reference and why you need it. The person approves each fill with Face ID, Touch ID or a passkey, seeing \
            the item, the site and your reason, and 1Password releases it only for a page on a site the item is saved \
            for. Only password fields: type the username yourself with browser_type. The call waits up to {}s for the \
            approval; if it says the person hasn't answered yet, call again with the same arguments.", wait.as_secs()),
        "inputSchema": {"type": "object", "additionalProperties": false, "required": ["secret", "element", "ref", "why"],
            "properties": {
                "secret": {"type": "string", "description": "The password's 1Password reference: op://vault/item/field."},
                "element": {"type": "string", "description": "The password field, in words the person understands."},
                "ref": {"type": "string", "description": "The password field's ref from your latest snapshot."},
                "submit": {"type": "boolean", "description": "Submit the field's form once it's filled. Default false."},
                "why": {"type": "string", "description": "One line the person reads when they approve: what you're signing in to and why."}}},
        "annotations": {"title": "Type a password from 1Password", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true},
    })
}

/// Have the 1Password source behind `via` release `secret` to type for `caller` on `origin`, waiting up to `wait` for
/// the person's approval. The value comes sealed to this node, is opened here and redacted from everything the node
/// sends from now on.
async fn release(
    node: &Node,
    via: &str,
    secret: &str,
    caller: &str,
    origin: &str,
    why: &str,
    nonce: &str,
    wait: Duration,
) -> Result<zeroize::Zeroizing<String>, String> {
    // The source seals the nonce with the value: an answer kept from an earlier approval doesn't open a new fill.
    let args = serde_json::json!({"ref": secret, "for": caller, "origin": origin, "why": why, "nonce": nonce});
    // One waiter for the whole fill, across its asks (sc-12208): only this fill spends what the person approves for it.
    let waiter = crate::gate::new_waiter();
    let params = serde_json::json!({"name": "fill", "arguments": args, "_meta": {(crate::gate::WAITER_META): waiter}});
    let deadline = tokio::time::Instant::now() + wait;
    let still_waiting = |request: &str| {
        format!(
            "the person hasn't answered yet (request {request}). Call again with the same arguments to keep waiting \
             for them."
        )
    };
    let result = loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now()).max(Duration::from_secs(10));
        let r = match tool_once(node, via, why, &params, left).await {
            Ok(r) => r,
            Err(e) if e == TOOL_ONCE_LATE => return Err(still_waiting("?")),
            Err(e) => return Err(e),
        };
        let text = r["content"][0]["text"].as_str().unwrap_or_default().to_string();
        if r["isError"] != true {
            break text;
        }
        if !text.contains("haven't answered yet") {
            return Err(format!("{via} refused: {}.", text.trim_end_matches('.')));
        }
        if tokio::time::Instant::now() + Duration::from_secs(5) >= deadline {
            let request = text.split("(request ").nth(1).and_then(|t| t.split(')').next()).unwrap_or("?");
            return Err(still_waiting(request));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    };
    let answer: Value = serde_json::from_str(&result).map_err(|_| format!("{via} answered: {result}"))?;
    let sealed = answer["sealed"].as_str().ok_or_else(|| format!("{via} answered: {result}"))?;
    let source = via.rsplit_once('@').map(|(_, n)| n);
    let items = crate::sync::open_reveal(node, sealed, source, "1password")
        .await
        .map_err(|e| format!("{via}'s answer couldn't be opened: {e}"))?;
    let content = zeroize::Zeroizing::new(items.into_iter().next().map(|i| i.content).unwrap_or_default());
    let mut body: Value = serde_json::from_str(&content).map_err(|e| format!("{via}'s answer: {e}"))?;
    // What the source sealed must be what was asked: for this node, this agent and this page.
    let same = body["node"] == node.name.as_str()
        && body["for"] == caller
        && body["origin"] == origin
        && body["nonce"] == nonce;
    let found = body["secrets"].as_array_mut().into_iter().flatten().find(|s| s["ref"] == secret);
    let value = match found.map(|s| s["value"].take()) {
        Some(Value::String(v)) if same => zeroize::Zeroizing::new(v),
        Some(Value::String(mut v)) => {
            zeroize::Zeroize::zeroize(&mut v);
            return Err(format!("{via}'s answer was for another page or agent."));
        }
        _ => return Err(format!("{via} didn't send {secret}.")),
    };
    node.secrets.remember(vec![fleetlayer_secrets::Secret { reference: secret.to_string(), value: value.to_string() }]);
    Ok(value)
}

/// What [`tool_once`] says when the tool didn't answer in time.
const TOOL_ONCE_LATE: &str = "the tool didn't answer in time";

/// One `tools/call` to a tool another node shares, as this node itself (caller `-`): opened as a session's would be,
/// so the policy and the person's approvals decide it. The call's result.
async fn tool_once(node: &Node, target: &str, why: &str, params: &Value, limit: Duration) -> Result<Value, String> {
    let (tool, on) = target.rsplit_once('@').ok_or_else(|| format!("{target}: give <tool>@<node>"))?;
    let line = serde_json::json!({"tool": tool, "node": on, "why": why}).to_string();
    let ws = open(node, &line).await.map_err(|e| format!("{target}: {e}"))?;
    let (mut tx, mut rx) = ws.split();
    let send = |v: Value| Message::Binary(format!("{v}\n").into_bytes().into());
    let init = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "fleetlayer-node", "version": env!("CARGO_PKG_VERSION")}}});
    let work = async {
        tx.send(send(init)).await.map_err(|e| e.to_string())?;
        let mut buf: Vec<u8> = Vec::new();
        while let Some(m) = rx.next().await {
            let bytes = match m.map_err(|e| e.to_string())? {
                Message::Binary(b) if b.is_empty() => break,
                Message::Binary(b) => b.to_vec(),
                Message::Text(t) => t.as_bytes().to_vec(),
                Message::Close(_) => break,
                _ => continue,
            };
            buf.extend_from_slice(&bytes);
            while let Some(i) = buf.iter().position(|b| *b == b'\n') {
                let raw: Vec<u8> = buf.drain(..=i).collect();
                let Ok(msg) = serde_json::from_slice::<Value>(&raw) else { continue };
                if msg["id"] == 1 {
                    if let Some(e) = msg.get("error") {
                        return Err(format!("{target} refused to start: {}", e["message"].as_str().unwrap_or("?")));
                    }
                    tx.send(send(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"})))
                        .await
                        .map_err(|e| e.to_string())?;
                    let call = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": params});
                    tx.send(send(call)).await.map_err(|e| e.to_string())?;
                } else if msg["id"] == 2 {
                    if let Some(e) = msg.get("error") {
                        return Err(e["message"].as_str().unwrap_or("the tool answered with an error").to_string());
                    }
                    return Ok(msg["result"].clone());
                }
            }
        }
        Err(format!("{target} closed the connection before answering"))
    };
    let out = tokio::time::timeout(limit, work).await.map_err(|_| TOOL_ONCE_LATE.to_string())?;
    let _ = tx.send(Message::Binary(Vec::new().into())).await;
    out
}

/// What Playwright answers when the caller's page has gone.
const LOST_PAGE: [&str; 2] = ["Target page, context or browser has been closed", "No open pages available"];
/// What the node adds to that answer when the bridge saw Chrome take the tab away (`target_closed`, tab still open).
const LOST_HINT: &str = "Fleetlayer: this tab was taken away from you, not closed, and couldn't be got back: Chrome \
    detached its debugger from the tab (another extension, such as the person's password manager, kept a frame in it \
    for ten minutes while the person was at the tab, or for one when nobody was, or the person moved the tab out of \
    your tab group), and it's still open in the person's browser. If the person was signing in, wait until they're \
    done. Then open the page again with browser_navigate (their \
    sign-in carries over) and go on. If it happens again at the same step, tell the person which page and field \
    instead of retrying. Don't close the person's other tabs to find yours.";
/// What the node adds to a navigation that timed out before the page even started to change (sc-12551).
const STALLED_HINT: &str = "Fleetlayer: the page never started to load. A tab whose page keeps its main thread busy \
    (a heavy web app, a page stuck in a script) holds up every page of the same site in its process, and Chrome puts a \
    new tab for that site in the same process when it's short of memory, so a new tab may hang too. Close the stuck \
    tab with browser_tabs close (it frees the process when no other tab uses it), then open the page again. If that \
    hangs too, ask the person to hand you a tab on that site (or to close the busy one in Chrome's Task Manager) \
    instead of retrying.";
/// How many navigations that timed out within the health check's window, with none finishing between them, make a
/// problem.
const STALLED_PROBLEM: usize = 3;
/// And when the person cancelled the tab's debugging (the bar Chrome shows on a debugged tab).
const CANCELLED_HINT: &str = "Fleetlayer: the person stopped you here: they cancelled Chrome's debugging of this tab. \
    Don't open the page again or go on in the browser until you've asked them whether to.";
/// How long a bridge's note can explain a lost page: the agent hears of it at its next call, which can be minutes on.
const NOTES_KEPT: u64 = 600;
/// How long to wait for a closed tab's `chrome.tabs.onRemoved`, which can arrive just after its detach.
const NOTES_GRACE: Duration = Duration::from_millis(300);
/// How long a lost tab counts in readings, and how many within the health check's window make a problem.
const LOST_KEPT: Duration = Duration::from_secs(3600);
const LOST_PROBLEM: usize = 3;

/// What a browser connection's bridge was started with.
#[derive(Clone)]
struct Bridged {
    key: String,
    /// The file the bridge writes once the extension has connected through it.
    ready: std::path::PathBuf,
    /// The file the bridge writes its detaches and closed tabs to.
    notes: std::path::PathBuf,
    /// The socket a person's view of the tab comes through (sc-9817); None where its path is too long for one.
    view: Option<std::path::PathBuf>,
}

/// Why the caller's page went, as the bridge's notes tell it.
#[derive(Debug, PartialEq)]
enum Gone {
    /// Chrome took the tab away (another extension's frame, most likely); it's still open.
    TakenAway,
    /// The person cancelled the tab's debugging.
    Cancelled,
}

/// Reads a bridge's notes file as it grows.
struct Notes {
    path: std::path::PathBuf,
    read: u64,
    unexplained: Vec<(u64, crate::browser_bridge::Note)>,
}

impl Notes {
    fn new(path: std::path::PathBuf) -> Self {
        Self { path, read: 0, unexplained: vec![] }
    }

    fn take_new(&mut self) {
        use std::io::{Read as _, Seek as _};
        let Ok(mut f) = std::fs::File::open(&self.path) else { return };
        if f.seek(std::io::SeekFrom::Start(self.read)).is_err() {
            return;
        }
        let mut text = String::new();
        if f.read_to_string(&mut text).is_err() {
            return;
        }
        // Only whole lines: the bridge may be writing the next one.
        let whole = text.rfind('\n').map_or(0, |i| i + 1);
        self.read += whole as u64;
        self.unexplained.extend(text[..whole].lines().filter_map(crate::browser_bridge::Note::parse));
    }

    /// Tabs the bridge closed for being idle since the agent last heard: how many, and after how many minutes. Taken
    /// out of the notes, so each is told once (and never read as a reason a page went).
    fn take_closed(&mut self) -> Option<(usize, u64)> {
        use crate::browser_bridge::Note;
        self.take_new();
        let mut closed = (0, 0);
        self.unexplained.retain(|(_, n)| match n {
            Note::Closed { minutes, .. } => {
                closed = (closed.0 + 1, *minutes);
                false
            }
            _ => true,
        });
        (closed.0 > 0).then_some(closed)
    }

    /// Why the page went, from the notes not used yet (each explains one lost page), or None when they don't say:
    /// the tab was closed, or Playwright's words came from something else (a page's script throwing them).
    async fn why(&mut self) -> Option<Gone> {
        self.take_new();
        if judge(&self.unexplained, now_secs()) == Some(Gone::TakenAway) {
            tokio::time::sleep(NOTES_GRACE).await;
            self.take_new();
        }
        let why = judge(&self.unexplained, now_secs());
        self.unexplained.clear();
        why
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Why the page went, from the bridge's recent notes. A cancel by the person wins over everything (an agent must never
/// be told to reopen after that). Otherwise the latest note decides, since the call failed because of the last thing
/// that happened to a tab: a closed tab gives no explanation, a tab taken away and still open does. The node doesn't
/// know which tab is the caller's current one, so a note about another of its tabs can still decide: its tab closed
/// just after another was taken away gets nothing (the safe side); its tab taken away just after another closed
/// gets the explanation it should.
fn judge(notes: &[(u64, crate::browser_bridge::Note)], now: u64) -> Option<Gone> {
    use crate::browser_bridge::Note;
    let recent: Vec<&Note> =
        notes.iter().filter(|(at, _)| now.saturating_sub(*at) <= NOTES_KEPT).map(|(_, n)| n).collect();
    if recent.iter().any(|n| matches!(n, Note::Detached { reason, .. } if reason == "canceled_by_user")) {
        return Some(Gone::Cancelled);
    }
    match recent.last()? {
        Note::Detached { reason, .. } if reason == "target_closed" => Some(Gone::TakenAway),
        _ => None,
    }
}

/// Whether a focus failed because the page's execution context went away under the evaluation (a navigation, or a
/// page that rebuilds its context when it comes to the front), which a second try in the new context gets past.
fn context_gone(why: &str) -> bool {
    why.contains("Execution context was destroyed") || why.contains("Cannot find context with specified id")
}

/// A browser connection's bridge: the key its focus markers are made with, and how many it has made.
struct Focus {
    key: String,
    made: std::sync::atomic::AtomicU64,
    /// Replies to the node's own evaluations, from the task that reads the server's output.
    replies: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Value>>,
    /// Each fill's nonce (by reference, origin and reason), kept so a call made again after the person approved
    /// carries the same arguments, and so the same approval; dropped once a fill succeeds with it or it's old.
    nonces: std::sync::Mutex<HashMap<String, (String, std::time::Instant)>>,
    /// Values typed for the caller, with their references: replaced by `[FILLED <reference>]` in everything the
    /// browser sends back (a snapshot shows a password field's value).
    filled: Typed,
    /// What a person typed in the agent's tab from their phone (`browser_view_live.rs`), masked the same way: a list
    /// of its own, so their typing never pushes a filled secret off.
    typed: Typed,
    /// The caller's calls not answered yet: the node's own calls in the caller's tab wait for them (sc-10647).
    calls: calls::Calls,
}

/// Values typed into a connection's tabs, with their references ([`Focus::mask`]).
pub type Typed = Arc<std::sync::Mutex<Vec<(String, zeroize::Zeroizing<String>)>>>;

/// Mask `value` in what the browser sends back from now on, under `reference`; the oldest go past [`FILLED_MAX`].
pub fn remember_typed(typed: &Typed, reference: &str, value: &str) {
    if let Ok(mut filled) = typed.lock() {
        filled.retain(|(r, v)| r != reference || v.as_str() != value);
        filled.push((reference.to_string(), zeroize::Zeroizing::new(value.to_string())));
        let over = filled.len().saturating_sub(FILLED_MAX);
        filled.drain(..over);
    }
}

/// How long a fill's nonce is kept for calls made again.
const FILL_NONCE_FOR: Duration = Duration::from_secs(15 * 60);
/// At most this many typed values are masked per connection (the oldest go first).
const FILLED_MAX: usize = 20;

impl Focus {
    fn new(key: String) -> (Arc<Self>, tokio::sync::mpsc::Sender<Value>) {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        // Markers count once, upwards, per bridge: numbered from the clock, so a node that takes over a server the
        // keeper kept (after a restart) goes on above what the bridge has seen.
        let made =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64);
        (
            Arc::new(Self {
                key,
                made: std::sync::atomic::AtomicU64::new(made),
                replies: tokio::sync::Mutex::new(rx),
                nonces: Default::default(),
                filled: Default::default(),
                typed: Default::default(),
                calls: Default::default(),
            }),
            tx,
        )
    }

    /// Have the opener start the bridge for this connection: this binary, a key of the connection's own, and a log.
    /// None (and the browser works as it did without a bridge) when either can't be had.
    fn start(node: &Node, tool: &str, env: &mut HashMap<String, String>) -> Option<Bridged> {
        use crate::browser_bridge::{BRIDGE_ENV, EVENTS_ENV, KEY_ENV, LOG_ENV, READY_ENV, new_key};
        let found = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| Ok((exe, new_key().map_err(|e| e.to_string())?)));
        let (exe, key) = match found {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(tool = %tool, "no browser bridge for this connection (hidden tabs won't take input, and none can be brought to the front): {e}");
                node.tool_connections.bridged(tool, false);
                return None;
            }
        };
        env.insert(BRIDGE_ENV.into(), exe.display().to_string());
        env.insert(KEY_ENV.into(), key.clone());
        let log = node.home.join(".local/state/fleetlayer/tools").join(format!("{tool}.bridge.log"));
        env.entry(LOG_ENV.into()).or_insert_with(|| log.display().to_string());
        // Where the bridge says the extension connected through it: how the node tells a connection that went
        // around the bridge (the opener couldn't run it) from one that's working.
        let b = Self::bridged(node, tool, key);
        let _ = std::fs::remove_file(&b.ready);
        let _ = std::fs::remove_file(&b.notes);
        env.insert(READY_ENV.into(), b.ready.display().to_string());
        env.insert(EVENTS_ENV.into(), b.notes.display().to_string());
        if let Some(view) = &b.view {
            env.insert(crate::browser_bridge::VIEW_ENV.into(), view.display().to_string());
        }
        Some(b)
    }

    /// A bridge's files, from its key: the same for a node that takes its server over from the keeper.
    fn bridged(node: &Node, tool: &str, key: String) -> Bridged {
        let dir = node.home.join(".local/state/fleetlayer/tools");
        let name = crate::browser_bridge::marker(&key, 0, "ready");
        let id = &name[name.len().saturating_sub(14)..name.len() - 6];
        let ready = dir.join(format!("{tool}.bridge-{id}.ready"));
        let notes = dir.join(format!("{tool}.bridge-{id}.events"));
        // Unix socket paths are short (104 bytes on a Mac, and the bridge makes it at a slightly longer one first): a
        // longer one means no views, never a socket elsewhere.
        let view = Some(dir.join(format!("{tool}.bridge-{id}.view"))).filter(|p| p.as_os_str().len() <= 92);
        Bridged { key, ready, notes, view }
    }

    fn definition() -> Value {
        serde_json::json!({
            "name": FOCUS_TOOL,
            "title": "Show your tab to the person",
            "description": "Bring your current tab to the front of the person's browser, on their screen. Your tabs \
                open and work in the background, so the person keeps the tab they're in: clicks, typing, snapshots and \
                screenshots all work there, and you never need this to do your own work. Call it only when the person \
                asked to see or use the tab (to fill in a form, sign in, create a credential, look at a result), or is \
                at their desk waiting for it. It makes the tab the one showing in its browser window (and that window \
                the browser's front one), taking the tab they had there off their screen; the browser stays behind \
                the app they're using unless you pass window: true.",
            "inputSchema": {"type": "object", "additionalProperties": false, "properties": {"window": {"type": "boolean",
                "description": "Also bring the browser in front of the app the person is using (a Mac only), and its \
                    window in front of their other windows. It takes their keyboard away from what they're doing: \
                    only when they asked to see the tab right now. Default false."},
                "password_manager": {"type": "boolean",
                "description": "Let the person's password manager (1Password and the like) fill this tab: only when \
                    the tab shows a sign-in or credential form for the person to fill. In every other tab, and in this \
                    one once you type or click in it again, password managers are kept out, because their menu makes \
                    Chrome take the tab away from you. Default false."}}},
            "annotations": {"title": "Show your tab to the person", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false},
        })
    }

    /// Whether a line is Playwright's error saying the caller's page has gone.
    fn lost_page(line: &str) -> bool {
        LOST_PAGE.iter().any(|m| line.contains(m))
            && serde_json::from_str::<Value>(line).is_ok_and(|v| {
                v["result"]["isError"] == true
                    && v["result"]["content"].as_array().is_some_and(|c| {
                        c.iter().any(|c| {
                            c["text"]
                                .as_str()
                                .is_some_and(|t| t.starts_with("### Error") && LOST_PAGE.iter().any(|m| t.contains(m)))
                        })
                    })
            })
    }

    /// Whether a tool's answer says a navigation timed out (`Some(true)`), or shows a page it reached (`Some(false)`).
    fn navigation(line: &str) -> Option<bool> {
        if !line.contains("Page URL:") && !line.contains("Timeout") {
            return None;
        }
        let v = serde_json::from_str::<Value>(line).ok()?;
        let texts: Vec<&str> = v["result"]["content"].as_array()?.iter().filter_map(|c| c["text"].as_str()).collect();
        if v["result"]["isError"] == true {
            let stalled = texts.iter().any(|t| {
                t.starts_with("### Error")
                    && t.contains("TimeoutError")
                    && t.contains("exceeded")
                    && t.contains("navigating to")
            });
            return stalled.then_some(true);
        }
        texts.iter().any(|t| t.contains("- Page URL:")).then_some(false)
    }

    /// A navigation's timeout, with [`STALLED_HINT`] added to its text.
    fn explain_stalled(line: &str) -> Option<String> {
        let mut v = serde_json::from_str::<Value>(line).ok()?;
        let content = v.pointer_mut("/result/content").and_then(Value::as_array_mut)?;
        let text = content.iter_mut().find(|c| c["type"] == "text")?;
        let said = text["text"].as_str()?;
        text["text"] = Value::String(format!("{said}\n\n{STALLED_HINT}"));
        Some(v.to_string())
    }

    /// A tool's answer, with a line saying the bridge closed `count` tabs the agent hadn't used for `minutes`.
    fn tell_closed(line: &str, (count, minutes): (usize, u64)) -> Option<String> {
        let mut v = serde_json::from_str::<Value>(line).ok()?;
        let content = v.pointer_mut("/result/content").and_then(Value::as_array_mut)?;
        let tabs = if count == 1 { "a tab".to_string() } else { format!("{count} tabs") };
        let text = format!(
            "Fleetlayer closed {tabs} of yours that you hadn't used for {minutes} minutes, so the person's browser \
             doesn't fill up with tabs nobody uses. Open the page again with browser_navigate if you still need it. A \
             tab you showed the person with {FOCUS_TOOL}, or one they're using, is never closed this way."
        );
        content.push(serde_json::json!({"type": "text", "text": text}));
        Some(v.to_string())
    }

    /// That error, with what the bridge saw added to its text.
    fn explain(line: &str, why: &Gone) -> Option<String> {
        let mut v = serde_json::from_str::<Value>(line).ok()?;
        let content = v.pointer_mut("/result/content").and_then(Value::as_array_mut)?;
        let text = content.iter_mut().find(|c| c["type"] == "text")?;
        let said = text["text"].as_str()?;
        let hint = match why {
            Gone::TakenAway => LOST_HINT,
            Gone::Cancelled => CANCELLED_HINT,
        };
        text["text"] = Value::String(format!("{said}\n\n{hint}"));
        Some(v.to_string())
    }

    /// A `tools/list` result gains the focus tool (unless the server has one of that name), and the fill tool when the
    /// browser has `fill_secret:`.
    fn list(line: &str, fill: Option<Duration>) -> std::borrow::Cow<'_, str> {
        if !line.contains("\"tools\"") {
            return line.into();
        }
        let Ok(mut v) = serde_json::from_str::<Value>(line) else { return line.into() };
        let Some(tools) = v.pointer_mut("/result/tools").and_then(Value::as_array_mut) else { return line.into() };
        if tools.iter().any(|t| t["name"] == FOCUS_TOOL) {
            return line.into();
        }
        tools.push(Self::definition());
        if let Some(wait) = fill
            && !tools.iter().any(|t| t["name"] == FILL_TOOL)
        {
            tools.push(fill_definition(wait));
        }
        v.to_string().into()
    }

    /// Wait for the caller's calls sent before now ([`calls`]): Playwright MCP runs calls concurrently, so a navigation
    /// sent with `browser_focus` may not have chosen its tab yet.
    async fn settled(&self) {
        if !self.calls.settled(calls::WAIT_AT_MOST).await {
            tracing::warn!("the caller's earlier browser calls didn't answer in time: going on in the current tab");
        }
    }

    /// Bring the caller's current tab to the front: Playwright evaluates a marker in that tab, the bridge sees which
    /// tab the evaluation goes to, brings it forward and rewrites the marker to say so. One at a time.
    /// Ok(true) when the browser's app was also brought in front of the other apps.
    async fn show<W: AsyncWrite + Unpin>(
        &self,
        stdin: &tokio::sync::Mutex<W>,
        window: bool,
        pm: bool,
    ) -> Result<bool, String> {
        use crate::browser_bridge::{FOCUSED, PENDING, RAISED, REFUSED, WINDOW, WITH_PASSWORD_MANAGER, marker};
        let mut replies = self.replies.lock().await;
        let n = self.made.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let id = format!("fleetlayer-focus-{n}");
        let call = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "browser_evaluate",
            "arguments": {"function": format!("() => '{}'", marker(&self.key, n, &format!("{}{}",
                if window { WINDOW } else { PENDING }, if pm { WITH_PASSWORD_MANAGER } else { "" })))}}});
        {
            let mut w = stdin.lock().await;
            if w.write_all(format!("{call}\n").as_bytes()).await.is_err() || w.flush().await.is_err() {
                return Err("the browser's server has stopped".into());
            }
        }
        // The first call of a connection also connects to the browser.
        let deadline = tokio::time::Instant::now() + FIRST_CLOSE_CALL_TIMEOUT;
        let reply = loop {
            match tokio::time::timeout_at(deadline, replies.recv()).await {
                // An answer to an earlier call that timed out.
                Ok(Some(r)) if r["id"] != id.as_str() => continue,
                Ok(Some(r)) => break r,
                Ok(None) => return Err("the browser's server has stopped".into()),
                Err(_) => {
                    return Err(format!("the browser didn't answer within {}s", FIRST_CLOSE_CALL_TIMEOUT.as_secs()));
                }
            }
        };
        let text: String = reply["result"]["content"]
            .as_array()
            .map(|c| c.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        if text.contains(&marker(&self.key, n, FOCUSED)) {
            Ok(text.contains(&marker(&self.key, n, RAISED)))
        } else if text.contains(&marker(&self.key, n, REFUSED)) {
            Err("the browser didn't bring the tab to the front (it refused, or didn't answer in 5 seconds)".into())
        } else if !reply["error"].is_null() || reply["result"]["isError"] == true {
            // The bridge brings the tab forward before the page runs the evaluation, so it may be in front already.
            let why = reply["error"]["message"].as_str().unwrap_or(&text).to_string();
            let why: String = why
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#') && !l.contains("fleetlayer-focus:"))
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            Err(format!(
                "the page didn't confirm it (the tab may be in front all the same; ask the person): {}",
                why.chars().take(300).collect::<String>()
            ))
        } else {
            // The evaluation ran with the marker as sent: nothing between Playwright and the extension read it.
            Err("this browser's tabs can't be brought to the front: its connection didn't go through Fleetlayer's \
                 browser bridge (the sharing machine's setup, in Fleetlayer's browser guide)"
                .into())
        }
    }

    /// One evaluation of the node's own in the caller's current tab: `arguments` made from the marker number it takes
    /// (each counts once, upwards, so it's taken and sent with the replies held). The reply's text, or why there's
    /// none.
    async fn evaluate<W: AsyncWrite + Unpin>(
        &self,
        stdin: &tokio::sync::Mutex<W>,
        arguments: impl FnOnce(u64) -> Value,
    ) -> Result<(u64, String), String> {
        let mut replies = self.replies.lock().await;
        let n = self.made.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let id = format!("fleetlayer-focus-{n}");
        let call = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "browser_evaluate", "arguments": arguments(n)}});
        {
            let mut w = stdin.lock().await;
            let line = zeroize::Zeroizing::new(format!("{call}\n"));
            if w.write_all(line.as_bytes()).await.is_err() || w.flush().await.is_err() {
                return Err("the browser's server has stopped".into());
            }
        }
        let deadline = tokio::time::Instant::now() + FIRST_CLOSE_CALL_TIMEOUT;
        let reply = loop {
            match tokio::time::timeout_at(deadline, replies.recv()).await {
                Ok(Some(r)) if r["id"] != id.as_str() => continue,
                Ok(Some(r)) => break r,
                Ok(None) => return Err("the browser's server has stopped".into()),
                Err(_) => {
                    return Err(format!("the browser didn't answer within {}s", FIRST_CLOSE_CALL_TIMEOUT.as_secs()));
                }
            }
        };
        let text: String = reply["result"]["content"]
            .as_array()
            .map(|c| c.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        if !reply["error"].is_null() || reply["result"]["isError"] == true {
            let why = reply["error"]["message"].as_str().unwrap_or(&text).to_string();
            let why: String = why
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#') && !l.contains("fleetlayer-"))
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            return Err(why.chars().take(300).collect());
        }
        Ok((n, text))
    }

    /// A line from the browser with every value typed for the caller replaced by `[FILLED <reference>]`, as it appears
    /// in JSON text.
    fn mask<'a>(&self, line: &'a str) -> std::borrow::Cow<'a, str> {
        let (Ok(filled), Ok(typed)) = (self.filled.lock(), self.typed.lock()) else { return line.into() };
        let mut out = std::borrow::Cow::Borrowed(line);
        for (reference, value) in filled.iter().chain(typed.iter()) {
            let quoted = zeroize::Zeroizing::new(serde_json::to_string(value.as_str()).unwrap_or_default());
            let escaped = &quoted[1..quoted.len().saturating_sub(1)];
            if !escaped.is_empty() && out.contains(escaped) {
                out = out.replace(escaped, &format!("[FILLED {reference}]")).into();
            }
        }
        out
    }

    /// The state a fill marker came back with, from the reply's text (which may also show the code as sent, with
    /// its op).
    fn fill_state(&self, n: u64, text: &str) -> Option<String> {
        use crate::browser_bridge::{FILL_PROBE, FILL_PUT};
        let start = crate::browser_bridge::fill_marker(&self.key, n, "");
        text.match_indices(&start)
            .map(|(at, _)| {
                text[at + start.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.').collect()
            })
            .find(|w: &String| w != FILL_PROBE && !w.starts_with(FILL_PUT))
    }

    /// The caller's `browser_fill_secret` call, answered: focus the field, learn its frame's origin in the bridge's
    /// world, have the 1Password source release the value for that origin (a strong approval), and type it there.
    async fn fill<W: AsyncWrite + Unpin>(
        &self,
        stdin: &tokio::sync::Mutex<W>,
        node: &Node,
        config: &ToolConfig,
        call: &str,
        caller: &str,
    ) -> String {
        let call = serde_json::from_str::<Value>(call).unwrap_or_default();
        let id = call["id"].clone();
        // The tab to type into is the one the caller's earlier calls left current.
        self.settled().await;
        let reply = |ok: bool, text: String| {
            let result = if ok {
                serde_json::json!({"content": [{"type": "text", "text": text}]})
            } else {
                serde_json::json!({"isError": true, "content": [{"type": "text", "text": text}]})
            };
            serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
        };
        let Some(via) = config.fill_secret.as_ref().map(|f| f.via.clone()) else {
            return reply(false, "This browser doesn't fill secrets.".into());
        };
        let tool = &config.name;
        match self.fill_steps(stdin, node, config, &via, &call["params"]["arguments"], caller).await {
            Ok(text) => {
                tracing::info!(tool = %tool, caller = %caller, "typed a secret from 1Password for the caller");
                reply(true, text)
            }
            Err(why) => {
                tracing::warn!(tool = %tool, caller = %caller, "didn't type a secret for the caller: {why}");
                reply(false, format!("Nothing was typed: {why}"))
            }
        }
    }

    async fn fill_steps<W: AsyncWrite + Unpin>(
        &self,
        stdin: &tokio::sync::Mutex<W>,
        node: &Node,
        config: &ToolConfig,
        via: &str,
        args: &Value,
        caller: &str,
    ) -> Result<String, String> {
        use crate::browser_bridge::{
            FILL_NO_FIELD, FILL_ORIGIN, FILL_PROBE, FILL_PROBED, FILL_PUT, FILL_UNKNOWN, FILLED, fill_marker, seal_fill,
        };
        let text = |k: &str| args[k].as_str().map(str::trim).unwrap_or_default().to_string();
        let (secret, element, reference, why) = (text("secret"), text("element"), text("ref"), text("why"));
        let submit = args["submit"] == true;
        if !secret.starts_with("op://") {
            return Err("give secret: the password's 1Password reference, op://vault/item/field.".into());
        }
        if reference.is_empty() || element.is_empty() {
            return Err("give element and ref: the password field, from your latest snapshot.".into());
        }
        if why.is_empty() || why.contains(['\n', '\r']) {
            return Err("say why in one line: the person reads it when they approve.".into());
        }
        // The field first: focused by Playwright in the page, as a click would.
        self.evaluate(stdin, |_| {
            serde_json::json!({"function": "(el) => { el.focus(); return 'focused'; }", "element": element, "ref": reference})
        })
        .await
        .map_err(|e| format!("the field couldn't be focused ({e})."))?;
        // Where it is, as the bridge's own world sees it: the page can't make itself look like another site there.
        let key = self.key.clone();
        let (n, said) = self
            .evaluate(
                stdin,
                |n| serde_json::json!({"function": format!("() => '{}'", fill_marker(&key, n, FILL_PROBE))}),
            )
            .await
            .map_err(|e| format!("the page didn't answer ({e})."))?;
        let origin = match self.fill_state(n, &said).as_deref() {
            Some(s) if s.starts_with(FILL_PROBED) => hex::decode(&s[FILL_PROBED.len()..])
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
                .ok_or("the bridge's answer was unreadable.")?,
            Some(FILL_NO_FIELD) => {
                return Err("that element isn't a password field, or it didn't keep the focus. Only password fields \
                    are filled: type the username yourself with browser_type."
                    .into());
            }
            _ => {
                return Err("this browser's connection doesn't go through Fleetlayer's browser bridge, which types \
                    the value (the sharing machine's setup, in Fleetlayer's browser guide)."
                    .into());
            }
        };
        // The source releases the value only for a page on a site the item is saved for, after the person's approval.
        let nonce_key = format!("{secret}\n{origin}\n{why}");
        let nonce = {
            let mut nonces = self.nonces.lock().map_err(|_| "the node's fill state is broken")?;
            nonces.retain(|_, (_, at)| at.elapsed() < FILL_NONCE_FOR);
            match nonces.get(&nonce_key) {
                Some((n, _)) => n.clone(),
                None => {
                    let n = crate::browser_bridge::new_key().map_err(|e| format!("no randomness: {e}"))?;
                    nonces.insert(nonce_key.clone(), (n.clone(), std::time::Instant::now()));
                    n
                }
            }
        };
        let value = release(node, via, &secret, caller, &origin, &why, &nonce, config.wait()).await?;
        // Signed into the audit log before it's typed, and not typed without a receipt (sc-9601).
        let detail = serde_json::json!({"caller": caller, "origin": origin, "why": why, "submit": submit}).to_string();
        crate::audit::record(node, "fill", &format!("secret:{secret}"), &detail)
            .await
            .map_err(|why| format!("{} couldn't record this in the audit log: {why}.", node.name))?;
        // Used: an answer carrying it opens nothing more.
        if let Ok(mut nonces) = self.nonces.lock() {
            nonces.remove(&nonce_key);
        }
        if let Ok(mut filled) = self.filled.lock() {
            filled.retain(|(r, _)| r != &secret);
        }
        remember_typed(&self.filled, &secret, &value);
        let body = zeroize::Zeroizing::new(
            serde_json::json!({"value": value.as_str(), "origin": origin, "submit": submit}).to_string(),
        );
        let (n, said) = self
            .evaluate(stdin, |n| {
                let op = format!("{FILL_PUT}{}", seal_fill(&key, n, body.as_bytes()));
                serde_json::json!({"function": format!("() => '{}'", fill_marker(&key, n, &op))})
            })
            .await
            .map_err(|e| format!("the page didn't answer ({e})."))?;
        match self.fill_state(n, &said).as_deref() {
            Some(FILLED) => Ok(format!(
                "Typed {secret} into the password field on {origin}{}. The value never reaches you: take a snapshot to \
                 see the page.",
                if submit { ", and submitted its form" } else { "" }
            )),
            Some(FILL_UNKNOWN) => Err(format!(
                "the page didn't say whether the value went in (its form may still be busy){}. Take a snapshot \
                 before calling again.",
                if submit { ", and it may have been submitted" } else { "" }
            )),
            Some(FILL_ORIGIN) => {
                Err(format!("the focused password field is no longer on {origin} (the page moved it or navigated)."))
            }
            _ => Err("the password field lost the focus before the value came. Call again.".into()),
        }
    }

    /// The caller's `browser_focus` call, answered: the line to send back.
    async fn answer<W: AsyncWrite + Unpin>(
        &self,
        stdin: &tokio::sync::Mutex<W>,
        call: &str,
        node: &str,
        tool: &str,
        caller: &str,
    ) -> String {
        let call = serde_json::from_str::<Value>(call).unwrap_or_default();
        let id = call["id"].clone();
        let window = call["params"]["arguments"]["window"] == true;
        let pm = call["params"]["arguments"]["password_manager"] == true;
        // After the caller's earlier calls (a navigation sent with this one): their tab is the one to show.
        self.settled().await;
        // A page that replaces its context as it comes to the front (seen on Sentry's settings pages, sc-8956) fails
        // the marker's evaluation with "Execution context was destroyed": once more, after a moment, in the context
        // it has now.
        let mut shown = self.show(stdin, window, pm).await;
        if shown.as_ref().is_err_and(|e| context_gone(e)) {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            shown = self.show(stdin, window, pm).await;
        }
        let reply = match shown {
            Ok(raised) => {
                tracing::info!(tool = %tool, caller = %caller, password_manager = pm, "brought the caller's tab to the front");
                let pm_words = if pm {
                    " Their password manager can fill this tab now (only this one, until you type or click in it \
                        again): let them sign in, and wait for them."
                } else {
                    ""
                };
                serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text",
                    "text": format!("Your current tab is now the one showing in its window of the person's browser on \
                        {node}{}. It stays there until they switch away; your other tabs, and tabs you open from now \
                        on, still open in the background.{pm_words}",
                        if raised { ", and the browser was asked to come in front of their other apps" }
                        else if window { ". The browser can't be brought in front of their other apps on that machine \
                            (only on a Mac, with Chrome as an app), so it stayed where it was" }
                        else { ". The browser itself stayed where it was (behind the app they're using, if it was)" })}]}})
            }
            Err(why) => {
                tracing::warn!(tool = %tool, caller = %caller, "couldn't bring the caller's tab to the front: {why}");
                serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {"isError": true, "content": [{"type": "text",
                    "text": format!("The tab wasn't brought to the front: {why}.")}]}})
            }
        };
        reply.to_string()
    }
}

/// A remote tool's address and headers, with the secret ones read from their files now.
pub fn upstream(node: &Node, tool: &ToolConfig) -> Result<crate::mcp_http::Upstream, String> {
    let url = tool.url.clone().ok_or("no url")?;
    let mut headers: Vec<(String, String)> = tool.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let read = |f: &std::path::Path| {
        let f = expand(node, f);
        private(&f).map_err(|e| format!("{} can't connect: {e}", tool.name))?;
        std::fs::read_to_string(&f)
            .map(|v| v.trim().to_string())
            .map_err(|e| format!("{} can't connect: reading {}: {e}", tool.name, f.display()))
    };
    for (k, f) in &tool.header_files {
        headers.push((k.clone(), read(f)?));
    }
    if let Some(f) = &tool.bearer_file {
        headers.push(("authorization".into(), format!("Bearer {}", read(f)?)));
    }
    Ok(crate::mcp_http::Upstream { url, headers })
}

fn reattach_default() -> u64 {
    600
}

fn yes() -> bool {
    true
}

/// A credential file must be this Unix user's and readable by nobody else: otherwise another user (an agent beside the
/// gate) may have read it, or may have put it there.
pub fn private(f: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(f).map_err(|e| format!("reading {}: {e}", f.display()))?;
    if m.uid() != nix::unistd::getuid().as_raw() {
        return Err(format!("{} belongs to another Unix user", f.display()));
    }
    if m.mode() & 0o077 != 0 {
        return Err(format!(
            "{} can be read or changed by other Unix users (mode {:o}): chmod 600 it",
            f.display(),
            m.mode() & 0o777
        ));
    }
    Ok(())
}

/// How long to wait for each cleanup call's reply.
const CLOSE_CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// The first cleanup call can wait behind the server's own start: Playwright MCP connects to the browser at its first
/// tool call, and its extension has 30 seconds to answer.
const FIRST_CLOSE_CALL_TIMEOUT: Duration = Duration::from_secs(35);
/// How long a stopping node waits for its tool connections to clean up. launchd kills a service 20 seconds after
/// asking it to stop.
pub const STOP_CLEANUP: Duration = Duration::from_secs(15);

/// The node's live tool connections. Each one cleans up (`on_close`) when the node stops, not only when its caller
/// leaves, and the `tool.connections` reading counts them, so a leak shows.
pub struct Connections {
    closing: tokio::sync::watch::Sender<bool>,
    changed: tokio::sync::Notify,
    state: std::sync::Mutex<ConnState>,
    /// Servers kept for a caller whose connection ended (`reattach_secs`), by tool and caller.
    parked: std::sync::Mutex<HashMap<(String, String), Kept>>,
}

#[derive(Default)]
struct ConnState {
    next: u64,
    live: std::collections::BTreeMap<u64, Live>,
    /// Per tool: when a connection last reached its browser without going through the bridge it was given. Cleared
    /// by the next connection that goes through.
    unbridged: std::collections::BTreeMap<String, std::time::Instant>,
    /// Per tool: connections whose cleanup didn't finish (no reply in time, or the server had gone), since the node
    /// started. Each may have left something open (a browser tab).
    unfinished: std::collections::BTreeMap<String, u64>,
    /// Per tool: when an agent's tab was taken away from it while still open, as far as the node can tell (Playwright
    /// answered that the page was closed). Kept for an hour.
    lost: std::collections::BTreeMap<String, Vec<std::time::Instant>>,
    /// Per tool: when an agent's navigation timed out, since the last one that finished (sc-12551). Kept for an hour.
    stalled: std::collections::BTreeMap<String, Vec<std::time::Instant>>,
}

struct Live {
    tool: String,
    caller: String,
    since: jiff::Timestamp,
    /// The caller made tool calls the server ran: there may be something to clean up.
    used: bool,
}

impl Default for Connections {
    fn default() -> Self {
        Self {
            closing: tokio::sync::watch::channel(false).0,
            changed: tokio::sync::Notify::new(),
            state: Default::default(),
            parked: Default::default(),
        }
    }
}

/// One connection's entry in `Connections`, removed when dropped.
pub struct Conn {
    conns: Arc<Connections>,
    id: u64,
    closing: tokio::sync::watch::Receiver<bool>,
    /// Whether the server has run a tool call since it started or last cleaned up.
    used: Used,
}

/// A connection's "used" flag, shared with the tasks that forward checked calls.
#[derive(Clone)]
struct Used {
    conns: Arc<Connections>,
    id: u64,
    flag: Arc<std::sync::atomic::AtomicBool>,
}

impl Used {
    fn get(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn set(&self, used: bool) {
        if self.flag.swap(used, std::sync::atomic::Ordering::SeqCst) != used {
            self.conns.update(self.id, |s, id| {
                if let Some(l) = s.live.get_mut(&id) {
                    l.used = used;
                }
            });
        }
    }
}

impl Connections {
    pub fn open(self: &Arc<Self>, tool: &str, caller: &str) -> Conn {
        let id = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.next += 1;
            let id = s.next;
            let live = Live { tool: tool.into(), caller: caller.into(), since: jiff::Timestamp::now(), used: false };
            s.live.insert(id, live);
            id
        };
        self.changed.notify_one();
        let used = Used { conns: self.clone(), id, flag: Arc::default() };
        Conn { conns: self.clone(), id, closing: self.closing.subscribe(), used }
    }

    /// The node is stopping: its connections are closing.
    pub fn leaving(&self) -> bool {
        *self.closing.borrow()
    }

    /// A watch on [`Connections::leaving`], for what outlives a connection (a server's lazy start).
    pub fn leaving_watch(&self) -> tokio::sync::watch::Receiver<bool> {
        self.closing.subscribe()
    }

    /// Tell every connection to clean up and close, and wait up to `within` for them; answers how many were left.
    pub async fn close_all(&self, within: Duration) -> usize {
        // The servers the keeper runs stay for the next node: nothing cleans up after their callers now.
        self.closing.send_replace(true);
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let left = self.state.lock().unwrap_or_else(|e| e.into_inner()).live.len();
            if left == 0 || tokio::time::Instant::now() >= deadline {
                return left;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Keep a server for `caller`. One kept before for the same caller (two of its connections overlapped) is let go:
    /// dropping its entry closes its attach channel, which ends its hold (its server stops).
    fn park(&self, tool: &str, caller: &str, kept: Kept) {
        let replaced = self.parked.lock().unwrap_or_else(|e| e.into_inner()).insert((tool.into(), caller.into()), kept);
        drop(replaced);
    }

    /// The server kept for `caller`, taken: its hold is waiting for the connection that takes it over.
    fn take_parked(&self, tool: &str, caller: &str) -> Option<Kept> {
        self.parked.lock().unwrap_or_else(|e| e.into_inner()).remove(&(tool.to_string(), caller.to_string()))
    }

    /// Stop keeping server `id` for `caller`: false when it isn't the one kept any more (a connection took it over, or
    /// a later one of the caller's replaced it). Never removes another server's entry.
    fn unpark(&self, tool: &str, caller: &str, id: u64) -> bool {
        let mut parked = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        let key = (tool.to_string(), caller.to_string());
        if parked.get(&key).is_some_and(|k| k.id == id) {
            parked.remove(&key);
            return true;
        }
        false
    }

    /// A browser connection found out whether it went through its bridge.
    fn bridged(&self, tool: &str, through: bool) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if through {
            s.unbridged.remove(tool);
        } else {
            s.unbridged.insert(tool.to_string(), std::time::Instant::now());
        }
        drop(s);
        self.changed.notify_one();
    }

    /// An agent's navigation timed out (`true`), or one finished (`false`), which clears the timeouts before it.
    fn navigated(&self, tool: &str, timed_out: bool) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !timed_out {
            if s.stalled.remove(tool).is_none() {
                return;
            }
        } else {
            let at = s.stalled.entry(tool.to_string()).or_default();
            at.retain(|t| t.elapsed() <= LOST_KEPT);
            at.push(std::time::Instant::now());
        }
        drop(s);
        self.changed.notify_one();
    }

    /// An agent's tab was lost while it was using it.
    fn lost(&self, tool: &str) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let at = s.lost.entry(tool.to_string()).or_default();
        at.retain(|t| t.elapsed() <= LOST_KEPT);
        at.push(std::time::Instant::now());
        drop(s);
        self.changed.notify_one();
    }

    /// The node's health problems from its shared tools: a browser whose last connection (within `within`) went
    /// around Fleetlayer's bridge (agents' tabs are then hidden and take no clicks or keys, which otherwise shows
    /// only as their calls timing out), and a browser whose agents keep losing their tabs (within `within`).
    pub fn problems(&self, within: Duration) -> Vec<String> {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let unbridged = s.unbridged.iter().filter(|(_, at)| at.elapsed() <= within).map(|(tool, _)| {
            format!(
                "shared tool {tool}: a connection reached the browser without Fleetlayer's browser bridge, so \
                 agents' background tabs take no clicks or keys (PLAYWRIGHT_MCP_EXECUTABLE_PATH must be Fleetlayer's \
                 opener, and the opener must be able to run fleetlayer-node)"
            )
        });
        let lost = s.lost.iter().filter_map(|(tool, at)| {
            let n = at.iter().filter(|t| t.elapsed() <= within).count();
            (n >= LOST_PROBLEM).then(|| {
                format!(
                    "shared tool {tool}: Chrome took {n} tabs away from agents in the last hour, which it does when \
                     another extension puts a frame in a tab (a password manager's menu, unless the tool hides them with \
                     FLEETLAYER_BROWSER_HIDE_PASSWORD_MANAGERS); the browser's .bridge.log names the tabs (\"Chrome detached the debugger\"), and another extension \
                     on those pages is the likely cause"
                )
            })
        });
        let stalled = s.stalled.iter().filter_map(|(tool, at)| {
            let n = at.iter().filter(|t| t.elapsed() <= within).count();
            (n >= STALLED_PROBLEM).then(|| {
                format!(
                    "shared tool {tool}: {n} navigations in a row timed out before their page started to load, which \
                     happens when a page of the same site keeps its main thread busy in the person's Chrome; a tab \
                     that's stuck loading in an agent's group is the likely cause (closing it frees the process)"
                )
            })
        });
        unbridged.chain(lost).chain(stalled).collect()
    }

    /// The `tool.connections` reading of each tool that has had a connection.
    pub fn readings(&self, tools: &[ToolConfig]) -> Vec<Value> {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let at = jiff::Timestamp::now();
        tools
            .iter()
            .map(|t| {
                let live: Vec<&Live> = s.live.values().filter(|l| l.tool == t.name).collect();
                let sessions: Vec<Value> = live
                    .iter()
                    .map(|l| serde_json::json!({"caller": l.caller, "since": l.since, "used": l.used}))
                    .collect();
                serde_json::json!({"kind": "tool.connections", "key": t.name, "at": at, "data": {
                    "open": live.len(),
                    "used": live.iter().filter(|l| l.used).count(),
                    "unfinishedCleanups": s.unfinished.get(&t.name).copied().unwrap_or(0),
                    "unbridged": s.unbridged.contains_key(&t.name),
                    "lostTabs": s.lost.get(&t.name).map_or(0, |at| at.iter().filter(|t| t.elapsed() <= LOST_KEPT).count()),
                    "sessions": sessions,
                }})
            })
            .collect()
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut ConnState, u64)) {
        f(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()), id);
        self.changed.notify_one();
    }
}

impl Conn {
    fn unfinished(&self) {
        self.conns.update(self.id, |s, id| {
            if let Some(tool) = s.live.get(&id).map(|l| l.tool.clone()) {
                *s.unfinished.entry(tool).or_default() += 1;
            }
        });
    }

    /// Resolves when the node is stopping.
    async fn stopping(&mut self) {
        let _ = self.closing.wait_for(|c| *c).await;
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.conns.update(self.id, |s, id| {
            s.live.remove(&id);
        });
    }
}

/// Publish each tool's `tool.connections` reading when its connections change (at most every 2 seconds), and every
/// 10 minutes so a reader can tell the figure is fresh.
pub async fn report(node: Arc<Node>) {
    if node.tools.is_empty() {
        return;
    }
    loop {
        let _ = tokio::time::timeout(Duration::from_secs(600), node.tool_connections.changed.notified()).await;
        let readings = node.tool_connections.readings(&node.tools);
        crate::readings::publish(&node, &serde_json::json!({"readings": readings})).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Whether `ip` is inside `cidr` (`10.20.0.0/16`, `fd7a::/48`, or a bare address).
pub fn in_cidr(ip: std::net::IpAddr, cidr: &str) -> bool {
    use std::net::IpAddr;
    let (net, bits) = match cidr.split_once('/') {
        Some((n, b)) => (n, b.parse::<u32>().ok()),
        None => (cidr, None),
    };
    let Ok(net) = net.trim().parse::<IpAddr>() else { return false };
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let bits = bits.unwrap_or(32).min(32);
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let bits = bits.unwrap_or(128).min(128);
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// Opt-ins: a tool offered on any network until a time (`fleetlayer tools enable`).
#[derive(Default)]
pub struct OptIns {
    until: tokio::sync::Mutex<HashMap<String, std::time::Instant>>,
}

impl OptIns {
    pub async fn enable(&self, tool: &str, for_: Duration) {
        self.until.lock().await.insert(tool.to_string(), std::time::Instant::now() + for_);
    }
    pub async fn disable(&self, tool: &str) {
        self.until.lock().await.remove(tool);
    }
    pub async fn active(&self, tool: &str) -> Option<Duration> {
        let until = *self.until.lock().await.get(tool)?;
        until.checked_duration_since(std::time::Instant::now())
    }
}

/// Why the tool isn't offered on this network now, or None when it is.
pub async fn network_refusal(node: &Node, tool: &ToolConfig) -> Option<String> {
    if tool.networks.is_empty() || node.opt_ins.active(&tool.name).await.is_some() {
        return None;
    }
    match node.link.local_ip().await {
        Some(ip) if tool.networks.iter().any(|c| in_cidr(ip, c)) => None,
        Some(ip) => Some(format!(
            "{} offers {} only on its listed networks ({}), and it's on {ip} now. Its person can opt in with \
             'fleetlayer tools enable {} --for 2h' on that machine",
            node.name,
            tool.name,
            tool.networks.join(", "),
            tool.name
        )),
        None => Some(format!("{} can't tell which network it's on, so it doesn't offer {}", node.name, tool.name)),
    }
}

/// Which of an MCP server's tools may be called. A name in `deny` is refused; with `allow` set, so is any name not in
/// it. Refused tools are also left out of `tools/list`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolFilter {
    #[serde(default)]
    pub allow: Option<Vec<String>>,
    #[serde(default)]
    pub deny: Vec<String>,
}

impl ToolFilter {
    pub fn permits(&self, name: &str) -> bool {
        if self.deny.iter().any(|p| glob(p, name)) {
            return false;
        }
        self.allow.as_ref().is_none_or(|a| a.iter().any(|p| glob(p, name)))
    }
}

/// MCP tools that run code inside the server with the person's browser in reach (Playwright MCP's
/// `browser_run_code_unsafe`): code there can read any page's cookies through the browser's debugger, HttpOnly ones
/// included, the dashboard's session among them, and no request check sees it. Refused on every shared tool, whatever
/// its `tools:` rules say, unless the person wrote `allow_fleet_pages: true` on it.
pub const RUN_CODE_TOOLS: &str = "browser_run_code*";

/// A tool's `tools:` rules with what the node always refuses on top ([`RUN_CODE_TOOLS`]).
pub fn effective_filter(config: &ToolConfig) -> ToolFilter {
    let mut f = config.tools.clone().unwrap_or_default();
    if !config.allow_fleet_pages && !f.deny.iter().any(|d| d == RUN_CODE_TOOLS) {
        f.deny.push(RUN_CODE_TOOLS.to_string());
    }
    f
}

/// What to do with one line from the caller to an MCP server.
#[derive(Debug, PartialEq)]
pub enum Inbound {
    /// Pass it to the server. `Some(name)` for a tool call, for the log.
    Forward(Option<String>),
    /// Don't pass it; answer the caller with this line instead.
    Refuse(String),
}

/// How the ids of the node's own calls to a tool's server start.
const OWN_IDS: [&str; 2] = ["fleetlayer-close-", "fleetlayer-focus-"];

/// Look at one JSON-RPC line from the caller: a `tools/call` for a refused tool is answered with an MCP error result.
pub fn inbound(filter: Option<&ToolFilter>, line: &str, node: &str, tool: &str) -> Inbound {
    // Only single JSON objects pass: a batch (an array, which MCP no longer has) or text that isn't JSON could carry a
    // tool call this check never saw, to a server that reads it differently.
    let refuse = |why: &str| {
        Inbound::Refuse(
            serde_json::json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": format!("{node}'s \
                shared {tool} takes one JSON-RPC message per line: {why}")}})
            .to_string(),
        )
    };
    if line.trim().is_empty() {
        return Inbound::Forward(None);
    }
    let v = match serde_json::from_str::<Value>(line) {
        Ok(v @ Value::Object(_)) => v,
        Ok(Value::Array(_)) => return refuse("batches aren't accepted"),
        Ok(_) | Err(_) => return refuse("this line isn't a JSON-RPC message"),
    };
    // The node's own calls to the server (cleanup, the focus tool) carry ids that start these ways, and their answers
    // are kept from the caller: a caller's message with one would lose its answer, or be taken for the node's. Only
    // these two: `fleetlayer mcp` sends `fleetlayer-reinit` when it reconnects.
    if v["id"].as_str().is_some_and(|id| OWN_IDS.iter().any(|own| id.starts_with(own))) {
        return refuse("ids starting with fleetlayer-close- or fleetlayer-focus- are the node's own");
    }
    if v["method"] != "tools/call" {
        return Inbound::Forward(None);
    }
    let name = v["params"]["name"].as_str().unwrap_or_default().to_string();
    match filter {
        Some(f) if !f.permits(&name) => Inbound::Refuse(
            serde_json::json!({"jsonrpc": "2.0", "id": v["id"], "result": {"isError": true, "content": [{"type": "text",
                "text": format!("{node} doesn't let callers use the {name} tool of its shared {tool} (its tools: rules). \
                                 If this stops you doing your job, report it to your person.")}]}})
            .to_string(),
        ),
        _ => Inbound::Forward(Some(name)),
    }
}

/// Look at one line from an MCP server to the caller: a `tools/list` result loses the refused tools.
pub fn outbound(filter: Option<&ToolFilter>, line: &str) -> String {
    let Some(f) = filter else { return line.to_string() };
    let Ok(mut v) = serde_json::from_str::<Value>(line) else { return line.to_string() };
    let Some(tools) = v.pointer_mut("/result/tools").and_then(Value::as_array_mut) else { return line.to_string() };
    tools.retain(|t| t["name"].as_str().is_some_and(|n| f.permits(n)));
    v.to_string()
}

/// A tool's arguments for one caller: `{session}` is the caller's tab made safe as a name ([`session_name`]), and
/// `{caller}` is the caller as the control plane recorded it, `<tab>@<node>` (`-@<node>` for a script), for a tool that
/// decides by who calls (the leases authority's shim). Each stays one argument: no shell reads them.
/// The name a new server for `req`'s caller gets (`{session}`, its tab group): its tab, or while names are sealed the
/// tab its node sealed to this one (sc-10037), else its session ID. Opening the label may ask the plane who the fleet's
/// nodes are: a few seconds at most, then the ID.
async fn group_name(node: &Node, req: &ToolServe) -> String {
    let label = match &req.label {
        Some(raw) => tokio::time::timeout(LABEL_WAIT, crate::sealed_names::open_label(node, raw, &req.caller))
            .await
            .ok()
            .flatten(),
        None => None,
    };
    match label {
        Some(tab) => session_name(&format!("{tab}@")),
        None => session_name(&req.caller),
    }
}

const LABEL_WAIT: Duration = Duration::from_secs(5);

pub fn substitute(args: &[String], session: &str, caller: &str) -> Vec<String> {
    args.iter().map(|a| a.replace("{session}", session).replace("{caller}", caller)).collect()
}

/// What a tool call's statement says: who called, and the arguments hashed with the node's own key (never the
/// arguments themselves, which can carry anything, nor a hash the plane could test guesses against).
fn call_detail(node: &Node, caller: &str, name: &str, line: &str) -> String {
    let args = serde_json::from_str::<Value>(line).map(|v| v["params"]["arguments"].clone()).unwrap_or_default();
    format!("caller {caller}; arguments {}", node.audit.args_hash(name, &args))
}

/// A session name safe to pass as an argument: letters, digits, space, `-` and `_`, at most 40 characters.
pub fn session_name(caller: &str) -> String {
    let tab = caller.split('@').next().unwrap_or("session");
    let s: String =
        tab.chars().filter(|c| c.is_ascii_alphanumeric() || " -_".contains(*c)).take(40).collect::<String>();
    // Never a leading `-`, which a tool's argument parser could take for an option.
    let s = s.trim().trim_start_matches(['-', ' ']).to_string();
    if s.is_empty() { "session".into() } else { s }
}

/// `*` matches any run of characters.
pub(crate) fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

pub fn allowed(tool: &ToolConfig, caller: &str) -> bool {
    tool.allow.iter().any(|p| glob(p, caller))
}

/// `wss://host/v1/link` → `wss://host/v1/stream/<id>?side=<side>`.
pub(crate) fn stream_url(link_url: &str, id: &str, side: &str) -> String {
    let base = link_url.strip_suffix("/v1/link").unwrap_or(link_url.trim_end_matches('/'));
    format!("{base}/v1/stream/{id}?side={side}")
}

pub(crate) async fn connect_stream(
    node: &Node,
    id: &str,
    side: &str,
) -> anyhow::Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>> {
    let control = node.control.as_ref().ok_or_else(|| anyhow::anyhow!("no control plane configured"))?;
    let token = std::fs::read_to_string(&control.token_file)?;
    let url = node.link.url().await.unwrap_or_else(|| control.url.clone());
    let mut attempt = 0;
    loop {
        let mut req = stream_url(&url, id, side).into_client_request()?;
        req.headers_mut().insert("authorization", format!("Bearer {}", token.trim()).parse()?);
        let e = match tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async_tls_with_config(req, None, false, Some(crate::tls::connector())),
        )
        .await
        {
            Err(_) => return Err(anyhow::anyhow!("the control plane didn't answer within 15s")),
            Ok(Ok((ws, _))) => return Ok(ws),
            Ok(Err(e)) => e,
        };
        // The control plane pairs the two sides for 30 seconds, so a few short retries fit inside that.
        match STREAM_RETRIES.get(attempt) {
            Some(wait) if transient(&e) => {
                tracing::info!(stream = id, side, "connecting the stream: {e}; trying again");
                tokio::time::sleep(*wait).await;
                attempt += 1;
            }
            _ => return Err(e.into()),
        }
    }
}

/// The waits before each retry of a stream's connection that failed in passing.
const STREAM_RETRIES: [Duration; 3] = [Duration::from_millis(500), Duration::from_secs(1), Duration::from_secs(2)];

/// A failure worth trying again: the control plane (or the proxy in front of it) restarting or overloaded answers
/// 502, 503 or 504, or refuses or drops the connection. Anything else (a refusal, a stream that doesn't exist) isn't.
pub(crate) fn transient(e: &tokio_tungstenite::tungstenite::Error) -> bool {
    use tokio_tungstenite::tungstenite::Error;
    match e {
        Error::Http(r) => matches!(r.status().as_u16(), 502..=504),
        Error::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        ),
        _ => false,
    }
}

/// How long to wait for the other direction once one has reached its end.
const DRAIN: Duration = Duration::from_secs(10);

/// A stream with nothing received for this long is dead (a machine asleep, a node restarted, a connection half open):
/// both ends ping every 30 seconds, so three pings went unanswered. Closing it ends the caller's `fleetlayer mcp`, and
/// the client fails the call in flight instead of waiting forever. A ping into a half-open connection succeeds, so only
/// what comes back counts.
pub(crate) const IDLE: Duration = Duration::from_secs(90);

/// Copy bytes between a reader/writer pair and a WebSocket (binary frames). WebSocket has no half-close, so the end
/// of one direction travels as an empty binary frame: the other side shuts its writer and keeps sending until its
/// own end. Ends when both directions have ended (or `DRAIN` after the first), or the socket closes.
pub(crate) async fn pipe<R, W, S>(mut reader: R, mut writer: W, ws: S)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures::Sink<Message>
        + Unpin
        + Send
        + 'static,
{
    let (mut ws_tx, mut ws_rx) = ws.split();
    let up = async move {
        let mut buf = vec![0u8; 64 * 1024];
        // A stream can sit idle for a long time (a browser session between tasks); proxies on the way close idle
        // connections, so ping every 30 seconds.
        let mut ping = tokio::time::interval(Duration::from_secs(30));
        ping.tick().await;
        loop {
            tokio::select! {
                r = reader.read(&mut buf) => match r {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if ws_tx.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                            return ws_tx;
                        }
                    }
                },
                _ = ping.tick() => {
                    if ws_tx.send(Message::Ping(Vec::new().into())).await.is_err() {
                        return ws_tx;
                    }
                }
            }
        }
        let _ = ws_tx.send(Message::Binary(Vec::new().into())).await;
        ws_tx
    };
    let down = async move {
        while let Ok(Some(Ok(m))) = tokio::time::timeout(IDLE, ws_rx.next()).await {
            let bytes = match m {
                Message::Binary(b) if b.is_empty() => break,
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Binary(b) => b.to_vec(),
                Message::Text(t) => t.as_bytes().to_vec(),
                Message::Close(_) => break,
                _ => continue,
            };
            if writer.write_all(&bytes).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    };
    tokio::pin!(up, down);
    let mut ws_tx = tokio::select! {
        tx = &mut up => {
            let _ = tokio::time::timeout(DRAIN, &mut down).await;
            tx
        }
        _ = &mut down => match tokio::time::timeout(DRAIN, &mut up).await {
            Ok(tx) => tx,
            Err(_) => return,
        },
    };
    let _ = ws_tx.close().await;
}

/// Who gets a tool's frames, for reporting what was redacted from them: the node, the tool and the caller.
type Redacts = (Arc<Node>, String, String);

/// Frames this big are redacted off the async workers, so a snapshot of several megabytes doesn't hold up the others.
const REDACT_BLOCKING: usize = 256 * 1024;

/// A frame for the caller with credential-shaped text redacted (`browser_redact.rs`), reported when there was some.
async fn redact_message(r: &Redacts, m: Message) -> Message {
    let big = matches!(&m, Message::Binary(b) if b.len() > REDACT_BLOCKING)
        || matches!(&m, Message::Text(t) if t.len() > REDACT_BLOCKING);
    let r = r.clone();
    let run = move || {
        let (node, tool, caller) = &r;
        match m {
            Message::Binary(b) => match std::str::from_utf8(&b).ok().and_then(|t| redact_text(node, tool, caller, t)) {
                Some(out) => Message::Binary(out.into_bytes().into()),
                None => Message::Binary(b),
            },
            Message::Text(t) => match redact_text(node, tool, caller, t.as_str()) {
                Some(out) => Message::Text(out.into()),
                None => Message::Text(t),
            },
            m => m,
        }
    };
    if !big {
        return run();
    }
    // A redaction that failed sends nothing rather than the frame as it was.
    tokio::task::spawn_blocking(run).await.unwrap_or_else(|e| {
        tracing::error!("redacting a tool's frame failed, so it was dropped: {e}");
        Message::Ping(Vec::new().into())
    })
}

/// Each line of a frame with credential-shaped text redacted, or `None` when there was none.
fn redact_text(node: &Arc<Node>, tool: &str, caller: &str, text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let (body, end) = line.strip_suffix('\n').map_or((line, ""), |l| (l, "\n"));
        match crate::browser_redact::redact_line(body) {
            Some((redacted, found)) => {
                crate::browser_redact::report(node, tool, caller, &found);
                out.push_str(&redacted);
                changed = true;
            }
            None => out.push_str(body),
        }
        out.push_str(end);
    }
    changed.then_some(out)
}

/// `pipe` for a tool's side of a stream, one JSON-RPC line at a time in both directions: refused tool calls are answered
/// here and never reach the tool, `tools/list` results lose refused tools, and every tool call is logged. With
/// `check_calls`, each call is checked with the control plane first (`crate::gate`), in a task of its own, so one call
/// waiting for the person doesn't hold up the others.
async fn mcp_pipe<R, W, S>(
    stdout: R,
    stdin: W,
    ws: S,
    config: ToolConfig,
    node: Arc<Node>,
    caller: String,
    stream_id: String,
    mut conn: Conn,
    bridged: Option<Bridged>,
    park: Option<Park>,
) where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + futures::Sink<Message>
        + Unpin
        + Send
        + 'static,
{
    let filter = Some(effective_filter(&config));
    let tool = config.name.clone();
    // A browser connection is one a person's phone may see while it runs (sc-9817).
    let node_name = node.name.clone();
    let stdin = Arc::new(tokio::sync::Mutex::new(stdin));
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Message>(64);
    // Everything to the caller goes through one sender: tool output, refusals and pings. Credential-shaped text in
    // any of it (a token a page showed) goes no further than the node (`browser_redact.rs`).
    let redacts: Option<Redacts> = config.redacts_tokens().then(|| (node.clone(), tool.clone(), caller.clone()));
    let sender = tokio::spawn(async move {
        let mut ping = tokio::time::interval(Duration::from_secs(30));
        ping.tick().await;
        loop {
            tokio::select! {
                m = out_rx.recv() => match m {
                    Some(m) => {
                        let m = match &redacts {
                            Some(r) => redact_message(r, m).await,
                            None => m,
                        };
                        if ws_tx.send(m).await.is_err() { break }
                    }
                    None => break,
                },
                _ = ping.tick() => if ws_tx.send(Message::Ping(Vec::new().into())).await.is_err() { break },
            }
        }
        let _ = ws_tx.close().await;
    });
    // Tool to caller, line by line.
    let down_tx = out_tx.clone();
    let f2 = filter.clone();
    let (down_node, down_ctx) = (node.clone(), format!("MCP result from tool:{tool}@{node_name} to {caller}"));
    let (down_tool, down_caller) = (tool.clone(), caller.clone());
    // Replies to our own cleanup calls go here, not to the caller.
    let (close_tx, mut close_rx) = tokio::sync::mpsc::channel::<Value>(8);
    // And replies to our own evaluations for the focus tool, on a browser that has a bridge.
    let kept_bridged = bridged.clone();
    let (ready, focus_key, notes_path) = match bridged {
        Some(b) => (Some(b.ready), Some(b.key), Some(b.notes)),
        None => (None, None, None),
    };
    let mut notes = notes_path.clone().map(Notes::new);
    // A server taken over carries on: its focus markers keep counting (the bridge takes each number once).
    let (park, resumed) = match park {
        Some(Park { done, resumed }) => (Some(done), resumed),
        None => (None, None),
    };
    let (focus, focus_tx) = match resumed.as_ref().and_then(|r| r.focus.clone()) {
        Some((f, tx)) => (Some(f), Some(tx)),
        None => match focus_key.map(Focus::new) {
            Some((f, tx)) => (Some(f), Some(tx)),
            None => (None, None),
        },
    };
    let kept_focus = focus.clone().zip(focus_tx.clone());
    // A browser connection is one a person's phone may see while it runs (sc-9817): what they type there is masked
    // like a filled secret, and the phone hears which of the agent's tools could read the page back.
    let reads: Vec<String> =
        FILL_READERS.iter().filter(|t| effective_filter(&config).permits(t)).map(|t| t.to_string()).collect();
    let at = kept_bridged.as_ref().zip(focus.as_ref()).and_then(|(b, f)| {
        Some(crate::browser_view::BridgeAt { key: b.key.clone(), path: b.view.clone()?, typed: f.typed.clone(), reads })
    });
    let _view_target = config.is_browser().then(|| node.browser_views.add(&stream_id, &tool, &caller, at));
    let masks = focus.clone();
    let lists_fill = config.fill_secret.as_ref().map(|_| config.wait());
    let fills = config.fill_secret.is_some() && focus.is_some();
    // Judged once, at the server's first tool result that isn't an error: by then it has connected to the browser.
    let mut judge = ready.clone().map(|ready| (ready, node.tool_connections.clone(), tool.clone()));
    let down = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(f) = &masks {
                f.calls.heard(&line);
            }
            if judge.is_some()
                && line.contains("\"content\"")
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["result"]["content"].is_array()
                && v["result"]["isError"] != true
                && let Some((ready, conns, tool)) = judge.take()
            {
                let through = ready.exists();
                if !through {
                    tracing::warn!(tool = %tool, "a connection reached the browser without Fleetlayer's bridge: its hidden tabs won't take clicks or keys");
                }
                conns.bridged(&tool, through);
            }
            if line.contains("fleetlayer-close-")
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["id"].as_str().is_some_and(|id| id.starts_with("fleetlayer-close-"))
            {
                let _ = close_tx.send(v).await;
                continue;
            }
            if let Some(tx) = &focus_tx
                && line.contains("fleetlayer-focus-")
                && let Ok(v) = serde_json::from_str::<Value>(&line)
                && v["id"].as_str().is_some_and(|id| id.starts_with("fleetlayer-focus-"))
            {
                // Never waits: an answer nobody is waiting for is dropped.
                let _ = tx.try_send(v);
                continue;
            }
            // Tabs the bridge closed for being idle: said in the agent's next tool answer.
            let line = match &mut notes {
                Some(notes)
                    if line.contains("\"content\"")
                        && serde_json::from_str::<Value>(&line).is_ok_and(|v| v["result"]["content"].is_array()) =>
                {
                    match notes.take_closed() {
                        Some(closed) => Focus::tell_closed(&line, closed).unwrap_or(line),
                        None => line,
                    }
                }
                _ => line,
            };
            let line = match &mut notes {
                Some(notes) if Focus::lost_page(&line) => match notes.why().await {
                    Some(why) => {
                        if why == Gone::TakenAway {
                            tracing::info!(tool = %down_tool, caller = %down_caller, "Chrome took an agent's tab away");
                            down_node.tool_connections.lost(&down_tool);
                        } else {
                            tracing::info!(tool = %down_tool, caller = %down_caller, "the person cancelled an agent's tab");
                        }
                        Focus::explain(&line, &why).unwrap_or(line)
                    }
                    None => line,
                },
                _ => line,
            };
            // A navigation that never started (a busy page of the same site, sc-12551): counted for the health
            // check, and said in the agent's result with what to do.
            let line = match notes.as_ref().and(Focus::navigation(&line)) {
                Some(true) => {
                    tracing::info!(tool = %down_tool, caller = %down_caller, "an agent's navigation timed out before its page started to load");
                    down_node.tool_connections.navigated(&down_tool, true);
                    Focus::explain_stalled(&line).unwrap_or(line)
                }
                Some(false) => {
                    down_node.tool_connections.navigated(&down_tool, false);
                    line
                }
                None => line,
            };
            let line = match &masks {
                Some(f) => f.mask(&line).into_owned(),
                None => line,
            };
            let line = if focus_tx.is_some() { Focus::list(&line, lists_fill).into_owned() } else { line };
            // A page the guard failed shows only as Chrome's "blocked by client": say why, in the agent's result.
            let line = if focus_tx.is_some() { crate::browser_guard::explain(&line).unwrap_or(line) } else { line };
            let line = outbound(f2.as_ref(), &line);
            let line = crate::gate::scrub(&down_node, &line, &down_ctx);
            if down_tx.send(Message::Binary(format!("{line}\n").into_bytes().into())).await.is_err() {
                break;
            }
        }
        let _ = down_tx.send(Message::Binary(Vec::new().into())).await;
    });
    let up_ctx = format!("MCP call from {caller} to tool:{tool}@{node_name}");
    let mut checks = tokio::task::JoinSet::new();
    // Caller to tool, line by line.
    let mut buf: Vec<u8> = Vec::new();
    let mut seq = resumed.as_ref().map_or(0, |r| r.seq);
    // Ended by the node stopping: the tabs of a caller that was working stay as they are.
    let mut stopped = false;
    // When the caller last made a tool call.
    let mut last_call: Option<std::time::Instant> = None;
    // Whether the server has run a tool call since it started or last cleaned up. Until then there's nothing to clean
    // up, and a cleanup call would itself start what it means to close: Playwright MCP opens its browser connection,
    // and with it a tab, at its first tool call of any kind.
    let used = conn.used.clone();
    if resumed.as_ref().is_some_and(|r| r.used) {
        used.set(true);
    }
    'read: loop {
        let m = tokio::select! {
            r = tokio::time::timeout(IDLE, ws_rx.next()) => match r {
                Ok(Some(Ok(m))) => m,
                _ => break,
            },
            () = conn.stopping() => {
                tracing::info!(tool = %tool, caller = %caller, "the node is stopping: closing the connection");
                stopped = true;
                break;
            }
        };
        let bytes = match m {
            Message::Binary(b) if b.is_empty() => break,
            Message::Binary(b) => b.to_vec(),
            Message::Text(t) => t.as_bytes().to_vec(),
            Message::Close(_) => break,
            _ => continue,
        };
        buf.extend_from_slice(&bytes);
        while let Some(i) = buf.iter().position(|b| *b == b'\n') {
            let raw: Vec<u8> = buf.drain(..=i).collect();
            let text = String::from_utf8_lossy(&raw).trim_end().to_string();
            // A delivered secret in what the agent sends goes no further.
            let text = crate::gate::scrub(&node, &text, &up_ctx).into_owned();
            // What the server gets is what the checks read: the message as parsed, so a duplicate key can't mean one
            // thing to the gate (which keeps the last) and another to the server.
            // The control plane's call ID is put on an allowed call (below); a caller's own value never passes.
            let line = crate::gate::with_call_id(&format!("{}\n", crate::gate::reencode(&text)), None);
            let mut gated = if config.check_calls {
                crate::gate::gated(&text, &config.call_targets, &config.target_prefix)
            } else {
                None
            };
            // Unchecked, there's no request to withdraw: answer here so a withdrawal never reaches the server as a call.
            if gated.is_none()
                && let Some(id) = crate::gate::withdrawal(&text)
            {
                let reply = serde_json::json!({"jsonrpc": "2.0", "id": id,
                    "result": {"content": [{"type": "text", "text": "nothing to withdraw"}]}});
                let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                continue;
            }
            let inb = inbound(filter.as_ref(), &text, &node_name, &tool);
            if matches!(inb, Inbound::Forward(Some(_))) {
                last_call = Some(std::time::Instant::now());
            }
            match inb {
                Inbound::Forward(Some(n)) if config.close_with.contains(&n) => {
                    // The caller is done: close what it opened, the same way as when it disconnects.
                    let made = if used.get() {
                        let mut w = stdin.lock().await;
                        let (made, finished) = cleanup(&mut *w, &mut close_rx, &config.on_close, &mut seq).await;
                        if !finished {
                            conn.unfinished();
                        }
                        made
                    } else {
                        0
                    };
                    used.set(false);
                    tracing::info!(tool = %tool, caller = %caller, call = %n, calls = made, "closed on the caller's request");
                    let id = serde_json::from_str::<Value>(&text).map(|v| v["id"].clone()).unwrap_or_default();
                    let reply = serde_json::json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text",
                        "text": format!("Closed what this session opened ({made} cleanup calls).")}]}});
                    let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                }
                // The node's own tool. On a tool whose calls are checked, it's checked like the rest (below).
                Inbound::Forward(Some(n)) if n == FOCUS_TOOL && focus.is_some() && gated.is_none() => {
                    let Some(f) = focus.clone() else { continue };
                    // Reaching the tab starts the server and its browser connection, like any call.
                    used.set(true);
                    node.audit.note("call", &format!("tool:{tool}/{n}"), &call_detail(&node, &caller, &n, &text));
                    let (out_tx, stdin) = (out_tx.clone(), stdin.clone());
                    let (node_name, tool, caller) = (node_name.clone(), tool.clone(), caller.clone());
                    // In a task of its own: the first call waits for the browser, and other calls go on meanwhile.
                    checks.spawn(async move {
                        let reply = f.answer(&stdin, &text, &node_name, &tool, &caller).await;
                        let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                    });
                }
                Inbound::Forward(Some(n)) if n == FILL_TOOL && fills && gated.is_none() => {
                    let Some(f) = focus.clone() else { continue };
                    used.set(true);
                    let (out_tx, stdin, node, config, caller) =
                        (out_tx.clone(), stdin.clone(), node.clone(), config.clone(), caller.clone());
                    // In a task of its own: it waits for the person's approval.
                    checks.spawn(async move {
                        let reply = f.fill(&stdin, &node, &config, &text, &caller).await;
                        let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                    });
                }
                Inbound::Refuse(reply) => {
                    // Without a waiter nonce the caller sent: logs travel further than anything (sc-12208).
                    let logged = crate::gate::with_call_id(&text, None);
                    tracing::warn!(tool = %tool, caller = %caller, line = %logged.trim_end(), "refused a tool call");
                    let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                }
                Inbound::Forward(name) if gated.is_some() => {
                    let Some(g) = gated.take() else { continue };
                    let n = g.label.clone();
                    let hash = crate::gate::args_hash(&n, &g.args);
                    let shows = if name.as_deref() == Some(FOCUS_TOOL) { focus.clone() } else { None };
                    let types = if name.as_deref() == Some(FILL_TOOL) && fills { focus.clone() } else { None };
                    let calls = focus.clone();
                    let (node, out_tx, stdin, used) = (node.clone(), out_tx.clone(), stdin.clone(), used.clone());
                    let (config, caller, stream_id, tool) =
                        (config.clone(), caller.clone(), stream_id.clone(), tool.clone());
                    checks.spawn(async move {
                        // The caller stopped waiting: withdraw its requests; nothing goes to the server (sc-12208).
                        if g.withdraw {
                            let call = fleetlayer_protocol::link::ToolCall {
                                stream_id: stream_id.clone(),
                                targets: vec![],
                                args_hash: hash.clone(),
                                detail: None,
                                justification: None,
                                audit: None,
                                peek: None,
                                always_ask: false,
                                waiter: g.waiter.clone(),
                                withdraw: false,
                            };
                            crate::gate::withdraw(&node, fleetlayer_protocol::link::method::TOOL_CALL, &call).await;
                            let reply = serde_json::json!({"jsonrpc": "2.0", "id": g.id,
                                "result": {"content": [{"type": "text", "text": "withdrawn"}]}});
                            let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                            return;
                        }
                        let verdict = match g.targets {
                            Err(why) => crate::gate::Verdict::Refused(format!(
                                "{} refused this call: {why}. If this stops you doing your job, report it to your person.",
                                node.name
                            )),
                            Ok(targets) => {
                                let call = fleetlayer_protocol::link::ToolCall {
                                    stream_id: stream_id.clone(),
                                    targets,
                                    args_hash: hash.clone(),
                                    // None when it's too long to show whole: the control plane then won't ask the
                                    // person, rather than show them part of it.
                                    detail: crate::gate::detail(&n, &g.args),
                                    justification: None,
                                    peek: None,
                                    audit: None,
                                    always_ask: config.always_ask.contains(&n),
                                    // This call's own, or the caller's when it keeps waiting across calls
                                    // (`secrets run`): only it spends an approval `for: once` (sc-12208).
                                    waiter: Some(g.waiter.clone().unwrap_or_else(crate::gate::new_waiter)),
                                    withdraw: false,
                                };
                                crate::gate::decide(&node, &stream_id, &call, config.wait(), g.waiter.is_none()).await
                            }
                        };
                        match verdict {
                            crate::gate::Verdict::Allowed(call_id) => {
                                tracing::info!(tool = %tool, caller = %caller, call = %n, "tool call (checked)");
                                used.set(true);
                                let detail = format!("caller {caller}; arguments {}", node.audit.args_hash(&n, &g.args));
                                node.audit.note("call", &format!("tool:{tool}/{n}"), &detail);
                                let line = crate::gate::with_call_id(&line, call_id.as_deref());
                                if let Some(f) = shows {
                                    let reply = f.answer(&stdin, &line, &node.name, &tool, &caller).await;
                                    let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                                    return;
                                }
                                if let Some(f) = types {
                                    let reply = f.fill(&stdin, &node, &config, &line, &caller).await;
                                    let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                                    return;
                                }
                                if let Some(f) = calls {
                                    f.calls.sent(&line);
                                }
                                let mut w = stdin.lock().await;
                                let _ = w.write_all(line.as_bytes()).await;
                                let _ = w.flush().await;
                            }
                            crate::gate::Verdict::Refused(why) => {
                                tracing::warn!(tool = %tool, caller = %caller, call = %n, "refused a tool call: {why}");
                                let reply = crate::gate::refusal(&g.id, &why);
                                let _ = out_tx.send(Message::Binary(format!("{reply}\n").into_bytes().into())).await;
                            }
                        }
                    });
                }
                Inbound::Forward(name) => {
                    if let Some(n) = name {
                        tracing::info!(tool = %tool, caller = %caller, call = %n, "tool call");
                        used.set(true);
                        node.audit.note("call", &format!("tool:{tool}/{n}"), &call_detail(&node, &caller, &n, &text));
                        if let Some(f) = &focus {
                            f.calls.sent(&text);
                        }
                    }
                    let mut w = stdin.lock().await;
                    if w.write_all(line.as_bytes()).await.is_err() {
                        break 'read;
                    }
                    let _ = w.flush().await;
                }
            }
        }
    }
    // Calls still being checked are dropped with the caller: nobody is left to answer.
    checks.abort_all();
    // A server the caller used is kept for it to come back (its link dropped), with its tabs: the hold cleans up if
    // nobody does (`reattach_secs`). The node stopping leaves the tabs as they are.
    let parking = park.is_some() && config.reattach_secs > 0 && used.get() && !stopped;
    // A node stopping (an update, a restart) leaves the tabs of a caller in the middle of something (a form half
    // filled): only the person can finish it now. One that has been idle a while is cleaned up as usual.
    let mid_task = stopped && last_call.is_some_and(|t| t.elapsed() < LEAVE_TABS_WITHIN);
    // Clean up after the session (close its browser tabs) before the server stops.
    // One call at a time, each waiting for its reply: an MCP server may run calls concurrently, and cleanup calls that
    // race each other leave things behind.
    let mut w = stdin.lock().await;
    if mid_task && used.get() && !config.on_close.is_empty() {
        tracing::info!(tool = %tool, caller = %caller, "the node is stopping mid-task: the session's tabs are left open");
    } else if parking {
        tracing::info!(tool = %tool, caller = %caller, "the connection ended: its server is kept for it to come back");
    } else if used.get() && !config.on_close.is_empty() {
        let (made, finished) = cleanup(&mut *w, &mut close_rx, &config.on_close, &mut seq).await;
        if finished {
            tracing::info!(tool = %tool, caller = %caller, calls = made, "cleaned up after the session");
        } else {
            conn.unfinished();
            tracing::warn!(tool = %tool, caller = %caller, calls = made,
                "the cleanup after the session didn't finish: it may have left something open");
        }
    }
    // A node stopping leaves the bridge's files to the hold, which knows whether the keeper keeps the server.
    let handed_over = stopped && park.is_some();
    if let Some(done) = park {
        let _ = done.send(if parking {
            Parting::Park(Resumed { used: true, seq, focus: kept_focus, bridged: kept_bridged })
        } else {
            Parting::End(kept_bridged.filter(|_| handed_over))
        });
    }
    drop(conn);
    let _ = w.shutdown().await;
    drop(w);
    drop(stdin);
    let _ = tokio::time::timeout(DRAIN, down).await;
    // After the server's last output: a first result that arrives while the connection ends is still judged by it.
    // A kept server's bridge goes on: its hold removes these when it ends.
    if !parking && !handed_over {
        if let Some(ready) = &ready {
            let _ = std::fs::remove_file(ready);
        }
        if let Some(notes) = &notes_path {
            let _ = std::fs::remove_file(notes);
        }
    }
    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), sender).await;
}

/// How recently a caller must have made a tool call for a stopping node to leave its tabs open.
const LEAVE_TABS_WITHIN: Duration = Duration::from_secs(600);

/// Run the `on_close` calls one at a time, each waiting for its reply. Answers how many were made, and whether the
/// cleanup finished: every call answered, and each repeated call stopped by an error (nothing left to close) rather
/// than by running out of repeats.
async fn cleanup<W: AsyncWrite + Unpin>(
    stdin: &mut W,
    close_rx: &mut tokio::sync::mpsc::Receiver<Value>,
    on_close: &[OnClose],
    seq: &mut u32,
) -> (u32, bool) {
    let mut made = 0u32;
    let mut finished = true;
    'calls: for c in on_close {
        let (name, arguments, times) = c.call();
        let mut stopped = times == 1;
        for _ in 0..times {
            *seq += 1;
            let id = format!("fleetlayer-close-{seq}");
            let call = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}});
            if stdin.write_all(format!("{call}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                break 'calls;
            }
            made += 1;
            let wait = if made == 1 { FIRST_CLOSE_CALL_TIMEOUT } else { CLOSE_CALL_TIMEOUT };
            match tokio::time::timeout(wait, close_rx.recv()).await {
                Ok(Some(reply)) if reply["error"].is_null() && reply["result"]["isError"] != true => {}
                // An error (no more tabs) ends this call's repeats; a timeout or a closed stream ends cleanup.
                Ok(Some(_)) => {
                    stopped = true;
                    break;
                }
                _ => {
                    finished = false;
                    break 'calls;
                }
            }
        }
        finished &= stopped;
    }
    (made, finished)
}

// ---------------------------------------------------------------- a server that outlives its connection
//
// A stdio server a caller used is held by a task of its own, between the server and the connection's pipe
// (`mcp_pipe`). When the connection ends because its link dropped (a node or the control plane restarting, a rollout),
// the hold keeps the server, and with it the caller's browser tabs, for `reattach_secs`: the caller's next connection
// takes it over, the hold answering its `initialize` with what the server answered first, so the server never sees a
// second one. Nobody back by then: the hold runs the `on_close` cleanup and stops the server, as the connection would
// have. A connection that cleaned up after itself (`close_with`), or never used the server, ends it at once.

/// What a connection that ended tells its server's hold.
enum Parting {
    /// Keep the server for the caller to come back.
    Park(Resumed),
    /// Stop it. With the bridge's files when the node is stopping: the hold removes them as it stops the server, and
    /// leaves them when the keeper keeps the server through the restart, since its bridge writes `.ready` only once,
    /// when it connects (sc-9157).
    End(Option<Bridged>),
}

/// What a connection that takes a kept server over carries on with.
struct Resumed {
    used: bool,
    seq: u32,
    focus: Option<(Arc<Focus>, tokio::sync::mpsc::Sender<Value>)>,
    bridged: Option<Bridged>,
}

/// A connection's link to the hold of its server.
struct Park {
    done: tokio::sync::oneshot::Sender<Parting>,
    resumed: Option<Resumed>,
}

/// A server kept for a caller (`Connections::parked`).
struct Kept {
    /// Which hold kept it ([`next_kept_id`]).
    id: u64,
    /// The hold's only sender: dropped with this entry, it closes the hold's channel.
    attach: tokio::sync::mpsc::Sender<Attach>,
    resumed: Resumed,
}

/// A connection taking a kept server over: the hold's end of its pipe, and how it says what to do when it ends.
struct Attach {
    side: tokio::io::DuplexStream,
    done: tokio::sync::oneshot::Receiver<Parting>,
}

/// The tool keeper's ID for a server it runs, once it has started (a lazy start waits for the first tool call).
type KeptBy = Arc<std::sync::Mutex<Option<u64>>>;

/// The node is leaving (this node's: its connections are closing) and the keeper runs this server: it stays as it is
/// for the next node, uncleaned.
fn left_to_keeper(node: &Node, kept: &Option<KeptBy>) -> bool {
    node.tool_connections.leaving()
        && kept.as_ref().is_some_and(|k| k.lock().unwrap_or_else(|e| e.into_inner()).is_some())
}

/// A kept server's ID, for [`Connections::unpark`].
fn next_kept_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Put a hold between a stdio server and the connection's pipe: the pipe's ends for `mcp_pipe`, and its `Park`.
fn hold<R, W>(
    node: Arc<Node>,
    config: ToolConfig,
    caller: String,
    proc_out: R,
    proc_in: W,
    kept: Option<KeptBy>,
    init: Option<Value>,
) -> (tokio::io::ReadHalf<tokio::io::DuplexStream>, tokio::io::WriteHalf<tokio::io::DuplexStream>, Park)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (pipe, side) = tokio::io::duplex(1 << 16);
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(run_hold(node, config, caller, proc_out, proc_in, side, done_rx, kept, init));
    let (r, w) = tokio::io::split(pipe);
    (r, w, Park { done: done_tx, resumed: None })
}

fn is_close_reply(line: &str) -> Option<Value> {
    if !line.contains("fleetlayer-close-") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    v["id"].as_str().is_some_and(|id| id.starts_with("fleetlayer-close-")).then_some(v)
}

async fn run_hold<R, W>(
    node: Arc<Node>,
    config: ToolConfig,
    caller: String,
    proc_out: R,
    mut proc_in: W,
    first: tokio::io::DuplexStream,
    first_done: tokio::sync::oneshot::Receiver<Parting>,
    kept: Option<KeptBy>,
    init: Option<Value>,
) where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let tool = config.name.clone();
    let mut out = BufReader::new(proc_out).lines();
    // What the server answered the first `initialize`: a connection that takes it over gets the same answer.
    let mut init_answer: Option<Value> = init;
    let mut next = Some((first, first_done, false));
    let mut bridged: Option<Bridged> = None;
    while let Some((conn, done, reattached)) = next.take() {
        let (cr, mut cw) = tokio::io::split(conn);
        let mut conn_lines = BufReader::new(cr).lines();
        let mut init_id: Option<Value> = None;
        // This connection's requests the server hasn't answered yet: cancelled when the connection ends, so a call
        // nobody waits for any more (a wait in line, a hold) doesn't run on in the server kept for the caller.
        let mut unanswered: Vec<Value> = vec![];
        // Both ways, while the connection lasts. True when the server ended.
        let server_ended = loop {
            tokio::select! {
                l = out.next_line() => match l {
                    Ok(Some(line)) => {
                        if !unanswered.is_empty()
                            && let Ok(v) = serde_json::from_str::<Value>(&line)
                            && v.get("method").is_none()
                            && let Some(id) = v.get("id")
                        {
                            unanswered.retain(|u| u != id);
                        }
                        if init_answer.is_none()
                            && let Some(id) = &init_id
                            && let Ok(v) = serde_json::from_str::<Value>(&line)
                            && v.get("id") == Some(id)
                            && v.get("result").is_some()
                        {
                            init_answer = Some(v["result"].clone());
                        }
                        let _ = cw.write_all(format!("{line}\n").as_bytes()).await;
                        let _ = cw.flush().await;
                    }
                    _ => break true,
                },
                l = conn_lines.next_line() => match l {
                    Ok(Some(line)) => {
                        let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                        match v["method"].as_str() {
                            Some("initialize") if reattached && init_answer.is_some() => {
                                let reply = serde_json::json!({"jsonrpc": "2.0", "id": v["id"], "result": init_answer});
                                let _ = cw.write_all(format!("{reply}\n").as_bytes()).await;
                                let _ = cw.flush().await;
                                continue;
                            }
                            Some("notifications/initialized") if reattached => continue,
                            Some("initialize") => init_id = Some(v["id"].clone()),
                            _ => {}
                        }
                        if v.get("method").is_some() && let Some(id) = v.get("id").filter(|i| !i.is_null()) {
                            unanswered.push(id.clone());
                        }
                        if proc_in.write_all(format!("{line}\n").as_bytes()).await.is_err() || proc_in.flush().await.is_err() {
                            break true;
                        }
                    }
                    _ => break false,
                },
            }
        };
        drop(cw);
        drop(conn_lines);
        if server_ended {
            break;
        }
        // The caller is gone: what it was still waiting for is cancelled (MCP's notifications/cancelled).
        for id in unanswered.drain(..) {
            let note = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": {"requestId": id, "reason": "the caller's connection ended"}});
            if proc_in.write_all(format!("{note}\n").as_bytes()).await.is_err() {
                break;
            }
        }
        let _ = proc_in.flush().await;
        let resumed = match tokio::time::timeout(Duration::from_secs(60), done).await {
            Ok(Ok(Parting::Park(r))) => r,
            Ok(Ok(Parting::End(Some(b)))) => {
                bridged = Some(b);
                break;
            }
            _ => break,
        };
        bridged = resumed.bridged.clone();
        let (used, seq) = (resumed.used, resumed.seq);
        // Counted while it's kept, and the node's stop waits for its cleanup.
        let mut keep = node.tool_connections.open(&tool, &caller);
        keep.used.set(used);
        // A channel of its own each time it's kept, whose only sender is the entry: if a later connection of the
        // caller's is kept in its place, the entry is dropped, the channel closes, and this server stops instead of
        // waiting for a caller who went to the other one: each such server used to live for good.
        let (attach_tx, mut attach_rx) = tokio::sync::mpsc::channel::<Attach>(1);
        let id = next_kept_id();
        // A server whose program a release replaced isn't kept: the caller's next connection starts the new one.
        let kept_id = kept.as_ref().and_then(|k| *k.lock().unwrap_or_else(|e| e.into_inner()));
        let stale = match kept_id {
            Some(k) => crate::keeper::stale(&node.home, k).await,
            None => false,
        };
        let attached = if stale {
            tracing::info!(tool = %tool, caller = %caller, "the connection ended and its server's program was replaced: not keeping it");
            None
        } else {
            node.tool_connections.park(&tool, &caller, Kept { id, attach: attach_tx, resumed });
            tracing::info!(tool = %tool, caller = %caller, secs = config.reattach_secs,
            "the connection ended: keeping its server for the caller to come back");
            let deadline = tokio::time::sleep(Duration::from_secs(config.reattach_secs));
            tokio::pin!(deadline);
            // Once taken over (by `take_parked`), its attach is on the way: only that ends the wait.
            let mut taken = false;
            loop {
                tokio::select! {
                    // An attach (taken over), or none: the entry was replaced by a later server of the caller's.
                    a = attach_rx.recv() => break a,
                    l = out.next_line() => match l {
                        Ok(Some(_)) => {}
                        _ => {
                            node.tool_connections.unpark(&tool, &caller, id);
                            break None;
                        }
                    },
                    () = &mut deadline, if !taken => {
                        if node.tool_connections.unpark(&tool, &caller, id) {
                            break None;
                        }
                        // Taken over (its attach is on the way) or replaced (the channel closes): either ends the wait.
                        taken = true;
                    }
                    () = keep.stopping(), if !taken => {
                        if left_to_keeper(&node, &kept) {
                            node.tool_connections.unpark(&tool, &caller, id);
                            tracing::info!(tool = %tool, caller = %caller, "the node is stopping: the keeper keeps the server");
                            return;
                        }
                        if node.tool_connections.unpark(&tool, &caller, id) {
                            break None;
                        }
                        taken = true;
                    }
                }
            }
        };
        if let Some(a) = attached {
            tracing::info!(tool = %tool, caller = %caller, "the caller came back: it takes its server over");
            drop(keep);
            next = Some((a.side, a.done, true));
            continue;
        }
        // Nobody came back: clean up after the caller, reading the replies from the server.
        if used && !config.on_close.is_empty() && !left_to_keeper(&node, &kept) {
            let (close_tx, mut close_rx) = tokio::sync::mpsc::channel::<Value>(8);
            let mut seq = seq;
            let pump = async {
                while let Ok(Some(line)) = out.next_line().await {
                    if let Some(v) = is_close_reply(&line) {
                        let _ = close_tx.send(v).await;
                    }
                }
            };
            let clean = cleanup(&mut proc_in, &mut close_rx, &config.on_close, &mut seq);
            tokio::select! {
                (made, finished) = clean => {
                    if finished {
                        tracing::info!(tool = %tool, caller = %caller, calls = made, "nobody came back: cleaned up after the session");
                    } else {
                        keep.unfinished();
                        tracing::warn!(tool = %tool, caller = %caller, calls = made,
                            "the cleanup after the session didn't finish: it may have left something open");
                    }
                }
                () = pump => {}
            }
        }
        drop(keep);
        break;
    }
    if left_to_keeper(&node, &kept) {
        return;
    }
    let _ = proc_in.shutdown().await;
    // After the server's input closes: a connection ending as the node stops is still judging its last results.
    if let Some(b) = bridged {
        let _ = std::fs::remove_file(&b.ready);
        let _ = std::fs::remove_file(&b.notes);
    }
    // A server the keeper runs that this node took over at its start isn't behind `lazy`: stopped here.
    let id = kept.and_then(|k| *k.lock().unwrap_or_else(|e| e.into_inner()));
    if let Some(id) = id
        && let Err(e) = crate::keeper::stop(&node.home, id).await
    {
        tracing::warn!(tool = %tool, "stopping the server the keeper ran: {e}");
    }
}

/// At the node's start: take back the servers the tool keeper kept through the restart, each for the caller it was
/// started for, as if that caller's connection had just ended (`reattach_secs`): the caller's next connection takes it
/// over, tabs and all, and nobody coming back in time cleans up after it and stops it, as before. A server for a tool
/// this node no longer shares that way, or for a caller it no longer allows, is stopped.
pub async fn adopt(node: Arc<Node>) {
    let dir = node.home.join(".local/state/fleetlayer/tools");
    if !crate::keeper::wanted() {
        // Nothing outlives a restart without the keeper: every older bridge marker is left over.
        sweep_markers(&dir, &std::collections::HashSet::new());
        return;
    }
    // Its service may have been set up a moment ago, or the machine just booted: give it a few seconds to listen.
    let _ = crate::keeper::reachable(&node.home, Duration::from_secs(10)).await;
    let held = match crate::keeper::list(&node.home).await {
        Ok(h) => h,
        Err(e) => {
            if node.tools.iter().any(|t| t.reattach_secs > 0 && t.url.is_none()) {
                crate::keeper::unreachable(&node.home, &e);
            }
            return;
        }
    };
    // The bridges of the servers the keeper still runs go on; any other bridge marker from before this run is left over.
    let live: std::collections::HashSet<String> = held
        .iter()
        .filter_map(|h| {
            let tool = h.tool.as_str();
            h.meta["focusKey"].as_str().map(|k| Focus::bridged(&node, tool, k.to_string()).ready)
        })
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().trim_end_matches(".ready").to_string()))
        .collect();
    sweep_markers(&dir, &live);
    for h in held.into_iter().filter(|h| !h.attached) {
        if h.stale {
            tracing::info!(tool = %h.tool, caller = %h.caller, "the keeper kept a server whose program was replaced since: stopping it, so the caller's next connection starts the new one");
            let _ = crate::keeper::stop(&node.home, h.id).await;
            continue;
        }
        let tool = node.tools.iter().find(|t| t.name == h.tool && t.reattach_secs > 0 && t.url.is_none()).cloned();
        let Some(tool) = tool.filter(|t| allowed(t, &h.caller)) else {
            tracing::info!(tool = %h.tool, caller = %h.caller, "the keeper kept a server this node doesn't share for that caller now: stopping it");
            let _ = crate::keeper::stop(&node.home, h.id).await;
            continue;
        };
        let p = match crate::keeper::attach(&node.home, h.id).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(tool = %tool.name, caller = %h.caller, "taking a kept server back: {e}");
                continue;
            }
        };
        let bridged = h.meta["focusKey"].as_str().map(|k| Focus::bridged(&node, &tool.name, k.to_string()));
        // What the server answered `initialize`, for the caller's next connection: the lazy start's cache has it.
        let cache = node.home.join(".local/state/fleetlayer/tools").join(format!("{}.mcp-cache.json", tool.name));
        let init = std::fs::read(&cache)
            .ok()
            .and_then(|b| serde_json::from_slice::<crate::lazy::Cache>(&b).ok())
            .and_then(|c| c.answers.into_iter().find(|(k, _)| k.starts_with("initialize ")).map(|(_, a)| a))
            .and_then(|a| a.get("result").cloned());
        let kept_by: KeptBy = Arc::new(std::sync::Mutex::new(Some(h.id)));
        let (r, w, park) = hold(node.clone(), tool.clone(), h.caller.clone(), p.out, p.input, Some(kept_by), init);
        drop((r, w));
        let _ = park.done.send(Parting::Park(Resumed { used: true, seq: 0, focus: None, bridged }));
        tracing::info!(tool = %tool.name, caller = %h.caller, pid = h.pid, "took back a server the keeper kept through the restart");
    }
}

/// When this node started, if it has: a bridge marker older than that belongs to a previous run.
static STARTED: std::sync::OnceLock<std::time::SystemTime> = std::sync::OnceLock::new();

/// Record the node's start, before it takes any tool connection.
pub fn note_start() {
    let _ = STARTED.set(std::time::SystemTime::now());
}

/// Remove the bridge markers (`<tool>.bridge-<id>.ready` and `.events`) a previous run of the node left behind: those
/// written before this run started whose bridge isn't one the keeper still runs (`live`, by `<tool>.bridge-<id>`).
/// A marker this run's connections wrote is newer than its start, so it's never touched. Without a recorded start
/// (in tests that don't call `note_start`) nothing is removed.
fn sweep_markers(dir: &std::path::Path, live: &std::collections::HashSet<String>) {
    if let Some(started) = STARTED.get() {
        sweep_markers_before(dir, live, *started);
    }
}

fn sweep_markers_before(
    dir: &std::path::Path,
    live: &std::collections::HashSet<String>,
    started: std::time::SystemTime,
) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut removed = 0u32;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".ready").or_else(|| name.strip_suffix(".events")) else { continue };
        if !stem.contains(".bridge-") || live.contains(stem) {
            continue;
        }
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < started);
        if old && std::fs::remove_file(e.path()).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        tracing::info!(removed, "removed bridge markers a previous run left behind");
    }
}

// ---------------------------------------------------------------- serving a tool this node shares

/// The control plane asks this node to start a tool for a caller.
pub async fn serve(node: Arc<Node>, req: ToolServe) -> Result<Value, RpcError> {
    let tool = node
        .tools
        .iter()
        .find(|t| t.name == req.tool)
        .cloned()
        .ok_or_else(|| RpcError::not_here(format!("{} shares no tool called {}", node.name, req.tool)))?;
    if let Some(why) = network_refusal(&node, &tool).await {
        tracing::warn!(tool = %tool.name, caller = %req.caller, "refused a tool connection: {why}");
        return Err(RpcError::refused(why));
    }
    if !allowed(&tool, &req.caller) {
        tracing::warn!(tool = %tool.name, caller = %req.caller, "refused a tool connection: not in its allow list");
        return Err(RpcError::refused(format!("{} may not use {} on {}", req.caller, tool.name, node.name)));
    }
    if tool.url.is_some() {
        let up = upstream(&node, &tool).map_err(RpcError::refused)?;
        let ws = connect_stream(&node, &req.stream_id, "serve").await.map_err(|e| RpcError::refused(e.to_string()))?;
        tracing::info!(tool = %tool.name, caller = %req.caller, stream = %&req.stream_id[..8], "tool connection opened (remote server)");
        let (r, w) = tokio::io::split(crate::mcp_http::start(up));
        let (caller, stream_id) = (req.caller.clone(), req.stream_id.clone());
        let conn = node.tool_connections.open(&tool.name, &caller);
        tokio::spawn(async move {
            mcp_pipe(r, w, ws, tool.clone(), node.clone(), caller.clone(), stream_id, conn, None, None).await;
            tracing::info!(tool = %tool.name, caller = %caller, "tool connection closed");
        });
        return Ok(serde_json::json!({}));
    }
    // The caller came back within `reattach_secs`: it takes its kept server over, tabs and all.
    if tool.reattach_secs > 0
        && let Some(kept) = node.tool_connections.take_parked(&tool.name, &req.caller)
    {
        let (pipe, side) = tokio::io::duplex(1 << 16);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        if kept.attach.send(Attach { side, done: done_rx }).await.is_ok() {
            let ws =
                connect_stream(&node, &req.stream_id, "serve").await.map_err(|e| RpcError::refused(e.to_string()))?;
            tracing::info!(tool = %tool.name, caller = %req.caller, stream = %&req.stream_id[..8],
                "tool connection opened (its kept server)");
            let (r, w) = tokio::io::split(pipe);
            let (caller, stream_id) = (req.caller.clone(), req.stream_id.clone());
            let conn = node.tool_connections.open(&tool.name, &caller);
            let bridged = kept.resumed.bridged.clone();
            let park = Park { done: done_tx, resumed: Some(kept.resumed) };
            tokio::spawn(async move {
                mcp_pipe(r, w, ws, tool.clone(), node.clone(), caller.clone(), stream_id, conn, bridged, Some(park))
                    .await;
                tracing::info!(tool = %tool.name, caller = %caller, "tool connection closed");
            });
            return Ok(serde_json::json!({}));
        }
        // Its server stopped meanwhile: a new one, as for any connection.
    }
    let name = group_name(&node, &req).await;
    let args: Vec<String> = substitute(&tool.args, &name, &req.caller);
    let mut env = tool.env.clone();
    // A browser that opens through Fleetlayer's opener gets the bridge: its tabs work in the background, and
    // `browser_focus` can bring one to the front.
    let mut focus = None;
    if let Some(chrome) = env.get_mut("PLAYWRIGHT_MCP_EXECUTABLE_PATH")
        && open_chrome(&node.home, chrome).map_err(RpcError::refused)?
    {
        focus = Focus::start(&node, &tool.name, &mut env);
        if focus.is_some() {
            // Which session this browser is for, as the control plane named the caller: Fleetlayer's extension opens
            // that session's chat beside its tabs.
            env.insert(crate::browser_bridge::SESSION_ENV.into(), req.caller.clone());
        }
        if focus.is_some() && tool.fill_secret.is_some() {
            env.insert(crate::browser_bridge::FILL_ENV.into(), "1".into());
            let filter = effective_filter(&tool);
            let open: Vec<&str> = FILL_READERS.iter().copied().filter(|t| filter.permits(t)).collect();
            if !open.is_empty() {
                tracing::warn!(tool = %tool.name, "fill_secret: agents of this browser can read a filled password back with {} (deny them for agents you wouldn't trust with it)", open.join(", "));
            }
        }
        // The fleet's own pages, which the bridge refuses (`browser_guard.rs`), unless the person allowed them.
        if focus.is_some() {
            let refused = if tool.allow_fleet_pages {
                tracing::warn!(tool = %tool.name, "allow_fleet_pages: agents may use the fleet's own pages in this browser");
                vec![]
            } else {
                let dir = node.home.join(".local/state/fleetlayer/tools");
                let _ = std::fs::create_dir_all(&dir);
                let link = node.control.as_ref().map(|c| c.url.as_str());
                let (origins, problem) =
                    crate::browser_guard::fleet_origins(link, &tool.refuse_origins, &dir.join("fleet-origins.json"))
                        .await;
                // Not known at all: no browser, rather than one that lets agents reach the fleet's own pages.
                if crate::browser_guard::unknown_list(problem.as_deref()) {
                    let p = problem.unwrap_or_default();
                    tracing::error!(tool = %tool.name, "{p}");
                    return Err(RpcError::not_here(format!("{} isn't available now: {p}", tool.name)));
                }
                if let Some(p) = problem {
                    tracing::warn!(tool = %tool.name, "{p}: refusing what's known ({})", origins.join(" "));
                }
                origins
            };
            env.insert(crate::browser_guard::ORIGINS_ENV.into(), refused.join(" "));
        }
    }
    let token = tool.token_file.as_ref().map(|f| (EXTENSION_TOKEN_ENV.to_string(), f.clone()));
    for (var, file) in tool.env_files.iter().map(|(v, f)| (v.clone(), f.clone())).chain(token) {
        let file = expand(&node, &file);
        let value = std::fs::read_to_string(&file)
            .map_err(|e| RpcError::refused(format!("{} can't start: reading {}: {e}", tool.name, file.display())))?;
        let value = file_value(&var, &value);
        env.insert(var, value);
    }
    // Which of its tools the gate puts to the person on every call, so a server that must never answer without an
    // approval (the 1Password plugin's `reveal`) can refuse to run without one. Set by the node, always, over anything
    // inherited: no caller reaches a server's environment.
    let always_ask = if tool.check_calls { tool.always_ask.join(",") } else { String::new() };
    env.insert(ALWAYS_ASK_ENV.into(), always_ask);
    let cwd = match &tool.cwd {
        Some(c) => expand(&node, c),
        None => node.home.join(".local/state/fleetlayer/tools").join(&tool.name),
    };
    std::fs::create_dir_all(&cwd).map_err(|e| RpcError::refused(format!("{}: {e}", cwd.display())))?;
    // The server starts at the caller's first tool call when what it answered last time is cached (`lazy.rs`).
    let key = crate::lazy::key(&tool.command, &tool.args, &tool.env, &cwd);
    let cache_path = node.home.join(".local/state/fleetlayer/tools").join(format!("{}.mcp-cache.json", tool.name));
    let cache = if tool.lazy { crate::lazy::load(&cache_path, &key) } else { None };
    // A server kept for its caller runs in the tool keeper, so a node restart doesn't end it (and its tabs).
    let kept_by: Option<KeptBy> = (tool.reattach_secs > 0 && crate::keeper::wanted()).then(Default::default);
    let kept = kept_by.as_ref().map(|id| crate::lazy::KeepSpec {
        home: node.home.clone(),
        caller: req.caller.clone(),
        keep_secs: tool.reattach_secs,
        meta: serde_json::json!({"focusKey": focus.as_ref().map(|b| b.key.clone())}),
        id: id.clone(),
        leaving: node.tool_connections.leaving_watch(),
    });
    let spawn = crate::lazy::Spawn { tool: tool.name.clone(), command: tool.command.clone(), args, env, cwd, kept };
    let started = cache.is_none();
    let (stdout, stdin) = crate::lazy::serve(spawn, cache, cache_path, key)
        .await
        .map_err(|e| RpcError::refused(format!("starting {}: {e}", tool.command)))?;
    let ws = connect_stream(&node, &req.stream_id, "serve").await.map_err(|e| RpcError::refused(e.to_string()))?;
    tracing::info!(tool = %tool.name, caller = %req.caller, session = %name, stream = %&req.stream_id[..8], started,
        "tool connection opened");
    let (caller, stream_id) = (req.caller.clone(), req.stream_id.clone());
    let conn = node.tool_connections.open(&tool.name, &caller);
    tokio::spawn(async move {
        if tool.reattach_secs > 0 {
            let (r, w, park) = hold(node.clone(), tool.clone(), caller.clone(), stdout, stdin, kept_by, None);
            mcp_pipe(r, w, ws, tool.clone(), node.clone(), caller.clone(), stream_id, conn, focus, Some(park)).await;
        } else {
            mcp_pipe(stdout, stdin, ws, tool.clone(), node.clone(), caller.clone(), stream_id, conn, focus, None).await;
        }
        tracing::info!(tool = %tool.name, caller = %caller, "tool connection closed");
    });
    Ok(serde_json::json!({}))
}

// ---------------------------------------------------------------- using a tool another node shares

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenRequest {
    tool: String,
    node: String,
    #[serde(default)]
    why: Option<String>,
    session_id: Option<String>,
    address: Option<String>,
}

/// `<socket>.tools.sock` beside the node's socket (`node.tools.sock`): a caller (`fleetlayer mcp`) writes one JSON line naming the tool, gets one
/// line back (`{"ok":true}` or `{"error":"…"}`), and the connection then carries the tool's bytes.
/// The socket is already claimed (`socket::claim`).
pub async fn listen(node: Arc<Node>, listener: std::os::unix::net::UnixListener) -> anyhow::Result<()> {
    let listener = UnixListener::from_std(listener)?;
    loop {
        let (stream, _) = listener.accept().await?;
        let node = node.clone();
        tokio::spawn(async move {
            let (r, mut w) = stream.into_split();
            let mut r = BufReader::new(r);
            let mut line = String::new();
            if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            // Fleetlayer's own MCP server (`{"mcp": "fleetlayer", …}`, from `fleetlayer mcp serve`).
            if let Ok(m) = serde_json::from_str::<crate::mcp_server::OpenRequest>(&line) {
                crate::mcp_server::handle(node, m, r, w).await;
                return;
            }
            // A page push (`{"pages": …}`) rather than a tool.
            if let Ok(p) = serde_json::from_str::<crate::pages::OpenRequest>(&line) {
                crate::pages::handle(node, p, r, w).await;
                return;
            }
            // A terminal (`{"terminal": …}`) rather than a tool.
            if let Ok(t) = serde_json::from_str::<crate::terminals::OpenRequest>(&line) {
                crate::terminals::handle(node, t, r, w).await;
                return;
            }
            // A shared command's run (`{"command": …}`).
            if let Ok(c) = serde_json::from_str::<crate::commands::OpenRequest>(&line) {
                crate::commands::handle(node, c, r, w).await;
                return;
            }
            match open(&node, &line).await {
                Ok(ws) => {
                    if w.write_all(b"{\"ok\":true}\n").await.is_ok() {
                        pipe(r, w, ws).await;
                    }
                }
                Err(e) => {
                    let msg = serde_json::json!({"error": e}).to_string();
                    let _ = w.write_all(format!("{msg}\n").as_bytes()).await;
                }
            }
        });
    }
}

/// How long a tool connection waits for this node to know the calling session's tab.
const CALLER_WAIT: Duration = Duration::from_secs(10);

/// The calling session's tab, or `-` for a shell. A session starts its MCP servers at launch, often before this node's
/// plugins have listed it (a session herdr resumes after a restart): wait a little for its tab name, which names its
/// tab group on the other machine.
pub(crate) async fn caller_name(
    node: &Node,
    session_id: Option<&str>,
    address: Option<&str>,
) -> Result<String, String> {
    caller(node, session_id, address).await.map(|(name, _)| name)
}

/// [`caller_name`], with the session it named (None for a shell).
async fn caller(
    node: &Node,
    session_id: Option<&str>,
    address: Option<&str>,
) -> Result<(String, Option<crate::sessions::Session>), String> {
    let deadline = tokio::time::Instant::now() + CALLER_WAIT;
    loop {
        let found = caller_session(node, session_id, address).await;
        let named = session_id.is_some() || address.is_some();
        if let Some(c) = found {
            // A session that can't be named while names are sealed gets no tool: never the shell's (`-`).
            let name = crate::sessions::Session::wire_name(node, Some(&c)).await.map_err(|e| e.message)?;
            return Ok((name, Some(c)));
        }
        if !named || tokio::time::Instant::now() >= deadline {
            return Ok(("-".into(), None));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// The calling session, with a tab, if this node knows it by its ID or its address.
async fn caller_session(
    node: &Node,
    session_id: Option<&str>,
    address: Option<&str>,
) -> Option<crate::sessions::Session> {
    let caller = match session_id {
        Some(id) => node.registry.get(id).await,
        None => None,
    };
    let caller = match (caller, address) {
        (Some(c), _) => Some(c),
        (None, Some(a)) => node.registry.by_address(a).await,
        (None, None) => None,
    };
    caller.filter(|c| c.tab().is_some())
}

/// The caller's tab sealed to the tool's node when the plane knows it by its session ID (`wire`, names sealed): the
/// tool's machine names the caller's tab group after it, and the plane still sees only the ID (sc-10037). None when
/// it's named by its own name (names not sealed, or a tab that can't be a name), or its tab can't be sealed there
/// (the tab group shows the ID).
async fn caller_label(node: &Node, caller: &crate::sessions::Session, wire: &str, target: &str) -> Option<Value> {
    let tab = caller.tab()?;
    if wire == caller.name() || fleetlayer_protocol::ext::reserved_tab(tab) {
        return None;
    }
    match crate::sealed_names::seal_label(node, target, wire, tab).await {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::debug!(target, "a tool caller's tab isn't sealed for its tab group: {}", e.message);
            None
        }
    }
}

/// In a request of its own: the caller's name it works out isn't sent once the node began sealing names (sc-10145).
pub(crate) async fn open(
    node: &Node,
    line: &str,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, String> {
    crate::link::one_request(open_now(node, line)).await
}

async fn open_now(
    node: &Node,
    line: &str,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, String> {
    let req: OpenRequest = serde_json::from_str(line).map_err(|e| format!("unreadable request: {e}"))?;
    let (caller_name, session) = caller(node, req.session_id.as_deref(), req.address.as_deref()).await?;
    // Vouched by this node: a browser view finds the session's browser by it (sc-10111).
    let caller_session_id = session.as_ref().map(|c| c.session_id.clone());
    let label = match &session {
        Some(c) => caller_label(node, c, &caller_name, &req.node).await,
        None => None,
    };
    let opened: ToolOpened = node
        .link
        .ask_through_restart(
            l::method::TOOL_OPEN,
            &ToolOpen {
                tool: req.tool.clone(),
                node: req.node.clone(),
                caller: caller_name,
                caller_session_id,
                justification: req.why.clone(),
                label,
            },
            Duration::from_secs(30),
            false,
        )
        .await
        .map_err(|e| crate::link::failed(&node.name, e))?;
    connect_stream(node, &opened.stream_id, "use").await.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_name_the_caller() {
        let args = vec!["serve".to_string(), "--caller".into(), "{caller}".into(), "--session-name={session}".into()];
        assert_eq!(
            substitute(&args, &session_name("billing tests@laptop"), "billing tests@laptop"),
            vec!["serve", "--caller", "billing tests@laptop", "--session-name=billing tests"]
        );
        assert_eq!(substitute(&args, &session_name("-@laptop"), "-@laptop")[2], "-@laptop");
    }

    #[test]
    fn session_names_are_safe_arguments() {
        assert_eq!(session_name("esign cert@laptop"), "esign cert");
        assert_eq!(session_name("-@laptop"), "session");
        assert_eq!(session_name("--headless@laptop"), "headless");
        assert_eq!(session_name("- x@laptop"), "x");
        assert_eq!(session_name("rm -rf /;$(x)@n"), "rm -rf x");
        assert_eq!(session_name(&format!("{}@n", "a".repeat(60))).len(), 40);
    }

    #[test]
    fn the_allow_list_is_patterns_and_empty_means_nobody() {
        let mut t = ToolConfig {
            name: "browser".into(),
            description: None,
            command: "x".into(),
            url: None,
            headers: HashMap::new(),
            header_files: HashMap::new(),
            bearer_file: None,
            check_calls: false,
            call_targets: Default::default(),
            target_prefix: Default::default(),
            always_ask: vec![],
            refuse_origins: vec![],
            allow_fleet_pages: false,
            redact_tokens: None,
            fill_secret: None,
            sensitive: None,
            warning: None,
            approval_wait: None,
            args: vec![],
            env: HashMap::new(),
            env_files: HashMap::new(),
            token_file: None,
            allow: vec![],
            tools: None,
            networks: vec![],
            on_close: vec![],
            close_with: vec![],
            reattach_secs: 600,
            lazy: true,
            cwd: None,
        };
        assert!(!allowed(&t, "ci@agents"));
        t.allow = vec!["*@agents".into()];
        assert!(allowed(&t, "ci@agents"));
        assert!(!allowed(&t, "ci@agents-triage"));
    }

    #[test]
    fn refused_tools_are_answered_here_and_hidden_from_the_list() {
        let f = ToolFilter { allow: None, deny: vec!["browser_evaluate".into(), "browser_file_*".into()] };
        let call = |n: &str| {
            format!(r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"{n}","arguments":{{}}}}}}"#)
        };
        assert_eq!(
            inbound(Some(&f), &call("browser_navigate"), "laptop", "browser"),
            Inbound::Forward(Some("browser_navigate".into()))
        );
        let Inbound::Refuse(r) = inbound(Some(&f), &call("browser_file_upload"), "laptop", "browser") else { panic!() };
        let v: Value = serde_json::from_str(&r).unwrap();
        assert_eq!((v["id"].as_i64(), v["result"]["isError"].as_bool()), (Some(7), Some(true)));
        assert_eq!(
            inbound(Some(&f), r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#, "l", "b"),
            Inbound::Forward(None)
        );
        assert_eq!(inbound(None, &call("anything"), "l", "b"), Inbound::Forward(Some("anything".into())));
        // What `fleetlayer mcp` sends when it reconnects after the node restarted: not one of the node's own ids.
        let reinit = r#"{"jsonrpc":"2.0","id":"fleetlayer-reinit","method":"initialize","params":{}}"#;
        assert_eq!(inbound(Some(&f), reinit, "l", "b"), Inbound::Forward(None));
        for own in ["fleetlayer-close-3", "fleetlayer-focus-1"] {
            let line = format!(r#"{{"jsonrpc":"2.0","id":"{own}","method":"initialize"}}"#);
            assert!(matches!(inbound(None, &line, "l", "b"), Inbound::Refuse(_)), "{own}");
        }
        // A batch, or a line that isn't one JSON object, can't slip a call past the checks.
        let batch = format!("[{}]", call("browser_file_upload"));
        for line in [batch.as_str(), "not json", "7", r#""tools/call""#] {
            let Inbound::Refuse(r) = inbound(Some(&f), line, "l", "b") else { panic!("{line} passed") };
            assert_eq!(serde_json::from_str::<Value>(&r).unwrap()["error"]["code"], -32600);
        }
        let list =
            r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"browser_navigate"},{"name":"browser_evaluate"}]}}"#;
        let out: Value = serde_json::from_str(&outbound(Some(&f), list)).unwrap();
        assert_eq!(out["result"]["tools"].as_array().unwrap().len(), 1);
        let only = ToolFilter { allow: Some(vec!["browser_snapshot".into()]), deny: vec![] };
        assert!(only.permits("browser_snapshot") && !only.permits("browser_navigate"));
    }

    #[test]
    fn running_code_in_the_browser_server_is_refused_whatever_the_config_says() {
        let call = |n: &str| format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{n}"}}}}"#);
        // No tools: rules at all, and rules that allow everything: still refused.
        for rules in [serde_json::json!({}), serde_json::json!({"tools": {"allow": ["*"]}})] {
            let mut v = serde_json::json!({"name": "browser", "command": "npx", "allow": ["*@agents"]});
            v.as_object_mut().unwrap().extend(rules.as_object().unwrap().clone());
            let config: ToolConfig = serde_json::from_value(v).unwrap();
            let f = effective_filter(&config);
            assert!(
                matches!(inbound(Some(&f), &call("browser_run_code_unsafe"), "laptop", "browser"), Inbound::Refuse(_)),
                "{rules}"
            );
            assert!(matches!(inbound(Some(&f), &call("browser_navigate"), "laptop", "browser"), Inbound::Forward(_)));
            // And it's left out of the list the agent sees.
            let list = r#"{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"browser_run_code_unsafe"},{"name":"browser_click"}]}}"#;
            assert!(!outbound(Some(&f), list).contains("browser_run_code_unsafe"));
        }
        // Only the person's explicit allow_fleet_pages lifts it.
        let config: ToolConfig = serde_json::from_value(
            serde_json::json!({"name": "browser", "command": "npx", "allow": ["*@agents"], "allow_fleet_pages": true}),
        )
        .unwrap();
        let f = effective_filter(&config);
        assert!(matches!(
            inbound(Some(&f), &call("browser_run_code_unsafe"), "laptop", "browser"),
            Inbound::Forward(_)
        ));
    }

    /// `token_file:` is the browser tool token, given to Playwright MCP under its own name; a token file pasted from
    /// the extension's old Copy (`NAME=token`) still works.
    #[test]
    fn token_file_is_the_browser_tool_token() {
        let t: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "browser", "command": "node", "args": ["cli.js", "--extension"],
            "token_file": "~/.config/fleetlayer/browser-token",
        }))
        .unwrap();
        assert!(t.check().is_ok());
        assert!(t.is_browser());
        assert_eq!(file_value(EXTENSION_TOKEN_ENV, "abc-123\n"), "abc-123");
        assert_eq!(file_value(EXTENSION_TOKEN_ENV, "PLAYWRIGHT_MCP_EXTENSION_TOKEN=abc-123\n"), "abc-123");
        assert_eq!(file_value("OTHER", "PLAYWRIGHT_MCP_EXTENSION_TOKEN=abc"), "PLAYWRIGHT_MCP_EXTENSION_TOKEN=abc");
        let url: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "remote", "url": "https://mcp.example.com/mcp", "token_file": "/x",
        }))
        .unwrap();
        assert!(url.check().unwrap_err().contains("token_file"));
    }

    #[test]
    fn a_browser_tool_with_storage_access_is_never_shared() {
        let t = |extra: serde_json::Value| -> ToolConfig {
            let mut v = serde_json::json!({"name": "browser", "command": "node", "args": ["cli.js", "--extension"]});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        assert!(t(serde_json::json!({})).check().is_ok());
        assert!(t(serde_json::json!({"args": ["cli.js", "--caps=vision,pdf"]})).check().is_ok());
        for bad in [
            serde_json::json!({"args": ["cli.js", "--extension", "--caps=storage"]}),
            serde_json::json!({"args": ["cli.js", "--caps", "vision, storage"]}),
            serde_json::json!({"env": {"PLAYWRIGHT_MCP_CAPS": "storage"}}),
            serde_json::json!({"env_files": {"PLAYWRIGHT_MCP_CAPS": "/x"}}),
        ] {
            let e = t(bad.clone()).check().unwrap_err();
            assert!(e.contains("never share it as a tool"), "{bad}: {e}");
        }
    }

    /// `target_prefix:` names a tool `call_targets` has, and a prefix of the characters a target may hold (sc-10696).
    #[test]
    fn a_target_prefix_is_for_a_checked_tool() {
        let t = |prefix: serde_json::Value| -> ToolConfig {
            serde_json::from_value(serde_json::json!({"name": "executor", "url": "https://executor.example/mcp",
                "check_calls": true, "call_targets": {"call": ["/calls/*/path"]}, "target_prefix": prefix}))
            .unwrap()
        };
        assert!(t(serde_json::json!({"call": "tools."})).check().is_ok());
        assert!(
            t(serde_json::json!({"execute": "tools."}))
                .check()
                .unwrap_err()
                .contains("only for a tool in call_targets")
        );
        for bad in ["", "tools. ", "tools@"] {
            assert!(t(serde_json::json!({"call": bad})).check().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_remote_server_needs_https_and_a_private_token_file() {
        let t = |url: &str| -> ToolConfig {
            serde_json::from_value(serde_json::json!({"name": "executor", "url": url})).unwrap()
        };
        assert!(t("https://executor.example/mcp").check().is_ok());
        assert!(t("http://127.0.0.1:4400/mcp").check().is_ok());
        assert!(t("http://localhost:4400/mcp").check().is_ok());
        assert!(t("http://[::1]:4400/mcp").check().is_ok());
        assert!(t("http://executor.example/mcp").check().is_err());
        assert!(t("http://10.0.0.5/mcp").check().is_err());
        assert!(t("ftp://executor.example/mcp").check().is_err());
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("token");
        std::fs::write(&f, "secret").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(private(&f).unwrap_err().contains("chmod 600"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(private(&f).is_ok());
    }

    #[test]
    fn addresses_match_networks() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        assert!(in_cidr(ip("10.20.7.20"), "10.20.0.0/16"));
        assert!(!in_cidr(ip("100.101.1.2"), "10.20.0.0/16"));
        assert!(in_cidr(ip("100.101.1.2"), "100.64.0.0/10"));
        assert!(in_cidr(ip("192.168.1.9"), "192.168.1.9"));
        assert!(!in_cidr(ip("192.168.1.9"), "nonsense"));
        assert!(in_cidr(ip("fd7a:115c:a1e0::1"), "fd7a:115c:a1e0::/48"));
        assert!(!in_cidr(ip("10.20.7.20"), "fd7a::/16"));
        assert!(in_cidr(ip("1.2.3.4"), "0.0.0.0/0"));
    }

    #[test]
    fn stream_urls_come_from_the_link_url() {
        assert_eq!(stream_url("wss://c.example/v1/link", "abc", "use"), "wss://c.example/v1/stream/abc?side=use");
    }
}

#[cfg(test)]
mod liveness_tests {
    use super::*;
    use futures::{SinkExt, StreamExt};
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, duplex};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::protocol::Role;

    /// `pipe` between a local stream and one end of an in-memory websocket; returns the local end, the far websocket
    /// end and the pipe's task.
    async fn piped() -> (tokio::io::DuplexStream, WebSocketStream<tokio::io::DuplexStream>, tokio::task::JoinHandle<()>)
    {
        let (near, far) = duplex(1 << 16);
        let ws_near = WebSocketStream::from_raw_socket(near, Role::Client, None).await;
        let ws_far = WebSocketStream::from_raw_socket(far, Role::Server, None).await;
        let (local, pipe_side) = duplex(1 << 16);
        let (r, w) = tokio::io::split(pipe_side);
        let task = tokio::spawn(pipe(r, w, ws_near));
        (local, ws_far, task)
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_stops_answering_ends_the_stream() {
        crate::test_watchdog::watch();
        // The far end never reads or writes: no pongs, no pings, no data, like a machine gone to sleep.
        let (mut local, _far, task) = piped().await;
        let mut buf = [0u8; 16];
        let started = tokio::time::Instant::now();
        assert_eq!(local.read(&mut buf).await.unwrap(), 0, "the local side sees end-of-file");
        assert!(started.elapsed() >= IDLE && started.elapsed() < IDLE + Duration::from_secs(5));
        tokio::time::timeout(DRAIN + Duration::from_secs(1), task).await.expect("the pipe finishes").unwrap();
    }

    /// A watched terminal (`fleetlayer attach --observe`) of an idle agent: no data either way for minutes. The far end
    /// only reads (answering pings, as every websocket peer does) and never pings or sends: this end's own pings and
    /// their pongs keep the stream open.
    #[tokio::test(start_paused = true)]
    async fn a_quiet_terminal_stream_survives_two_minutes() {
        crate::test_watchdog::watch();
        let (mut local, mut far, _task) = piped().await;
        let reader = tokio::spawn(async move { while far.next().await.is_some() {} });
        let mut buf = [0u8; 16];
        let r = tokio::time::timeout(Duration::from_secs(150), local.read(&mut buf)).await;
        assert!(r.is_err(), "still open after two and a half quiet minutes: {r:?}");
        reader.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_quiet_but_live_peer_keeps_the_stream() {
        crate::test_watchdog::watch();
        let (mut local, mut far, _task) = piped().await;
        // The far end pings every 30 s and answers pings, but sends no data for five minutes.
        let keep = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    _ = tick.tick() => if far.send(Message::Ping(Vec::new().into())).await.is_err() { break },
                    m = far.next() => if m.is_none() { break },
                }
            }
        });
        let mut buf = [0u8; 16];
        let r = tokio::time::timeout(Duration::from_secs(300), local.read(&mut buf)).await;
        assert!(r.is_err(), "still open after five quiet minutes: {r:?}");
        keep.abort();
    }

    /// A stand-in MCP server: logs every line it gets, answers cleanup calls with an error (nothing left to close)
    /// and other tool calls with a result. The node's own evaluation for the focus tool is answered the way
    /// Playwright MCP does, with the marker's last word as the bridge left it (`$FOCUS`: `pending` with no bridge).
    const FAKE_SERVER: &str = r####"while IFS= read -r l; do
        printf '%s\n' "$l" >> "$LOG"
        id=$(printf '%s' "$l" | sed -nE 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
        case "$l" in
          *fleetlayer-close-*) printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[]}}\n' "$id" ;;
          *fleetlayer-fill:*)
            m=$(printf '%s' "$l" | sed -nE 's/.*(fleetlayer-fill:[0-9]+-[0-9a-f]+):[a-z0-9.]+.*/\1/p')
            printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"### Result\\n\\"%s:%s\\""}]}}\n' "$id" "$m" "${FILL:-nofield}" ;;
          *fleetlayer-focus-*)
            printf 'evaluated in %s\n' "$(cat "$LOG.tab" 2>/dev/null || echo about:blank)" >> "$LOG"
            m=$(printf '%s' "$l" | sed -nE 's/.*(fleetlayer-focus:[a-z0-9-]+):pending.*/\1/p')
            if [ "$FOCUS" = error ]; then
              printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"### Error\\nError: page.evaluate: Target crashed %s:pending"}]}}\n' "$id" "$m"
            else
              printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"### Result\\n\\"%s:%s\\"\\n### Ran Playwright code\\nawait page.evaluate(%s:pending);"}]}}\n' "$id" "$m" "$FOCUS" "$m"
            fi ;;
          *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"fake"}}}\n' "$id" ;;
          *tools/list*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"browser_navigate"}]}}\n' "$id" ;;
          *browser_snapshot*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"### Page\\n- Page URL: https://api.slack.com/apps/A01/oauth?x=1\\n### Snapshot\\n- textbox \\"Workspace token field\\": xo'"x"'b-1234567890-0987654321-AbCdEfGhIjKlMnOpQrStUvWx"}]}}\n' "$id" ;;
          *slow.example*) ( sleep 1; echo https://slow.example/ > "$LOG.tab"
            printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[]}}\n' "$id" ) & ;;
          *browser_wait_for*) printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"### Error\\nError: Target page, context or browser has been closed"}]}}\n' "$id" ;;
          *tools/call*) printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[]}}\n' "$id" ;;
        esac
      done"####;

    struct Fake {
        caller: WebSocketStream<tokio::io::DuplexStream>,
        task: tokio::task::JoinHandle<()>,
        child: tokio::process::Child,
        conns: Arc<Connections>,
        log: std::path::PathBuf,
        /// The bridge's notes file, which a test writes as the bridge would.
        notes: std::path::PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Fake {
        async fn start() -> Self {
            Self::start_with(None, "pending", &[]).await
        }

        /// With a browser bridge's focus key, what the "bridge" made of the marker, and tools the node denies.
        async fn start_with(focus: Option<&str>, state: &str, deny: &[&str]) -> Self {
            Self::start_full(focus, state, deny, None).await
        }

        /// As `start_with`, on a browser with `fill_secret:`, whose "bridge" answers fill markers with `fill`.
        async fn start_full(focus: Option<&str>, state: &str, deny: &[&str], fill: Option<&str>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("server.log");
            std::fs::write(&log, "").unwrap();
            let mut child = tokio::process::Command::new("sh")
                .args(["-c", FAKE_SERVER])
                .env("LOG", &log)
                .env("FOCUS", state)
                .env("FILL", fill.unwrap_or("nofield"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
            let (near, far) = duplex(1 << 16);
            let ws_near = WebSocketStream::from_raw_socket(near, Role::Server, None).await;
            let caller = WebSocketStream::from_raw_socket(far, Role::Client, None).await;
            let mut config: ToolConfig = serde_json::from_value(serde_json::json!({
                "name": "browser", "command": "x",
                "on_close": [{"name": "browser_tabs", "arguments": {"action": "close", "index": 0}, "repeat": 50}],
                "close_with": ["browser_close"],
                "tools": {"deny": deny},
                "redact_tokens": true,
            }))
            .unwrap();
            if fill.is_some() {
                config.fill_secret = Some(FillSecret { via: "1password@mac".into() });
            }
            let node = Node::for_test(dir.path());
            let conns = node.tool_connections.clone();
            let conn = conns.open("browser", "ci@agents");
            let ready = dir.path().join("ready");
            if state != "pending" {
                // The "bridge" was on the connection.
                std::fs::write(&ready, "").unwrap();
            }
            let notes = dir.path().join("notes");
            let focus = focus.map(|key| Bridged { key: key.to_string(), ready, notes: notes.clone(), view: None });
            let (caller_name, stream) = ("ci@agents".to_string(), "s".repeat(8));
            let task =
                tokio::spawn(mcp_pipe(stdout, stdin, ws_near, config, node, caller_name, stream, conn, focus, None));
            Fake { caller, task, child, conns, log, notes, _dir: dir }
        }

        async fn send(&mut self, line: &str) {
            self.caller.send(Message::Binary(format!("{line}\n").into_bytes().into())).await.unwrap();
        }

        /// The next JSON-RPC message the caller gets.
        async fn reply(&mut self) -> Value {
            loop {
                let m =
                    tokio::time::timeout(Duration::from_secs(10), self.caller.next()).await.unwrap().unwrap().unwrap();
                if let Message::Binary(b) = m
                    && !b.is_empty()
                {
                    return serde_json::from_slice(&b).unwrap();
                }
            }
        }

        /// The caller leaves; answers every line the server got.
        async fn leave(mut self) -> String {
            self.caller.send(Message::Binary(Vec::new().into())).await.unwrap();
            self.finish().await
        }

        async fn finish(mut self) -> String {
            tokio::time::timeout(Duration::from_secs(30), &mut self.task).await.unwrap().unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
            std::fs::read_to_string(&self.log).unwrap()
        }
    }

    /// Two of a caller's connections kept at once: the later one takes the place, the earlier one's channel closes so
    /// its server stops, and neither can remove the other's entry (3 Dec 2026: the earlier one's deadline removed the
    /// later one's entry, which then waited for good and its server never stopped).
    #[tokio::test]
    async fn a_kept_server_replaced_by_a_later_one_stops_and_only_its_own_entry_is_removed() {
        crate::test_watchdog::watch();
        let conns = Connections::default();
        let kept = |id: u64| {
            let (tx, rx) = tokio::sync::mpsc::channel::<Attach>(1);
            (Kept { id, attach: tx, resumed: Resumed { used: true, seq: 0, focus: None, bridged: None } }, rx)
        };
        let (first, mut first_rx) = kept(1);
        let (second, _second_rx) = kept(2);
        conns.park("leases", "ci@agents", first);
        conns.park("leases", "ci@agents", second);
        assert!(first_rx.recv().await.is_none(), "the replaced server's wait ends");
        assert!(!conns.unpark("leases", "ci@agents", 1), "the earlier one can't remove the later one's entry");
        assert!(conns.unpark("leases", "ci@agents", 2));
        assert!(conns.take_parked("leases", "ci@agents").is_none());
    }

    /// A server the caller used outlives its connection when the link drops: the caller's next connection takes it
    /// over (the server sees one `initialize`, its tabs stay), and once nobody comes back in time it's cleaned up and
    /// stopped (sc-8459).
    #[tokio::test]
    async fn a_dropped_connection_comes_back_to_its_server_and_a_lost_one_is_cleaned_up() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("server.log");
        std::fs::write(&log, "").unwrap();
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", FAKE_SERVER])
            .env("LOG", &log)
            .env("FOCUS", "pending")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let config: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "browser", "command": "x", "reattach_secs": 2,
            "on_close": [{"name": "browser_tabs", "arguments": {"action": "close", "index": 0}, "repeat": 50}],
        }))
        .unwrap();
        let node = Node::for_test(dir.path());
        let caller = "ci@agents".to_string();
        let connect = || async {
            let (near, far) = duplex(1 << 16);
            let ws = WebSocketStream::from_raw_socket(near, Role::Server, None).await;
            let client = WebSocketStream::from_raw_socket(far, Role::Client, None).await;
            (ws, client)
        };
        async fn send(c: &mut WebSocketStream<tokio::io::DuplexStream>, line: &str) {
            c.send(Message::Binary(format!("{line}\n").into_bytes().into())).await.unwrap();
        }
        async fn reply(c: &mut WebSocketStream<tokio::io::DuplexStream>) -> Value {
            loop {
                let m = tokio::time::timeout(Duration::from_secs(10), c.next()).await.unwrap().unwrap().unwrap();
                if let Message::Binary(b) = m
                    && !b.is_empty()
                {
                    return serde_json::from_slice(&b).unwrap();
                }
            }
        }
        const INIT: &str =
            r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#;

        // The first connection initializes and uses the browser, then its link drops.
        let (r, w, park) = hold(node.clone(), config.clone(), caller.clone(), stdout, stdin, None, None);
        let (ws, mut client) = connect().await;
        let conn = node.tool_connections.open("browser", &caller);
        let first = tokio::spawn(mcp_pipe(
            r,
            w,
            ws,
            config.clone(),
            node.clone(),
            caller.clone(),
            "s".repeat(8),
            conn,
            None,
            Some(park),
        ));
        send(&mut client, INIT).await;
        assert_eq!(reply(&mut client).await["result"]["serverInfo"]["name"], "fake");
        send(&mut client, NAVIGATE).await;
        assert_eq!(reply(&mut client).await["id"], 2);
        // A call the server hasn't answered when the link drops (a wait in line): cancelled, so it doesn't run on in
        // the kept server for a caller that's gone (sc-8800). The answered one isn't.
        send(&mut client, r#"{"jsonrpc":"2.0","id":3,"method":"slow/wait"}"#).await;
        client.send(Message::Binary(Vec::new().into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), first).await.unwrap().unwrap();
        assert!(!std::fs::read_to_string(&log).unwrap().contains("fleetlayer-close-"), "kept, not cleaned up");
        let mut seen = String::new();
        for _ in 0..50 {
            seen = std::fs::read_to_string(&log).unwrap();
            if seen.contains("notifications/cancelled") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(seen.matches("notifications/cancelled").count(), 1, "{seen}");
        assert!(seen.contains(r#""requestId":3"#), "{seen}");

        // It comes back: the same server, its initialize answered by the hold.
        let kept = node.tool_connections.take_parked("browser", &caller).expect("kept for the caller");
        let (pipe, side) = duplex(1 << 16);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        kept.attach.send(Attach { side, done: done_rx }).await.unwrap();
        let (r, w) = tokio::io::split(pipe);
        let (ws, mut client) = connect().await;
        let conn = node.tool_connections.open("browser", &caller);
        let park = Park { done: done_tx, resumed: Some(kept.resumed) };
        let second = tokio::spawn(mcp_pipe(
            r,
            w,
            ws,
            config.clone(),
            node.clone(),
            caller.clone(),
            "t".repeat(8),
            conn,
            None,
            Some(park),
        ));
        send(&mut client, &INIT.replace(r#""id":0"#, r#""id":7"#)).await;
        let again = reply(&mut client).await;
        assert_eq!((again["id"].as_i64(), again["result"]["serverInfo"]["name"].as_str()), (Some(7), Some("fake")));
        send(&mut client, NAVIGATE).await;
        assert_eq!(reply(&mut client).await["id"], 2);
        let seen = std::fs::read_to_string(&log).unwrap();
        assert_eq!(seen.matches(r#""method":"initialize""#).count(), 1, "the server is initialized once: {seen}");
        assert_eq!(seen.matches("browser_navigate").count(), 2, "both calls reached the same server: {seen}");

        // It leaves for good: after reattach_secs the hold cleans up after it and stops the server.
        client.send(Message::Binary(Vec::new().into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), second).await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(20), child.wait()).await.unwrap().unwrap();
        let seen = std::fs::read_to_string(&log).unwrap();
        assert_eq!(seen.matches("fleetlayer-close-").count(), 1, "cleaned up once nobody came back: {seen}");
        assert!(node.tool_connections.take_parked("browser", &caller).is_none());
    }

    /// The tool keeper runs a server; the node using it goes away (a deploy's restart) with no stop; a new node takes
    /// the server back at its start, for the caller it was started for, and the caller's next connection carries on in
    /// the same process (one `initialize`, answered from the cache; the same focus key's bridge files). Nobody coming
    /// back in time: cleaned up and stopped in the keeper too (sc-8944).
    #[tokio::test]
    async fn a_restarted_node_takes_back_the_server_the_keeper_kept() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let h = home.clone();
        let keeper = tokio::spawn(async move { crate::keeper::run(&h).await });
        for _ in 0..100 {
            if crate::keeper::hello(&home).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let log = home.join("server.log");
        std::fs::write(&log, "").unwrap();
        let caller = "ci@agents".to_string();
        let req = crate::keeper::SpawnRequest {
            tool: "browser".into(),
            caller: caller.clone(),
            command: "sh".into(),
            args: vec!["-c".into(), FAKE_SERVER.into()],
            env: HashMap::from([
                ("LOG".to_string(), log.display().to_string()),
                ("FOCUS".to_string(), "pending".to_string()),
            ]),
            cwd: home.clone(),
            keep_secs: 60,
            meta: serde_json::json!({"focusKey": "k-1"}),
        };
        // The first node's life: it initializes and uses the server, then goes away without a word.
        let mut p = crate::keeper::spawn_server(&home, &req).await.unwrap();
        let pid = p.pid;
        p.input
            .write_all(
                format!(
                    "{}\n",
                    r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut out = BufReader::new(&mut p.out).lines();
        let init = out.next_line().await.unwrap().unwrap();
        std::fs::create_dir_all(home.join(".local/state/fleetlayer/tools")).unwrap();
        let init: Value = serde_json::from_str(&init).unwrap();
        let cache = crate::lazy::Cache {
            key: "k".into(),
            answers: std::collections::BTreeMap::from([(
                "initialize 2025-06-18".to_string(),
                serde_json::json!({"result": init["result"]}),
            )]),
        };
        std::fs::write(
            home.join(".local/state/fleetlayer/tools/browser.mcp-cache.json"),
            serde_json::to_vec(&cache).unwrap(),
        )
        .unwrap();
        drop(out);
        drop(p);

        // The next node takes it back at its start.
        let config: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "browser", "command": "sh", "reattach_secs": 2, "allow": ["*@agents"],
            "on_close": [{"name": "browser_tabs", "arguments": {"action": "close", "index": 0}, "repeat": 50}],
        }))
        .unwrap();
        for _ in 0..100 {
            if crate::keeper::list(&home).await.unwrap().iter().all(|h| !h.attached) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let node = Node::for_test_tools(&home, vec![], vec![config.clone()]);
        adopt(node.clone()).await;
        let mut kept = None;
        for _ in 0..100 {
            kept = node.tool_connections.take_parked("browser", &caller);
            if kept.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let kept = kept.expect("taken back for the same caller");
        assert_eq!(kept.resumed.bridged.as_ref().map(|b| b.key.as_str()), Some("k-1"), "the same focus key");
        let (pipe, side) = duplex(1 << 16);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        kept.attach.send(Attach { side, done: done_rx }).await.unwrap();
        let (r, w) = tokio::io::split(pipe);
        let (near, far) = duplex(1 << 16);
        let ws = WebSocketStream::from_raw_socket(near, Role::Server, None).await;
        let mut client = WebSocketStream::from_raw_socket(far, Role::Client, None).await;
        let conn = node.tool_connections.open("browser", &caller);
        let park = Park { done: done_tx, resumed: Some(kept.resumed) };
        let pipe_task = tokio::spawn(mcp_pipe(
            r,
            w,
            ws,
            config.clone(),
            node.clone(),
            caller.clone(),
            "u".repeat(8),
            conn,
            None,
            Some(park),
        ));
        let send = |line: String| Message::Binary(format!("{line}\n").into_bytes().into());
        async fn reply(c: &mut WebSocketStream<tokio::io::DuplexStream>) -> Value {
            loop {
                let m = tokio::time::timeout(Duration::from_secs(10), c.next()).await.unwrap().unwrap().unwrap();
                if let Message::Binary(b) = m
                    && !b.is_empty()
                {
                    return serde_json::from_slice(&b).unwrap();
                }
            }
        }
        client
            .send(send(
                r#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#.into(),
            ))
            .await
            .unwrap();
        let again = reply(&mut client).await;
        assert_eq!((again["id"].as_i64(), again["result"]["serverInfo"]["name"].as_str()), (Some(7), Some("fake")));
        client.send(send(NAVIGATE.into())).await.unwrap();
        assert_eq!(reply(&mut client).await["id"], 2);
        let seen = std::fs::read_to_string(&log).unwrap();
        assert_eq!(seen.matches(r#""method":"initialize""#).count(), 1, "initialized once: {seen}");
        let held = crate::keeper::list(&home).await.unwrap();
        assert_eq!((held.len(), held[0].pid), (1, pid), "the same process");

        // It leaves for good: cleaned up, and stopped in the keeper.
        client.send(Message::Binary(Vec::new().into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), pipe_task).await.unwrap().unwrap();
        for _ in 0..100 {
            if crate::keeper::list(&home).await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(crate::keeper::list(&home).await.unwrap().is_empty(), "stopped in the keeper");
        assert_eq!(std::fs::read_to_string(&log).unwrap().matches("fleetlayer-close-").count(), 1, "cleaned up");
        keeper.abort();
    }

    /// A browser server the keeper runs, in use when the node stops (a deploy): its bridge's `.ready` marker stays
    /// with it, so after the next node takes it back, the caller's next result is judged as through the bridge (it
    /// was). 4 Dec 2026: the stopping connection removed the marker, and the next result raised a false "reached the
    /// browser without Fleetlayer's bridge" (sc-9157). A connection that really went around the bridge is still a
    /// problem: `a_connection_that_went_around_the_bridge_is_a_health_problem_until_one_goes_through`.
    #[tokio::test]
    async fn a_server_kept_through_a_node_stop_keeps_its_bridge_marker() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let h = home.clone();
        let keeper = tokio::spawn(async move { crate::keeper::run(&h).await });
        for _ in 0..100 {
            if crate::keeper::hello(&home).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let log = home.join("server.log");
        std::fs::write(&log, "").unwrap();
        let caller = "ci@agents".to_string();
        let req = crate::keeper::SpawnRequest {
            tool: "browser".into(),
            caller: caller.clone(),
            command: "sh".into(),
            args: vec!["-c".into(), FAKE_SERVER.into()],
            env: HashMap::from([
                ("LOG".to_string(), log.display().to_string()),
                ("FOCUS".to_string(), "focused".to_string()),
            ]),
            cwd: home.clone(),
            keep_secs: 60,
            meta: serde_json::json!({"focusKey": "k-1"}),
        };
        let config: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "browser", "command": "sh", "reattach_secs": 2, "allow": ["*@agents"],
        }))
        .unwrap();
        let send = |line: &str| Message::Binary(format!("{line}\n").into_bytes().into());
        async fn reply(c: &mut WebSocketStream<tokio::io::DuplexStream>) -> Value {
            loop {
                let m = tokio::time::timeout(Duration::from_secs(10), c.next()).await.unwrap().unwrap().unwrap();
                if let Message::Binary(b) = m
                    && !b.is_empty()
                {
                    return serde_json::from_slice(&b).unwrap();
                }
            }
        }
        async fn caller_side() -> (WebSocketStream<tokio::io::DuplexStream>, WebSocketStream<tokio::io::DuplexStream>) {
            let (near, far) = duplex(1 << 16);
            let ws = WebSocketStream::from_raw_socket(near, Role::Server, None).await;
            (ws, WebSocketStream::from_raw_socket(far, Role::Client, None).await)
        }

        // The first node: a connection through the bridge (its `.ready` written), in use when the node stops.
        let first = Node::for_test_tools(&home, vec![], vec![config.clone()]);
        let bridged = Focus::bridged(&first, "browser", "k-1".into());
        std::fs::create_dir_all(bridged.ready.parent().unwrap()).unwrap();
        std::fs::write(&bridged.ready, "").unwrap();
        let p = crate::keeper::spawn_server(&home, &req).await.unwrap();
        let kept_by: KeptBy = Arc::new(std::sync::Mutex::new(Some(p.id)));
        let (r, w, park) = hold(first.clone(), config.clone(), caller.clone(), p.out, p.input, Some(kept_by), None);
        let (ws, mut client) = caller_side().await;
        let conn = first.tool_connections.open("browser", &caller);
        let pipe = tokio::spawn(mcp_pipe(
            r,
            w,
            ws,
            config.clone(),
            first.clone(),
            caller.clone(),
            "s".repeat(8),
            conn,
            Some(bridged.clone()),
            Some(park),
        ));
        client.send(send(NAVIGATE)).await.unwrap();
        assert_eq!(reply(&mut client).await["id"], 2);
        assert!(first.tool_connections.problems(Duration::from_secs(3600)).is_empty(), "through the bridge");
        assert_eq!(first.tool_connections.close_all(Duration::from_secs(10)).await, 0);
        tokio::time::timeout(Duration::from_secs(20), pipe).await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(bridged.ready.exists(), "the kept server's bridge marker stays for the next node");
        assert_eq!(crate::keeper::list(&home).await.unwrap().len(), 1, "the keeper keeps the server");

        // The next node takes it back, and the caller's next result is judged through the bridge.
        for _ in 0..100 {
            if crate::keeper::list(&home).await.unwrap().iter().all(|h| !h.attached) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let next = Node::for_test_tools(&home, vec![], vec![config.clone()]);
        adopt(next.clone()).await;
        let mut kept = None;
        for _ in 0..100 {
            kept = next.tool_connections.take_parked("browser", &caller);
            if kept.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let kept = kept.expect("taken back for the same caller");
        let (side_pipe, side) = duplex(1 << 16);
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        kept.attach.send(Attach { side, done: done_rx }).await.unwrap();
        let (r, w) = tokio::io::split(side_pipe);
        let (ws, mut client) = caller_side().await;
        let conn = next.tool_connections.open("browser", &caller);
        let park = Park { done: done_tx, resumed: Some(kept.resumed) };
        let pipe = tokio::spawn(mcp_pipe(
            r,
            w,
            ws,
            config.clone(),
            next.clone(),
            caller.clone(),
            "u".repeat(8),
            conn,
            None,
            Some(park),
        ));
        client.send(send(NAVIGATE)).await.unwrap();
        assert_eq!(reply(&mut client).await["id"], 2);
        let problems = next.tool_connections.problems(Duration::from_secs(3600));
        assert!(problems.is_empty(), "judged through the bridge: {problems:?}");
        client.send(Message::Binary(Vec::new().into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), pipe).await.unwrap().unwrap();
        keeper.abort();
    }

    /// The bridge markers a previous run left behind go; those of a server the keeper still runs, and any this run
    /// wrote, stay (sc-9157).
    #[test]
    fn a_previous_runs_bridge_markers_are_swept_and_live_ones_stay() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for f in [
            "browser.bridge-aaaa.ready",
            "browser.bridge-aaaa.events",
            "browser.bridge-bbbb.ready",
            "browser.mcp-cache.json",
            "browser.bridge.log",
        ] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let started = std::time::SystemTime::now() + Duration::from_secs(60);
        let live = std::collections::HashSet::from(["browser.bridge-bbbb".to_string()]);
        sweep_markers_before(d, &live, started);
        let mut left: Vec<String> =
            std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["browser.bridge-bbbb.ready", "browser.bridge.log", "browser.mcp-cache.json"]);
        // Written since this run started: never touched.
        std::fs::write(d.join("browser.bridge-cccc.ready"), "").unwrap();
        sweep_markers_before(d, &live, std::time::SystemTime::now() - Duration::from_secs(60));
        assert!(d.join("browser.bridge-cccc.ready").exists());
    }

    const LIST: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#;
    const NAVIGATE: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"browser_navigate","arguments":{"url":"about:blank"}}}"#;
    const CLOSE: &str =
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"browser_close","arguments":{}}}"#;

    /// A token a page shows never reaches the agent: the node redacts it from the result (sc-9775).
    #[tokio::test]
    async fn a_token_in_a_snapshot_is_redacted_before_the_caller_gets_it() {
        crate::test_watchdog::watch();
        let mut f = Fake::start().await;
        f.send(r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"browser_snapshot","arguments":{}}}"#)
            .await;
        let reply = f.reply().await;
        let text = reply["result"]["content"][0]["text"].as_str().unwrap().to_string();
        assert!(text.contains("\"Workspace token field\": [REDACTED Slack token]"), "{text}");
        assert!(!text.contains("xoxb-"), "{text}");
        f.leave().await;
    }

    #[test]
    fn tokens_are_redacted_by_default_only_from_a_shared_browser() {
        let browser: ToolConfig =
            serde_json::from_value(serde_json::json!({"name": "b", "command": "npx", "args": ["@playwright/mcp"]}))
                .unwrap();
        assert!(browser.redacts_tokens());
        let off: ToolConfig = serde_json::from_value(
            serde_json::json!({"name": "b", "command": "npx", "args": ["@playwright/mcp"], "redact_tokens": false}),
        )
        .unwrap();
        assert!(!off.redacts_tokens());
        let other: ToolConfig = serde_json::from_value(serde_json::json!({"name": "t", "command": "x"})).unwrap();
        assert!(!other.redacts_tokens());
    }

    #[tokio::test]
    async fn a_connection_that_never_called_a_tool_leaves_without_cleanup_calls() {
        crate::test_watchdog::watch();
        // Playwright MCP opens its browser connection (and a tab) at its first tool call, the cleanup's included: a
        // session that only listed the tools must leave the server untouched.
        let mut f = Fake::start().await;
        f.send(LIST).await;
        let log = f.leave().await;
        assert!(log.contains("tools/list"), "{log}");
        assert!(!log.contains("fleetlayer-close-"), "no cleanup call for an unused connection: {log}");
    }

    #[tokio::test]
    async fn a_connection_that_used_the_tool_cleans_up_when_it_leaves() {
        crate::test_watchdog::watch();
        let mut f = Fake::start().await;
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["id"], 2);
        let conns = f.conns.clone();
        let log = f.leave().await;
        // One call, stopped by the error that says nothing is left.
        assert_eq!(log.matches("fleetlayer-close-").count(), 1, "{log}");
        let tools: Vec<ToolConfig> = vec![serde_json::from_str(r#"{"name":"browser","command":"x"}"#).unwrap()];
        let r = &conns.readings(&tools)[0];
        assert_eq!(r["data"]["open"], 0);
        assert_eq!(r["data"]["unfinishedCleanups"], 0);
    }

    #[tokio::test]
    async fn close_with_cleans_up_only_what_was_used() {
        crate::test_watchdog::watch();
        let mut f = Fake::start().await;
        f.send(CLOSE).await;
        let r = f.reply().await;
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("0 cleanup calls"), "{r}");
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["id"], 2);
        f.send(CLOSE).await;
        let r = f.reply().await;
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("1 cleanup calls"), "{r}");
        // Already cleaned up, and nothing used since: leaving makes no more calls.
        let log = f.leave().await;
        assert_eq!(log.matches("fleetlayer-close-").count(), 1, "{log}");
        assert!(!log.contains("browser_close"), "browser_close never reaches the server: {log}");
    }

    const FOCUS: &str =
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"browser_focus","arguments":{}}}"#;

    fn names(list: &Value) -> Vec<&str> {
        list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect()
    }

    #[tokio::test]
    async fn a_bridged_browser_lists_the_focus_tool_and_it_brings_the_tab_forward() {
        crate::test_watchdog::watch();
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        f.send(LIST).await;
        let list = f.reply().await;
        assert_eq!(names(&list), ["browser_navigate", "browser_focus"]);
        let tool = &list["result"]["tools"][1];
        assert!(tool["description"].as_str().unwrap().contains("only when the person"), "{tool}");
        assert_eq!(tool["inputSchema"]["type"], "object");
        f.send(FOCUS).await;
        let r = f.reply().await;
        assert_eq!(r["id"], 5);
        assert!(r["result"]["isError"].is_null(), "{r}");
        let said = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(said.contains("now the one showing") && said.contains("stayed where it was"), "{r}");
        assert!(!r.to_string().contains("k9"), "the key stays with the node: {r}");
        // With the window asked for, the marker says so and the bridge brings the browser's app forward.
        f.send(r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"browser_focus","arguments":{"window":true}}}"#).await;
        let r = f.reply().await;
        assert_eq!(r["id"], 6);
        // This bridge had no way to bring the app forward (not a Mac): the answer says so.
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("can't be brought in front"), "{r}");
        // A sign-in form for the person: the marker asks the bridge to let their password manager fill that tab.
        f.send(r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"browser_focus","arguments":{"password_manager":true}}}"#).await;
        let r = f.reply().await;
        assert!(
            r["result"]["content"][0]["text"].as_str().unwrap().contains("password manager can fill this tab"),
            "{r}"
        );
        // It reached the tab through the server (an evaluation carrying the marker), so there's a tab to clean up.
        let log = f.leave().await;
        // Markers are numbered from the clock: the first one's number, from what the server got.
        let first: u64 =
            log.split("fleetlayer-focus:").nth(1).and_then(|r| r.split('-').next()).unwrap().parse().unwrap();
        let sent = crate::browser_bridge::marker("k9", first, crate::browser_bridge::PENDING);
        assert!(log.contains("browser_evaluate") && log.contains(&format!("{sent}'")), "{log}");
        let window = crate::browser_bridge::marker("k9", first + 1, crate::browser_bridge::WINDOW);
        assert!(log.contains(&window), "{log}");
        let pm = format!("{}{}", crate::browser_bridge::PENDING, crate::browser_bridge::WITH_PASSWORD_MANAGER);
        assert!(log.contains(&crate::browser_bridge::marker("k9", first + 2, &pm)), "{log}");
        assert_eq!(tool["inputSchema"]["properties"]["window"]["type"], "boolean");
        assert!(!log.contains("k9"), "the key itself isn't in what the page is given: {log}");
        assert!(!log.contains("browser_focus"), "the server never hears of the tool: {log}");
        assert!(context_gone(
            "the page didn't confirm it: Execution context was destroyed, most likely because of a navigation"
        ));
        assert!(!context_gone("the browser didn't bring the tab to the front"));
        assert_eq!(log.matches("fleetlayer-close-").count(), 1, "{log}");
    }

    /// sc-10647: Claude Code sends a turn's calls at once, and Playwright MCP runs them concurrently. With an earlier
    /// about:blank tab current and a navigation sent with `browser_focus`, the marker went to the blank tab. Now it
    /// waits for the navigation, and the tab shown is the page's.
    #[tokio::test]
    async fn focus_sent_with_a_navigation_shows_the_navigated_tab_not_an_earlier_blank_one() {
        crate::test_watchdog::watch();
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        f.send(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"browser_navigate","arguments":{"url":"https://slow.example/"}}}"#).await;
        f.send(FOCUS).await;
        let first = f.reply().await;
        assert_eq!(first["id"], 3, "the navigation answers first: {first}");
        let r = f.reply().await;
        assert_eq!(r["id"], 5);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("now the one showing"), "{r}");
        let log = f.leave().await;
        assert!(log.contains("evaluated in https://slow.example/"), "{log}");
        assert!(!log.contains("evaluated in about:blank"), "{log}");
    }

    #[tokio::test]
    async fn the_fill_tool_is_offered_only_with_fill_secret_and_types_only_into_a_password_field() {
        crate::test_watchdog::watch();
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        f.send(LIST).await;
        assert_eq!(names(&f.reply().await), ["browser_navigate", "browser_focus"]);
        f.leave().await;

        let mut f = Fake::start_full(Some("k9"), "focused", &[], Some(crate::browser_bridge::FILL_NO_FIELD)).await;
        f.send(LIST).await;
        let list = f.reply().await;
        assert_eq!(names(&list), ["browser_navigate", "browser_focus", FILL_TOOL]);
        let tool = &list["result"]["tools"][2];
        assert_eq!(tool["inputSchema"]["required"], serde_json::json!(["secret", "element", "ref", "why"]));
        let call = |id: u32, args: Value| {
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": FILL_TOOL, "arguments": args}})
            .to_string()
        };
        let args = serde_json::json!({"secret": "op://web/staging/password", "element": "Password", "ref": "e7",
            "why": "sign in to staging"});
        // Arguments the person couldn't judge, or no field: nothing reaches the page.
        let mut bad = args.clone();
        bad["why"] = "two\nlines".into();
        f.send(&call(9, bad)).await;
        let r = f.reply().await;
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("one line"), "{r}");
        let mut bad = args.clone();
        bad["secret"] = "hunter2".into();
        f.send(&call(10, bad)).await;
        assert!(f.reply().await["result"]["content"][0]["text"].as_str().unwrap().contains("op://"));
        // The element isn't a focused password field, as the bridge's world sees it: the source is never asked.
        f.send(&call(11, args)).await;
        let r = f.reply().await;
        assert_eq!(r["id"], 11);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("isn't a password field"), "{r}");
        let log = f.leave().await;
        assert!(log.contains(r#""ref":"e7""#) && log.contains("el.focus()"), "the field was focused first: {log}");
        let probe: Vec<&str> = log.lines().filter(|l| l.contains("fleetlayer-fill:")).collect();
        assert_eq!(probe.len(), 1, "{log}");
        assert!(probe[0].contains(":probe'"), "{log}");
        assert!(!log.contains(FILL_TOOL), "the server never hears of the tool: {log}");
    }

    #[test]
    fn a_typed_value_is_masked_in_what_the_browser_sends_back() {
        let (f, _tx) = Focus::new("k9".into());
        let snapshot = r#"{"result":{"content":[{"text":"- textbox \"Password\": hun\"ter2"}]}}"#;
        assert_eq!(f.mask(snapshot), snapshot, "nothing typed yet");
        f.filled
            .lock()
            .unwrap()
            .push(("op://web/staging/password".into(), zeroize::Zeroizing::new("hun\"ter2".into())));
        let masked = f.mask(snapshot);
        assert!(masked.contains(r#"\"Password\": [FILLED op://web/staging/password]"#), "{masked}");
        assert!(!masked.contains("ter2"));
    }

    #[test]
    fn fill_secret_is_for_a_shared_browser_through_a_named_source() {
        let mut t: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "browser", "command": "npx", "args": ["@playwright/mcp@0.0.86", "--extension"],
            "fill_secret": {"via": "1password@mac"},
        }))
        .unwrap();
        assert!(t.check().is_ok());
        t.fill_secret = Some(FillSecret { via: "1password".into() });
        assert!(t.check().unwrap_err().contains("<tool>@<node>"));
        let folders: ToolConfig = serde_json::from_value(serde_json::json!({
            "name": "files", "command": "fleetlayer-shared-folders", "fill_secret": {"via": "1password@mac"},
        }))
        .unwrap();
        assert!(folders.check().unwrap_err().contains("shared browser"));
        assert!(
            serde_json::from_value::<ToolConfig>(serde_json::json!({
                "name": "browser", "command": "x", "fill_secret": {"via": "1password@mac", "extra": 1},
            }))
            .is_err()
        );
    }

    #[test]
    fn navigations_that_never_start_are_told_and_three_in_a_row_are_a_health_problem() {
        let hour = Duration::from_secs(3600);
        let timed_out = serde_json::json!({"jsonrpc": "2.0", "id": 4, "result": {"isError": true, "content": [{"type": "text",
            "text": "### Error\nTimeoutError: browserBackend.callTool: Timeout 60000ms exceeded.\nCall log:\n  - navigating to \"https://www.example.com/account\", waiting until \"domcontentloaded\"\n"}]}})
        .to_string();
        let reached = serde_json::json!({"jsonrpc": "2.0", "id": 5, "result": {"content": [{"type": "text",
            "text": "### Ran Playwright code\n### Page\n- Page URL: https://www.example.com/account\n- Page Title: Account"}]}})
        .to_string();
        let other_timeout =
            serde_json::json!({"jsonrpc": "2.0", "id": 6, "result": {"isError": true, "content": [{"type": "text",
            "text": "### Error\nTimeoutError: browserBackend.callTool: Timeout 30000ms exceeded."}]}})
            .to_string();
        assert_eq!(Focus::navigation(&timed_out), Some(true));
        assert_eq!(Focus::navigation(&reached), Some(false));
        assert_eq!(Focus::navigation(&other_timeout), None, "a snapshot's timeout isn't a navigation's");
        assert_eq!(Focus::navigation(r#"{"jsonrpc":"2.0","id":7,"result":{"content":[]}}"#), None);
        let told: Value = serde_json::from_str(&Focus::explain_stalled(&timed_out).unwrap()).unwrap();
        let text = told["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("### Error\nTimeoutError") && text.contains("browser_tabs close"), "{text}");

        let conns = Connections::default();
        conns.navigated("browser", true);
        conns.navigated("browser", true);
        assert!(conns.problems(hour).is_empty(), "two aren't a problem yet");
        conns.navigated("browser", false);
        conns.navigated("browser", true);
        conns.navigated("browser", true);
        assert!(conns.problems(hour).is_empty(), "a navigation that finished starts the count again");
        conns.navigated("browser", true);
        let problems = conns.problems(hour);
        assert!(problems.len() == 1 && problems[0].contains("3 navigations in a row timed out"), "{problems:?}");
        assert!(conns.problems(Duration::ZERO).is_empty(), "old ones stop counting");
        conns.navigated("browser", false);
        assert!(conns.problems(hour).is_empty(), "one that finishes clears it");
    }

    #[tokio::test]
    async fn the_focus_tool_says_when_the_browsers_app_came_forward_too() {
        crate::test_watchdog::watch();
        let mut f = Fake::start_with(Some("k9"), "focused-window", &[]).await;
        f.send(r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"browser_focus","arguments":{"window":true}}}"#).await;
        let r = f.reply().await;
        let said = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(said.contains("was asked to come in front of their other apps"), "{r}");
        f.leave().await;
    }

    #[tokio::test]
    async fn a_connection_that_went_around_the_bridge_is_a_health_problem_until_one_goes_through() {
        crate::test_watchdog::watch();
        let hour = Duration::from_secs(3600);
        // No bridge answered (the opener couldn't run it), and a tool call worked all the same.
        let mut f = Fake::start_with(Some("k9"), "pending", &[]).await;
        let conns = f.conns.clone();
        assert!(conns.problems(hour).is_empty(), "nothing is known before the browser is reached");
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["id"], 2);
        let problems = conns.problems(hour);
        assert!(problems.len() == 1 && problems[0].contains("without Fleetlayer's browser bridge"), "{problems:?}");
        let tools: Vec<ToolConfig> = vec![serde_json::from_str(r#"{"name":"browser","command":"x"}"#).unwrap()];
        assert_eq!(conns.readings(&tools)[0]["data"]["unbridged"], true);
        assert!(conns.problems(Duration::ZERO).is_empty(), "an old one stops counting");
        f.leave().await;
        // A connection through the bridge clears it. (Each Fake has its own node: tell this one's what the last saw.)
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        f.conns.bridged("browser", false);
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["id"], 2);
        assert!(f.conns.problems(hour).is_empty());
        f.leave().await;
        // A tool with no bridge (another opener) is never judged.
        let mut f = Fake::start().await;
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["id"], 2);
        assert!(f.conns.problems(hour).is_empty());
        f.leave().await;
    }

    impl Fake {
        /// A note from the "bridge", as it writes them.
        fn note(&self, note: crate::browser_bridge::Note) {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.notes).unwrap();
            writeln!(f, "{}", note.line(now_secs())).unwrap();
        }

        /// A call Playwright answers with "Target page, context or browser has been closed"; answers its text.
        async fn lost_call(&mut self, id: u64) -> String {
            self.send(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"browser_wait_for","arguments":{{"time":1}}}}}}"#)).await;
            let r = self.reply().await;
            assert_eq!(r["id"], id);
            assert_eq!(r["result"]["isError"], true);
            let said = r["result"]["content"][0]["text"].as_str().unwrap().to_string();
            assert!(said.starts_with("### Error\nError: Target page, context or browser has been closed"), "{said}");
            said
        }
    }

    #[tokio::test]
    async fn a_tab_chrome_took_away_is_explained_to_the_agent_and_counted() {
        crate::test_watchdog::watch();
        use crate::browser_bridge::Note;
        let tools: Vec<ToolConfig> = vec![serde_json::from_str(r#"{"name":"browser","command":"x"}"#).unwrap()];
        let hour = Duration::from_secs(3600);
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        for id in 7..10 {
            f.note(Note::Detached { tab: id as i64, reason: "target_closed".into() });
            let said = f.lost_call(id).await;
            assert!(said.contains("taken away from you, not closed") && said.contains("browser_navigate"), "{said}");
            if id == 7 {
                assert!(f.conns.problems(hour).is_empty(), "one lost tab isn't a health problem");
            }
        }
        assert_eq!(f.conns.readings(&tools)[0]["data"]["lostTabs"], 3);
        let problems = f.conns.problems(hour);
        assert!(problems.len() == 1 && problems[0].contains("took 3 tabs away"), "{problems:?}");
        assert!(f.conns.problems(Duration::ZERO).is_empty(), "old ones stop counting");
        // Each note explains one lost page: the next one, with nothing new from the bridge, passes as it came.
        let said = f.lost_call(10).await;
        assert!(!said.contains("Fleetlayer"), "{said}");
        // Other answers pass as they came.
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["result"], serde_json::json!({"content": []}));
        f.leave().await;
    }

    /// Tabs the bridge closed for being idle (sc-12080): the agent's next answer says so, once.
    #[tokio::test]
    async fn tabs_closed_for_being_idle_are_told_in_the_next_answer() {
        crate::test_watchdog::watch();
        use crate::browser_bridge::Note;
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        f.note(Note::Closed { tab: 3, minutes: 30 });
        f.note(Note::Closed { tab: 4, minutes: 30 });
        f.send(NAVIGATE).await;
        let content = f.reply().await["result"]["content"].clone();
        let said = content[0]["text"].as_str().unwrap_or_default();
        assert!(said.contains("closed 2 tabs") && said.contains("30 minutes"), "{content}");
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["result"], serde_json::json!({"content": []}), "told once");
        // Never read as a reason a page went.
        f.note(Note::Closed { tab: 5, minutes: 30 });
        let said = f.lost_call(12).await;
        assert!(!said.contains("taken away"), "{said}");
        f.leave().await;
    }

    #[tokio::test]
    async fn a_page_gone_for_another_reason_gets_no_explanation_and_isnt_counted() {
        crate::test_watchdog::watch();
        use crate::browser_bridge::Note;
        let tools: Vec<ToolConfig> = vec![serde_json::from_str(r#"{"name":"browser","command":"x"}"#).unwrap()];
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        // The bridge saw nothing: a page's script threw the words, or the agent closed its own last tab.
        assert!(!f.lost_call(7).await.contains("Fleetlayer"));
        // The tab was closed (by the person, or by Playwright): its detach comes with its removal, even a moment later.
        f.note(Note::Detached { tab: 3, reason: "target_closed".into() });
        let notes = f.notes.clone();
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new().append(true).open(notes).unwrap();
            writeln!(file, "{}", Note::Removed { tab: 3 }.line(now_secs())).unwrap();
        });
        assert!(!f.lost_call(8).await.contains("Fleetlayer"));
        late.await.unwrap();
        // One of its tabs taken away, then the one it was in closed: the latest note decides.
        f.note(Note::Detached { tab: 1, reason: "target_closed".into() });
        f.note(Note::Detached { tab: 2, reason: "target_closed".into() });
        f.note(Note::Removed { tab: 2 });
        assert!(!f.lost_call(11).await.contains("Fleetlayer"));
        // A note too old to be about this call.
        let old = Note::Detached { tab: 4, reason: "target_closed".into() }.line(now_secs() - NOTES_KEPT - 5);
        std::fs::write(&f.notes, format!("{}{old}\n", std::fs::read_to_string(&f.notes).unwrap())).unwrap();
        assert!(!f.lost_call(9).await.contains("Fleetlayer"));
        // The person cancelled the tab's debugging: the agent is told to ask them, never to open it again.
        f.note(Note::Detached { tab: 5, reason: "canceled_by_user".into() });
        let said = f.lost_call(10).await;
        assert!(said.contains("the person stopped you") && !said.contains("browser_navigate"), "{said}");
        assert_eq!(f.conns.readings(&tools)[0]["data"]["lostTabs"], 0);
        f.leave().await;
    }

    #[test]
    fn only_playwrights_lost_page_errors_are_looked_at() {
        let err = |t: &str| {
            serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"isError":true,"content":[{"type":"text","text":t}]}})
                .to_string()
        };
        assert!(Focus::lost_page(&err("### Error\nError: No open pages available.")));
        assert!(!Focus::lost_page(&err("### Error\nError: Timeout 5000ms exceeded")));
        // A page that merely shows the words, in a result that isn't an error, or not as Playwright's error.
        let ok = serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"### Error\nTarget page, context or browser has been closed"}]}});
        assert!(!Focus::lost_page(&ok.to_string()));
        assert!(!Focus::lost_page(&err("### Result\n\"Target page, context or browser has been closed\"")));
    }

    #[tokio::test]
    async fn the_focus_tool_says_why_a_tab_wasnt_shown() {
        crate::test_watchdog::watch();
        for (state, why) in [
            ("refused", "didn't bring the tab to the front"),
            // The marker came back as sent: no bridge read it.
            ("pending", "didn't go through Fleetlayer's browser bridge"),
            ("error", "the tab may be in front all the same"),
        ] {
            let mut f = Fake::start_with(Some("k9"), state, &[]).await;
            f.send(FOCUS).await;
            let r = f.reply().await;
            assert_eq!(r["result"]["isError"], true, "{state}: {r}");
            let text = r["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains(why), "{state}: {text}");
            assert!(!text.contains("k9"), "{state}: {text}");
        }
    }

    #[tokio::test]
    async fn the_focus_tool_exists_only_with_a_bridge_and_can_be_denied() {
        crate::test_watchdog::watch();
        // No bridge (another opener, a remote server): nothing is added, and the name is the server's to answer.
        let mut f = Fake::start().await;
        f.send(LIST).await;
        assert_eq!(names(&f.reply().await), ["browser_navigate"]);
        f.send(FOCUS).await;
        assert_eq!(f.reply().await["id"], 5);
        assert!(f.leave().await.contains("browser_focus"), "passed to the server like any call");
        // Denied in the tool's rules: not listed, and refused.
        let mut f = Fake::start_with(Some("k9"), "focused", &["browser_focus"]).await;
        f.send(LIST).await;
        assert_eq!(names(&f.reply().await), ["browser_navigate"]);
        f.send(FOCUS).await;
        let r = f.reply().await;
        assert!(
            r["result"]["content"][0]["text"].as_str().unwrap().contains("doesn't let callers use the browser_focus"),
            "{r}"
        );
        assert!(!f.leave().await.contains("fleetlayer-focus"), "nothing was evaluated");
        // A caller's message with one of the node's own ids is turned away, not swallowed.
        let mut f = Fake::start_with(Some("k9"), "focused", &[]).await;
        f.send(r#"{"jsonrpc":"2.0","id":"fleetlayer-focus-1","method":"tools/call","params":{"name":"browser_navigate","arguments":{}}}"#).await;
        let r = f.reply().await;
        assert!(r["error"]["message"].as_str().unwrap().contains("the node's own"), "{r}");
        assert!(!f.leave().await.contains("browser_navigate"));
    }

    /// A node stopping (an update) closes its connections at once, and leaves the tabs of a caller in the middle of
    /// something: a form half filled is the person's to finish now (sc-8459).
    #[tokio::test]
    async fn a_stopping_node_closes_live_connections_and_leaves_a_working_callers_tabs() {
        crate::test_watchdog::watch();
        let mut f = Fake::start().await;
        f.send(NAVIGATE).await;
        assert_eq!(f.reply().await["id"], 2);
        let conns = f.conns.clone();
        let tools: Vec<ToolConfig> = vec![serde_json::from_str(r#"{"name":"browser","command":"x"}"#).unwrap()];
        assert_eq!(conns.readings(&tools)[0]["data"]["used"], 1);
        assert_eq!(conns.close_all(Duration::from_secs(10)).await, 0, "every connection closed in time");
        let log = f.finish().await;
        assert_eq!(log.matches("fleetlayer-close-").count(), 0, "a working caller's tabs stay: {log}");
        assert_eq!(conns.readings(&tools)[0]["data"]["open"], 0);
    }

    #[test]
    fn a_503_from_the_control_plane_is_tried_again_and_a_404_isnt() {
        use tokio_tungstenite::tungstenite::{Error, http};
        let status = |code: u16| Error::Http(Box::new(http::Response::builder().status(code).body(None).unwrap()));
        assert!(transient(&status(503)));
        assert!(transient(&status(502)));
        assert!(!transient(&status(404)), "no such stream");
        assert!(!transient(&status(403)));
        assert!(transient(&Error::Io(std::io::ErrorKind::ConnectionRefused.into())));
        assert!(!transient(&Error::Io(std::io::ErrorKind::PermissionDenied.into())));
    }

    #[test]
    fn a_browser_tool_naming_the_chrome_opener_gets_it_written() {
        let home = tempfile::tempdir().unwrap();
        let mut v = "~/.local/state/fleetlayer/open-chrome".to_string();
        assert!(open_chrome(home.path(), &mut v).unwrap(), "Fleetlayer's opener: the connection gets a bridge");
        let opener = fleetlayer_protocol::local::open_chrome_path(home.path());
        assert_eq!(v, opener.display().to_string());
        assert_eq!(std::fs::read_to_string(&opener).unwrap(), fleetlayer_protocol::local::OPEN_CHROME_SCRIPT);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&opener).unwrap().permissions().mode() & 0o777, 0o755);
        let mut chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_string();
        assert!(!open_chrome(home.path(), &mut chrome).unwrap());
        assert!(chrome.starts_with("/Applications"), "another path is left alone");
    }
}
