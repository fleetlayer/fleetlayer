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
//! - after each `chrome.debugger.attach` that succeeded, `Emulation.setFocusEmulationEnabled` for that tab, and
//!   (unless the tool's settings turn it off, [`HIDE_PASSWORD_MANAGERS_ENV`]) a script ([`QUIET_AUTOFILL`]) that
//!   keeps password managers' menus out of the tab's form fields: Chrome takes the debugger away from a tab the moment
//!   another extension puts a frame in it (1Password's menu on a name, email or even a year field), and Playwright then
//!   reports the tab closed although it's still open. The person's password manager fills a tab only where the agent
//!   opened a sign-in form for them (`browser_focus` with `password_manager: true`), or where they click or type;
//! - `Page.bringToFront` for the tab that receives a command carrying a focus marker ([`marker`]): the node's
//!   `browser_focus` tool makes Playwright evaluate a string with the marker in the session's current tab, which is
//!   how the bridge learns which tab that is. A marker is a number and a proof made from it with a key only the node
//!   and the bridge hold ([`KEY_ENV`]); each number counts once, so a page or a caller that reads a marker (the
//!   evaluation runs in the page) can do nothing with it. The bridge rewrites the marker's last word to say what
//!   happened, and the node reads that in the evaluation's answer.
//!
//! It also gets back a tab Chrome took away while it's still open (`target_closed`: another extension's frame, such as
//! a password manager's menu the person is filling from): Playwright never hears of that detach; the bridge attaches
//! the tab again once Chrome lets it, sends Playwright's setup commands again ([`Tab::setup`]), and passes on the
//! commands that waited ([`Back`]).
//!
//! One bridge per connection: it ends when either side closes. Nothing here is Playwright's code; the messages are
//! the ones its published extension accepts (protocol version 2: `packages/extension/design.md` in
//! microsoft/playwright).

use std::collections::HashMap;
use std::io::Write as _;

#[path = "browser_bridge_idle.rs"]
mod idle;
#[path = "browser_bridge_view.rs"]
mod view;
pub use idle::CLOSE_IDLE_ENV;
use std::process::Stdio;
use std::time::{Duration, Instant};
#[cfg(test)]
pub(crate) use view::{FromNode as ViewFromNode, bind as view_bind, listen as view_listen};
pub use view::{VIEW_ENV, answer as view_answer};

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
/// The session the connection is for, as the control plane named the caller (`<tab>@<node>`, or `<session ID>@<node>`
/// while names are sealed): the bridge adds it to the connect page's address (`fleetlayerSession`), so Fleetlayer's
/// extension knows which session a tab group is, for its chat panel, from the node rather than from a group's title.
pub const SESSION_ENV: &str = "FLEETLAYER_BROWSER_SESSION";
/// The browser to open the connect page in: an app bundle (`…/Google Chrome Beta.app`) or a program. Default on
/// macOS: Google Chrome. Needed everywhere else.
pub const CHROME_ENV: &str = "FLEETLAYER_CHROME";
/// Password managers' menus are kept out of agents' tabs ([`QUIET_AUTOFILL`]) so an agent never loses its tab to one;
/// `0` (or `false`) in the browser tool's `env:` turns that off for the whole browser. On by default since 3 Dec 2026
/// (Nathan: tabs that stop answering are worse than a password manager that waits for `password_manager: true`).
pub const HIDE_PASSWORD_MANAGERS_ENV: &str = "FLEETLAYER_BROWSER_HIDE_PASSWORD_MANAGERS";
/// Set by the node when the browser tool has `fill_secret`: every attached tab gets the bridge's isolated world
/// ([`WORLD`]) even with password managers' menus allowed, since that's where a value is typed ([`fill_marker`]).
pub const FILL_ENV: &str = "FLEETLAYER_BROWSER_FILL";
/// The ID of the Fleetlayer for Chrome to connect to. Unset, it's the Chrome Web Store's copy
/// ([`crate::browser_guard::STORE_EXTENSION_ID`], sc-12065). A build loaded unpacked has the ID Playwright MCP opens
/// ([`crate::browser_guard::EXTENSION_ID`], from its manifest's key), so a person who loads one sets that ID here.
pub const EXTENSION_ENV: &str = "FLEETLAYER_CHROME_EXTENSION";

/// The extension the connect page goes to: the ID set in [`EXTENSION_ENV`] when it's an extension's ID, otherwise the
/// Chrome Web Store's copy.
pub fn extension_setting(set: Option<&str>) -> String {
    set.map(str::trim).filter(|v| extension_id(v)).unwrap_or(crate::browser_guard::STORE_EXTENSION_ID).to_string()
}

/// Whether `id` is a Chrome extension's ID: 32 letters from a to p.
pub fn extension_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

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
/// A fill marker's beginning ([`fill_marker`]).
const FILL_MARK: &str = "fleetlayer-fill:";

/// Run in every document of an attached tab, in a world of its own (the page's scripts can't see it): every form field
/// gets the attributes password managers read as "don't offer to fill here". Their menu is a frame from their own
/// extension, and Chrome detaches the debugger from any tab with another extension's frame in it (`target_closed`):
/// the agent's tab would be lost a moment after it typed in a name or email field. 1Password's attribute is the one
/// tested (`data-1p-ignore`); LastPass's and Bitwarden's are what their documentation names. Fields are marked as
/// they're added, before anything can focus them, and marked again if the page changes or removes an attribute (a
/// page's own `data-lpignore="false"` doesn't win). Fields in another site's frame or in a shadow root aren't reached.
///
/// The marks are for the agent's input only: the person must be able to fill from their password manager in the same
/// tab. So a click or key press that isn't the agent's (none came through the bridge in the last [`AGENT_QUIET_MS`])
/// takes the marks off, putting back what the page had, and tells the bridge ([`PERSON_BINDING`]). The bridge turns
/// them off itself when `browser_focus` shows the tab with `password_manager: true` (a sign-in form for the person),
/// and on again just before the agent's next input to it
/// (`__fleetlayerQuiet.agent`). A detach while the person fills is then undone by the bridge ([`Bridge`] re-attaches).
pub const QUIET_AUTOFILL: &str = include_str!("browser_bridge_quiet.js");

/// The isolated world [`QUIET_AUTOFILL`] runs in.
const WORLD: &str = "fleetlayer";
/// What the script calls when the person clicks or types in the tab: a binding in [`WORLD`] only, so the page's own
/// scripts can't call it (and a page's synthetic events aren't trusted anyway).
pub const PERSON_BINDING: &str = "__fleetlayerPerson";
/// How long after the bridge's word that the agent is acting the script counts trusted input as the agent's.
pub const AGENT_QUIET_MS: u64 = 3000;
/// How often the bridge says so while the agent keeps acting on a tab.
const AGENT_PING: Duration = Duration::from_secs(1);
/// The commands that act on a page's fields as the agent: before one, the marks go back on. Input, and Playwright's
/// calls that focus or fill a field from its injected script (`locator.fill()` focuses with no input event first).
/// Not its other calls: a snapshot or a read after `browser_focus` mustn't take the person's menu away.
fn agent_input(method: &str, params: &Value) -> bool {
    const FIELD_CALLS: [&str; 5] = [".fill(", ".focusNode(", ".selectText(", ".selectOptions(", ".setInputFiles("];
    method.starts_with("Input.")
        // Opening a page is the agent acting on the tab too: a sign-in shown to the person ends there.
        || matches!(method, "DOM.focus" | "DOM.setFileInputFiles" | "Page.navigate" | "Page.navigateToHistoryEntry")
        || (method == "Runtime.callFunctionOn"
            && params["functionDeclaration"].as_str().is_some_and(|f| FIELD_CALLS.iter().any(|c| f.contains(c))))
}
/// How long the bridge keeps trying to get back a tab Chrome took away while it's still open, when the person is at
/// it (they clicked or typed in it, or `browser_focus` showed it to them with `password_manager: true`): long enough
/// to fill a sign-in form.
const REATTACH_FOR: Duration = Duration::from_secs(600);
/// How long the bridge tries to get back a tab nobody is at: one it let go of itself because a command was refused for
/// another extension's frame (no detach from Chrome), or one Chrome took away while only the agent was using it.
/// Shorter: such a frame can stay for good, with nobody to close it (3 Dec 2026, 01:51Z: ten minutes of failed attaches
/// while the agent's commands failed as busy; 5 Dec: a password manager's offer after the agent clicked a page's
/// "copy token" button, in a tab the person never saw), and then the agent does better with a new tab.
const REATTACH_FRAME_FOR: Duration = Duration::from_secs(60);
/// How long between tries (another extension's frame in the tab refuses the attach until it's gone).
const REATTACH_EVERY: Duration = Duration::from_secs(1);
/// How long a command for a tab being got back waits before it's answered with [`BUSY`].
const HOLD: Duration = Duration::from_secs(20);
/// The error a held command gets: Playwright passes it on to the agent.
pub const BUSY: &str = "Fleetlayer: Chrome took this tab away from you for a moment: a password manager's menu or \
    another extension's frame is open in it, most likely because the person is signing in there. Fleetlayer gets it \
    back for you as soon as that closes. Wait a little and try the same step again in this tab; don't open the page \
    again or close the tab. If it's still busy after a minute and the person isn't signing in there, open a new tab \
    and go on there.";

