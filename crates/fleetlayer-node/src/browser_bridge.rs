//! The browser bridge: what lets a shared browser's tabs work in the background, and come to the front on purpose.
//!
//! Playwright MCP in extension mode talks to its Chrome extension over a WebSocket the extension opens to Playwright's
//! relay. With `--background` neither side activates a tab or focuses the window, which leaves two gaps:
//!
//! - **A hidden tab doesn't work.** Chrome gives it no animation frames and drops its mouse and key input, so a click
//!   waits for a "stable" element until it times out and typed keys are lost. Focus emulation
//!   (`Emulation.setFocusEmulationEnabled`) fixes that, and Playwright skips it in extension mode.
//! - **Nothing can show a tab.** In background mode the relay answers `Page.bringToFront` itself.
//!
//! Playwright starts "the browser" (`PLAYWRIGHT_MCP_EXECUTABLE_PATH`, Fleetlayer's Chrome opener) with its connect
//! page's address, which names the relay. The opener runs `fleetlayer-node browser-bridge` with the same arguments
//! when the node asked for it ([`BRIDGE_ENV`]). The bridge listens on a loopback port of its own, puts that address in
//! the connect page's in place of the relay's, opens the page in the browser, and then passes every message between
//! the extension and the relay unchanged, adding two commands of its own to the extension:
//!
//! - after each `chrome.debugger.attach` that succeeded, `Emulation.setFocusEmulationEnabled` for that tab, and, only
//!   when the tool's settings ask for it ([`HIDE_PASSWORD_MANAGERS_ENV`]), a script ([`QUIET_AUTOFILL`]) that keeps
//!   password managers' menus out of the tab's form fields: Chrome takes the debugger away from a tab the moment
//!   another extension puts a frame in it (1Password's menu on a name or email field), and Playwright then reports
//!   the tab closed although it's still open. It's off by default: people sign in in the tabs agents open, and their
//!   password manager must work there;
//! - `Page.bringToFront` for the tab that receives a command carrying a focus marker ([`marker`]): the node's
//!   `browser_focus` tool makes Playwright evaluate a string with the marker in the session's current tab, which is
//!   how the bridge learns which tab that is. A marker is a number and a proof made from it with a key only the node
//!   and the bridge hold ([`KEY_ENV`]); each number counts once, so a page or a caller that reads a marker (the
//!   evaluation runs in the page) can do nothing with it. The bridge rewrites the marker's last word to say what
//!   happened, and the node reads that in the evaluation's answer.
//!
//! One bridge per connection: it ends when either side closes. Nothing here is Playwright's code; the messages are
//! the ones its published extension accepts (protocol version 2: `packages/extension/design.md` in
//! microsoft/playwright).

use std::collections::HashMap;
use std::io::Write as _;
use std::process::Stdio;
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// Set by the node for a shared browser: this binary's path. The opener runs it as the bridge.
pub const BRIDGE_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE";
/// The connection's focus key: what the proof in each marker is made with. It never leaves the node and the bridge.
pub const KEY_ENV: &str = "FLEETLAYER_BROWSER_FOCUS_KEY";
/// A file the bridge appends what it did to (Playwright starts it with no output of its own).
pub const LOG_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE_LOG";
/// A file the bridge writes once the extension has connected through it: how the node knows the connection didn't go
/// around the bridge.
pub const READY_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE_READY";
/// A file the bridge appends a line to whenever Chrome takes the debugger away from a tab or a tab closes
/// ([`Note`]): how the node tells a tab taken away from the agent from one that was closed, or whose debugging the
/// person cancelled, when Playwright says only that the page has gone.
pub const EVENTS_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE_EVENTS";
/// The browser to open the connect page in: an app bundle (`…/Google Chrome Beta.app`) or a program. Default on
/// macOS: Google Chrome. Needed everywhere else.
pub const CHROME_ENV: &str = "FLEETLAYER_CHROME";
/// `1` (or `true`) in the browser tool's `env:` hides password managers' menus in agents' tabs ([`QUIET_AUTOFILL`]),
/// so an agent filling a form never loses its tab to one. Off by default: the person can't fill from their password
/// manager in those tabs while it's on.
pub const HIDE_PASSWORD_MANAGERS_ENV: &str = "FLEETLAYER_BROWSER_HIDE_PASSWORD_MANAGERS";

/// How long the extension has to connect after the page is opened, when it connects by itself (with a token).
/// Playwright gives up after 30 seconds. Without a token the person approves the connection on the page, and
/// Playwright waits as long as that takes: so does the bridge, for as long as Playwright's relay is there.
const CONNECT: Duration = Duration::from_secs(60);
/// How long a connection to the bridge's port has to finish its handshake.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// How long a command waits for the tab to come to the front before it goes on as `refused`.
const FOCUS: Duration = Duration::from_secs(5);
/// The bridge's own command ids start here, far above the relay's (which count from 1) and exact in JavaScript.
const OWN_IDS: u64 = 9_000_000_000_000_000;

const MARK: &str = "fleetlayer-focus:";

/// Run in every document of an attached tab, in a world of its own (the page's scripts can't see it): every form field
/// gets the attributes password managers read as "don't offer to fill here". Their menu is a frame from their own
/// extension, and Chrome detaches the debugger from any tab with another extension's frame in it (`target_closed`):
/// the agent's tab would be lost a moment after it typed in a name or email field. 1Password's attribute is the one
/// tested (`data-1p-ignore`); LastPass's and Bitwarden's are what their documentation names. Fields are marked as
/// they're added, before anything can focus them, and marked again if the page changes or removes an attribute (a
/// page's own `data-lpignore="false"` doesn't win). Fields in another site's frame or in a shadow root aren't reached.
pub const QUIET_AUTOFILL: &str = r#"(() => {
  if (globalThis.__fleetlayerQuietAutofill) return;
  globalThis.__fleetlayerQuietAutofill = true;
  const marks = [["data-1p-ignore", ""], ["data-lpignore", "true"], ["data-bwignore", ""]];
  const fields = "input, textarea, select";
  const mark = el => {
    for (const [k, v] of marks) if (el.getAttribute(k) !== v) el.setAttribute(k, v);
  };
  const within = node => {
    if (node.nodeType !== 1) return;
    if (node.matches(fields)) mark(node);
    node.querySelectorAll(fields).forEach(mark);
  };
  new MutationObserver(records => {
    for (const r of records) {
      if (r.type === "attributes") { if (r.target.matches(fields)) mark(r.target); }
      else r.addedNodes.forEach(within);
    }
  }).observe(document, { childList: true, subtree: true, attributes: true, attributeFilter: marks.map(m => m[0]) });
  if (document.documentElement) within(document.documentElement);
})();"#;

/// What the bridge writes to [`EVENTS_ENV`]'s file, one a line after the time in Unix seconds.
#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    /// Chrome took the debugger away from the tab, with its reason (`target_closed`, `canceled_by_user`).
    Detached { tab: i64, reason: String },
    /// The tab closed.
    Removed { tab: i64 },
}

impl Note {
    pub fn line(&self, at: u64) -> String {
        match self {
            Note::Detached { tab, reason } => format!("{at} detached {tab} {reason}"),
            Note::Removed { tab } => format!("{at} removed {tab}"),
        }
    }

    /// A line as [`Note::line`] wrote it, with its time.
    pub fn parse(line: &str) -> Option<(u64, Note)> {
        let mut w = line.split_whitespace();
        let at = w.next()?.parse().ok()?;
        let note = match (w.next()?, w.next()?.parse().ok()?) {
            ("detached", tab) => Note::Detached { tab, reason: w.next()?.to_string() },
            ("removed", tab) => Note::Removed { tab },
            _ => return None,
        };
        Some((at, note))
    }
}

/// The two events the bridge reads. Only messages that name one (quoted, as JSON writes a string) are parsed, and only
/// one whose top-level `method` is it counts: a page's console text that mentions it is inside `params`.
const ON_DETACH: &str = "chrome.debugger.onDetach";
const ON_REMOVED: &str = "chrome.tabs.onRemoved";

/// An event from the extension, as far as the bridge reads it.
#[derive(Deserialize)]
struct Event {
    method: String,
    #[serde(default)]
    params: Vec<Value>,
}

/// The event's parameters, if `text` is the extension's `method` event.
fn event(text: &str, method: &str) -> Option<Vec<Value>> {
    if !text.contains(&format!("\"{method}\"")) {
        return None;
    }
    serde_json::from_str::<Event>(text).ok().filter(|e| e.method == method).map(|e| e.params)
}

/// What the node has Playwright evaluate for its `n`th request, and what comes back:
/// `fleetlayer-focus:<n>-<proof>:<state>`.
pub fn marker(key: &str, n: u64, state: &str) -> String {
    format!("{MARK}{n}-{}:{state}", proof(key, n))
}

/// 32 hex characters only the key's holders can make for `n`.
fn proof(key: &str, n: u64) -> String {
    let inner = Sha256::digest(format!("{key}:{n}"));
    let outer = Sha256::digest(format!("{key}:{}", hex::encode(inner)));
    hex::encode(outer)[..32].to_string()
}

/// As the node sends it.
pub const PENDING: &str = "pending";
/// Like [`PENDING`], and the browser's app comes in front of the other apps too.
pub const WINDOW: &str = "pending-window";
/// The tab was brought to the front.
pub const FOCUSED: &str = "focused";
/// Like [`FOCUSED`] (it begins with it), and the browser's app was asked to come in front of the other apps.
pub const RAISED: &str = "focused-window";
/// The browser refused, or didn't answer in time.
pub const REFUSED: &str = "refused";

/// A random focus key: 32 hex characters.
pub fn new_key() -> std::io::Result<String> {
    use std::io::Read as _;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(hex::encode(b))
}

/// What to send on after one message: to the extension, and to the relay, each in order.
#[derive(Debug, Default, PartialEq)]
pub struct Out {
    pub extension: Vec<String>,
    pub relay: Vec<String>,
}

enum Own {
    Emulate {
        tab: i64,
    },
    QuietAutofill {
        tab: i64,
    },
    /// Where a tab just attached is: the extension's answer to the relay's attach is held until it's known, so no
    /// command reaches a tab on one of the fleet's own pages before the guard knows it is.
    Inspect {
        tab: i64,
        held: String,
    },
    /// One of the guard's own commands (interception, a refused request failed).
    Guard {
        tab: i64,
        method: &'static str,
    },
    /// The relay's command that carried marker `n`, held until the tab has come to the front.
    Focus {
        held: String,
        n: u64,
        /// Bring the browser's app in front of the others as well.
        window: bool,
        since: Instant,
    },
}

/// The bridge's bookkeeping, apart from the sockets: which messages pass, and which it adds.
pub struct Bridge {
    key: Option<String>,
    /// The highest marker number acted on: each counts once, and only upwards.
    last: u64,
    next: u64,
    /// `chrome.debugger.attach` commands not answered yet: command id to tab id.
    attaching: HashMap<u64, i64>,
    own: HashMap<u64, Own>,
    /// What happened, for the log: never a message's text (it can hold the token or page content).
    pub events: Vec<String>,
    /// Detaches and closed tabs, for the node ([`EVENTS_ENV`]).
    pub notes: Vec<Note>,
    /// Tabs this connection attached: the only ones its notes are about. (The extension sends a tab's events only to
    /// the connection that owns it; this keeps it so if that ever changes.)
    attached: std::collections::BTreeSet<i64>,
    /// A tab came to the front, and its marker asked for the browser's app to come in front of the others too.
    pub raise: bool,
    /// Whether there's a way to do that here ([`raise`]).
    pub can_raise: bool,
    /// The fleet's own pages, out of the agents' reach (`browser_guard.rs`).
    pub guard: crate::browser_guard::Guard,
    /// Whether attached tabs get [`QUIET_AUTOFILL`] ([`HIDE_PASSWORD_MANAGERS_ENV`]). Off by default.
    pub hide_password_managers: bool,
}

#[derive(Deserialize)]
struct Head {
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    error: Option<serde::de::IgnoredAny>,
}

impl Bridge {
    pub fn new(key: Option<String>) -> Self {
        Self {
            key: key.filter(|k| !k.is_empty()),
            last: 0,
            next: OWN_IDS,
            attaching: HashMap::new(),
            own: HashMap::new(),
            events: vec![],
            notes: vec![],
            attached: Default::default(),
            raise: false,
            can_raise: false,
            guard: Default::default(),
            hide_password_managers: false,
        }
    }

    fn own_to(&mut self, what: Own, to: Value, method: &str, params: Value) -> String {
        self.next += 1;
        self.own.insert(self.next, what);
        json!({"id": self.next, "method": "chrome.debugger.sendCommand", "params": [to, method, params]}).to_string()
    }

    fn guard_commands(&mut self, tab: i64, commands: Vec<crate::browser_guard::Command>) -> Vec<String> {
        commands
            .into_iter()
            .map(|c| self.own_to(Own::Guard { tab, method: c.method }, c.to, c.method, c.params))
            .collect()
    }

    fn own(&mut self, what: Own, tab: i64, method: &str, params: Value) -> String {
        self.next += 1;
        self.own.insert(self.next, what);
        json!({"id": self.next, "method": "chrome.debugger.sendCommand", "params": [{"tabId": tab}, method, params]})
            .to_string()
    }

    /// The number of a pending marker in `text` that this connection's key made and that hasn't counted yet.
    /// The number of a marker not acted on yet, and whether it asks for the browser's window too.
    fn marked(&self, text: &str) -> Option<(u64, bool)> {
        let key = self.key.as_deref()?;
        let mut rest = text;
        while let Some(at) = rest.find(MARK) {
            rest = &rest[at + MARK.len()..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if let Ok(n) = rest[..digits].parse::<u64>()
                && n > self.last
                && let Some(state) =
                    rest[digits..].strip_prefix('-').and_then(|r| r.strip_prefix(proof(key, n).as_str()))
                && state.starts_with(&format!(":{PENDING}"))
            {
                return Some((n, state.starts_with(&format!(":{WINDOW}"))));
            }
        }
        None
    }

    /// A message from Playwright's relay, on its way to the extension.
    pub fn on_relay(&mut self, text: String) -> Out {
        let mut out = Out::default();
        let text = if self.guard.reads_relay(&text)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
        {
            match self.guard.on_relay(&v, text) {
                crate::browser_guard::FromRelay::Pass(t) => t,
                crate::browser_guard::FromRelay::Refuse(answer) => {
                    self.events.push("refused a command for one of the fleet's own pages".into());
                    out.relay.push(answer);
                    return out;
                }
            }
        } else {
            text
        };
        let marked = self.marked(&text);
        // Only two commands matter; the rest pass without being read.
        if marked.is_none() && !text.contains("chrome.debugger.attach") {
            out.extension.push(text);
            return out;
        }
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            out.extension.push(text);
            return out;
        };
        let tab = v["params"][0]["tabId"].as_i64();
        match (v["method"].as_str(), v["id"].as_u64(), tab, marked) {
            (Some("chrome.debugger.attach"), Some(id), Some(tab), _) => {
                self.attaching.insert(id, tab);
                out.extension.push(text);
            }
            (Some("chrome.debugger.sendCommand"), _, Some(tab), Some((n, window))) => {
                self.last = n;
                self.events.push(format!("asked to bring tab {tab} to the front"));
                let what = Own::Focus { held: text, n, window, since: Instant::now() };
                let own = self.own(what, tab, "Page.bringToFront", json!({}));
                out.extension.push(own);
            }
            _ => out.extension.push(text),
        }
        out
    }