/// What the bridge writes to [`EVENTS_ENV`]'s file, one a line after the time in Unix seconds.
#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    /// Chrome took the debugger away from the tab, with its reason (`target_closed`, `canceled_by_user`).
    Detached { tab: i64, reason: String },
    /// The tab closed.
    Removed { tab: i64 },
    /// The bridge closed the tab: the agent hadn't used it for `minutes` (`browser_bridge_idle.rs`).
    Closed { tab: i64, minutes: u64 },
}

impl Note {
    pub fn line(&self, at: u64) -> String {
        match self {
            Note::Detached { tab, reason } => format!("{at} detached {tab} {reason}"),
            Note::Removed { tab } => format!("{at} removed {tab}"),
            Note::Closed { tab, minutes } => format!("{at} closed {tab} {minutes}"),
        }
    }

    /// A line as [`Note::line`] wrote it, with its time.
    pub fn parse(line: &str) -> Option<(u64, Note)> {
        let mut w = line.split_whitespace();
        let at = w.next()?.parse().ok()?;
        let note = match (w.next()?, w.next()?.parse().ok()?) {
            ("detached", tab) => Note::Detached { tab, reason: w.next()?.to_string() },
            ("removed", tab) => Note::Removed { tab },
            ("closed", tab) => Note::Closed { tab, minutes: w.next()?.parse().ok()? },
            _ => return None,
        };
        Some((at, note))
    }
}

/// The two events the bridge reads. Only messages that name one (quoted, as JSON writes a string) are parsed, and only
/// one whose top-level `method` is it counts: a page's console text that mentions it is inside `params`.
const ON_DETACH: &str = "chrome.debugger.onDetach";
const ON_REMOVED: &str = "chrome.tabs.onRemoved";
const ON_EVENT: &str = "chrome.debugger.onEvent";
/// The extension giving the client a tab: from 0.7, also a tab it gives back after Chrome took it away.
const ON_CREATED: &str = "chrome.tabs.onCreated";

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

/// What the node has Playwright evaluate in the agent's tab to type a secret there (sc-9572), and what comes back:
/// `fleetlayer-fill:<n>-<proof>:<op>`. The op is [`FILL_PROBE`] (where the focused field is) or `put.<sealed>`
/// ([`seal_fill`]); the bridge holds the command, looks or types in its own isolated world in each document of the tab,
/// and rewrites the marker and op to a state: [`FILLED`], [`FILL_ORIGIN`], [`FILL_NO_FIELD`], or
/// `probed.<origin in hex>`. Like a focus marker, it counts once and only with this connection's key, so the page,
/// Playwright or a caller that reads one can do nothing with it; the value itself is sealed with the key, so neither
/// Playwright nor the page ever holds it in the clear.
pub fn fill_marker(key: &str, n: u64, op: &str) -> String {
    format!("{FILL_MARK}{n}-{}:{op}", proof(key, n))
}

/// Ask where the tab's focused field is: its frame's origin, when it's a password field.
pub const FILL_PROBE: &str = "probe";
/// Begins a probe's answer: the origin follows in hex.
pub const FILL_PROBED: &str = "probed.";
/// Begins a put op: the sealed value follows in hex.
pub const FILL_PUT: &str = "put.";
/// The value was typed into the focused password field.
pub const FILLED: &str = "filled";
/// The focused password field is in a frame of another origin than the one the value was released for: nothing typed.
pub const FILL_ORIGIN: &str = "origin";
/// No document of the tab has a focused password field (or, for a probe, none answered in time).
pub const FILL_NO_FIELD: &str = "nofield";
/// A put that some document didn't answer in time (a page's submit handler that blocks): it may have been typed.
pub const FILL_UNKNOWN: &str = "unknown";
/// How long a put waits for the tab's documents: longer than a probe, since typing runs the page's handlers.
const FILL_PUT_WAIT: Duration = Duration::from_secs(30);

/// The key a fill's value is sealed with: from the connection's focus key, which only the node and the bridge hold.
fn fill_cipher(key: &str) -> chacha20poly1305::ChaCha20Poly1305 {
    use chacha20poly1305::KeyInit as _;
    let k = Sha256::digest(format!("fleetlayer-fill-key:{key}"));
    let k: [u8; 32] = k.into();
    chacha20poly1305::ChaCha20Poly1305::new(&k.into())
}

/// What goes in a put op for marker `n`: the JSON body (`{value, origin, submit}`), sealed with a random nonce (which
/// comes first) and the marker's number as associated data, in hex.
pub fn seal_fill(key: &str, n: u64, body: &[u8]) -> String {
    use chacha20poly1305::aead::{Aead as _, Payload};
    let mut nonce = [0u8; 12];
    if getrandom::fill(&mut nonce).is_err() {
        return String::new();
    }
    let aad = n.to_be_bytes();
    let sealed = fill_cipher(key).encrypt(&nonce.into(), Payload { msg: body, aad: &aad }).unwrap_or_default();
    format!("{}{}", hex::encode(nonce), hex::encode(sealed))
}

/// A put op's body, opened: None unless this key sealed it for `n`.
fn open_fill(key: &str, n: u64, sealed: &str) -> Option<zeroize::Zeroizing<Vec<u8>>> {
    use chacha20poly1305::aead::{Aead as _, Payload};
    let bytes = hex::decode(sealed).ok()?;
    if bytes.len() < 12 {
        return None;
    }
    let (nonce, msg) = bytes.split_at(12);
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    let nonce = chacha20poly1305::Nonce::from(nonce);
    let aad = n.to_be_bytes();
    fill_cipher(key).decrypt(&nonce, Payload { msg, aad: &aad }).ok().map(zeroize::Zeroizing::new)
}

/// What one document says to a probe, run in [`WORLD`] (the page's scripts can't change what it sees): the frame's
/// origin when this document has the focus and its focused element is a password field, otherwise nothing.
const FILL_PROBE_JS: &str = r#"(() => {
  let a = document.activeElement;
  while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
  if (!document.hasFocus() || !(a instanceof HTMLInputElement) || a.type !== "password") return "";
  return location.origin;
})()"#;

/// The put, run in [`WORLD`] in each document of the tab: only the document with the focus whose focused element is
/// a password field types, and only when its origin is the one the value was released for. The value is set through
/// the input prototype's own setter (frameworks that track the value see the change) with `input` and `change`, and
/// the form is submitted when asked.
fn fill_put_js(value: &str, origin: &str, submit: bool) -> String {
    let lit = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    format!(
        r#"(() => {{
  let a = document.activeElement;
  while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
  if (!document.hasFocus() || !(a instanceof HTMLInputElement) || a.type !== "password") return "";
  if (location.origin !== {origin}) return "{FILL_ORIGIN}";
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(a, {value});
  a.dispatchEvent(new Event("input", {{ bubbles: true }}));
  a.dispatchEvent(new Event("change", {{ bubbles: true }}));
  if ({submit} && a.form) a.form.requestSubmit();
  return "{FILLED}";
}})()"#,
        origin = lit(origin),
        value = lit(value),
    )
}

/// A fill marker's op, as the bridge reads it.
enum FillOp {
    Probe,
    Put(zeroize::Zeroizing<Vec<u8>>),
}

/// A held command with a fill marker, waiting for its tab's documents to answer.
struct Filling {
    held: String,
    /// The marker and op as sent: what the state replaces.
    sent: String,
    probe: bool,
    left: usize,
    said: Vec<String>,
    since: Instant,
}

/// As the node sends it.
pub const PENDING: &str = "pending";
/// Like [`PENDING`], and the browser's app comes in front of the other apps too.
pub const WINDOW: &str = "pending-window";
/// Added to [`PENDING`] or [`WINDOW`]: the person fills a sign-in form there, so their password manager may fill this
/// tab (`browser_focus` with `password_manager: true`).
pub const WITH_PASSWORD_MANAGER: &str = "-pm";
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
    /// To the node's view connection (`browser_bridge_view.rs`).
    pub view: Vec<String>,
}

enum Own {
    Emulate {
        tab: i64,
    },
    QuietAutofill {
        tab: i64,
    },
    /// Where a tab just attached is: the extension's answer to the relay's attach is held until it's known, so no
    /// command reaches a tab on one of the fleet's own pages before the guard knows it is. None for a tab the bridge
    /// got back itself: its held commands go on instead.
    Inspect {
        tab: i64,
        held: Option<String>,
    },
    /// The person binding ([`PERSON_BINDING`]), the marks turned on or off, or the agent's word: nothing to do with
    /// the answer.
    Quiet,
    /// The bridge's own attach to a tab Chrome took away.
    Reattach {
        tab: i64,
    },
    /// After that attach: one command, to see the tab really answers. Chrome can accept an attach while another
    /// extension's frame is still in the tab, and then fail every command sent to it.
    Probe {
        tab: i64,
    },
    /// Letting go of a tab whose probe failed, before trying again.
    Release {
        tab: i64,
    },
    /// Closing a tab the agent stopped using (`browser_bridge_idle.rs`).
    Close {
        tab: i64,
    },
    /// The extension letting go of a tab the bridge left open for the person (`browser_bridge_idle.rs`).
    LetGo {
        tab: i64,
    },
    /// Where a tab the guard couldn't place is now, asked again for a command that came for it: the command is held
    /// until the answer, then goes through the guard again.
    Relook {
        tab: i64,
        held: String,
    },
    /// One of Playwright's setup commands sent again after a re-attach; for an init script, Playwright's identifier.
    Replay {
        tab: i64,
        script: Option<String>,
    },
    /// One of the guard's own commands (interception, a refused request failed).
    Guard {
        tab: i64,
        method: &'static str,
    },
    /// The guard's page in place of a refused navigation: if Chrome won't take it, the request is failed as before,
    /// never left hanging.
    Fulfil {
        tab: i64,
        to: Value,
        request: Value,
    },
    /// The relay's command that carried marker `n`, held until the tab has come to the front.
    Focus {
        tab: i64,
        held: String,
        n: u64,
        /// Bring the browser's app in front of the others as well.
        window: bool,
        /// The person fills a sign-in form in the tab: the marks come off there.
        pm: bool,
        since: Instant,
    },
    /// One document's answer to fill marker `n`.
    Fill {
        n: u64,
    },
    /// A person's view's own command (`browser_bridge_view.rs`): its screencast, acks and input.
    View {
        what: &'static str,
        /// Which hold it was sent for, and for the phone's look or fill, which ask (0 for anything else).
        hold: u64,
        ask: u64,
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
    /// The relay's commands to a tab's own session still waiting for Chrome's answer: which tab each is for.
    sent: HashMap<u64, i64>,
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
    /// Whether attached tabs get [`QUIET_AUTOFILL`] ([`HIDE_PASSWORD_MANAGERS_ENV`]). On unless the settings say off.
    pub hide_password_managers: bool,
    /// Whether the tool types secrets ([`FILL_ENV`]): attached tabs get [`WORLD`] even without the hiding.
    pub fill: bool,
    /// Fill markers waiting for their tab's documents, by number.
    fills: HashMap<u64, Filling>,
    /// What the bridge keeps per attached tab.
    tabs: HashMap<i64, Tab>,
    /// Playwright's init scripts not answered yet: the relay's command id to the tab and the setup entry's key.
    scripts: HashMap<u64, (i64, String)>,
    /// The tab the agent last sent a command to: the one a person's view shows.
    current: Option<i64>,
    /// A person's view of a tab from their phone (`browser_bridge_view.rs`).
    view: view::Views,
    /// How long a tab can go unused before the bridge closes it; None never ([`CLOSE_IDLE_ENV`]).
    pub close_idle: Option<Duration>,
    /// Tabs handed to the person that Playwright closed and the bridge left open: refused, and let go of in the
    /// extension (`browser_bridge_idle.rs`).
    let_go: std::collections::BTreeMap<i64, idle::Release>,
}

/// One attached tab.
#[derive(Default)]
struct Tab {
    /// The [`WORLD`] contexts of its documents (top-level session only), with when the agent's word last went there.
    worlds: HashMap<i64, Option<Instant>>,
    /// The person is at the tab: the marks are off.
    person: bool,
    /// Playwright's commands that set the tab's session up (domains on, bindings, init scripts, emulation), in order,
    /// by key: sent again after a re-attach, since a new attach starts from nothing.
    setup: Vec<(String, Setup)>,
    /// Init scripts' identifiers since a re-attach: Playwright's to the new one.
    renamed: HashMap<String, String>,
    /// Chrome took the tab away and the bridge is getting it back.
    back: Option<Back>,
    /// The sessions of the tab's frames in other processes (another site's iframe), as Chrome announces them: a
    /// person's hold reaches into each (sc-10206).
    frames: std::collections::BTreeSet<String>,
    // `browser_bridge_idle.rs`: the agent's last command (or the attach), shown to the person since, closed by the bridge.
    used: Option<Instant>,
    shown: bool,
    closing: bool,
}

struct Setup {
    method: String,
    params: Value,
    /// For an init script: the identifier Chrome gave it.
    script: Option<String>,
}

struct Back {
    since: Instant,
    /// When to try next; None while an attach is out.
    next: Option<Instant>,
    /// The relay's commands for the tab, with when each came.
    held: Vec<(Instant, String)>,
    /// Attached again: the held commands wait only for the guard to know where the page is.
    attached: bool,
    /// The bridge let go itself (a command refused for another extension's frame): tried for [`REATTACH_FRAME_FOR`].
    let_go: bool,
    /// The last attach's error, written down once each time it changes.
    error: Option<String>,
}

/// What a Playwright command does to the tab's session setup ([`Tab::setup`]).
enum SetupStep {
    Keep(String),
    Drop(String),
    DropScript(String),
}

fn setup_step(method: &str, params: &Value, id: Option<u64>) -> Option<SetupStep> {
    const KEPT: [&str; 12] = [
        "Page.setLifecycleEventsEnabled",
        "Target.setAutoAttach",
        "Page.setInterceptFileChooserDialog",
        "Page.setBypassCSP",
        "Page.setFontFamilies",
        "Network.setCacheDisabled",
        "Network.setExtraHTTPHeaders",
        "Network.setBypassServiceWorker",
        "Network.emulateNetworkConditions",
        "Network.setUserAgentOverride",
        "Security.setIgnoreCertificateErrors",
        "Runtime.setAsyncCallStackDepth",
    ];
    let (domain, name) = method.split_once('.')?;
    Some(match name {
        "enable" => SetupStep::Keep(method.into()),
        "disable" => SetupStep::Drop(format!("{domain}.enable")),
        "addBinding" => SetupStep::Keep(format!("binding:{}", params["name"].as_str()?)),
        "removeBinding" => SetupStep::Drop(format!("binding:{}", params["name"].as_str()?)),
        "addScriptToEvaluateOnNewDocument" => SetupStep::Keep(format!("script:{}", id?)),
        "removeScriptToEvaluateOnNewDocument" => SetupStep::DropScript(params["identifier"].as_str()?.into()),
        "createIsolatedWorld" => SetupStep::Keep(format!(
            "world:{}:{}",
            params["frameId"].as_str()?,
            params["worldName"].as_str().unwrap_or_default()
        )),
        _ if domain == "Emulation" && name.starts_with("set") => SetupStep::Keep(method.into()),
        _ if KEPT.contains(&method) => SetupStep::Keep(method.into()),
        _ => return None,
    })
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
            sent: HashMap::new(),
            events: vec![],
            notes: vec![],
            attached: Default::default(),
            raise: false,
            can_raise: false,
            guard: Default::default(),
            hide_password_managers: false,
            fill: false,
            fills: HashMap::new(),
            tabs: HashMap::new(),
            scripts: HashMap::new(),
            current: None,
            view: Default::default(),
            close_idle: Some(idle::CLOSE_IDLE_DEFAULT),
            let_go: Default::default(),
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
            .map(|c| {
                let own = if c.method == "Fetch.fulfillRequest" {
                    Own::Fulfil { tab, to: c.to.clone(), request: c.params["requestId"].clone() }
                } else {
                    Own::Guard { tab, method: c.method }
                };
                self.own_to(own, c.to, c.method, c.params)
            })
            .collect()
    }

    /// A frame in another process attached to one of the tab's sessions, or gone: kept in [`Tab::frames`].
    fn frame_sessions(&mut self, text: &str) {
        let Some(params) = event(text, ON_EVENT) else { return };
        let (Some(tab), Some(method)) =
            (params.first().and_then(|p| p["tabId"].as_i64()), params.get(1).and_then(Value::as_str))
        else {
            return;
        };
        let Some(t) = self.tabs.get_mut(&tab) else { return };
        let p = params.get(2).cloned().unwrap_or_default();
        let Some(session) = p["sessionId"].as_str() else { return };
        match method {
            "Target.attachedToTarget" if p["targetInfo"]["type"] == "iframe" => {
                t.frames.insert(session.to_string());
            }
            "Target.detachedFromTarget" => {
                t.frames.remove(session);
            }
            _ => {}
        }
    }