    /// A message from the extension, on its way to Playwright's relay.
    pub fn on_extension(&mut self, text: String) -> Out {
        let mut out = Out::default();
        if self.guard.reads_extension(&text)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
        {
            let tab = v["params"][0]["tabId"].as_i64().unwrap_or_default();
            let said = self.guard.on_event(&v);
            if let Some(l) = said.log {
                self.events.push(l);
            }
            let own = self.guard_commands(tab, said.commands);
            out.extension.extend(own);
            if !said.pass {
                return out;
            }
        }
        if let Some(params) = event(&text, ON_DETACH) {
            if let Some(tab) = params.first().and_then(|p| p["tabId"].as_i64()) {
                self.guard.forget(tab);
            }
            self.detached(&params);
        } else if let Some(params) = event(&text, ON_REMOVED)
            && let Some(tab) = params.first().and_then(Value::as_i64)
        {
            self.guard.forget(tab);
            if self.attached.remove(&tab) {
                self.notes.push(Note::Removed { tab });
            }
        }
        if self.attaching.is_empty() && self.own.is_empty() {
            out.relay.push(text);
            return out;
        }
        let Ok(head) = serde_json::from_str::<Head>(&text) else {
            out.relay.push(text);
            return out;
        };
        let Some(id) = head.id else {
            out.relay.push(text);
            return out;
        };
        let failed = head.error.is_some();
        if let Some(own) = self.own.remove(&id) {
            match own {
                Own::Emulate { tab } if failed => self.events.push(format!("focus emulation failed for tab {tab}")),
                Own::Emulate { .. } => {}
                Own::QuietAutofill { tab } if failed => {
                    self.events.push(format!("couldn't keep password managers' menus out of tab {tab}"))
                }
                Own::QuietAutofill { .. } => {}
                Own::Inspect { tab, held } => {
                    let answer = serde_json::from_str::<Value>(&text).unwrap_or_default();
                    let said = if failed || answer["result"]["targetInfo"]["url"].as_str().is_none() {
                        self.guard.unknown(tab)
                    } else {
                        self.guard.inspected(tab, &answer)
                    };
                    if let Some(l) = said {
                        self.events.push(l);
                    }
                    out.relay.push(held);
                }
                Own::Guard { tab, method } if failed => {
                    self.events.push(format!("the guard's {method} failed for tab {tab}"))
                }
                Own::Guard { .. } => {}
                Own::Focus { held, n, window, .. } => out.extension.push(self.settle(held, n, window, !failed)),
            }
        } else if let Some(tab) = self.attaching.remove(&id) {
            if !failed {
                self.attached.insert(tab);
                // Before the relay hears the tab is attached, so it's on for the tab's first command.
                let params = json!({"enabled": true});
                let own = self.own(Own::Emulate { tab }, tab, "Emulation.setFocusEmulationEnabled", params);
                out.extension.push(own);
                if self.hide_password_managers {
                    let params = json!({"source": QUIET_AUTOFILL, "worldName": "fleetlayer", "runImmediately": true});
                    let own =
                        self.own(Own::QuietAutofill { tab }, tab, "Page.addScriptToEvaluateOnNewDocument", params);
                    out.extension.push(own);
                }
                // The guard: interception on, and the attach answered to the relay only once the guard knows where
                // the tab's page is.
                let mut commands = self.guard.on_attached(tab);
                if let Some(look) = commands.pop() {
                    let own = self.guard_commands(tab, commands);
                    out.extension.extend(own);
                    let own = self.own_to(Own::Inspect { tab, held: text }, look.to, look.method, look.params);
                    out.extension.push(own);
                    return out;
                }
            }
            out.relay.push(text);
        } else {
            out.relay.push(text);
        }
        out
    }

    /// The extension says Chrome took the debugger away from a tab. Logged and noted, because Playwright then calls
    /// the tab closed: with `target_closed` and no `chrome.tabs.onRemoved` after it, the tab is usually still open
    /// (another extension's frame in it). The bridge leaves such a tab where it is, in the session's group: it can't
    /// tell whether the person has taken it over since, so it never closes one.
    fn detached(&mut self, params: &[Value]) {
        let Some(tab) = params.first().and_then(|p| p["tabId"].as_i64()) else { return };
        if !self.attached.contains(&tab) {
            return;
        }
        let reason = params.get(1).and_then(Value::as_str).unwrap_or("none");
        // Chrome's reasons are short words; anything else isn't written down.
        let reason = if reason.len() <= 40 && reason.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            reason
        } else {
            "unusual"
        };
        self.events.push(format!("Chrome detached the debugger from tab {tab} ({reason})"));
        self.notes.push(Note::Detached { tab, reason: reason.into() });
    }

    /// Held commands whose tab didn't come to the front in time go on as `refused`.
    pub fn expire(&mut self, now: Instant) -> Out {
        let late: Vec<u64> = self
            .own
            .iter()
            .filter(|(_, o)| matches!(o, Own::Focus { since, .. } if now.duration_since(*since) >= FOCUS))
            .map(|(id, _)| *id)
            .collect();
        let mut out = Out::default();
        for id in late {
            if let Some(Own::Focus { held, n, window, .. }) = self.own.remove(&id) {
                out.extension.push(self.settle(held, n, window, false));
            }
        }
        out
    }

    fn settle(&mut self, held: String, n: u64, window: bool, focused: bool) -> String {
        let raised = focused && window && self.can_raise;
        self.raise |= raised;
        self.events.push(if focused {
            "brought a tab to the front".into()
        } else {
            "the browser didn't bring the tab to the front".into()
        });
        match &self.key {
            Some(k) => {
                let now = marker(
                    k,
                    n,
                    if raised {
                        RAISED
                    } else if focused {
                        FOCUSED
                    } else {
                        REFUSED
                    },
                );
                // The longer one first: the other is its beginning.
                held.replace(&marker(k, n, WINDOW), &now).replace(&marker(k, n, PENDING), &now)
            }
            None => held,
        }
    }
}

/// The connect page's address with the bridge's address in place of the relay's, the relay's address, and whether
/// the page carries a token (the extension then connects by itself). None when the address isn't a connect page's
/// (no `mcpRelayUrl`), or the relay isn't on this machine.
pub fn reroute(page: &str, port: u16) -> Option<(String, String, bool)> {
    let mut url = reqwest::Url::parse(page).ok()?;
    let pairs: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let relay = pairs.iter().find(|(k, _)| k == "mcpRelayUrl").map(|(_, v)| v.clone())?;
    let parsed = reqwest::Url::parse(&relay).ok()?;
    let host = parsed.host_str()?.trim_matches(['[', ']']);
    if parsed.scheme() != "ws" || !host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        return None;
    }
    let token = pairs.iter().any(|(k, v)| k == "token" && !v.is_empty());
    // The same path: its random part is what lets the extension, and nobody else on this machine, in.
    let own = format!("ws://127.0.0.1:{port}{}", parsed.path());
    url.query_pairs_mut().clear().extend_pairs(
        pairs.iter().map(|(k, v)| (k.as_str(), if k == "mcpRelayUrl" { own.as_str() } else { v.as_str() })),
    );
    Some((url.to_string(), relay, token))
}

/// The command that opens `page` (or just the browser, with none) given the arguments Playwright passed before it
/// (`--profile-directory=…`, `--open-in-background`).
///
/// On macOS the page goes through Launch Services (`open -n … --args`): the short-lived second Chrome it starts hands
/// its arguments to the Chrome that's running and exits, and macOS counts it as Chrome, not as the node, so it asks
/// nothing about other apps' data. `-g` keeps the browser behind whatever is in front.
pub fn opener(chrome: Option<&str>, macos: bool, args: &[String], page: Option<&str>) -> Result<Vec<String>, String> {
    let open = |how: &str, what: &str| -> Vec<String> {
        ["/usr/bin/open", "-g", "-n", how, what, "--args"].map(String::from).to_vec()
    };
    let mut cmd: Vec<String> = match chrome {
        Some(app) if app.trim_end_matches('/').ends_with(".app") => open("-a", app),
        Some(program) => vec![program.into()],
        None if macos => open("-b", "com.google.Chrome"),
        None => return Err(format!("set {CHROME_ENV} to the browser's program: only macOS has a default")),
    };
    cmd.extend(args.iter().cloned());
    cmd.extend(page.map(String::from));
    Ok(cmd)
}