    /// [`Self::own`] in one of a tab's frame sessions.
    fn own_in(&mut self, what: Own, tab: i64, session: &str, method: &str, params: Value) -> String {
        self.next += 1;
        self.own.insert(self.next, what);
        json!({"id": self.next, "method": "chrome.debugger.sendCommand",
            "params": [{"tabId": tab, "sessionId": session}, method, params]})
        .to_string()
    }

    fn own(&mut self, what: Own, tab: i64, method: &str, params: Value) -> String {
        self.next += 1;
        self.own.insert(self.next, what);
        json!({"id": self.next, "method": "chrome.debugger.sendCommand", "params": [{"tabId": tab}, method, params]})
            .to_string()
    }

    /// The number of a pending marker in `text` that this connection's key made and that hasn't counted yet.
    /// The number of a marker not acted on yet, and whether it asks for the browser's window too.
    /// A marker in the relay's command: its number, whether the app comes forward too, and whether the person's
    /// password manager may fill the tab.
    fn marked(&self, text: &str) -> Option<(u64, bool, bool)> {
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
                let word: String = state[1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
                return Some((n, word.starts_with(WINDOW), word.ends_with(WITH_PASSWORD_MANAGER)));
            }
        }
        None
    }

    /// A fill marker in the relay's command that this connection's key made and that hasn't counted yet: its number,
    /// the marker and op as written, and the op (a put's body opened). A put that doesn't open is no marker.
    fn fill_marked(&self, text: &str) -> Option<(u64, String, FillOp)> {
        let key = self.key.as_deref()?;
        let mut rest = text;
        while let Some(at) = rest.find(FILL_MARK) {
            let start = &rest[at..];
            rest = &rest[at + FILL_MARK.len()..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let Ok(n) = rest[..digits].parse::<u64>() else { continue };
            if n <= self.last {
                continue;
            }
            let Some(op) = rest[digits..]
                .strip_prefix('-')
                .and_then(|r| r.strip_prefix(proof(key, n).as_str()))
                .and_then(|r| r.strip_prefix(':'))
            else {
                continue;
            };
            let word: String = op.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.').collect();
            let sent =
                start[..FILL_MARK.len() + (op.as_ptr() as usize - rest.as_ptr() as usize) + word.len()].to_string();
            if word == FILL_PROBE {
                return Some((n, sent, FillOp::Probe));
            }
            if let Some(sealed) = word.strip_prefix(FILL_PUT)
                && let Some(body) = open_fill(key, n, sealed)
            {
                return Some((n, sent, FillOp::Put(body)));
            }
        }
        None
    }

    /// A command with a fill marker: held, and the op run in each [`WORLD`] document of its tab.
    fn fill_start(&mut self, tab: i64, n: u64, held: String, sent: String, op: FillOp, out: &mut Out) {
        self.last = n;
        let contexts: Vec<i64> = self.tabs.get(&tab).map(|t| t.worlds.keys().copied().collect()).unwrap_or_default();
        let (probe, expression) = match op {
            FillOp::Probe => (true, zeroize::Zeroizing::new(FILL_PROBE_JS.to_string())),
            FillOp::Put(body) => {
                let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                let (Some(value), Some(origin)) = (v["value"].as_str(), v["origin"].as_str()) else {
                    self.events.push(format!("a fill for tab {tab} had no value or origin"));
                    let done = Filling { held, sent, probe: false, left: 0, said: vec![], since: Instant::now() };
                    out.extension.push(self.fill_settle(n, done));
                    return;
                };
                let js = fill_put_js(value, origin, v["submit"] == true);
                // The parsed body holds the value too.
                let mut v = v;
                if let Some(Value::String(s)) = v.get_mut("value") {
                    zeroize::Zeroize::zeroize(s);
                }
                (false, zeroize::Zeroizing::new(js))
            }
        };
        self.events.push(format!(
            "{} in tab {tab} ({} documents)",
            if probe { "looking for the focused password field" } else { "typing a secret" },
            contexts.len()
        ));
        let mut filling = Filling { held, sent, probe, left: contexts.len(), said: vec![], since: Instant::now() };
        if contexts.is_empty() {
            filling.left = 0;
            out.extension.push(self.fill_settle(n, filling));
            return;
        }
        for c in contexts {
            let params = json!({"expression": expression.as_str(), "contextId": c, "returnByValue": true});
            let cmd = zeroize::Zeroizing::new(self.own(Own::Fill { n }, tab, "Runtime.evaluate", params));
            out.extension.push(cmd.to_string());
        }
        self.fills.insert(n, filling);
    }

    /// One document's answer to fill marker `n`; the held command goes on once all have answered.
    fn fill_answer(&mut self, n: u64, said: String, out: &mut Out) {
        let Some(f) = self.fills.get_mut(&n) else { return };
        f.said.push(said);
        f.left = f.left.saturating_sub(1);
        if f.left == 0
            && let Some(f) = self.fills.remove(&n)
        {
            out.extension.push(self.fill_settle(n, f));
        }
    }

    /// The held command, its marker rewritten to what the documents said.
    fn fill_settle(&mut self, n: u64, f: Filling) -> String {
        let state = if f.probe {
            match f.said.iter().find(|s| s.starts_with("https://") || s.starts_with("http://")) {
                Some(origin) => format!("{FILL_PROBED}{}", hex::encode(origin)),
                None => FILL_NO_FIELD.to_string(),
            }
        } else if f.said.iter().any(|s| s == FILLED) {
            FILLED.to_string()
        } else if f.left > 0 {
            FILL_UNKNOWN.to_string()
        } else if f.said.iter().any(|s| s == FILL_ORIGIN) {
            FILL_ORIGIN.to_string()
        } else {
            FILL_NO_FIELD.to_string()
        };
        self.events.push(format!(
            "fill {}: {}",
            if f.probe { "look" } else { "put" },
            state.split('.').next().unwrap_or("")
        ));
        match &self.key {
            Some(k) => f.held.replace(&f.sent, &fill_marker(k, n, &state)),
            None => f.held,
        }
    }

    /// A message from Playwright's relay, on its way to the extension.
    pub fn on_relay(&mut self, text: String) -> Out {
        let mut out = Out::default();
        // Every check below reads the message as JSON, so one the bridge can't read (a lone surrogate, nesting too
        // deep), which Chrome's own parser might still take, never goes on unread: refused, answered by its ID when
        // that leads the message as Playwright writes it (sc-10114).
        if serde_json::from_str::<Value>(&text).is_err() {
            self.events
                .push("refused a message from the agent's browser driver that isn't JSON the bridge can read".into());
            if let Some(id) = leading_id(&text) {
                out.relay.push(json!({"id": id, "error": "the browser bridge couldn't read this command"}).to_string());
            }
            return out;
        }
        if let Some(refused) = self.refuse_let_go(&text) {
            return refused;
        }
        // A tab being got back: its commands wait until it's attached again, and are read only then (by the guard too).
        if self.tabs.values().any(|t| t.back.is_some())
            && text.contains("chrome.debugger.")
            && let Ok(v) = serde_json::from_str::<Value>(&text)
            && let Some(tab) = v["params"][0]["tabId"].as_i64()
            && let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.as_mut())
        {
            back.held.push((Instant::now(), text));
            return out;
        }
        let text = if self.guard.reads_relay(&text)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
        {
            match self.guard.on_relay(&v, text) {
                crate::browser_guard::FromRelay::Pass(t) => t,
                crate::browser_guard::FromRelay::Refuse(answer) => {
                    // A tab refused only because where it is couldn't be learned (Chrome failing commands for a
                    // moment, a password manager's frame in it): asked again, and the command goes on if it may.
                    if let Some(tab) = v["params"][0]["tabId"].as_i64()
                        && self.guard.unknown_tab(tab)
                        && !self.own.values().any(|o| matches!(o, Own::Relook { tab: t, .. } if *t == tab))
                    {
                        let ask =
                            self.own(Own::Relook { tab, held: v.to_string() }, tab, "Target.getTargetInfo", json!({}));
                        out.extension.push(ask);
                        return out;
                    }
                    self.events.push("refused a command for one of the fleet's own pages".into());
                    out.relay.push(answer);
                    return out;
                }
            }
        } else {
            text
        };
        // A tab a person holds from their phone takes almost nothing from the agent, focus markers and fills included.
        if let Some(o) = self.view_relay(&text) {
            return o;
        }
        if text.contains(FILL_MARK)
            && let Some((n, sent, op)) = self.fill_marked(&text)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
            && v["method"] == "chrome.debugger.sendCommand"
            && let Some(tab) = v["params"][0]["tabId"].as_i64()
        {
            self.fill_start(tab, n, text, sent, op, &mut out);
            return out;
        }
        if text.contains("\"chrome.tabs.remove\"")
            && let Ok(v) = serde_json::from_str::<Value>(&text)
            && v["method"] == "chrome.tabs.remove"
            && let Some(o) = self.let_go_of_handed(&v)
        {
            return o;
        }
        let marked = self.marked(&text);
        // Only the debugger's commands matter; the rest pass without being read.
        if marked.is_none() && !text.contains("chrome.debugger.") {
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
            (Some("chrome.debugger.sendCommand"), _, Some(tab), Some((n, window, pm))) => {
                self.last = n;
                self.events.push(format!("asked to bring tab {tab} to the front"));
                let what = Own::Focus { tab, held: text, n, window, pm, since: Instant::now() };
                let own = self.own(what, tab, "Page.bringToFront", json!({}));
                out.extension.push(own);
            }
            (Some("chrome.debugger.sendCommand"), id, Some(tab), None) => {
                self.used(tab, Instant::now());
                let method = v["params"][1].as_str().unwrap_or_default();
                if agent_input(method, &v["params"][2]) {
                    let words = self.agent(tab);
                    out.extension.extend(words);
                }
                // Only the tab's own session: a frame's or a worker's starts again by itself after a re-attach.
                let top = v["params"][0].get("sessionId").is_none_or(Value::is_null);
                if top && let Some(id) = id {
                    self.sent.insert(id, tab);
                }
                if top {
                    self.current = Some(tab);
                }
                let renamed = if top { self.record(tab, id, &v) } else { None };
                out.extension.push(renamed.unwrap_or(text));
            }
            _ => out.extension.push(text),
        }
        out
    }

    /// A held command after its tab was looked at again: through the guard once more, refused if the tab is still
    /// unknown (no second look for the same command).
    fn on_relay_after_look(&mut self, held: String) -> Out {
        let v = serde_json::from_str::<Value>(&held).unwrap_or_default();
        let tab = v["params"][0]["tabId"].as_i64();
        if tab.is_some_and(|t| self.guard.unknown_tab(t))
            && let crate::browser_guard::FromRelay::Refuse(answer) = self.guard.on_relay(&v, held.clone())
        {
            self.events.push("refused a command for one of the fleet's own pages".into());
            return Out { relay: vec![answer], ..Default::default() };
        }
        self.on_relay(held)
    }

    /// Keeps Playwright's setup commands for the tab ([`Tab::setup`]). Some(the command rewritten) when it removes an
    /// init script that has a new identifier since a re-attach.
    fn record(&mut self, tab: i64, id: Option<u64>, v: &Value) -> Option<String> {
        let method = v["params"][1].as_str()?;
        let params = &v["params"][2];
        let step = setup_step(method, params, id)?;
        let t = self.tabs.get_mut(&tab)?;
        match step {
            SetupStep::Keep(key) => {
                if let Some(id) = id
                    && key.starts_with("script:")
                {
                    self.scripts.insert(id, (tab, key.clone()));
                }
                let entry = Setup { method: method.into(), params: params.clone(), script: None };
                match t.setup.iter_mut().find(|(k, _)| *k == key) {
                    Some(e) => e.1 = entry,
                    None => t.setup.push((key, entry)),
                }
                None
            }
            SetupStep::Drop(key) => {
                t.setup.retain(|(k, _)| *k != key);
                None
            }
            SetupStep::DropScript(identifier) => {
                t.setup.retain(|(_, s)| s.script.as_deref() != Some(identifier.as_str()));
                let new = t.renamed.remove(&identifier)?;
                let mut v = v.clone();
                v["params"][2]["identifier"] = Value::String(new);
                Some(v.to_string())
            }
        }
    }

    /// One `__fleetlayerQuiet` call in one of the tab's [`WORLD`] contexts.
    fn quiet(&mut self, tab: i64, context: i64, call: &str) -> String {
        let expression = format!("globalThis.__fleetlayerQuiet?.{call}");
        self.own(Own::Quiet, tab, "Runtime.evaluate", json!({"expression": expression, "contextId": context}))
    }

    /// The agent is about to act on the tab's fields: the marks go back on, and for a moment the script counts
    /// trusted input as the agent's. Said again at most once a second per document while the agent keeps going.
    fn agent(&mut self, tab: i64) -> Vec<String> {
        let now = Instant::now();
        let Some(t) = self.tabs.get_mut(&tab) else { return vec![] };
        let was_person = std::mem::take(&mut t.person);
        let due: Vec<i64> = t
            .worlds
            .iter_mut()
            .filter_map(|(context, at)| {
                let recent = !was_person && at.is_some_and(|a| now.duration_since(a) < AGENT_PING);
                if recent {
                    return None;
                }
                *at = Some(now);
                Some(*context)
            })
            .collect();
        if was_person {
            self.events.push(format!("the agent is acting on tab {tab}: password managers' menus are kept out again"));
        }
        due.into_iter().map(|c| self.quiet(tab, c, &format!("agent({AGENT_QUIET_MS})"))).collect()
    }

    /// The person is at the tab: the marks come off, so their password manager can fill it.
    fn person(&mut self, tab: i64) -> Vec<String> {
        let Some(t) = self.tabs.get_mut(&tab) else { return vec![] };
        t.person = true;
        let worlds: Vec<i64> = t.worlds.keys().copied().collect();
        worlds.into_iter().map(|c| self.quiet(tab, c, "set(false)")).collect()
    }

    /// What every tab gets when it's attached (by the relay, or again by the bridge): focus emulation and, when the
    /// tool hides password managers' menus, the script that does and the binding it tells the bridge about the person
    /// with.
    fn prepare(&mut self, tab: i64) -> Vec<String> {
        let mut setup = self.prepare_tab(tab);
        setup.extend(self.view_still(tab));
        setup
    }

    fn prepare_tab(&mut self, tab: i64) -> Vec<String> {
        let params = json!({"enabled": true});
        let emulate = self.own(Own::Emulate { tab }, tab, "Emulation.setFocusEmulationEnabled", params);
        if !self.hide_password_managers {
            if !self.fill {
                return vec![emulate];
            }
            // Only the world a fill is typed in.
            let params = json!({"source": "0", "worldName": WORLD, "runImmediately": true});
            let world = self.own(Own::Quiet, tab, "Page.addScriptToEvaluateOnNewDocument", params);
            return vec![emulate, world];
        }
        let params = json!({"source": QUIET_AUTOFILL, "worldName": WORLD, "runImmediately": true});
        let quiet = self.own(Own::QuietAutofill { tab }, tab, "Page.addScriptToEvaluateOnNewDocument", params);
        let params = json!({"name": PERSON_BINDING, "executionContextName": WORLD});
        let binding = self.own(Own::Quiet, tab, "Runtime.addBinding", params);
        vec![emulate, quiet, binding]
    }

    fn attach_again(&mut self, tab: i64) -> String {
        self.next += 1;
        self.own.insert(self.next, Own::Reattach { tab });
        json!({"id": self.next, "method": "chrome.debugger.attach", "params": [{"tabId": tab}, "1.3"]}).to_string()
    }

    /// Runtime events the bridge reads: where the script's world is in each document, and the person's word from it
    /// (which only the bridge hears). True when the event stops here.
    fn runtime_event(&mut self, params: &[Value], out: &mut Out) -> bool {
        let Some(source) = params.first() else { return false };
        let Some(tab) = source["tabId"].as_i64() else { return false };
        if source.get("sessionId").is_some_and(|s| !s.is_null()) {
            return false;
        }
        let phone = self.phone_input(tab);
        let Some(t) = self.tabs.get_mut(&tab) else { return false };
        let p = params.get(2).cloned().unwrap_or_default();
        match params.get(1).and_then(Value::as_str).unwrap_or_default() {
            "Runtime.executionContextCreated" => {
                let c = &p["context"];
                if c["name"] == WORLD
                    && let Some(id) = c["id"].as_i64()
                {
                    t.worlds.insert(id, None);
                    // A new document in a tab the person is at: no marks there either.
                    if t.person {
                        let off = self.quiet(tab, id, "set(false)");
                        out.extension.push(off);
                    }
                }
                false
            }
            "Runtime.executionContextDestroyed" => {
                if let Some(id) = p["executionContextId"].as_i64() {
                    t.worlds.remove(&id);
                }
                false
            }
            "Runtime.executionContextsCleared" => {
                t.worlds.clear();
                false
            }
            "Runtime.bindingCalled" if p["name"] == PERSON_BINDING => {
                // Trusted input from a person's phone isn't the person at the computer: the marks go back on at once
                // (the page's script took them off before it told the bridge).
                if phone && let Some(c) = p["executionContextId"].as_i64() {
                    let on = self.quiet(tab, c, "set(true)");
                    out.extension.push(on);
                } else if !t.person && !phone {
                    t.person = true;
                    self.events.push(format!("the person is using tab {tab}: their password manager may fill it"));
                }
                true
            }
            _ => false,
        }
    }

    /// The tab is attached again: everything it had, then the commands that waited (once the guard knows the page).
    fn reattached(&mut self, tab: i64, out: &mut Out) {
        let prepared = self.prepare(tab);
        out.extension.extend(prepared);
        let mut commands = self.guard.on_attached(tab);
        let look = commands.pop();
        let own = self.guard_commands(tab, commands);
        out.extension.extend(own);
        let replay: Vec<(String, Value, Option<String>)> = self
            .tabs
            .get(&tab)
            .map(|t| t.setup.iter().map(|(_, s)| (s.method.clone(), s.params.clone(), s.script.clone())).collect())
            .unwrap_or_default();
        for (method, params, script) in replay {
            let own = self.own(Own::Replay { tab, script }, tab, &method, params);
            out.extension.push(own);
        }
        match look {
            Some(look) => {
                let own = self.own_to(Own::Inspect { tab, held: None }, look.to, look.method, look.params);
                out.extension.push(own);
            }
            None => self.flush(tab, out),
        }
    }

    /// The tab is back: the commands that waited go on, in order.
    fn flush(&mut self, tab: i64, out: &mut Out) {
        let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.take()) else { return };
        self.events.push(format!(
            "got tab {tab} back after {} s ({} commands waited)",
            back.since.elapsed().as_secs(),
            back.held.len()
        ));
        for (_, text) in back.held {
            let o = self.on_relay(text);
            out.extension.extend(o.extension);
            out.relay.extend(o.relay);
        }
    }

    /// The tab can't be got back (closed, released from the session, or still taken after [`REATTACH_FOR`]):
    /// Playwright hears it's gone, as it would have at first, and the commands that waited fail.
    fn give_up(&mut self, tab: i64, why: &str, out: &mut Out) {
        self.sent.retain(|_, t| *t != tab);
        let Some(t) = self.tabs.remove(&tab) else { return };
        self.guard.forget(tab);
        self.events.push(format!("couldn't get tab {tab} back ({why})"));
        let error = if why == "closed" {
            "Fleetlayer: the tab was closed.".to_string()
        } else {
            format!("Fleetlayer: Chrome took this tab away and it couldn't be got back ({why}).")
        };
        for (_, held) in t.back.map(|b| b.held).unwrap_or_default() {
            out.relay.extend(failed(&held, &error));
        }
        if why != "closed" {
            self.notes.push(Note::Detached { tab, reason: "target_closed".into() });
            out.relay.push(json!({"method": ON_DETACH, "params": [{"tabId": tab}, "target_closed"]}).to_string());
        }
    }

    /// A message from the extension, on its way to Playwright's relay.
    pub fn on_extension(&mut self, text: String) -> Out {
        let mut out = Out::default();
        let Some(mut text) = self.view_scrub(text) else { return out };
        // Never the forward-auth cookie, in an event's headers or an answer (sc-12049).
        if let Some(stripped) = self.guard.without_forward_auth(&text) {
            text = stripped;
        }
        // A cookie read's answer, without the fleet's own cookies (sc-12034).
        if self.guard.reads_answer(&text)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
            && v.get("method").is_none()
            && let Some(filtered) = self.guard.on_answer(&v)
        {
            text = filtered;
        }
        self.let_go_ends(&text);
        if let Some(tab) = self.let_go_detach(&text) {
            self.view_tab_gone(tab, &mut out);
            return out;
        }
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
        if text.contains("Target.attachedToTarget") || text.contains("Target.detachedFromTarget") {
            self.frame_sessions(&text);
        }
        if self.view.held.is_some() && self.view_event(&text, &mut out) {
            return out;
        }
        if (text.contains("Runtime.executionContext") || text.contains(PERSON_BINDING))
            && let Some(params) = event(&text, ON_EVENT)
            && self.runtime_event(&params, &mut out)
        {
            return out;
        }
        // The extension giving back a tab the bridge is getting back: Playwright still has its page, so it doesn't hear
        // of a new one, and the bridge attaches again now rather than at its next try.
        if let Some(params) = event(&text, ON_CREATED)
            && let Some(tab) = params.first().and_then(|t| t["id"].as_i64())
            && let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.as_mut())
            && !back.attached
        {
            self.events.push(format!("the extension gave tab {tab} back"));
            if back.next.is_some() {
                back.next = None;
                let again = self.attach_again(tab);
                out.extension.push(again);
            }
            return out;
        }
        if let Some(params) = event(&text, ON_DETACH) {
            let tab = params.first().and_then(|p| p["tabId"].as_i64());
            if let Some(tab) = tab {
                self.view_tab_gone(tab, &mut out);
            }
            let reason = params.get(1).and_then(Value::as_str).unwrap_or_default();
            // Taken away while still open (another extension's frame: the person's password manager, most likely):
            // the bridge gets it back, and Playwright never hears it went.
            let closing = tab.and_then(|tab| self.tabs.get(&tab)).is_some_and(|t| t.closing);
            if let Some(tab) = tab
                && reason == "target_closed"
                && !closing
                && self.attached.contains(&tab)
                && let Some(t) = self.tabs.get_mut(&tab)
            {
                let now = Instant::now();
                let back = t.back.get_or_insert(Back {
                    since: now,
                    next: None,
                    held: vec![],
                    attached: false,
                    let_go: false,
                    error: None,
                });
                back.attached = false;
                back.next = None;
                t.worlds.clear();
                self.events
                    .push(format!("Chrome detached the debugger from tab {tab} (target_closed): getting it back"));
                let again = self.attach_again(tab);
                out.extension.push(again);
                return out;
            }
            if let Some(tab) = tab {
                // Let go for good (`released`, `canceled_by_user`) while it was being got back: the commands that
                // waited for it are answered, never left hanging; the detach goes on to Playwright with its reason.
                if let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.take()) {
                    self.events.push(format!("tab {tab} was let go ({reason}) while it was being got back"));
                    let error = format!("Fleetlayer: the tab was let go ({reason}) while it was being got back.");
                    for (_, held) in back.held {
                        out.relay.extend(failed(&held, &error));
                    }
                }
                // Its commands won't be answered now: nothing waits for them (a person's input from the phone).
                self.sent.retain(|_, t| *t != tab);
                self.guard.forget(tab);
                self.tabs.remove(&tab);
            }
            if !closing {
                self.detached(&params);
            }
        } else if let Some(params) = event(&text, ON_REMOVED)
            && let Some(tab) = params.first().and_then(Value::as_i64)
        {
            self.give_up(tab, "closed", &mut out);
            self.view_tab_gone(tab, &mut out);
            self.guard.forget(tab);
            self.tabs.remove(&tab);
            if self.attached.remove(&tab) {
                self.notes.push(Note::Removed { tab });
            }
        }
        if self.attaching.is_empty() && self.own.is_empty() && self.scripts.is_empty() && self.sent.is_empty() {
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
        // Chrome refused a tab's command because another extension's frame is in it, without detaching (seen as
        // "Cannot access a chrome-extension:// URL of different extension" on a navigate): the tab is as good as taken.
        // The command fails as it came; the bridge lets go and gets the tab back, holding what comes meanwhile.
        if let Some(tab) = self.sent.remove(&id)
            && failed
            && text.contains("Cannot access a chrome-extension://")
            && self.attached.contains(&tab)
            && let Some(t) = self.tabs.get_mut(&tab).filter(|t| t.back.is_none())
        {
            let now = Instant::now();
            t.back = Some(Back {
                since: now,
                next: Some(now + REATTACH_EVERY),
                held: vec![],
                attached: false,
                let_go: true,
                error: None,
            });
            t.worlds.clear();
            self.events.push(format!("another extension's frame blocks tab {tab}: letting go and getting it back"));
            self.next += 1;
            self.own.insert(self.next, Own::Release { tab });
            out.extension.push(
                json!({"id": self.next, "method": "chrome.debugger.detach", "params": [{"tabId": tab}]}).to_string(),
            );
        }
        if let Some(own) = self.own.remove(&id) {
            match own {
                Own::View { what, hold, ask } => {
                    let answer = serde_json::from_str::<Value>(&text).unwrap_or_default();
                    self.view_answered((what, hold, ask), &answer, failed, &mut out);
                }
                Own::Emulate { tab } if failed => self.events.push(format!("focus emulation failed for tab {tab}")),
                Own::Emulate { .. } => {}
                Own::QuietAutofill { tab } if failed => {
                    self.events.push(format!("couldn't keep password managers' menus out of tab {tab}"))
                }
                Own::QuietAutofill { .. } => {}
                Own::Inspect { tab, held: None }
                    if (failed
                        || serde_json::from_str::<Value>(&text).unwrap_or_default()["result"]["targetInfo"]["url"]
                            .as_str()
                            .is_none())
                        && self.tabs.get(&tab).is_some_and(|t| t.back.is_some()) =>
                {
                    // A tab got back that fails its first commands is still taken (Chrome let the attach and the
                    // probe through with the other extension's frame still there): let go and try again, with its
                    // commands still waiting, rather than calling its page unknown and refusing it for good.
                    self.events.push(format!("tab {tab} doesn't answer yet after being got back: trying again"));
                    if let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.as_mut()) {
                        back.attached = false;
                        back.next = Some(Instant::now() + REATTACH_EVERY);
                    }
                    self.next += 1;
                    self.own.insert(self.next, Own::Release { tab });
                    out.extension.push(
                        json!({"id": self.next, "method": "chrome.debugger.detach", "params": [{"tabId": tab}]})
                            .to_string(),
                    );
                }
                Own::Relook { tab, held } => {
                    let answer = serde_json::from_str::<Value>(&text).unwrap_or_default();
                    if !failed
                        && answer["result"]["targetInfo"]["url"].as_str().is_some()
                        && let Some(l) = self.guard.inspected(tab, &answer)
                    {
                        self.events.push(l);
                    }
                    // Still unknown: refused as before (the next command asks again).
                    let o = self.on_relay_after_look(held);
                    out.extension.extend(o.extension);
                    out.relay.extend(o.relay);
                }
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
                    match held {
                        Some(held) => out.relay.push(held),
                        None => self.flush(tab, &mut out),
                    }
                }
                Own::Quiet => {}
                Own::Fill { n } => {
                    let answer = serde_json::from_str::<Value>(&text).unwrap_or_default();
                    let said = if failed {
                        String::new()
                    } else {
                        answer["result"]["result"]["value"].as_str().unwrap_or_default().to_string()
                    };
                    self.fill_answer(n, said, &mut out);
                }
                Own::Reattach { tab } if failed => {
                    let error = serde_json::from_str::<Value>(&text).unwrap_or_default()["error"].to_string();
                    // Closed: nothing to wait for. Anything else is tried again under the usual windows, "not owned
                    // by this client" included: the Playwright Extension from 0.7 (and Fleetlayer for Chrome, built
                    // on it) drops a tab Chrome detached and gives it back only once Chrome lets it attach, so while
                    // another extension's frame stays in it (the person filling a sign-in from their password
                    // manager) every try answers that. Before 0.7 the tab stayed the client's and "not owned" meant
                    // the person had moved it out of the session's group; the extension doesn't tell the two apart
                    // now, so a tab dragged away waits out the window too (sc-11973: giving up at once lost every
                    // tab a frame took, even for a moment).
                    if error.contains("No tab") {
                        self.give_up(tab, "it isn't this session's tab any more", &mut out);
                    } else if let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.as_mut()) {
                        back.next = Some(Instant::now() + REATTACH_EVERY);
                        // Chrome's words, cut short: what keeps the tab away, once each time it changes.
                        let words: String = error.trim_matches('"').chars().take(160).collect();
                        if back.error.as_deref() != Some(words.as_str()) {
                            self.events.push(format!("Chrome won't attach tab {tab} again yet: {words}"));
                            back.error = Some(words);
                        }
                    }
                }
                Own::Reattach { tab } => {
                    // Attached, as far as Chrome says: see that it answers before anything else goes to it.
                    if self.tabs.get(&tab).is_some_and(|t| t.back.is_some()) {
                        let probe = self.own(Own::Probe { tab }, tab, "Target.getTargetInfo", json!({}));
                        out.extension.push(probe);
                    }
                }
                Own::Probe { tab } if failed => {
                    // Still taken (the other extension's frame is there): let go, and try again in a second.
                    self.events.push(format!("tab {tab} doesn't answer yet: trying again"));
                    if let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.as_mut()) {
                        back.next = Some(Instant::now() + REATTACH_EVERY);
                    }
                    self.next += 1;
                    self.own.insert(self.next, Own::Release { tab });
                    out.extension.push(
                        json!({"id": self.next, "method": "chrome.debugger.detach", "params": [{"tabId": tab}]})
                            .to_string(),
                    );
                }
                Own::Probe { tab } => {
                    if let Some(back) = self.tabs.get_mut(&tab).and_then(|t| t.back.as_mut()) {
                        back.attached = true;
                        self.reattached(tab, &mut out);
                    }
                }
                // An extension that can't detach a tab and keep it (one before Fleetlayer's chrome.debugger.detach) leaves
                // the debugger attached, and the next attach finds the same stuck tab.
                Own::Release { tab } if failed => {
                    let error = serde_json::from_str::<Value>(&text).unwrap_or_default()["error"].to_string();
                    let words: String = error.trim_matches('"').chars().take(160).collect();
                    self.events.push(format!("couldn't let go of tab {tab} before getting it back: {words}"));
                }
                Own::Release { .. } => {}
                Own::Close { tab } => self.closed(tab, failed),
                Own::LetGo { tab } => self.released(tab, failed),
                Own::Replay { tab, script } => {
                    let answer = serde_json::from_str::<Value>(&text).unwrap_or_default();
                    if let Some(old) = script
                        && let Some(new) = answer["result"]["identifier"].as_str()
                        && let Some(t) = self.tabs.get_mut(&tab)
                    {
                        t.renamed.insert(old, new.to_string());
                    }
                }
                Own::Guard { tab, method } if failed => {
                    self.events.push(format!("the guard's {method} failed for tab {tab}"))
                }
                Own::Guard { .. } => {}
                Own::Fulfil { tab, to, request } if failed => {
                    self.events.push(format!("the guard's page for tab {tab} wasn't taken: failing the request"));
                    let params = json!({"requestId": request, "errorReason": "BlockedByClient"});
                    let fail =
                        self.own_to(Own::Guard { tab, method: "Fetch.failRequest" }, to, "Fetch.failRequest", params);
                    out.extension.push(fail);
                }
                Own::Fulfil { .. } => {}
                Own::Focus { tab, held, n, window, pm, .. } => {
                    let settled = self.settle(held, n, window, !failed);
                    out.extension.push(settled);
                    if !failed {
                        self.shown(tab, Instant::now());
                    }
                    // The person fills a sign-in form there: their password manager may fill this tab, and only it.
                    if !failed && pm {
                        let off = self.person(tab);
                        out.extension.extend(off);
                    }
                }
            }
        } else if let Some(tab) = self.attaching.remove(&id) {
            if !failed {
                self.attached.insert(tab);
                self.tabs.insert(tab, Tab { used: Some(Instant::now()), ..Tab::default() });
                // Before the relay hears the tab is attached, so it's on for the tab's first command.
                let prepared = self.prepare(tab);
                out.extension.extend(prepared);
                // The guard: interception on, and the attach answered to the relay only once the guard knows where
                // the tab's page is.
                let mut commands = self.guard.on_attached(tab);
                if let Some(look) = commands.pop() {
                    let own = self.guard_commands(tab, commands);
                    out.extension.extend(own);
                    let own = self.own_to(Own::Inspect { tab, held: Some(text) }, look.to, look.method, look.params);
                    out.extension.push(own);
                    return out;
                }
            }
            out.relay.push(text);
        } else {
            // Playwright's init script: Chrome's identifier for it, so its removal can be matched after a re-attach.
            if let Some((tab, key)) = self.scripts.remove(&id)
                && let Some(identifier) = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|a| a["result"]["identifier"].as_str().map(String::from))
                && let Some(entry) = self.tabs.get_mut(&tab).and_then(|t| t.setup.iter_mut().find(|(k, _)| *k == key))
            {
                entry.1.script = Some(identifier);
            }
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
        // Documents that didn't answer a fill in time count as having no field.
        let late: Vec<u64> = self
            .fills
            .iter()
            .filter(|(_, f)| now.duration_since(f.since) >= if f.probe { FOCUS } else { FILL_PUT_WAIT })
            .map(|(n, _)| *n)
            .collect();
        for n in late {
            if let Some(f) = self.fills.remove(&n) {
                out.extension.push(self.fill_settle(n, f));
            }
        }
        let taken: Vec<i64> = self.tabs.iter().filter(|(_, t)| t.back.is_some()).map(|(tab, _)| *tab).collect();
        for tab in taken {
            let Some(t) = self.tabs.get_mut(&tab) else { continue };
            // The person clicked or typed in the tab since the agent last did, or was shown it to sign in: they may be
            // filling it from their password manager. Nobody else will close a frame in it.
            let person = t.person;
            let Some(back) = t.back.as_mut() else { continue };
            // Commands that have waited long enough fail with what the agent should do; the rest keep waiting.
            let (late, kept): (Vec<_>, Vec<_>) =
                back.held.drain(..).partition(|(at, _)| now.duration_since(*at) >= HOLD);
            back.held = kept;
            out.relay.extend(late.iter().filter_map(|(_, held)| failed(held, BUSY)));
            if back.attached {
                continue;
            }
            if back.let_go && now.duration_since(back.since) >= REATTACH_FRAME_FOR {
                self.give_up(tab, "another extension's frame stayed in it for a minute", &mut out);
            } else if !person && now.duration_since(back.since) >= REATTACH_FRAME_FOR {
                self.give_up(tab, "still taken after a minute, with nobody at it to close what took it", &mut out);
            } else if now.duration_since(back.since) >= REATTACH_FOR {
                self.give_up(tab, "still taken after ten minutes", &mut out);
            } else if back.next.is_some_and(|next| now >= next) {
                back.next = None;
                let again = self.attach_again(tab);
                out.extension.push(again);
            }
        }
        let idle = self.close_idle_tabs(now);
        out.extension.extend(idle.extension);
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
                // The longer ones first: the others are their beginnings.
                let pm = |s: &str| format!("{s}{WITH_PASSWORD_MANAGER}");
                held.replace(&marker(k, n, &pm(WINDOW)), &now)
                    .replace(&marker(k, n, &pm(PENDING)), &now)
                    .replace(&marker(k, n, WINDOW), &now)
                    .replace(&marker(k, n, PENDING), &now)
            }
            None => held,
        }
    }
}