/// The command that brings the browser's app in front of the other apps, for a marker that asks for it. By then
/// `Page.bringToFront` has made the tab the one showing and its window the browser's front window. macOS leaves an app that raises its own window behind the
/// app in use, so Launch Services activates it (seen with Chrome 158 and 159 on macOS 27). None where the browser is
/// a plain program: there the window manager decides.
pub fn raise(chrome: Option<&str>, macos: bool) -> Option<Vec<String>> {
    let open = |how: &str, what: &str| Some(["/usr/bin/open", how, what].map(String::from).to_vec());
    match chrome {
        Some(app) if app.trim_end_matches('/').ends_with(".app") => open("-a", app),
        Some(_) => None,
        None if macos => open("-b", "com.google.Chrome"),
        None => None,
    }
}

/// What the opener's environment tells the bridge.
#[derive(Debug, Default, Clone)]
pub struct Settings {
    /// [`CHROME_ENV`].
    pub chrome: Option<String>,
    /// [`KEY_ENV`].
    pub key: Option<String>,
    /// [`LOG_ENV`].
    pub log: Option<std::path::PathBuf>,
    /// [`READY_ENV`].
    pub ready: Option<std::path::PathBuf>,
    /// [`EVENTS_ENV`].
    pub notes: Option<std::path::PathBuf>,
    /// [`crate::browser_guard::ORIGINS_ENV`]: the origins to refuse. None when the node set none (a bridge started by
    /// hand, or a node from before the guard).
    pub refused: Option<String>,
    /// [`HIDE_PASSWORD_MANAGERS_ENV`].
    pub hide_password_managers: bool,
}

impl Settings {
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self {
            chrome: var(CHROME_ENV),
            key: var(KEY_ENV),
            log: var(LOG_ENV).map(Into::into),
            ready: var(READY_ENV).map(Into::into),
            notes: var(EVENTS_ENV).map(Into::into),
            refused: var(crate::browser_guard::ORIGINS_ENV),
            hide_password_managers: var(HIDE_PASSWORD_MANAGERS_ENV)
                .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")),
        }
    }
}

/// The browser's arguments, one a line on standard input: how the opener passes them, so the connect page's address
/// (which holds the extension's token) isn't in the arguments of a process that lives as long as the connection.
pub fn args_from_stdin() -> Vec<String> {
    std::io::stdin().lines().map_while(Result::ok).filter(|l| !l.is_empty()).collect()
}