/// The relay's command answered with an error, as the extension answers one.
fn failed(command: &str, error: &str) -> Option<String> {
    let id = serde_json::from_str::<Head>(command).ok()?.id?;
    Some(json!({"id": id, "error": error}).to_string())
}

/// The connect page's address with the bridge's address in place of the relay's (and the session's, [`SESSION_ENV`],
/// in place of any the page had), the relay's address, and whether the page carries a token (the extension then
/// connects by itself). None when the address isn't a connect page's (no `mcpRelayUrl`), or the relay isn't on this
/// machine. With `extension`, the page is that extension's ([`EXTENSION_ENV`]).
pub fn reroute(
    page: &str,
    port: u16,
    session: Option<&str>,
    extension: Option<&str>,
) -> Option<(String, String, bool)> {
    let mut url = reqwest::Url::parse(page).ok()?;
    if url.scheme() != "chrome-extension" {
        return None;
    }
    if let Some(id) = extension {
        url.set_host(Some(id)).ok()?;
    }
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
    let mut query = url.query_pairs_mut();
    query.clear().extend_pairs(
        pairs
            .iter()
            .filter(|(k, _)| k != "fleetlayerSession")
            .map(|(k, v)| (k.as_str(), if k == "mcpRelayUrl" { own.as_str() } else { v.as_str() })),
    );
    if let Some(session) = session {
        query.append_pair("fleetlayerSession", session);
    }
    drop(query);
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
    /// [`FILL_ENV`].
    pub fill: bool,
    /// [`VIEW_ENV`].
    pub view: Option<std::path::PathBuf>,
    /// [`SESSION_ENV`].
    pub session: Option<String>,
    /// [`EXTENSION_ENV`] ([`extension_setting`]).
    pub extension: Option<String>,
    /// [`CLOSE_IDLE_ENV`].
    pub close_idle: Option<Duration>,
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
            // On unless the tool's settings turn it off for the whole browser: an agent's tab keeps password managers'
            // menus out, so Chrome doesn't take the tab away (Nathan, 3 Dec 2026).
            hide_password_managers: !var(HIDE_PASSWORD_MANAGERS_ENV)
                .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off")),
            fill: var(FILL_ENV).is_some_and(|v| v == "1"),
            view: var(VIEW_ENV).map(Into::into),
            session: var(SESSION_ENV),
            extension: Some(extension_setting(var(EXTENSION_ENV).as_deref())),
            close_idle: idle::close_idle(var(CLOSE_IDLE_ENV).as_deref()),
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

/// The ID a relay message starts with (`{"id":12,…`), read without parsing the rest.
fn leading_id(text: &str) -> Option<u64> {
    let digits = text
        .trim_start()
        .strip_prefix('{')?
        .trim_start()
        .strip_prefix("\"id\"")?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse().ok()
}

fn spawn(cmd: &[String]) -> std::io::Result<()> {
    let mut c = std::process::Command::new(&cmd[0]);
    // The browser and what it starts (native messaging hosts, helpers) never see the node's own settings and keys
    // (the bridge's focus key among them, sc-10114).
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("FLEETLAYER_") {
            c.env_remove(k);
        }
    }
    c.args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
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
                    #[allow(clippy::result_large_err, reason = "the type tungstenite's handshake callback takes")]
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
    let Settings {
        chrome,
        key,
        log: to,
        ready,
        notes,
        refused,
        hide_password_managers,
        fill,
        view: view_path,
        session,
        extension,
        close_idle,
    } = settings;
    let log = |line: &str| log(to.as_deref(), line);
    let macos = cfg!(target_os = "macos");
    // The address comes last; with none (only switches), just bring the browser up.
    let page = if args.last().is_some_and(|a| !a.starts_with('-')) { args.pop() } else { None };
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let Some((page, relay, token)) =
        page.as_deref().and_then(|p| reroute(p, port, session.as_deref(), extension.as_deref()))
    else {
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

    // A person's view of the agent's tab comes through this socket, from the node (`browser_bridge_view.rs`).
    let (view_tx, mut view_rx) = tokio::sync::mpsc::channel::<view::FromNode>(32);
    let mut view_out: Option<tokio::sync::mpsc::Sender<String>> = None;
    let view_path = match (view_path, key.clone().filter(|k| !k.is_empty())) {
        (Some(path), Some(k)) => match view::bind(&path) {
            Ok(listener) => {
                tokio::spawn(view::listen(listener, k, view_tx.clone()));
                Some(path)
            }
            Err(e) => {
                log(&format!("no view socket, so no phone can see this browser's tabs: {e}"));
                None
            }
        },
        _ => None,
    };
    let mut state = Bridge::new(key);
    state.hide_password_managers = hide_password_managers;
    state.fill = fill;
    log(if hide_password_managers {
        "hiding password managers' menus in agents' tabs"
    } else {
        "password managers work in agents' tabs"
    });
    state.can_raise = raise(chrome.as_deref(), macos).is_some();
    state.close_idle = close_idle;
    log(&idle::describe(close_idle));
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
        let mut out = tokio::select! {
            Some(m) = view_rx.recv() => match m {
                view::FromNode::Connected(tx) => {
                    view_out = Some(tx);
                    continue;
                }
                view::FromNode::Line(l) => state.on_view(&l, Instant::now()),
                view::FromNode::Gone => {
                    view_out = None;
                    state.view_gone()
                }
            },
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
            _ = tick.tick() => {
                let mut o = state.expire(Instant::now());
                let v = state.view_expire(Instant::now());
                o.extension.extend(v.extension);
                o.view.extend(v.view);
                o
            }
        };
        // The person's input that waited for the agent's commands in flight.
        let flushed = state.view_flush();
        out.extension.extend(flushed.extension);
        out.view.extend(flushed.view);
        if let Some(tx) = &view_out {
            let mut behind = false;
            for l in out.view.drain(..) {
                // Frames wait for the phone's ack, so the channel fills only when the node has stopped reading. A
                // `dropped` may go missing; anything else lost would freeze the view, so it ends instead.
                if tx.try_send(l.clone()).is_err() && !l.starts_with(r#"{"dropped""#) {
                    behind = true;
                    break;
                }
            }
            if behind {
                view_out = None;
                let gone = state.view_gone();
                out.extension.extend(gone.extension);
            }
        }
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
    drop(view_tx);
    if let Some(path) = &view_path {
        let _ = std::fs::remove_file(path);
    }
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
#[path = "browser_bridge_tests.rs"]
mod tests;

#[cfg(test)]
mod golden {
    /// A fill sealed before a crypto crate upgrade opens the same after it (sc-9724; made with chacha20poly1305 0.10).
    #[test]
    fn a_fill_sealed_before_opens() {
        let sealed = "020202020202020202020202bb462da2c24eecdc16df6a53d56ffcb5090ceddb9db8f84d809564b70c";
        assert_eq!(super::open_fill("focus", 3, sealed).unwrap().as_slice(), br#"{"value":"x"}"#);
        assert!(super::open_fill("focus", 4, sealed).is_none(), "bound to its marker");
    }
}