fn log(to: Option<&std::path::Path>, line: &str) {
    let line = format!("{} pid {} {line}\n", jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ"), std::process::id());
    match to {
        Some(path) => {
            // Small: a few lines a connection. Start again past 1 MB.
            if std::fs::metadata(path).is_ok_and(|m| m.len() > 1_000_000) {
                let _ = std::fs::remove_file(path);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        None => eprint!("{line}"),
    }
}

fn write_notes(to: Option<&std::path::Path>, notes: impl Iterator<Item = Note>) {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let lines: String = notes.map(|n| n.line(at) + "\n").collect();
    if lines.is_empty() {
        return;
    }
    if let Some(to) = to
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(to)
    {
        let _ = f.write_all(lines.as_bytes());
    }
}

fn spawn(cmd: &[String]) -> std::io::Result<()> {
    std::process::Command::new(&cmd[0])
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

fn limits() -> WebSocketConfig {
    // A screenshot or a file upload travels as one message.
    WebSocketConfig::default().max_message_size(Some(1 << 30)).max_frame_size(Some(1 << 30))
}

/// `fleetlayer-node browser-bridge`, run by the Chrome opener with the browser's arguments and then the connect page.
pub async fn run(args: Vec<String>, settings: Settings) -> anyhow::Result<()> {
    let to = settings.log.clone();
    let result = bridge(args, settings).await;
    if let Err(e) = &result {
        log(to.as_deref(), &format!("failed: {e:#}"));
    }
    result
}

type Socket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// The extension's connection to the bridge's port. Each connection gets its own handshake, with a time limit, so one
/// that says nothing doesn't keep the extension out; anything asking for another path isn't the extension.
async fn accept(listener: tokio::net::TcpListener, path: String, relay: String, token: bool) -> anyhow::Result<Socket> {
    let (found_tx, mut found) = tokio::sync::mpsc::channel::<Socket>(1);
    let started = Instant::now();
    let mut probe = tokio::time::interval(Duration::from_secs(10));
    let relay_at = reqwest::Url::parse(&relay)?;
    let relay_at = (
        relay_at.host_str().unwrap_or("127.0.0.1").trim_matches(['[', ']']).to_string(),
        relay_at.port().unwrap_or(80),
    );
    loop {
        tokio::select! {
            Some(ws) = found.recv() => return Ok(ws),
            c = listener.accept() => {
                let (tcp, _) = c?;
                let (path, found_tx) = (path.clone(), found_tx.clone());
                tokio::spawn(async move {
                    // The type tungstenite's handshake callback takes.
                    #[allow(clippy::result_large_err)]
                    let check = move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                        if req.uri().path() == path {
                            Ok(resp)
                        } else {
                            let mut no = ErrorResponse::new(None);
                            *no.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::NOT_FOUND;
                            Err(no)
                        }
                    };
                    let shake = tokio_tungstenite::accept_hdr_async_with_config(tcp, check, Some(limits()));
                    if let Ok(Ok(ws)) = tokio::time::timeout(HANDSHAKE, shake).await {
                        let _ = found_tx.send(ws).await;
                    }
                });
            }
            _ = probe.tick() => {
                if token && started.elapsed() >= CONNECT {
                    anyhow::bail!("the extension didn't connect within {}s of opening its page", CONNECT.as_secs());
                }
                // With no token the person approves on the page, whenever they get to it: wait while Playwright does.
                if !token && tokio::net::TcpStream::connect((relay_at.0.as_str(), relay_at.1)).await.is_err() {
                    anyhow::bail!("Playwright stopped waiting before the connection was approved");
                }
            }
        }
    }
}

async fn bridge(mut args: Vec<String>, settings: Settings) -> anyhow::Result<()> {
    let Settings { chrome, key, log: to, ready, notes, refused, hide_password_managers } = settings;
    let log = |line: &str| log(to.as_deref(), line);
    let macos = cfg!(target_os = "macos");
    // The address comes last; with none (only switches), just bring the browser up.
    let page = if args.last().is_some_and(|a| !a.starts_with('-')) { args.pop() } else { None };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let Some((page, relay, token)) = page.as_deref().and_then(|p| reroute(p, port)) else {
        // Not a connect page: open what was asked, as the opener did before there was a bridge.
        let cmd = opener(chrome.as_deref(), macos, &args, page.as_deref()).map_err(anyhow::Error::msg)?;
        spawn(&cmd)?;
        return Ok(());
    };
    let path = reqwest::Url::parse(&relay)?.path().to_string();
    let cmd = opener(chrome.as_deref(), macos, &args, Some(&page)).map_err(anyhow::Error::msg)?;
    spawn(&cmd).map_err(|e| anyhow::anyhow!("starting {}: {e}", cmd[0]))?;
    log(&format!("opened the connect page with {} ({} arguments before it)", cmd[0], args.len()));

    let extension = accept(listener, path, relay.clone(), token).await?;
    let (relay_ws, _) = tokio_tungstenite::connect_async_with_config(relay.as_str(), Some(limits()), true)
        .await
        .map_err(|e| anyhow::anyhow!("connecting to Playwright's relay: {e}"))?;
    // Before anything passes: the node looks for this when the server's first call has worked.
    if let Some(ready) = &ready {
        std::fs::write(ready, "").map_err(|e| anyhow::anyhow!("writing {}: {e}", ready.display()))?;
    }
    log("the extension is connected");

    let mut state = Bridge::new(key);
    state.hide_password_managers = hide_password_managers;
    log(if hide_password_managers {
        "hiding password managers' menus in agents' tabs"
    } else {
        "password managers work in agents' tabs"
    });
    state.can_raise = raise(chrome.as_deref(), macos).is_some();
    state.guard = crate::browser_guard::Guard::from_env_value(refused.as_deref().unwrap_or_default());
    if state.guard.active() {
        log(&format!("refusing the fleet's own pages: {}", state.guard.origins().join(" ")));
    } else {
        log("the node named none of the fleet's own pages to refuse");
    }
    let (mut ext_tx, mut ext_rx) = extension.split();
    let (mut relay_tx, mut relay_rx) = relay_ws.split();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // Why it ended, and the close message to pass on to the other side (its reason is what Playwright reports).
    let (why, to_extension, to_relay) = loop {
        let out = tokio::select! {
            m = relay_rx.next() => match m {
                Some(Ok(Message::Text(t))) => state.on_relay(t.as_str().to_string()),
                Some(Ok(m @ Message::Binary(_))) => {
                    if ext_tx.send(m).await.is_err() { break ("the extension went away", None, None) }
                    continue;
                }
                Some(Ok(Message::Close(frame))) => break ("Playwright closed the connection", Some(frame), None),
                None => break ("Playwright closed the connection", Some(None), None),
                Some(Ok(_)) => continue,
                Some(Err(_)) => break ("the connection to Playwright failed", Some(None), None),
            },
            m = ext_rx.next() => match m {
                Some(Ok(Message::Text(t))) => state.on_extension(t.as_str().to_string()),
                Some(Ok(m @ Message::Binary(_))) => {
                    if relay_tx.send(m).await.is_err() { break ("Playwright went away", None, None) }
                    continue;
                }
                Some(Ok(Message::Close(frame))) => break ("the extension closed the connection", None, Some(frame)),
                None => break ("the extension closed the connection", None, Some(None)),
                Some(Ok(_)) => continue,
                Some(Err(_)) => break ("the connection to the extension failed", None, Some(None)),
            },
            _ = tick.tick() => state.expire(Instant::now()),
        };
        for e in state.events.drain(..) {
            log(&e);
        }
        // Before the message that carries the event goes on to Playwright: the node reads this file when Playwright
        // says the page has gone.
        write_notes(notes.as_deref(), state.notes.drain(..));
        if std::mem::take(&mut state.raise)
            && let Some(cmd) = raise(chrome.as_deref(), macos)
            && let Err(e) = spawn(&cmd)
        {
            log(&format!("couldn't bring the browser in front of the other apps ({}): {e}", cmd[0]));
        }
        let mut gone = None;
        for m in out.extension {
            if ext_tx.send(Message::Text(m.into())).await.is_err() {
                gone = Some("the extension went away");
            }
        }
        for m in out.relay {
            if relay_tx.send(Message::Text(m.into())).await.is_err() {
                gone = Some("Playwright went away");
            }
        }
        if let Some(why) = gone {
            break (why, None, None);
        }
    };
    log(&format!("closing: {why}"));
    // The node reads the notes only while the connection lasts.
    if let Some(notes) = &notes {
        let _ = std::fs::remove_file(notes);
    }
    for e in state.events.drain(..) {
        log(&e);
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        match to_extension {
            Some(frame) => drop(ext_tx.send(Message::Close(frame)).await),
            None => drop(ext_tx.close().await),
        }
        match to_relay {
            Some(frame) => drop(relay_tx.send(Message::Close(frame)).await),
            None => drop(relay_tx.close().await),
        }
    })
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attach(id: u64, tab: i64) -> String {
        json!({"id": id, "method": "chrome.debugger.attach", "params": [{"tabId": tab}, "1.3"]}).to_string()
    }

    fn command(id: u64, tab: i64, method: &str, params: Value) -> String {
        json!({"id": id, "method": "chrome.debugger.sendCommand", "params": [{"tabId": tab}, method, params]})
            .to_string()
    }

    fn sent(out: &Out) -> Vec<Value> {
        out.extension.iter().map(|m| serde_json::from_str(m).unwrap()).collect()
    }

    /// The guard in the bridge: an attached tab gets interception, and the relay hears it's attached only once the
    /// guard knows where its page is; a command to go to one of the fleet's own pages is answered by the bridge.
    #[test]
    fn the_guard_holds_an_attach_until_it_knows_the_page_and_refuses_the_fleets_pages() {
        let mut b = Bridge::new(None);
        b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
        let _ = b.on_relay(attach(1, 7));
        let out = b.on_extension(json!({"id": 1, "result": {}}).to_string());
        let own = sent(&out);
        assert!(out.relay.is_empty(), "held: {out:?}");
        let methods: Vec<&str> = own.iter().map(|m| m["params"][1].as_str().unwrap()).collect();
        assert!(methods.contains(&"Fetch.enable") && methods.contains(&"Target.getTargetInfo"), "{methods:?}");
        let look = own.iter().find(|m| m["params"][1] == "Target.getTargetInfo").unwrap()["id"].clone();
        let out = b.on_extension(
            json!({"id": look, "result": {"targetInfo": {"url": "https://dash.example/access"}}}).to_string(),
        );
        assert_eq!(out.relay, vec![json!({"id": 1, "result": {}}).to_string()], "the attach goes on now");
        // The tab is on the dashboard: no script runs there.
        let out = b.on_relay(command(2, 7, "Runtime.callFunctionOn", json!({})));
        assert!(out.extension.is_empty());
        let answer: Value = serde_json::from_str(&out.relay[0]).unwrap();
        assert_eq!(answer["id"], 2);
        assert!(answer["error"].as_str().unwrap().contains("Fleetlayer refused this"));
        // A request to it from anywhere fails, and Playwright never hears of it.
        let paused = json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Fetch.requestPaused",
            {"requestId": "r", "request": {"url": "https://dash.example/_/approvals/ap_1"}}]});
        let out = b.on_extension(paused.to_string());
        assert!(out.relay.is_empty());
        assert_eq!(sent(&out)[0]["params"][1], "Fetch.failRequest");
        // Unread traffic still passes untouched.
        let other = command(3, 8, "Page.enable", json!({}));
        assert_eq!(b.on_relay(other.clone()).extension, vec![other]);
    }

    #[test]
    fn with_hiding_on_every_attached_tab_gets_focus_emulation_and_quiet_autofill_before_the_relay_hears_its_attached() {
        let mut b = Bridge::new(Some("k".into()));
        b.hide_password_managers = true;
        let a = attach(1, 7);
        assert_eq!(b.on_relay(a.clone()), Out { extension: vec![a], relay: vec![] });
        // Other traffic passes as it came, events included.
        let event =
            r#"{"method":"chrome.debugger.onEvent","params":[{"tabId":7},"Page.frameNavigated",{}]}"#.to_string();
        assert_eq!(b.on_extension(event.clone()), Out { extension: vec![], relay: vec![event] });
        let ok = r#"{"id":1,"result":{}}"#.to_string();
        let out = b.on_extension(ok.clone());
        assert_eq!(out.relay, vec![ok]);
        let own = sent(&out);
        assert_eq!(own.len(), 2);
        assert_eq!(own[0]["method"], "chrome.debugger.sendCommand");
        assert_eq!(own[0]["params"], json!([{"tabId": 7}, "Emulation.setFocusEmulationEnabled", {"enabled": true}]));
        assert_eq!(own[1]["params"][1], "Page.addScriptToEvaluateOnNewDocument");
        let script = &own[1]["params"][2];
        assert_eq!(script["source"], QUIET_AUTOFILL);
        assert_eq!(script["runImmediately"], true, "the page that's already there gets it too");
        assert_eq!(script["worldName"], "fleetlayer", "out of the page's own scripts' reach");
        for own in &own {
            let id = own["id"].as_u64().unwrap();
            assert!(id > OWN_IDS, "an id the relay never uses");
            // Its answer is the bridge's own: the relay never sees it.
            assert_eq!(b.on_extension(json!({"id": id, "result": {}}).to_string()), Out::default());
        }
        assert!(b.events.is_empty());
    }

    #[test]
    fn by_default_password_managers_work_in_agents_tabs() {
        let mut b = Bridge::new(Some("k".into()));
        b.on_relay(attach(1, 7));
        let out = b.on_extension(r#"{"id":1,"result":{}}"#.to_string());
        let own = sent(&out);
        assert!(
            own.iter().all(|c| c["params"][1] != "Page.addScriptToEvaluateOnNewDocument"),
            "no script hides the person's password manager: {own:?}"
        );
        assert!(own.iter().any(|c| c["params"][1] == "Emulation.setFocusEmulationEnabled"));
        assert!(!Settings::default().hide_password_managers);
    }

    #[test]
    fn the_script_marks_the_fields_password_managers_skip() {
        for attribute in ["data-1p-ignore", "data-lpignore", "data-bwignore"] {
            assert!(QUIET_AUTOFILL.contains(attribute), "{attribute}");
        }
        // Fields added later are marked as they're added, not only those there at the start.
        assert!(QUIET_AUTOFILL.contains("MutationObserver") && QUIET_AUTOFILL.contains("subtree: true"));
    }

    fn detach(tab: i64, reason: &str) -> String {
        json!({"method": "chrome.debugger.onDetach", "params": [{"tabId": tab}, reason]}).to_string()
    }

    /// A bridge that has attached tab 7.
    fn attached_to_7() -> Bridge {
        let mut b = Bridge::new(None);
        b.on_relay(attach(1, 7));
        b.on_extension(r#"{"id":1,"result":{}}"#.to_string());
        b
    }

    #[test]
    fn a_detached_debugger_is_logged_noted_and_passes_on() {
        let mut b = attached_to_7();
        // As the extension writes it: `JSON.stringify({method, params})` in its channel.ts.
        let event = r#"{"method":"chrome.debugger.onDetach","params":[{"tabId":7},"target_closed"]}"#.to_string();
        assert_eq!(b.on_extension(event.clone()), Out { extension: vec![], relay: vec![event] });
        assert_eq!(b.events, ["Chrome detached the debugger from tab 7 (target_closed)"]);
        assert_eq!(b.notes, [Note::Detached { tab: 7, reason: "target_closed".into() }]);
        // Another key order, spaces, or a reason that isn't one of Chrome's short words (not written down).
        b.events.clear();
        b.notes.clear();
        b.on_extension(
            r#"{ "params": [ {"tabId": 7}, "x y <page text>" ], "method": "chrome.debugger.onDetach" }"#.into(),
        );
        assert_eq!(b.events, ["Chrome detached the debugger from tab 7 (unusual)"]);
        assert_eq!(b.notes, [Note::Detached { tab: 7, reason: "unusual".into() }]);
        // A page's text that merely mentions it is no event.
        b.events.clear();
        b.notes.clear();
        let mention = r#"{"method":"chrome.debugger.onEvent","params":[{"tabId":7},"Runtime.consoleAPICalled",{"args":[{"value":"{\"method\":\"chrome.debugger.onDetach\",\"params\":[{\"tabId\":7},\"target_closed\"]}"}]}]}"#;
        b.on_extension(mention.to_string());
        assert!(b.events.is_empty() && b.notes.is_empty());
        // The tab closes, as the extension writes it.
        b.on_extension(
            r#"{"method":"chrome.tabs.onRemoved","params":[7,{"windowId":1,"isWindowClosing":false}]}"#.into(),
        );
        assert_eq!(b.notes, [Note::Removed { tab: 7 }]);
    }

    #[test]
    fn notes_are_only_about_tabs_this_connection_attached_and_nothing_is_closed() {
        let mut b = attached_to_7();
        b.on_extension(detach(9, "target_closed"));
        b.on_extension(r#"{"method":"chrome.tabs.onRemoved","params":[9,{}]}"#.into());
        assert!(b.notes.is_empty() && b.events.is_empty(), "{:?}", b.notes);
        // A tab whose attach failed isn't this connection's either.
        b.on_relay(attach(2, 10));
        b.on_extension(r#"{"id":2,"error":"Tab 10 is not owned by this client"}"#.into());
        b.on_extension(detach(10, "target_closed"));
        assert!(b.notes.is_empty());
        // A tab taken away is noted and left alone: the bridge never sends a command of its own for it.
        let out = b.on_extension(detach(7, "target_closed"));
        assert!(out.extension.is_empty());
        assert_eq!(b.notes.len(), 1);
    }

    #[test]
    fn notes_read_back_as_written() {
        for n in [Note::Detached { tab: 7, reason: "canceled_by_user".into() }, Note::Removed { tab: -1 }] {
            assert_eq!(Note::parse(&n.line(1_796_000_000)), Some((1_796_000_000, n)));
        }
        assert_eq!(Note::parse("1 detached x target_closed"), None);
        assert_eq!(Note::parse("1 opened 7"), None);
    }

    #[test]
    fn a_failed_quiet_autofill_is_logged_and_the_attach_still_goes_through() {
        let mut b = Bridge::new(None);
        b.hide_password_managers = true;
        b.on_relay(attach(1, 7));
        let ok = r#"{"id":1,"result":{}}"#.to_string();
        let out = b.on_extension(ok.clone());
        assert_eq!(out.relay, vec![ok]);
        let quiet = sent(&out)[1]["id"].as_u64().unwrap();
        let refused = json!({"id": quiet, "error": "Page.addScriptToEvaluateOnNewDocument is not allowed"});
        assert_eq!(b.on_extension(refused.to_string()), Out::default(), "the relay never sees it");
        assert_eq!(b.events, ["couldn't keep password managers' menus out of tab 7"]);
    }

    /// The script itself, in a real Chrome: fields there at the start, added later, nested, and a page that turns an
    /// attribute off are all marked, and nothing throws. Chrome runs it here in the page's own world (in use, Playwright's
    /// tab runs it in an isolated one, which sees the same document). Skipped where there's no Chrome, except in CI.
    #[test]
    fn the_script_marks_every_field_in_a_real_browser() {
        let names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].map(String::from);
        let chrome = std::env::var("FLEETLAYER_TEST_CHROME")
            .into_iter()
            .chain(names)
            .find(|name| std::process::Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success()));
        let Some(chrome) = chrome else {
            assert!(std::env::var_os("CI").is_none(), "CI has Chrome: the script must be tried in it");
            eprintln!("no Chrome here: the script isn't tried in a browser");
            return;
        };
        let page = format!(
            r#"<!doctype html><html><body><form><input id="a"><select id="b"></select></form>
<script>{QUIET_AUTOFILL}</script>
<script>
  const out = [];
  window.onerror = (m) => out.push("error " + m);
  const marked = el => el.getAttribute("data-1p-ignore") === "" && el.getAttribute("data-lpignore") === "true"
    && el.hasAttribute("data-bwignore");
  out.push("start " + marked(document.getElementById("a")) + " " + marked(document.getElementById("b")));
  const div = document.createElement("div");
  div.innerHTML = '<p><textarea id="c"></textarea><input id="d" type="email"></p>';
  document.body.append(div);
  const e = document.createElement("input");
  e.setAttribute("data-lpignore", "false");
  document.body.append(e);
  setTimeout(() => {{
    out.push("added " + marked(document.getElementById("c")) + " " + marked(document.getElementById("d")) + " " + marked(e));
    document.getElementById("a").setAttribute("data-lpignore", "false");
    document.getElementById("a").removeAttribute("data-1p-ignore");
    setTimeout(() => {{
      out.push("changed " + marked(document.getElementById("a")));
      document.title = "RESULT[" + out.join("|") + "]";
    }}, 10);
  }}, 10);
</script></body></html>"#
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("page.html");
        std::fs::write(&file, page).unwrap();
        let out = std::process::Command::new(&chrome)
            .args(["--headless=new", "--no-sandbox", "--disable-gpu", "--virtual-time-budget=5000"])
            .arg(format!("--user-data-dir={}", dir.path().join("profile").display()))
            .arg("--dump-dom")
            .arg(format!("file://{}", file.display()))
            .output()
            .unwrap();
        let dom = String::from_utf8_lossy(&out.stdout);
        let result = dom.split("RESULT[").nth(1).and_then(|r| r.split(']').next()).unwrap_or_default();
        assert_eq!(result, "start true true|added true true true|changed true", "{dom}");
    }

    #[test]
    fn a_tab_that_couldnt_be_attached_gets_nothing() {
        let mut b = Bridge::new(None);
        b.on_relay(attach(3, 9));
        let refused = r#"{"id":3,"error":"Tab 9 is not owned by this client"}"#.to_string();
        assert_eq!(b.on_extension(refused.clone()), Out { extension: vec![], relay: vec![refused] });
    }

    fn eval(id: u64, text: &str) -> String {
        command(id, 7, "Runtime.evaluate", json!({"expression": format!("'{text}'")}))
    }

    fn expression(out: &Out) -> String {
        sent(out)[0]["params"][2]["expression"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_marker_brings_its_tab_to_the_front_and_says_so() {
        let mut b = Bridge::new(Some("secret".into()));
        let out = b.on_relay(eval(40, &marker("secret", 1, PENDING)));
        let own = sent(&out);
        assert_eq!(own.len(), 1, "the command waits; only the bridge's own goes out");
        assert_eq!(own[0]["params"], json!([{"tabId": 7}, "Page.bringToFront", {}]));
        let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
        assert!(out.relay.is_empty());
        assert_eq!(sent(&out)[0]["id"], 40);
        assert_eq!(expression(&out), format!("'{}'", marker("secret", 1, FOCUSED)));
        assert!(!marker("secret", 1, PENDING).contains("secret"), "the key isn't in what the page evaluates");
    }

    #[test]
    fn a_refusal_or_no_answer_goes_on_as_refused() {
        let mut b = Bridge::new(Some("secret".into()));
        let own = sent(&b.on_relay(eval(1, &marker("secret", 1, PENDING))));
        let out = b.on_extension(json!({"id": own[0]["id"], "error": "No tab"}).to_string());
        assert_eq!(expression(&out), format!("'{}'", marker("secret", 1, REFUSED)));
        // No answer: nothing yet, then refused once the wait is over.
        b.on_relay(eval(2, &marker("secret", 2, PENDING)));
        assert_eq!(b.expire(Instant::now()), Out::default());
        let out = b.expire(Instant::now() + FOCUS);
        assert_eq!(expression(&out), format!("'{}'", marker("secret", 2, REFUSED)));
        assert_eq!(b.expire(Instant::now() + FOCUS), Out::default(), "sent on once");
    }

    #[test]
    fn a_marker_counts_once_and_only_with_this_connections_key() {
        let mut b = Bridge::new(Some("secret".into()));
        let passes = |b: &mut Bridge, text: String| {
            let line = eval(9, &text);
            assert_eq!(b.on_relay(line.clone()), Out { extension: vec![line], relay: vec![] }, "{text}");
        };
        // Made with another key, a made-up proof, or the right proof on another number.
        passes(&mut b, marker("guess", 1, PENDING));
        passes(&mut b, "fleetlayer-focus:1-00000000000000000000000000000000:pending".into());
        passes(&mut b, marker("secret", 1, PENDING).replace("fleetlayer-focus:1-", "fleetlayer-focus:2-"));
        passes(&mut b, "fleetlayer-focus:".into());
        passes(&mut b, "fleetlayer-focus:99999999999999999999999999-x:pending".into());
        // A real one works, and a page or caller that read it can't use it again, nor an older one.
        assert_eq!(sent(&b.on_relay(eval(1, &marker("secret", 5, PENDING))))[0]["params"][1], "Page.bringToFront");
        passes(&mut b, marker("secret", 5, PENDING));
        passes(&mut b, marker("secret", 4, PENDING));
        // A later marker counts even when an unusable one comes first in the same message.
        let both = format!("{} {}", marker("secret", 5, PENDING), marker("secret", 6, PENDING));
        assert_eq!(sent(&b.on_relay(eval(2, &both)))[0]["params"][1], "Page.bringToFront");
        // With no key nothing is a marker, and text that isn't JSON passes untouched.
        let mut none = Bridge::new(None);
        passes(&mut none, marker("secret", 1, PENDING));
        let odd = marker("secret", 7, PENDING);
        assert_eq!(b.on_relay(odd.clone()), Out { extension: vec![odd], relay: vec![] });
    }

    #[test]
    fn the_connect_page_names_the_bridge_and_keeps_everything_else() {
        let page = "chrome-extension://abc/connect.html?mcpRelayUrl=ws%3A%2F%2F%5B%3A%3A1%5D%3A62890%2Fextension%2F7b69&\
                    client=%7B%22name%22%3A%22my+tab%22%7D&protocolVersion=2&tabGroupTitle=my+tab&background=true&token=t0k";
        let (rerouted, relay, token) = reroute(page, 5000).unwrap();
        assert!(token, "the extension connects by itself");
        assert_eq!(relay, "ws://[::1]:62890/extension/7b69");
        let url = reqwest::Url::parse(&rerouted).unwrap();
        let get = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
        assert_eq!(get("mcpRelayUrl"), "ws://127.0.0.1:5000/extension/7b69");
        assert_eq!(get("client"), r#"{"name":"my tab"}"#);
        assert_eq!(get("tabGroupTitle"), "my tab");
        assert_eq!(
            (get("background"), get("token"), get("protocolVersion")),
            ("true".into(), "t0k".into(), "2".into())
        );
        assert!(rerouted.starts_with("chrome-extension://abc/connect.html?"));
        // Not a connect page, or a relay somewhere else: left alone.
        assert_eq!(reroute("https://example.com/", 5000), None);
        assert_eq!(reroute("chrome-extension://abc/connect.html?mcpRelayUrl=ws%3A%2F%2Fexample.com%2Fx", 5000), None);
        assert_eq!(reroute("--no-first-run", 5000), None);
    }

    #[test]
    fn the_page_opens_behind_what_the_person_is_doing() {
        let args = vec!["--profile-directory=Default".to_string(), "--open-in-background".to_string()];
        let s = |v: Vec<String>| v.join(" ");
        assert_eq!(
            s(opener(None, true, &args, Some("chrome-extension://a/connect.html")).unwrap()),
            "/usr/bin/open -g -n -b com.google.Chrome --args --profile-directory=Default --open-in-background \
             chrome-extension://a/connect.html"
        );
        assert_eq!(
            s(opener(Some("/Applications/Google Chrome Beta.app"), true, &[], Some("x")).unwrap()),
            "/usr/bin/open -g -n -a /Applications/Google Chrome Beta.app --args x"
        );
        assert_eq!(
            s(opener(Some("/usr/bin/google-chrome"), false, &args, Some("x")).unwrap()),
            "/usr/bin/google-chrome --profile-directory=Default --open-in-background x"
        );
        assert!(opener(None, false, &args, Some("x")).unwrap_err().contains(CHROME_ENV));
        // No address (only switches): the browser comes up, with no empty argument.
        assert_eq!(
            s(opener(None, true, &["--no-first-run".to_string()], None).unwrap()),
            "/usr/bin/open -g -n -b com.google.Chrome --args --no-first-run"
        );
    }

    /// The whole bridge between a stand-in relay and a stand-in extension, over real sockets.
    #[tokio::test]
    async fn messages_pass_both_ways_between_the_extension_and_the_relay() {
        let dir = tempfile::tempdir().unwrap();
        // The "browser": a script that records the page it was asked to open.
        let opened = dir.path().join("opened");
        let browser = dir.path().join("browser");
        // Installed by a child process, never written by this one: a test thread forking while this process held the
        // file open for writing would leave that descriptor in its child, and running it fails with ETXTBSY.
        let src = dir.path().join("browser.src");
        std::fs::write(
            &src,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do last=$a; done\necho \"$last\" > {}.tmp\nmv {}.tmp {}\n",
                opened.display(),
                opened.display(),
                opened.display()
            ),
        )
        .unwrap();
        assert!(
            std::process::Command::new("install")
                .args(["-m", "755"])
                .arg(&src)
                .arg(&browser)
                .status()
                .unwrap()
                .success()
        );
        // The relay.
        let relay = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let relay_port = relay.local_addr().unwrap().port();
        let page = format!(
            "chrome-extension://abc/connect.html?mcpRelayUrl=ws%3A%2F%2F127.0.0.1%3A{relay_port}%2Fextension%2Fid1&token=t"
        );
        let settings = Settings {
            chrome: Some(browser.display().to_string()),
            key: Some("secret".into()),
            log: Some(dir.path().join("log")),
            ready: Some(dir.path().join("ready")),
            notes: Some(dir.path().join("notes")),
            refused: None,
            hide_password_managers: true,
        };
        let bridge = tokio::spawn(run(vec!["--open-in-background".into(), page], settings));
        // The extension: reads the page's address and connects to the bridge it names.
        let rerouted = loop {
            if let Ok(s) = std::fs::read_to_string(&opened) {
                break s.trim().to_string();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let url = reqwest::Url::parse(&rerouted).unwrap();
        let own = url.query_pairs().find(|(k, _)| k == "mcpRelayUrl").unwrap().1.into_owned();
        assert_ne!(own, format!("ws://127.0.0.1:{relay_port}/extension/id1"));
        // Another path on the bridge's port is turned away.
        assert!(tokio_tungstenite::connect_async(own.replace("/extension/id1", "/other")).await.is_err());
        let (mut ext, _) = tokio_tungstenite::connect_async(own).await.unwrap();
        let (tcp, _) = relay.accept().await.unwrap();
        let mut relay_ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        let text = |m: Option<Result<Message, _>>| -> Value {
            let m: Message = m.unwrap().map_err(|e: tokio_tungstenite::tungstenite::Error| e).unwrap();
            serde_json::from_str(m.to_text().unwrap()).unwrap()
        };
        // Attach: the extension sees it, answers, gets the emulation and quiet-autofill commands, and the relay gets
        // the answer.
        relay_ws.send(Message::Text(attach(1, 7).into())).await.unwrap();
        assert_eq!(text(ext.next().await)["method"], "chrome.debugger.attach");
        assert!(dir.path().join("ready").exists(), "the node can tell the connection went through the bridge");
        ext.send(Message::Text(r#"{"id":1,"result":{}}"#.into())).await.unwrap();
        let emulate = text(ext.next().await);
        assert_eq!(emulate["params"][1], "Emulation.setFocusEmulationEnabled");
        let quiet = text(ext.next().await);
        assert_eq!(quiet["params"][1], "Page.addScriptToEvaluateOnNewDocument");
        assert_eq!(text(relay_ws.next().await), json!({"id": 1, "result": {}}));
        ext.send(Message::Text(json!({"id": emulate["id"], "result": {}}).to_string().into())).await.unwrap();
        ext.send(Message::Text(json!({"id": quiet["id"], "result": {}}).to_string().into())).await.unwrap();
        // The marker: the tab comes to the front first, then the command arrives saying so.
        relay_ws.send(Message::Text(eval(2, &marker("secret", 1, PENDING)).into())).await.unwrap();
        let front = text(ext.next().await);
        assert_eq!(front["params"][1], "Page.bringToFront");
        ext.send(Message::Text(json!({"id": front["id"], "result": {}}).to_string().into())).await.unwrap();
        assert_eq!(text(ext.next().await)["params"][2]["expression"], format!("'{}'", marker("secret", 1, FOCUSED)));
        // Chrome takes tab 7 away: noted for the node before Playwright hears it.
        let detach = r#"{"method":"chrome.debugger.onDetach","params":[{"tabId":7},"target_closed"]}"#;
        ext.send(Message::Text(detach.into())).await.unwrap();
        assert_eq!(text(relay_ws.next().await)["method"], "chrome.debugger.onDetach");
        let notes = std::fs::read_to_string(dir.path().join("notes")).unwrap();
        let (_, last) = Note::parse(notes.lines().last().unwrap()).unwrap();
        assert_eq!(last, Note::Detached { tab: 7, reason: "target_closed".into() });
        // An event goes straight to the relay, and a closed tab is noted before it does.
        ext.send(Message::Text(r#"{"method":"chrome.tabs.onRemoved","params":[7,{}]}"#.into())).await.unwrap();
        assert_eq!(text(relay_ws.next().await)["method"], "chrome.tabs.onRemoved");
        let notes = std::fs::read_to_string(dir.path().join("notes")).unwrap();
        assert!(notes.ends_with(" removed 7\n"), "{notes}");
        // The relay leaves: the bridge passes its reason to the extension and ends.
        use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
        relay_ws.close(Some(CloseFrame { code: CloseCode::Normal, reason: "Server stopped".into() })).await.unwrap();
        let closed = loop {
            match ext.next().await {
                Some(Ok(Message::Close(frame))) => break frame,
                Some(Ok(_)) => continue,
                other => panic!("no close message: {other:?}"),
            }
        };
        assert_eq!(closed.unwrap().reason.as_str(), "Server stopped");
        tokio::time::timeout(Duration::from_secs(5), bridge).await.unwrap().unwrap().unwrap();
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(log.contains("brought a tab to the front") && log.contains("closing: Playwright closed"), "{log}");
        assert!(!dir.path().join("notes").exists(), "the bridge removes its notes when it ends");
        assert!(!log.contains("secret") && !log.contains("token"), "the log holds no key or token: {log}");
    }

    #[test]
    fn only_a_window_marker_brings_the_browsers_app_forward() {
        let mut b = Bridge::new(Some("secret".into()));
        let own = sent(&b.on_relay(eval(1, &marker("secret", 1, PENDING))));
        let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
        assert_eq!(expression(&out), format!("'{}'", marker("secret", 1, FOCUSED)));
        assert!(!b.raise, "the tab alone: the browser stays where it is");
        // Where the app can't be brought forward, the tab still is, and the answer says only that.
        let own = sent(&b.on_relay(eval(2, &marker("secret", 2, WINDOW))));
        assert_eq!(own[0]["params"][1], "Page.bringToFront");
        let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
        assert_eq!(expression(&out), format!("'{}'", marker("secret", 2, FOCUSED)));
        assert!(!b.raise);
        b.can_raise = true;
        let own = sent(&b.on_relay(eval(4, &marker("secret", 4, WINDOW))));
        let out = b.on_extension(json!({"id": own[0]["id"], "result": {}}).to_string());
        assert_eq!(expression(&out), format!("'{}'", marker("secret", 4, RAISED)));
        assert!(std::mem::take(&mut b.raise));
        // A tab that didn't come forward leaves the browser behind too.
        let own = sent(&b.on_relay(eval(5, &marker("secret", 5, WINDOW))));
        let out = b.on_extension(json!({"id": own[0]["id"], "error": "no"}).to_string());
        assert_eq!(expression(&out), format!("'{}'", marker("secret", 5, REFUSED)));
        assert!(!b.raise);
    }

    #[test]
    fn the_command_that_brings_the_browsers_app_in_front() {
        let s = |v: &[&str]| Some(v.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(raise(None, true), s(&["/usr/bin/open", "-b", "com.google.Chrome"]));
        assert_eq!(
            raise(Some("/Applications/Chromium.app/"), true),
            s(&["/usr/bin/open", "-a", "/Applications/Chromium.app/"])
        );
        assert_eq!(raise(Some("/usr/bin/chromium"), false), None);
        assert_eq!(raise(None, false), None);
    }
}
