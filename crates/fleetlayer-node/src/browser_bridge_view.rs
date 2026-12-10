//! A person's view of an agent's tab: the bridge's half (sc-9817, stages B2 and C).
//!
//! The node connects to the bridge's view socket ([`VIEW_ENV`]) for a phone it has sealed a view with
//! (`browser_view.rs`), proves it holds the connection's key ([`answer`]), and passes the phone's messages on as JSON
//! lines. The bridge then:
//!
//! - **holds the agent's tab**: the one the agent last sent a command to, once it knows where the tab is (never one
//!   of the fleet's own pages, one the agent is recording, or one another page opened and can still reach). While
//!   it's held, every command of the agent's in every tab of the connection is answered with [`BUSY`] except what
//!   keeps the tabs alive ([`held_allows`]), as are the extension's own tab and window calls; scripts in the other
//!   tabs it has attached are paused; what the held page logs never reaches Playwright, and its requests only bare.
//!   The person's input goes in, in order, once the agent's commands already sent are answered (those sent before
//!   the hold: at most [`HELD_WAIT`] in the held tab, [`OTHERS_WAIT`] in others);
//! - **shows it**: the tab's address first, and again whenever its top frame navigates, then Chrome's screencast of
//!   it, each frame swallowed before Playwright sees it and sent to the node, numbered, and acked to Chrome only when
//!   the phone acks it (one frame in flight);
//! - **takes the person's input**: a tap or a scroll names the frame it aimed at, and is dropped unless that frame is
//!   the newest or shows the page at the same scroll and scale (a navigation clears them all); text and a few keys go
//!   to the focused field; the page can be reloaded; a sign-in form is found and filled in the bridge's own world,
//!   only in the frame whose origin the phone showed. Phone input never counts as the person at the computer: the
//!   password-manager marks stay on, and for a moment after the hold too;
//! - **lets go**: when the node says so, when the node's connection goes, when nothing comes from the phone for
//!   [`LEASE`], when the tab goes, the agent detaches it or goes to one of the fleet's own pages, or the page opens a
//!   dialog (the agent's handler answers it). The other tabs' scripts run again.
//!
//! Messages from the node: `start {who}`, `tap {frame, x, y}`, `scroll {frame, x, y, dx, dy}` (x and y are fractions of
//! the frame), `text {s}`, `key {name}`, `reload`, `probe`, `fill {username, password, origin, submit}`,
//! `ack {frame}`, `ping`, `end`. To the node: `started {tab, url}`, `at {url}`, `frame {n, jpeg, w, h}`,
//! `login {origin, username}`, `filled {state}`, `dropped {why}`, `ended {why}`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use hmac::{KeyInit as _, Mac as _};
use serde_json::{Value, json};

use super::{Bridge, FILL_NO_FIELD, FILL_ORIGIN, FILL_UNKNOWN, FILLED, ON_EVENT, Out, Own, event};

/// The bridge's view socket: a Unix socket path the node chose, in its own state folder.
pub const VIEW_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE_VIEW";
/// What the agent is told while a person holds its tab.
pub const BUSY: &str = "the person is using a tab of this browser from their phone: every call in its tabs fails until \
                        they hand it back (you'll be told)";
/// How long after a hold the page's word that the person is at the computer is still taken to be the phone's input.
const AFTER_HOLD: Duration = Duration::from_secs(2);
/// How long a hold lasts with nothing from the phone.
pub const LEASE: Duration = Duration::from_secs(10);
/// The frames a tap may still aim at.
const FRAMES_KEPT: usize = 8;
/// The most text one message may type.
const TEXT_MAX: usize = 2000;
/// Phone input waiting for the agent's commands already sent.
const QUEUED_MAX: usize = 16;
/// The largest scroll one message may make, in CSS pixels.
const SCROLL_MAX: f64 = 4000.0;
/// What the node's proof is over, before the bridge's challenge.
const PROOF_LABEL: &[u8] = b"fleetlayer-browser-view-local/1\0";

/// The agent's commands a held tab still takes: only what keeps it alive (requests let through unchanged or failed,
/// a new target let run, domains switched on). Everything else waits for the hand-back.
fn held_allows(method: &str, params: &Value) -> bool {
    match method {
        "Runtime.runIfWaitingForDebugger" | "Target.setAutoAttach" | "Page.getFrameTree" | "Fetch.failRequest" => true,
        "Fetch.continueRequest" => {
            params.as_object().is_some_and(|o| o.keys().all(|k| k == "requestId" || k == "interceptResponse"))
        }
        "Fetch.continueWithAuth" => {
            matches!(params["authChallengeResponse"]["response"].as_str(), Some("Default" | "CancelAuth"))
        }
        // Switching a domain off would stop the events the bridge follows the tab with (where it is, its pictures).
        // Only the domains a page (or a new target) needs to run are switched on: a debugger would stop the page at a
        // `debugger;` statement for the whole hold, WebAuthn would route the person's passkeys to the agent's virtual
        // authenticators, FedCm and DeviceAccess would send their prompts where nobody answers them, and Autofill
        // would report what Chrome fills in (sc-10114).
        m => m.strip_suffix(".enable").is_some_and(|d| HELD_DOMAINS.contains(&d)),
    }
}

/// The domains the agent may switch on while a person holds its browser.
const HELD_DOMAINS: &[&str] =
    &["Page", "Runtime", "Network", "Fetch", "Log", "Target", "Inspector", "Security", "Performance"];

/// The most requests a hold keeps the agent from asking the posted data of.
const POSTED_MAX: usize = 4096;

/// The keys a phone may press, with their virtual key codes.
const KEYS: &[(&str, &str, i64)] = &[
    ("Enter", "Enter", 13),
    ("Backspace", "Backspace", 8),
    ("Tab", "Tab", 9),
    ("Escape", "Escape", 27),
    ("ArrowUp", "ArrowUp", 38),
    ("ArrowDown", "ArrowDown", 40),
    ("ArrowLeft", "ArrowLeft", 37),
    ("ArrowRight", "ArrowRight", 39),
];

/// The node's proof for the bridge's `challenge`: an HMAC of it under the connection's key.
pub fn answer(key: &str, challenge: &[u8]) -> String {
    let mut m = hmac::Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("any key length");
    m.update(PROOF_LABEL);
    m.update(challenge);
    hex::encode(m.finalize().into_bytes())
}

/// Whether `proof` is the node's answer to `challenge`, compared in constant time.
pub fn proves(key: &str, challenge: &[u8], proof: &str) -> bool {
    let Ok(bytes) = hex::decode(proof.trim()) else { return false };
    let mut m = hmac::Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("any key length");
    m.update(PROOF_LABEL);
    m.update(challenge);
    m.verify_slice(&bytes).is_ok()
}

/// What the bridge keeps for views: the tab a person holds, the last one handed back and when, and the tabs the agent
/// is recording (a view would take their screencast over).
#[derive(Debug, Default)]
pub struct Views {
    pub held: Option<Held>,
    released: Option<(i64, Instant)>,
    recording: std::collections::BTreeSet<i64>,
    /// Holds made, so an answer to an earlier hold's command never touches a later one.
    holds: u64,
    /// The phone's looks and fills asked, so a late answer never counts for a later one.
    asks: u64,
    /// Requests the person's page sent while they held it (the newest [`POSTED_MAX`]): the agent never gets their
    /// posted data.
    posted: std::collections::HashSet<String>,
    posted_order: VecDeque<String>,
    /// More requests than [`POSTED_MAX`] came during holds, so some the person's page sent are no longer known: from
    /// then on the agent gets no request's posted data at all (sc-10114).
    posted_overflowed: bool,
}

impl Views {
    /// Whether the person holds the tab from their phone, or the agent is recording its screen: in use either way, so
    /// it never closes for being idle (`browser_bridge_idle.rs`).
    pub(super) fn in_use(&self, tab: i64) -> bool {
        self.held.as_ref().is_some_and(|h| h.tab == tab) || self.recording.contains(&tab)
    }

    fn remember_posted(&mut self, id: &str) {
        if self.posted.insert(id.to_string()) {
            self.posted_order.push_back(id.to_string());
            while self.posted_order.len() > POSTED_MAX {
                if let Some(old) = self.posted_order.pop_front() {
                    self.posted.remove(&old);
                    self.posted_overflowed = true;
                }
            }
        }
    }
}

/// A tab a person holds.
#[derive(Debug)]
pub struct Held {
    pub tab: i64,
    who: String,
    heard: Instant,
    /// Which hold it is ([`Views::holds`]).
    n: u64,
    /// Where it is, once the bridge knows (nothing is shown before), and its top frame's ID.
    url: Option<String>,
    main: String,
    /// Where its top frame went while the bridge was still asking where it is: newer than that answer.
    went: Option<String>,
    /// The phone's look for a sign-in form, or its fill, waiting for the tab's documents to answer.
    asking: Option<Asking>,
    /// The agent's other tabs, their scripts stopped while the person holds this one: code the agent left running
    /// there can't reach the held page meanwhile.
    stilled: Vec<i64>,
    /// When it was held, and the agent's commands then in flight: the person's input waits for those at most
    /// [`HELD_WAIT`] in this tab and [`OTHERS_WAIT`] in others (one waiting on a paused tab's scripts, or on a page
    /// condition that never comes, would never finish).
    since: Instant,
    before: std::collections::HashSet<u64>,
    /// The frames shown lately, newest last.
    frames: VecDeque<Shown>,
    next_frame: u64,
    /// Phone input waiting for the agent's commands for the tab that were sent before it.
    queued: Vec<Value>,
}

/// One frame sent to the phone.
#[derive(Debug, Clone)]
struct Shown {
    n: u64,
    /// Chrome's ID for acking it.
    ack: i64,
    acked: bool,
    w: f64,
    h: f64,
    top: f64,
    /// The page's scroll and scale when it was taken: a tap aims at what's under it only while they're the same.
    at: (f64, f64, f64),
}

fn line(v: Value) -> String {
    v.to_string()
}

impl Bridge {
    /// One line from the node's view connection.
    pub fn on_view(&mut self, text: &str, now: Instant) -> Out {
        let mut out = Out::default();
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            out.view.push(line(json!({"dropped": {"why": "not a message the bridge reads"}})));
            return out;
        };
        let Some((kind, body)) =
            v.as_object().and_then(|o| o.iter().next()).filter(|_| v.as_object().is_some_and(|o| o.len() == 1))
        else {
            out.view.push(line(json!({"dropped": {"why": "not a message the bridge reads"}})));
            return out;
        };
        if kind == "start" {
            self.view_start(body, now, &mut out);
            return out;
        }
        let Some(held) = self.view.held.as_mut() else {
            out.view.push(line(json!({"ended": {"why": "the tab isn't held"}})));
            return out;
        };
        held.heard = now;
        match kind.as_str() {
            "ping" => {}
            "end" => self.view_end("the person handed the tab back", &mut out),
            "ack" => self.view_ack(body, &mut out),
            "tap" | "scroll" | "text" | "key" | "probe" | "fill" | "reload" => {
                let input = json!({kind.as_str(): body});
                // The agent's commands already sent finish first, and earlier input goes in before this.
                if self.view_waits(now) || self.view.held.as_ref().is_some_and(|h| !h.queued.is_empty()) {
                    let held = self.view.held.as_mut().expect("held");
                    if held.queued.len() >= QUEUED_MAX {
                        out.view.push(line(json!({"dropped": {"why": "the agent's tab is busy: try again"}})));
                    } else {
                        held.queued.push(input);
                    }
                } else {
                    self.view_input(&input, &mut out);
                }
            }
            _ => out.view.push(line(json!({"dropped": {"why": "not a message the bridge reads"}}))),
        }
        out
    }

    /// The phone's input that waited for the agent's commands, once none is left in flight.
    pub fn view_flush(&mut self) -> Out {
        self.view_flush_at(Instant::now())
    }

    fn view_flush_at(&mut self, now: Instant) -> Out {
        let mut out = Out::default();
        if self.view.held.as_ref().is_none_or(|h| h.queued.is_empty()) || self.view_waits(now) {
            return out;
        }
        let Some(held) = self.view.held.as_mut() else { return out };
        if held.queued.is_empty() {
            return out;
        }
        let queued = std::mem::take(&mut held.queued);
        for input in queued {
            self.view_input(&input, &mut out);
        }
        out
    }

    /// Whether the person's input waits: for the agent's commands sent before the hold, at most [`HELD_WAIT`] in the
    /// held tab and [`OTHERS_WAIT`] in others, and for those it let through in the held tab since.
    fn view_waits(&self, now: Instant) -> bool {
        let Some(held) = self.view.held.as_ref() else { return false };
        let waited = now.duration_since(held.since);
        self.sent.iter().any(|(id, t)| match (held.before.contains(id), *t == held.tab) {
            (true, true) => waited < HELD_WAIT,
            (true, false) => waited < OTHERS_WAIT,
            (false, here) => here,
        })
    }

    /// The hold ends after [`LEASE`] with nothing from the phone.
    pub fn view_expire(&mut self, now: Instant) -> Out {
        let mut out = Out::default();
        if self.view.held.as_ref().is_some_and(|h| now.duration_since(h.heard) >= LEASE) {
            self.view_end("nothing came from the phone for 10 seconds", &mut out);
        }
        // Documents that never answered a look or a fill (a page's submit handler that blocks): settled as they are.
        let late = self.view.held.as_ref().and_then(|h| h.asking.as_ref()).is_some_and(|a| {
            now.duration_since(a.since) >= if a.what == "probe" { ASK_PROBE_WAIT } else { ASK_FILL_WAIT }
        });
        if late && let Some(a) = self.view.held.as_mut().and_then(|h| h.asking.take()) {
            self.view_settle(a, &mut out);
        }
        out
    }

    /// The node's connection went: the agent gets its tab back.
    pub fn view_gone(&mut self) -> Out {
        let mut out = Out::default();
        if self.view.held.is_some() {
            self.view_end("the phone's connection ended", &mut out);
        }
        out
    }

    /// The relay's message `text`, before anything else reads it: Some(what to send) when it's for a held tab and the
    /// bridge answers it itself ([`Self::view_tab_call`], [`Self::view_on_relay`]).
    pub(super) fn view_relay(&mut self, text: &str) -> Option<Out> {
        if self.view.held.is_some() {
            // Read as JSON, never by what the text happens to contain; what isn't JSON goes nowhere.
            let Ok(v) = serde_json::from_str::<Value>(text) else { return Some(Out::default()) };
            let method = v["method"].as_str().unwrap_or_default();
            if !method.starts_with("chrome.debugger.") {
                return self.view_tab_call(&v);
            }
            let Some(tab) = v["params"][0]["tabId"].as_i64() else {
                // A debuggee that isn't a tab (an extension's, a target's): nothing the hold can check, so refused.
                let busy = (method == "chrome.debugger.sendCommand")
                    .then(|| json!({"id": v["id"], "error": BUSY}).to_string());
                return busy.map(|b| Out { relay: vec![b], ..Default::default() });
            };
            return self.view_on_relay(tab, &v);
        }
        // A method name written with JSON escapes (`\u0061`) is read like any other: a message with one is parsed.
        if !text.contains("Screencast") && !text.contains("getRequestPostData") && !text.contains("\\u") {
            return None;
        }
        let v = serde_json::from_str::<Value>(text).ok()?;
        let tab = v["params"][0]["tabId"].as_i64()?;
        self.view_on_relay(tab, &v)
    }

    /// The agent's command `v` for `tab` while a person may hold it: Some(what to send) when the bridge handles it
    /// itself. Every command for the held tab is refused but [`held_allows`]'s (the focus markers and secret fills
    /// among them); the agent detaching the tab ends the hold. Its screencasts are noted, so a tab it records isn't
    /// held.
    pub(super) fn view_on_relay(&mut self, tab: i64, v: &Value) -> Option<Out> {
        let method = v["params"][1].as_str().unwrap_or_default();
        let top = v["params"][0].get("sessionId").is_none_or(Value::is_null);
        if v["method"] == "chrome.debugger.sendCommand" && top {
            match method {
                "Page.startScreencast" => drop(self.view.recording.insert(tab)),
                "Page.stopScreencast" => drop(self.view.recording.remove(&tab)),
                _ => {}
            }
        }
        if v["method"] == "chrome.debugger.sendCommand"
            && method == "Network.getRequestPostData"
            && (self.view.posted_overflowed
                || v["params"][2]["requestId"].as_str().is_none_or(|r| self.view.posted.contains(r)))
        {
            self.events.push("refused the agent the data a person's page posted while they held it".into());
            return Some(Out { relay: vec![json!({"id": v["id"], "error": BUSY}).to_string()], ..Default::default() });
        }
        // While a person holds a tab, every tab of the agent's browser keeps only what keeps it alive: from another
        // tab on the same site, the agent could otherwise read or change the held page (`window.open` gives one tab
        // the other's document).
        self.view.held.as_ref()?;
        let mut out = Out::default();
        match v["method"].as_str() {
            Some("chrome.debugger.sendCommand") if !held_allows(method, &v["params"][2]) => {
                self.events
                    .push(format!("refused the agent's {method} in tab {tab}: a person holds a tab of this browser"));
                out.relay.push(json!({"id": v["id"], "error": BUSY}).to_string());
                Some(out)
            }
            Some("chrome.debugger.detach") if self.held_by_phone(tab) => {
                self.view_end("the agent's browser let go of the tab", &mut out);
                out.extension.push(v.to_string());
                Some(out)
            }
            _ => None,
        }
    }

    /// Whether the page's word that the person is at the computer, for `tab`, is the phone's input instead: while a
    /// phone holds the tab, and for [`AFTER_HOLD`] after (the page sees the phone's input as trusted input).
    pub(super) fn phone_input(&self, tab: i64) -> bool {
        self.held_by_phone(tab) || self.view.released.is_some_and(|(t, at)| t == tab && at.elapsed() < AFTER_HOLD)
    }

    fn held_by_phone(&self, tab: i64) -> bool {
        self.view.held.as_ref().is_some_and(|h| h.tab == tab)
    }

    /// An event for the held tab that's the view's own: a screencast frame (swallowed, sent to the phone), its top
    /// frame going somewhere (the phone hears where; older frames can't be aimed at; one of the fleet's own pages ends
    /// the hold), or a dialog opening (the hold ends, so the agent's handler can answer it). True when Playwright
    /// mustn't see it.
    pub(super) fn view_event(&mut self, text: &str, out: &mut Out) -> bool {
        let Some(tab) = self.view.held.as_ref().map(|h| h.tab) else { return false };
        let Some(p) = event(text, ON_EVENT) else { return false };
        if p.first().and_then(|t| t["tabId"].as_i64()) != Some(tab) || !p[0].get("sessionId").is_none_or(Value::is_null)
        {
            return false;
        }
        match p.get(1).and_then(Value::as_str).unwrap_or_default() {
            "Page.screencastFrame" => {
                self.view_frame(&p[2], out);
                true
            }
            "Page.frameNavigated" if p[2]["frame"].get("parentId").is_none_or(Value::is_null) => {
                let url = p[2]["frame"]["url"].as_str().unwrap_or_default().to_string();
                self.view_went(&url, out);
                false
            }
            "Page.navigatedWithinDocument" => {
                let main = self.view.held.as_ref().is_some_and(|h| p[2]["frameId"].as_str() == Some(h.main.as_str()));
                if main {
                    let url = p[2]["url"].as_str().unwrap_or_default().to_string();
                    self.view_went(&url, out);
                }
                false
            }
            "Page.javascriptDialogOpening" => {
                self.view_end("the page opened a dialog: the agent has the tab back to answer it", out);
                false
            }
            _ => false,
        }
    }

    /// The held tab's top frame is at `url` now.
    fn view_went(&mut self, url: &str, out: &mut Out) {
        if self.guard.refuses(url) {
            self.view_end("the tab went to one of the fleet's own pages", out);
            return;
        }
        let Some(held) = self.view.held.as_mut() else { return };
        held.frames.clear();
        if held.url.is_some() {
            held.url = Some(url.to_string());
            out.view.push(line(json!({"at": {"url": url}})));
        } else {
            held.went = Some(url.to_string());
        }
    }

    /// One of the extension's own calls (not the debugger's) while a tab is held: refused when it names the held tab
    /// (on its own, as `{tabId}` or in a list) or names no tab at all (Chrome would take the active one, maybe the
    /// held one). A new tab of the agent's own (`chrome.tabs.create`) is fine.
    pub(super) fn view_tab_call(&mut self, v: &Value) -> Option<Out> {
        let tab = self.view.held.as_ref()?.tab;
        let method = v["method"].as_str()?;
        if !method.starts_with("chrome.") || method.starts_with("chrome.debugger.") || method == "chrome.tabs.create" {
            return None;
        }
        self.events.push(format!("refused the agent's {method}: a person holds tab {tab}"));
        Some(Out { relay: vec![json!({"id": v["id"], "error": BUSY}).to_string()], ..Default::default() })
    }

    /// A request event from the extension for a tab a phone holds or just held: every request is remembered (under its
    /// network ID and its interception ID), so the agent can never ask for what it posted, and any posted data comes
    /// out before Playwright (and so the agent) sees it.
    pub(super) fn view_scrub(&mut self, text: String) -> Option<String> {
        let recent = self.view.released.is_some_and(|(_, at)| at.elapsed() < AFTER_HOLD);
        if self.view.held.is_none() && !recent {
            return Some(text);
        }
        let worth = text.contains("Network.")
            || text.contains("Fetch.requestPaused")
            || text.contains("Fetch.authRequired")
            || text.contains("WebAuthn.")
            || text.contains("Autofill.")
            || text.contains("\\u")
            || text.contains("Runtime.consoleAPICalled")
            || text.contains("Runtime.exceptionThrown")
            || text.contains("Log.entryAdded");
        if !worth {
            return Some(text);
        }
        let Ok(mut v) = serde_json::from_str::<Value>(&text) else { return Some(text) };
        let Some(tab) = v["params"][0]["tabId"].as_i64() else { return Some(text) };
        let method = v["params"][1].as_str().unwrap_or_default().to_string();
        if v["method"] != ON_EVENT || !self.phone_input(tab) {
            return Some(text);
        }
        let p = &mut v["params"][2];
        for k in ["requestId", "networkId", "interceptionId"] {
            if let Some(r) = p[k].as_str() {
                self.view.remember_posted(r);
            }
        }
        match method.as_str() {
            // What the page logs, throws or requests while the person uses it (an address with what they typed in a
            // GET form, an OAuth code) never reaches Playwright's records, which the agent reads without a command.
            "Runtime.consoleAPICalled" | "Runtime.exceptionThrown" | "Log.entryAdded" => return None,
            // A passkey made, or a value Chrome filled, in the held page (from a domain switched on before the hold).
            m if m.starts_with("WebAuthn.") || m.starts_with("Autofill.") => return None,
            // Playwright pairs requests it lets through with these, so they pass, bare: no query, headers, body or
            // where they came from. The rest (headers, frames, server events) never reaches it.
            "Network.requestWillBeSent" | "Network.responseReceived" => {
                let document = p["type"] == "Document";
                for k in ["request", "response", "redirectResponse"] {
                    if let Some(o) = p[k].as_object_mut() {
                        bare(o);
                        if !document {
                            origin_only(o);
                        }
                    }
                }
                if let Some(o) = p.as_object_mut() {
                    for k in ["hasExtraInfo", "redirectHasExtraInfo"] {
                        if o.contains_key(k) {
                            o.insert(k.into(), Value::Bool(false));
                        }
                    }
                }
                if let Some(o) = p.as_object_mut() {
                    if let Some(d) = o.get("documentURL").and_then(Value::as_str) {
                        let d = d.split(['?', '#']).next().unwrap_or_default().to_string();
                        o.insert("documentURL".into(), Value::String(d));
                    }
                    o.insert("initiator".into(), json!({"type": "other"}));
                }
            }
            "Network.loadingFinished"
            | "Network.loadingFailed"
            | "Network.dataReceived"
            | "Network.requestServedFromCache" => {
                return Some(text);
            }
            m if m.starts_with("Network.") => return None,
            // A paused request has to reach Playwright (it lets it through), but without what it carries: the
            // address's query and fragment, its headers and its body.
            "Fetch.requestPaused" | "Fetch.authRequired" => {
                if let Some(req) = p["request"].as_object_mut() {
                    bare(req);
                }
                p.as_object_mut().map(|o| o.remove("responseHeaders"));
            }
            _ => return Some(text),
        }
        Some(v.to_string())
    }

    /// The held tab is no longer the bridge's (detached or closed).
    pub(super) fn view_tab_gone(&mut self, tab: i64, out: &mut Out) {
        if self.held_by_phone(tab)
            && let Some(held) = self.view.held.take()
        {
            self.view_unstill(&held, out);
            self.view.released = Some((tab, Instant::now()));
            out.view.push(line(json!({"ended": {"why": "the agent's tab closed"}})));
            self.events.push(format!("tab {tab} went while a person held it"));
        }
    }

    /// An answer to one of the view's own commands: where the tab is (then, unless it's one of the fleet's own pages,
    /// the phone hears where and the screencast starts), or a screencast that wouldn't start (the view ends).
    pub(super) fn view_answered(
        &mut self,
        (what, hold, ask): (&'static str, u64, u64),
        answer: &Value,
        failed: bool,
        out: &mut Out,
    ) {
        let this_hold = self.view.held.as_ref().is_some_and(|h| h.n == hold);
        match what {
            "where" if this_hold && self.view.held.as_ref().is_some_and(|h| h.url.is_none()) => {
                let info = &answer["result"]["targetInfo"];
                let went = self.view.held.as_mut().and_then(|h| h.went.take());
                let Some(url) = went.or_else(|| info["url"].as_str().filter(|_| !failed).map(str::to_string)) else {
                    return self.view_end("the browser couldn't say where the tab is", out);
                };
                let url = url.as_str();
                if self.guard.refuses(url) {
                    return self.view_end("the tab is on one of the fleet's own pages", out);
                }
                // Another page opened it and can still reach it (`window.opener`): code there, which may be the
                // agent's, could read what the person types.
                if info["canAccessOpener"] == true {
                    return self.view_end(
                        "another page opened this tab and can still reach it, so it can't be held safely",
                        out,
                    );
                }
                let held = self.view.held.as_mut().expect("held");
                held.url = Some(url.to_string());
                held.main = info["targetId"].as_str().unwrap_or_default().to_string();
                let tab = held.tab;
                let others: Vec<i64> =
                    self.attached.iter().copied().filter(|t| *t != tab && self.tabs.contains_key(t)).collect();
                for &t in &others {
                    let still = self.own(
                        Own::View { what: "still", hold, ask: 0 },
                        t,
                        "Emulation.setScriptExecutionDisabled",
                        json!({"value": true}),
                    );
                    out.extension.push(still);
                }
                if let Some(held) = self.view.held.as_mut() {
                    held.stilled = others.clone();
                }
                // Virtual authenticators the agent added before the hold go, in every tab: a passkey the person makes
                // here is theirs, never one the agent holds. Switching WebAuthn back on is refused for the hold
                // ([`held_allows`]), and nothing comes back after it (sc-10206).
                // Each frame from another site keeps its own: they go too. Only the held tab's failing ends the hold
                // (another tab closing meanwhile mustn't).
                for t in std::iter::once(tab).chain(others) {
                    let what = if t == tab { "passkeys" } else { "passkeys elsewhere" };
                    let drop = self.own(Own::View { what, hold, ask: 0 }, t, "WebAuthn.disable", json!({}));
                    out.extension.push(drop);
                    let frames: Vec<String> =
                        self.tabs.get(&t).map(|x| x.frames.iter().cloned().collect()).unwrap_or_default();
                    for s in frames {
                        let drop = self.own_in(
                            Own::View { what: "passkeys elsewhere", hold, ask: 0 },
                            t,
                            &s,
                            "WebAuthn.disable",
                            json!({}),
                        );
                        out.extension.push(drop);
                    }
                }
                out.view.push(line(json!({"started": {"tab": tab, "url": url}})));
                let params =
                    json!({"format": "jpeg", "quality": 60, "maxWidth": 1280, "maxHeight": 1280, "everyNthFrame": 1});
                out.extension.push(self.own(
                    Own::View { what: "start", hold, ask: 0 },
                    tab,
                    "Page.startScreencast",
                    params,
                ));
            }
            "passkeys" if failed && this_hold => {
                self.view_end("the browser wouldn't take the agent's virtual passkeys out of the tab", out);
                self.events.push("WebAuthn.disable failed at the start of a person's hold".into());
            }
            "start" if failed && this_hold => {
                self.view_end("the browser wouldn't show the tab", out);
                self.events.push("the screencast for a person's view didn't start".into());
            }
            "probe" | "fill" if this_hold => {
                let said = answer["result"]["result"]["value"].as_str().filter(|_| !failed).unwrap_or_default();
                self.view_said(ask, said.to_string(), out);
            }
            _ if failed => self.events.push(format!("a person's view: {what} failed")),
            _ => {}
        }
    }

    fn view_start(&mut self, body: &Value, now: Instant, out: &mut Out) {
        if self.view.held.is_some() {
            out.view.push(line(json!({"ended": {"why": "someone already holds this tab"}})));
            return;
        }
        let Some(tab) = self.current.filter(|t| self.attached.contains(t) && self.tabs.contains_key(t)) else {
            out.view.push(line(json!({"ended": {"why": "the agent has no tab open in this browser"}})));
            return;
        };
        if self.view.recording.contains(&tab) {
            out.view.push(line(json!({"ended": {"why": "the agent is recording this tab's screen"}})));
            return;
        }
        let who: String =
            body["who"].as_str().unwrap_or("a person").chars().filter(|c| !c.is_control()).take(80).collect();
        self.view.holds += 1;
        let n = self.view.holds;
        self.view.held = Some(Held {
            tab,
            who: who.clone(),
            heard: now,
            n,
            url: None,
            main: String::new(),
            went: None,
            asking: None,
            stilled: vec![],
            since: now,
            before: self.sent.keys().copied().collect(),
            frames: VecDeque::new(),
            next_frame: 1,
            queued: vec![],
        });
        self.events.push(format!("{who} holds tab {tab} from their phone"));
        // Where it is first: nothing is shown before the phone can say which page it is.
        out.extension.push(self.own(
            Own::View { what: "where", hold: n, ask: 0 },
            tab,
            "Target.getTargetInfo",
            json!({}),
        ));
    }

    fn view_end(&mut self, why: &str, out: &mut Out) {
        let Some(held) = self.view.held.take() else { return };
        self.view.released = Some((held.tab, Instant::now()));
        self.events.push(format!("{} handed tab {} back to the agent: {why}", held.who, held.tab));
        if held.url.is_some() {
            out.extension.push(self.own(
                Own::View { what: "stop", hold: held.n, ask: 0 },
                held.tab,
                "Page.stopScreencast",
                json!({}),
            ));
        }
        self.view_unstill(&held, out);
        out.view.push(line(json!({"ended": {"why": why}})));
    }

    /// A tab attached (or attached again) while a person holds another: its scripts are paused too.
    pub(super) fn view_still(&mut self, tab: i64) -> Option<String> {
        let held = self.view.held.as_ref().filter(|h| h.tab != tab && h.url.is_some())?;
        let hold = held.n;
        let still = self.own(
            Own::View { what: "still", hold, ask: 0 },
            tab,
            "Emulation.setScriptExecutionDisabled",
            json!({"value": true}),
        );
        let held = self.view.held.as_mut()?;
        if !held.stilled.contains(&tab) {
            held.stilled.push(tab);
        }
        Some(still)
    }

    /// The agent's other tabs run their scripts again.
    fn view_unstill(&mut self, held: &Held, out: &mut Out) {
        let back: Vec<i64> = held.stilled.iter().copied().filter(|t| self.attached.contains(t)).collect();
        for t in back {
            let params = json!({"value": false});
            out.extension.push(self.own(
                Own::View { what: "unstill", hold: held.n, ask: 0 },
                t,
                "Emulation.setScriptExecutionDisabled",
                params,
            ));
        }
    }

    fn view_frame(&mut self, p: &Value, out: &mut Out) {
        let Some(held) = self.view.held.as_mut().filter(|h| h.url.is_some()) else { return };
        let (Some(data), Some(ack)) = (p["data"].as_str(), p["sessionId"].as_i64()) else { return };
        let m = &p["metadata"];
        let f = |k: &str| m[k].as_f64().filter(|v| v.is_finite() && *v >= 0.0);
        let (Some(w), Some(h)) = (f("deviceWidth"), f("deviceHeight")) else { return };
        let n = held.next_frame;
        held.next_frame += 1;
        let at =
            (f("scrollOffsetX").unwrap_or(0.0), f("scrollOffsetY").unwrap_or(0.0), f("pageScaleFactor").unwrap_or(1.0));
        held.frames.push_back(Shown { n, ack, acked: false, w, h, top: f("offsetTop").unwrap_or(0.0), at });
        while held.frames.len() > FRAMES_KEPT {
            held.frames.pop_front();
        }
        out.view.push(line(json!({"frame": {"n": n, "jpeg": data, "w": w, "h": h}})));
    }

    fn view_ack(&mut self, body: &Value, out: &mut Out) {
        let Some(held) = self.view.held.as_mut() else { return };
        let n = body["frame"].as_u64();
        let Some(shown) = held.frames.iter_mut().find(|s| Some(s.n) == n && !s.acked) else { return };
        shown.acked = true;
        let (tab, ack, hold) = (held.tab, shown.ack, held.n);
        out.extension.push(self.own(
            Own::View { what: "ack", hold, ask: 0 },
            tab,
            "Page.screencastFrameAck",
            json!({"sessionId": ack}),
        ));
    }

    /// The commands for one input, or why it's dropped.
    fn view_input(&mut self, input: &Value, out: &mut Out) {
        if input.get("probe").is_some() || input.get("fill").is_some() {
            return self.view_ask(input, out);
        }
        let Some(held) = self.view.held.as_ref() else { return };
        let (tab, hold) = (held.tab, held.n);
        let point = |b: &Value| -> Result<(f64, f64), &'static str> {
            let n = b["frame"].as_u64();
            let newest = held.frames.back().ok_or("the screen changed: tap again")?;
            // The newest picture, or one showing the page just as it is now (same size, scroll and scale).
            let shown = held
                .frames
                .iter()
                .find(|s| Some(s.n) == n && (s.n == newest.n || (s.w, s.h, s.at) == (newest.w, newest.h, newest.at)))
                .ok_or("the screen changed: tap again")?;
            let frac = |k: &str| b[k].as_f64().filter(|v| (0.0..=1.0).contains(v)).ok_or("a point off the screen");
            Ok((frac("x")? * shown.w, frac("y")? * shown.h + shown.top))
        };
        let commands: Result<Vec<(&str, Value)>, &str> = if let Some(b) = input.get("tap") {
            point(b).map(|(x, y)| {
                let e = |kind: &str| json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1});
                vec![("Input.dispatchMouseEvent", e("mousePressed")), ("Input.dispatchMouseEvent", e("mouseReleased"))]
            })
        } else if let Some(b) = input.get("scroll") {
            point(b).and_then(|(x, y)| {
                let d = |k: &str| b[k].as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(-SCROLL_MAX, SCROLL_MAX));
                let (dx, dy) = (d("dx").unwrap_or(0.0), d("dy").ok_or("a scroll says how far")?);
                Ok(vec![(
                    "Input.dispatchMouseEvent",
                    json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy}),
                )])
            })
        } else if let Some(b) = input.get("text") {
            match b["s"].as_str() {
                Some(s)
                    if !s.is_empty()
                        && s.chars().count() <= TEXT_MAX
                        && !s.chars().any(|c| c.is_control() && c != '\n') =>
                {
                    Ok(vec![("Input.insertText", json!({"text": s}))])
                }
                _ => Err("text the bridge can't type"),
            }
        } else if input.get("reload").is_some() {
            // Clears what the agent left in the page itself (listeners, timers), not a service worker it registered.
            Ok(vec![("Page.reload", json!({}))])
        } else if let Some(b) = input.get("key") {
            match KEYS.iter().find(|(name, ..)| Some(*name) == b["name"].as_str()) {
                Some((key, code, vk)) => {
                    let e = |kind: &str| {
                        let mut e = json!({"type": kind, "key": key, "code": code, "windowsVirtualKeyCode": vk});
                        if *key == "Enter" && kind == "keyDown" {
                            e["text"] = json!("\r");
                        }
                        e
                    };
                    Ok(vec![("Input.dispatchKeyEvent", e("keyDown")), ("Input.dispatchKeyEvent", e("keyUp"))])
                }
                None => Err("a key the bridge doesn't press"),
            }
        } else {
            Err("not a message the bridge reads")
        };
        match commands {
            Ok(cs) => {
                // The page's script counts the phone's trusted input as the agent's, so the marks that keep the
                // computer's password manager out stay on (the person at the phone isn't at the computer).
                let word = self.agent(tab);
                out.extension.extend(word);
                for (method, params) in cs {
                    out.extension.push(self.own(Own::View { what: "input", hold, ask: 0 }, tab, method, params));
                }
            }
            Err(why) => out.view.push(line(json!({"dropped": {"why": why}}))),
        }
    }
}

/// A request or response as Playwright may see it from a held page: its address without query or fragment, and no
/// headers or body.
fn bare(o: &mut serde_json::Map<String, Value>) {
    if let Some(url) = o.get("url").and_then(Value::as_str) {
        let url = url.split(['?', '#']).next().unwrap_or_default().to_string();
        o.insert("url".into(), Value::String(url));
    }
    for k in [
        "urlFragment",
        "postData",
        "postDataEntries",
        "requestHeaders",
        "headersText",
        "requestHeadersText",
        "securityDetails",
    ] {
        o.remove(k);
    }
    if o.contains_key("headers") {
        o.insert("headers".into(), json!({}));
    }
    for k in ["hasPostData", "hasExtraInfo", "redirectHasExtraInfo"] {
        if o.contains_key(k) {
            o.insert(k.into(), Value::Bool(false));
        }
    }
}

/// An address's origin only (`https://example.com`), for a held page's requests other than its documents: a path
/// can carry a secret too (a reset token).
fn origin_only(o: &mut serde_json::Map<String, Value>) {
    if let Some(url) = o.get("url").and_then(Value::as_str) {
        let after = url.find("://").map_or(0, |i| i + 3);
        let end = url[after..].find('/').map_or(url.len(), |i| after + i);
        let origin = url[..end].to_string();
        o.insert("url".into(), Value::String(origin));
    }
}

/// How long the person's input waits for the agent's commands sent to its other tabs before the hold.
const OTHERS_WAIT: Duration = Duration::from_secs(3);
/// And for those sent to the held tab before the hold.
const HELD_WAIT: Duration = Duration::from_secs(10);

/// How long a look for the sign-in form waits for the tab's documents.
const ASK_PROBE_WAIT: Duration = Duration::from_secs(5);
/// How long a fill waits: longer, since submitting runs the page's handlers.
const ASK_FILL_WAIT: Duration = Duration::from_secs(30);
/// The longest username or password the phone may fill.
const CREDENTIAL_MAX: usize = 1024;
/// Why the phone can't fill a sign-in form in this tab.
const NO_WORLD: &str = "this browser isn't set up for filling sign-in forms from the phone (its tool hides password \
managers' menus and fills secrets with neither on)";

/// The phone's look for a sign-in form or its fill, waiting for the tab's documents (one answer each).
#[derive(Debug)]
pub struct Asking {
    n: u64,
    what: &'static str,
    left: usize,
    said: Vec<String>,
    since: Instant,
}

/// The fields of a sign-in form in one document, run in [`WORLD`](super::WORLD) (the page's scripts can't change what it sees):
/// only in the document with the focus, when its focused field is a password field, or a username-like field (text,
/// email or tel) in a form or document with a shown password field. The username field is the one marked
/// `autocomplete=username`, else the last shown text, email or tel field before the password field, else the focused
/// one; never a password field.
const LOGIN_FIELDS_JS: &str = r#"
  let a = document.activeElement;
  while (a && a.shadowRoot && a.shadowRoot.activeElement) a = a.shadowRoot.activeElement;
  if (!document.hasFocus() || !(a instanceof HTMLInputElement)) return "";
  const shown = e => e.type !== "hidden" && !e.disabled && e.getClientRects().length > 0;
  const named = ["text", "email", "tel"];
  if (a.type !== "password" && !named.includes(a.type)) return "";
  const scope = a.form || document;
  const pass = a.type === "password" ? a : [...scope.querySelectorAll("input[type=password]")].find(shown);
  if (!pass) return "";
  const users = [...scope.querySelectorAll("input")].filter(e => e !== pass && named.includes(e.type) && shown(e));
  const user = users.find(e => (e.autocomplete || "").split(/\s+/).includes("username"))
    || users.filter(e => e.compareDocumentPosition(pass) & 4).pop()
    || (users.includes(a) ? a : null);
"#;

/// What one document says to the phone's look: `{origin, username}` as JSON, or nothing.
fn login_probe_js() -> String {
    format!("(() => {{{LOGIN_FIELDS_JS}  return JSON.stringify({{origin: location.origin, username: !!user}});\n}})()")
}

/// The fill, run in [`WORLD`](super::WORLD) in each document of the tab: only the document [`LOGIN_FIELDS_JS`] finds a form in
/// types, and only when its origin is the one the phone showed the person. Values are set through the input
/// prototype's own setter (frameworks that track the value see the change) with `input` and `change`, and the form is
/// submitted when asked.
fn login_fill_js(username: Option<&str>, password: &str, origin: &str, submit: bool) -> String {
    let lit = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let user = username.map_or("null".to_string(), lit);
    format!(
        r#"(() => {{{LOGIN_FIELDS_JS}  if (location.origin !== {origin}) return "{FILL_ORIGIN}";
  const set = (e, v) => {{
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(e, v);
    e.dispatchEvent(new Event("input", {{ bubbles: true }}));
    e.dispatchEvent(new Event("change", {{ bubbles: true }}));
  }};
  const name = {user};
  if (name !== null && user) set(user, name);
  set(pass, {password});
  const form = pass.form || (user && user.form);
  if ({submit} && form) form.requestSubmit();
  return "{FILLED}";
}})()"#,
        origin = lit(origin),
        password = lit(password),
    )
}

/// A credential the phone sent: a string of at most [`CREDENTIAL_MAX`] characters with no control characters.
fn credential(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty() && s.chars().count() <= CREDENTIAL_MAX && !s.chars().any(char::is_control))
}

impl Bridge {
    /// The phone's `probe` (where the tab's sign-in form is) or `fill` (type a username and password there): run in
    /// [`WORLD`](super::WORLD) in each document of the held tab, never in the page's own world, so the page's scripts and the agent
    /// never see the code or the values, and the person's password manager marks stay as they are.
    fn view_ask(&mut self, input: &Value, out: &mut Out) {
        let Some(held) = self.view.held.as_ref() else { return };
        let (tab, hold) = (held.tab, held.n);
        if held.asking.is_some() {
            out.view.push(line(json!({"dropped": {"why": "still looking at the sign-in form: wait for its answer"}})));
            return;
        }
        let probe = input.get("probe").is_some();
        let contexts: Vec<i64> = self.tabs.get(&tab).map(|t| t.worlds.keys().copied().collect()).unwrap_or_default();
        if contexts.is_empty() {
            let answer =
                if probe { json!({"login": {"why": NO_WORLD}}) } else { json!({"filled": {"state": FILL_NO_FIELD}}) };
            out.view.push(line(answer));
            return;
        }
        let js = if probe {
            zeroize::Zeroizing::new(login_probe_js())
        } else {
            let b = &input["fill"];
            let origin = b["origin"].as_str().filter(|o| o.starts_with("https://") || o.starts_with("http://"));
            let username = b.get("username").filter(|u| !u.is_null());
            let (Some(password), Some(origin)) = (credential(&b["password"]), origin) else {
                out.view.push(line(json!({"dropped": {"why": "a fill needs a password and the origin it's for"}})));
                return;
            };
            if username.is_some_and(|u| credential(u).is_none()) {
                out.view.push(line(json!({"dropped": {"why": "a username the bridge can't type"}})));
                return;
            }
            zeroize::Zeroizing::new(login_fill_js(username.and_then(credential), password, origin, b["submit"] == true))
        };
        let what = if probe { "probe" } else { "fill" };
        self.view.asks += 1;
        let ask = self.view.asks;
        self.events.push(format!(
            "{} in tab {tab} for the person's phone ({} documents)",
            if probe { "looking for a sign-in form" } else { "filling a sign-in form" },
            contexts.len()
        ));
        for &c in &contexts {
            let params = json!({"expression": js.as_str(), "contextId": c, "returnByValue": true});
            let cmd = zeroize::Zeroizing::new(self.own(Own::View { what, hold, ask }, tab, "Runtime.evaluate", params));
            out.extension.push(cmd.to_string());
        }
        if let Some(held) = self.view.held.as_mut() {
            held.asking = Some(Asking { n: ask, what, left: contexts.len(), said: vec![], since: Instant::now() });
        }
    }

    /// One document's answer to the phone's look or fill; the phone hears once all have answered.
    fn view_said(&mut self, ask: u64, said: String, out: &mut Out) {
        let Some(a) = self.view.held.as_mut().and_then(|h| h.asking.as_mut()).filter(|a| a.n == ask) else { return };
        a.said.push(said);
        a.left = a.left.saturating_sub(1);
        if a.left == 0
            && let Some(a) = self.view.held.as_mut().and_then(|h| h.asking.take())
        {
            self.view_settle(a, out);
        }
    }

    /// What the phone hears: `login {origin, username}` (or `login {}`: no sign-in form has the focus), or
    /// `filled {state}` ([`FILLED`], [`FILL_ORIGIN`], [`FILL_NO_FIELD`], or [`FILL_UNKNOWN`] when some document never
    /// answered: it may have been typed).
    fn view_settle(&mut self, a: Asking, out: &mut Out) {
        if a.what == "probe" {
            let found = a.said.iter().find_map(|s| {
                let v = serde_json::from_str::<Value>(s).ok()?;
                let origin = v["origin"].as_str().filter(|o| o.starts_with("https://") || o.starts_with("http://"))?;
                Some(json!({"origin": origin, "username": v["username"] == true}))
            });
            out.view.push(line(json!({"login": found.unwrap_or_else(|| json!({}))})));
            return;
        }
        let state = if a.said.iter().any(|s| s == FILLED) {
            FILLED
        } else if a.left > 0 {
            FILL_UNKNOWN
        } else if a.said.iter().any(|s| s == FILL_ORIGIN) {
            FILL_ORIGIN
        } else {
            FILL_NO_FIELD
        };
        self.events.push(format!("the person's fill from their phone: {state}"));
        out.view.push(line(json!({"filled": {"state": state}})));
    }
}

/// The most a line from the node may be.
const LINE_MAX: usize = 16 << 10;

/// What the view socket tells the bridge's main loop.
#[derive(Debug)]
pub enum FromNode {
    /// A node proved itself: lines for it go to this sender.
    Connected(tokio::sync::mpsc::Sender<String>),
    Line(String),
    /// Its connection ended.
    Gone,
}

/// Listen on the view socket at `path` (only the owner may open it), serving one node connection at a time: the
/// connection must answer the bridge's challenge with [`answer`] under `key` within 5 seconds before anything it says
/// is read. Runs until the bridge ends; the socket file is removed by the caller.
pub async fn listen(listener: tokio::net::UnixListener, key: String, to_bridge: tokio::sync::mpsc::Sender<FromNode>) {
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
    loop {
        let Ok((stream, _)) = listener.accept().await else { return };
        let (read, mut write) = stream.into_split();
        let mut read = tokio::io::BufReader::new(read);
        let mut challenge = [0u8; 32];
        if getrandom::fill(&mut challenge).is_err() {
            return;
        }
        let proved = tokio::time::timeout(Duration::from_secs(5), async {
            write.write_all(format!("{}\n", hex::encode(challenge)).as_bytes()).await.ok()?;
            let mut proof = String::new();
            (&mut read).take(200).read_line(&mut proof).await.ok()?;
            proves(&key, &challenge, &proof).then_some(())
        })
        .await;
        if !matches!(proved, Ok(Some(()))) {
            continue;
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(16);
        if to_bridge.send(FromNode::Connected(tx)).await.is_err() {
            return;
        }
        let writer = tokio::spawn(async move {
            while let Some(l) = rx.recv().await {
                // A node that stops reading is let go: the connection closes rather than hang.
                let wrote = tokio::time::timeout(Duration::from_secs(10), async {
                    write.write_all(l.as_bytes()).await?;
                    write.write_all(b"\n").await
                })
                .await;
                if !matches!(wrote, Ok(Ok(()))) {
                    break;
                }
            }
        });
        tokio::pin!(writer);
        loop {
            let mut buf = vec![];
            // The bridge dropping its sender (it fell behind) closes the connection, so the node hears the view ended.
            let mut limited = (&mut read).take(LINE_MAX as u64 + 1);
            let read = tokio::select! {
                r = limited.read_until(b'\n', &mut buf) => r,
                _ = &mut writer => break,
            };
            match read {
                Ok(0) | Err(_) => break,
                Ok(_) if buf.len() > LINE_MAX || !buf.ends_with(b"\n") => break,
                Ok(_) => {
                    let Ok(l) = String::from_utf8(buf) else { break };
                    if to_bridge.send(FromNode::Line(l.trim_end().to_string())).await.is_err() {
                        writer.abort();
                        return;
                    }
                }
            }
        }
        writer.abort();
        if to_bridge.send(FromNode::Gone).await.is_err() {
            return;
        }
    }
}

/// Bind the view socket at `path`: a stale one from an earlier bridge is replaced, and only the owner may open it,
/// from the moment it exists (it's made in a folder only the owner can enter, then moved into place).
pub fn bind(path: &std::path::Path) -> std::io::Result<tokio::net::UnixListener> {
    use std::os::unix::fs::DirBuilderExt as _;
    let _ = std::fs::remove_file(path);
    let private = path.with_extension("making");
    let _ = std::fs::remove_dir_all(&private);
    std::fs::DirBuilder::new().mode(0o700).create(&private)?;
    let made = private.join("s");
    let bound = tokio::net::UnixListener::bind(&made).and_then(|l| {
        std::fs::set_permissions(&made, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        std::fs::rename(&made, path)?;
        Ok(l)
    });
    let _ = std::fs::remove_dir_all(&private);
    bound
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::Message;

    fn attach(id: u64, tab: i64) -> String {
        json!({"id": id, "method": "chrome.debugger.attach", "params": [{"tabId": tab}, "1.3"]}).to_string()
    }

    fn command(id: u64, tab: i64, method: &str, params: Value) -> String {
        json!({"id": id, "method": "chrome.debugger.sendCommand", "params": [{"tabId": tab}, method, params]})
            .to_string()
    }

    fn sent(lines: &[String]) -> Vec<Value> {
        lines.iter().map(|m| serde_json::from_str(m).unwrap()).collect()
    }

    fn methods(out: &Out) -> Vec<String> {
        sent(&out.extension).iter().map(|v| v["params"][1].as_str().unwrap_or_default().to_string()).collect()
    }

    /// A bridge with tab 7 attached and the agent's last command answered.
    fn bridge() -> Bridge {
        let mut b = Bridge::new(None);
        b.on_relay(attach(1, 7));
        b.on_extension(json!({"id": 1, "result": {}}).to_string());
        b.on_relay(command(2, 7, "Page.getFrameTree", json!({})));
        b.on_extension(json!({"id": 2, "result": {}}).to_string());
        b
    }

    /// The bridge's end-to-end test's part (`browser_bridge.rs`): with tab 7 attached through the real bridge, the
    /// node proves the key, holds the agent's tab, sees a frame Playwright never does, and the agent gets the tab back
    /// when the node's connection goes.
    pub(in crate::browser_bridge) async fn hold_through_the_socket<E, R>(
        path: &std::path::Path,
        ext: &mut E,
        relay_ws: &mut R,
    ) where
        E: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
            + futures::Sink<Message>
            + Unpin,
        R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
            + futures::Sink<Message>
            + Unpin,
        <E as futures::Sink<Message>>::Error: std::fmt::Debug,
        <R as futures::Sink<Message>>::Error: std::fmt::Debug,
    {
        use futures::{SinkExt as _, StreamExt as _};
        let text = |m: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>| -> Value {
            serde_json::from_str(m.unwrap().unwrap().to_text().unwrap()).unwrap()
        };
        relay_ws.send(Message::Text(command(3, 7, "Page.getFrameTree", json!({})).into())).await.unwrap();
        assert_eq!(text(ext.next().await)["params"][1], "Page.getFrameTree");
        ext.send(Message::Text(r#"{"id":3,"result":{}}"#.into())).await.unwrap();
        assert_eq!(text(relay_ws.next().await)["id"], 3);
        {
            use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
            let s = tokio::net::UnixStream::connect(path).await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = tokio::io::BufReader::new(r);
            let mut challenge = String::new();
            r.read_line(&mut challenge).await.unwrap();
            let proof = answer("secret", &hex::decode(challenge.trim()).unwrap());
            w.write_all(format!("{proof}\n{{\"start\":{{\"who\":\"Nathan\"}}}}\n").as_bytes()).await.unwrap();
            let look = text(ext.next().await);
            assert_eq!(look["params"][1], "Target.getTargetInfo", "where the tab is, first");
            let info =
                json!({"id": look["id"], "result": {"targetInfo": {"url": "https://example.com/", "targetId": "M"}}});
            ext.send(Message::Text(info.to_string().into())).await.unwrap();
            let passkeys = text(ext.next().await);
            assert_eq!(passkeys["params"][1], "WebAuthn.disable", "the agent's virtual passkeys go first");
            ext.send(Message::Text(json!({"id": passkeys["id"], "result": {}}).to_string().into())).await.unwrap();
            let start = text(ext.next().await);
            assert_eq!(start["params"][1], "Page.startScreencast");
            ext.send(Message::Text(json!({"id": start["id"], "result": {}}).to_string().into())).await.unwrap();
            let mut line = String::new();
            r.read_line(&mut line).await.unwrap();
            assert!(line.contains("started") && line.contains("https://example.com/"), "{line}");
            let frame = json!({"method": ON_EVENT, "params": [{"tabId": 7}, "Page.screencastFrame",
                {"data": "anBlZw", "sessionId": 1, "metadata": {"deviceWidth": 800.0, "deviceHeight": 600.0}}]});
            ext.send(Message::Text(frame.to_string().into())).await.unwrap();
            line.clear();
            r.read_line(&mut line).await.unwrap();
            assert!(line.contains("\"frame\""), "{line}");
            relay_ws.send(Message::Text(command(4, 7, "Input.insertText", json!({"text": "x"})).into())).await.unwrap();
            assert_eq!(text(relay_ws.next().await)["error"], BUSY, "the frame never reached Playwright");
        }
        assert_eq!(text(ext.next().await)["params"][1], "Page.stopScreencast");
    }

    /// The node proves it holds the connection's key; any other key, or another challenge, doesn't.
    #[test]
    fn only_the_connections_key_opens_the_view_socket() {
        let p = answer("key-1", b"challenge");
        assert!(proves("key-1", b"challenge", &p));
        assert!(!proves("key-2", b"challenge", &p));
        assert!(!proves("key-1", b"other", &p));
        assert!(!proves("key-1", b"challenge", "zz"));
    }

    /// The person's input waits for the agent's commands in the held tab however long they take, but for those sent
    /// to its other tabs before the hold at most a few seconds (one may wait on a paused tab's scripts forever); a tab
    /// detached for good leaves nothing to wait for.
    #[test]
    fn the_persons_input_waits_for_other_tabs_only_a_moment() {
        let now = Instant::now();
        let mut b = bridge();
        b.on_relay(attach(5, 8));
        b.on_extension(json!({"id": 5, "result": {}}).to_string());
        b.on_relay(command(6, 8, "Runtime.callFunctionOn", json!({"awaitPromise": true})));
        b.on_relay(command(7, 7, "Page.getFrameTree", json!({})));
        b.on_extension(json!({"id": 7, "result": {}}).to_string());
        hold(&mut b, "https://example.com/", now);
        assert!(b.on_view(r#"{"key":{"name":"Enter"}}"#, now).extension.is_empty(), "waits a moment for tab 8");
        assert!(b.view_flush_at(now + Duration::from_secs(1)).extension.is_empty());
        let went = b.view_flush_at(now + OTHERS_WAIT + Duration::from_secs(1));
        assert!(methods(&went).contains(&"Input.dispatchKeyEvent".to_string()), "{:?}", methods(&went));

        b.on_extension(r#"{"method":"chrome.debugger.onDetach","params":[{"tabId":8},"canceled_by_user"]}"#.into());
        assert!(!b.sent.values().any(|t| *t == 8), "a tab detached for good leaves nothing in flight");

        // Input behind queued input waits its turn, even once nothing is in flight: it goes in, in order, at the flush.
        let mut b = bridge();
        b.on_relay(command(8, 7, "Runtime.callFunctionOn", json!({"awaitPromise": true})));
        hold(&mut b, "https://example.com/", now);
        b.on_view(r#"{"text":{"s":"hi"}}"#, now);
        b.on_extension(json!({"id": 8, "result": {}}).to_string());
        assert!(b.on_view(r#"{"key":{"name":"Enter"}}"#, now).extension.is_empty(), "the Enter never jumps the text");
        assert_eq!(
            methods(&b.view_flush_at(now)),
            ["Input.insertText", "Input.dispatchKeyEvent", "Input.dispatchKeyEvent"]
        );

        // A command the agent sent to the held tab before the hold is waited for at most HELD_WAIT.
        let mut b = bridge();
        b.on_relay(command(9, 7, "Runtime.callFunctionOn", json!({"awaitPromise": true})));
        hold(&mut b, "https://example.com/", now);
        b.on_view(r#"{"text":{"s":"hi"}}"#, now);
        assert!(b.view_flush_at(now + Duration::from_secs(5)).extension.is_empty());
        assert_eq!(methods(&b.view_flush_at(now + HELD_WAIT + Duration::from_secs(1))), ["Input.insertText"]);
    }

    /// While a person holds a tab, the agent's other tabs have their scripts paused, and run again however the hold
    /// ends; the phone can reload the held page.
    #[test]
    fn the_agents_other_tabs_are_paused_while_a_tab_is_held() {
        let now = Instant::now();
        let mut b = bridge();
        b.on_relay(attach(5, 8));
        b.on_extension(json!({"id": 5, "result": {}}).to_string());
        b.on_relay(command(6, 7, "Page.getFrameTree", json!({})));
        b.on_extension(json!({"id": 6, "result": {}}).to_string());
        let started = hold(&mut b, "https://example.com/", now);
        let still: Vec<Value> = sent(&started.extension)
            .into_iter()
            .filter(|m| m["params"][1] == "Emulation.setScriptExecutionDisabled")
            .collect();
        assert_eq!(still.len(), 1, "{still:?}");
        assert_eq!(
            (still[0]["params"][0]["tabId"].clone(), still[0]["params"][2]["value"].clone()),
            (json!(8), json!(true))
        );

        let reload = b.on_view(r#"{"reload":{}}"#, now);
        assert_eq!(methods(&reload), ["Page.reload"]);
        b.on_extension(json!({"id": sent(&reload.extension)[0]["id"], "result": {}}).to_string());

        // A tab attached during the hold is paused too; a debugger, or a debuggee that isn't a tab, is refused.
        let attached = b.on_relay(attach(20, 9));
        let mut setup = b.on_extension(json!({"id": 20, "result": {}}).to_string());
        if setup.extension.iter().all(|m| !m.contains("setScriptExecutionDisabled")) {
            setup = b
                .on_extension(json!({"id": sent(&attached.extension).last().unwrap()["id"], "result": {}}).to_string());
        }
        assert!(b.view.held.as_ref().unwrap().stilled.contains(&9), "{:?}", setup.extension);
        assert_eq!(sent(&b.on_relay(command(21, 8, "Debugger.enable", json!({}))).relay)[0]["error"], BUSY);
        let no_tab = json!({"id": 22, "method": "chrome.debugger.sendCommand", "params": [{"extensionId": "x"}, "Runtime.evaluate", {}]});
        assert_eq!(sent(&b.on_relay(no_tab.to_string()).relay)[0]["error"], BUSY);

        let ended = b.on_view(r#"{"end":{}}"#, now);
        let back: Vec<Value> = sent(&ended.extension)
            .into_iter()
            .filter(|m| m["params"][1] == "Emulation.setScriptExecutionDisabled")
            .collect();
        assert_eq!(
            (back[0]["params"][0]["tabId"].clone(), back[0]["params"][2]["value"].clone()),
            (json!(8), json!(false))
        );

        // The held tab closing ends the hold: the other tabs run again too.
        hold(&mut b, "https://example.com/", now);
        let out = b.on_extension(r#"{"method":"chrome.tabs.onRemoved","params":[7,{}]}"#.into());
        assert!(b.view.held.is_none(), "a tab removed with no detach first still ends the hold");
        assert!(sent(&out.extension).iter().any(|m| m["params"][0]["tabId"] == 8 && m["params"][2]["value"] == false));

        // A tab another page opened and can still reach isn't held.
        let mut b = bridge();
        let asked = b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        let id = sent(&asked.extension)[0]["id"].clone();
        let info = json!({"url": "https://example.com/", "targetId": "MAIN", "openerId": "B", "canAccessOpener": true});
        let out = b.on_extension(json!({"id": id, "result": {"targetInfo": info}}).to_string());
        assert!(
            b.view.held.is_none() && sent(&out.view)[0]["ended"]["why"].as_str().unwrap().contains("opened this tab")
        );
    }

    /// The phone's look for a sign-in form and its fill run in the bridge's own world in each document, never the
    /// page's; the phone hears the frame's origin first, and the fill types only when the origin is the one it showed;
    /// one ask at a time; a document that never answers settles a fill as maybe typed.
    #[test]
    fn the_phone_fills_a_sign_in_form_in_the_bridges_own_world() {
        let now = Instant::now();
        let mut b = bridge();
        let world = |id: i64| {
            page_event("Runtime.executionContextCreated", json!({"context": {"id": id, "name": "fleetlayer"}}))
        };
        b.on_extension(world(31));
        b.on_extension(world(32));
        hold(&mut b, "https://example.com/sign-in", now);

        let asked = b.on_view(r#"{"probe":{}}"#, now);
        let evals = sent(&asked.extension);
        assert_eq!(evals.len(), 2, "one look per document");
        assert!(evals.iter().all(|e| e["params"][1] == "Runtime.evaluate" && e["params"][2]["contextId"].is_i64()));
        let busy = b.on_view(r#"{"probe":{}}"#, now);
        assert!(busy.view[0].contains("dropped"), "one ask at a time");
        b.on_extension(json!({"id": evals[0]["id"], "result": {"result": {"value": ""}}}).to_string());
        let said = json!({"origin": "https://login.example.com", "username": true}).to_string();
        let out = b.on_extension(json!({"id": evals[1]["id"], "result": {"result": {"value": said}}}).to_string());
        assert_eq!(sent(&out.view)[0], json!({"login": {"origin": "https://login.example.com", "username": true}}));
        assert!(out.relay.is_empty(), "the answers never reach the agent");

        let typed_in = "hun\"ter2";
        let fill = json!({"fill": {"username": "nathan", "password": typed_in, "origin": "https://login.example.com", "submit": true}});
        let asked = b.on_view(&fill.to_string(), now);
        let evals = sent(&asked.extension);
        let js = evals[0]["params"][2]["expression"].as_str().unwrap();
        assert!(
            js.contains(r#""hun\"ter2""#)
                && js.contains(r#""https://login.example.com""#)
                && js.contains("requestSubmit")
        );
        b.on_extension(json!({"id": evals[0]["id"], "result": {"result": {"value": FILL_ORIGIN}}}).to_string());
        let out = b.on_extension(json!({"id": evals[1]["id"], "result": {"result": {"value": FILLED}}}).to_string());
        assert_eq!(sent(&out.view)[0], json!({"filled": {"state": FILLED}}));

        // A document that never answers: settled once the wait is up, as maybe typed; its late answer never counts
        // for the next ask.
        let asked = b.on_view(&fill.to_string(), now);
        let (first, late) = (sent(&asked.extension)[0]["id"].clone(), sent(&asked.extension)[1]["id"].clone());
        b.on_extension(json!({"id": first, "result": {"result": {"value": ""}}}).to_string());
        b.on_view(r#"{"ping":{}}"#, now + ASK_FILL_WAIT + Duration::from_secs(1));
        let out = b.view_expire(now + ASK_FILL_WAIT + Duration::from_secs(1));
        assert_eq!(sent(&out.view)[0], json!({"filled": {"state": FILL_UNKNOWN}}));
        let next = b.on_view(r#"{"probe":{}}"#, now + ASK_FILL_WAIT + Duration::from_secs(1));
        let out = b.on_extension(json!({"id": late, "result": {"result": {"value": FILLED}}}).to_string());
        assert!(out.view.is_empty(), "the old fill's answer isn't the new look's");
        for e in sent(&next.extension) {
            b.on_extension(json!({"id": e["id"], "result": {"result": {"value": ""}}}).to_string());
        }

        let with_nul = format!("a{}b", '\0');
        for bad in [
            json!({"fill": {"password": "p"}}),
            json!({"fill": {"password": "p", "origin": "javascript:alert(1)"}}),
            json!({"fill": {"password": with_nul, "origin": "https://a.example"}}),
            json!({"fill": {"username": 5, "password": "p", "origin": "https://a.example"}}),
        ] {
            let out = b.on_view(&bad.to_string(), now + ASK_FILL_WAIT + Duration::from_secs(1));
            assert!(out.extension.is_empty() && out.view[0].contains("dropped"), "{bad}");
        }

        // A browser with no world of the bridge's: the phone hears why.
        let mut b = bridge();
        hold(&mut b, "https://example.com/", now);
        let out = b.on_view(r#"{"probe":{}}"#, now);
        assert!(out.extension.is_empty() && sent(&out.view)[0]["login"]["why"].is_string());
    }

    /// Start a hold on the bridge's tab 7, at `url`: the bridge asks where the tab is first, and shows nothing before.
    fn hold(b: &mut Bridge, url: &str, now: Instant) -> Out {
        let asked = b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        assert_eq!(methods(&asked), ["Target.getTargetInfo"]);
        assert!(asked.view.is_empty(), "nothing is shown before the phone can say which page it is");
        let id = sent(&asked.extension)[0]["id"].clone();
        b.on_extension(json!({"id": id, "result": {"targetInfo": {"url": url, "targetId": "MAIN"}}}).to_string())
    }

    fn frame_at(tab: i64, ack: i64, scroll: f64) -> String {
        json!({"method": ON_EVENT, "params": [{"tabId": tab}, "Page.screencastFrame", {"data": "anBlZw", "sessionId": ack,
            "metadata": {"deviceWidth": 800.0, "deviceHeight": 600.0, "offsetTop": 0.0, "scrollOffsetY": scroll}}]})
        .to_string()
    }

    fn page_event(method: &str, params: Value) -> String {
        json!({"method": ON_EVENT, "params": [{"tabId": 7}, method, params]}).to_string()
    }

    /// A browser that won't drop the agent's virtual authenticators isn't held: the person never signs in where the
    /// agent's passkey store could catch it (sc-10206).
    #[test]
    fn a_hold_ends_when_the_agents_passkeys_cant_be_dropped() {
        let mut b = bridge();
        let now = Instant::now();
        // Another site's frame in the tab, with a session of its own: its authenticators go too, and one it no longer
        // has (detached) isn't asked.
        for (session, kind) in [("F1", "iframe"), ("W1", "worker"), ("F2", "iframe")] {
            b.on_extension(page_event(
                "Target.attachedToTarget",
                json!({"sessionId": session, "targetInfo": {"type": kind}}),
            ));
        }
        b.on_extension(page_event("Target.detachedFromTarget", json!({"sessionId": "F2"})));
        let started = hold(&mut b, "https://example.com/sign-in", now);
        let disables: Vec<Value> =
            sent(&started.extension).into_iter().filter(|m| m["params"][1] == "WebAuthn.disable").collect();
        let sessions: Vec<Value> = disables.iter().map(|m| m["params"][0]["sessionId"].clone()).collect();
        assert_eq!(sessions, [Value::Null, json!("F1")], "the tab and its other site's frame");
        // A frame that went meanwhile failing its disable doesn't end the hold; the tab's own failing does.
        let frame = disables[1]["id"].clone();
        let out = b.on_extension(json!({"id": frame, "error": {"message": "No session"}}).to_string());
        assert!(out.view.is_empty() && b.view.held.is_some(), "{out:?}");
        let passkeys = disables[0]["id"].clone();
        let out = b.on_extension(json!({"id": passkeys, "error": {"message": "nope"}}).to_string());
        assert!(
            sent(&out.view).iter().any(|l| l["ended"]["why"].as_str().is_some_and(|w| w.contains("virtual passkeys"))),
            "{out:?}"
        );
        assert!(b.view.held.is_none());
    }

    /// The whole hold: the phone hears where the tab is before any picture; every command of the agent's for it is
    /// refused but what keeps it alive, focus markers included; frames are swallowed and acked only when the phone
    /// acks; a tap aims only at the newest picture or one of the page as it is now; navigations say where; the end
    /// lets go.
    #[test]
    fn a_person_holds_the_agents_tab_and_hands_it_back() {
        let mut b = bridge();
        let now = Instant::now();
        let started = hold(&mut b, "https://example.com/sign-in", now);
        // A virtual authenticator the agent added before the hold goes before anything is shown (sc-10206).
        assert_eq!(methods(&started), ["WebAuthn.disable", "Page.startScreencast"]);
        assert_eq!(sent(&started.view)[0]["started"], json!({"tab": 7, "url": "https://example.com/sign-in"}));
        let passkeys = sent(&started.extension)[0]["id"].clone();
        b.on_extension(json!({"id": passkeys, "result": {}}).to_string());
        for m in ["WebAuthn.enable", "WebAuthn.addVirtualAuthenticator", "WebAuthn.getCredentials"] {
            assert_eq!(
                sent(&b.on_relay(command(50, 7, m, json!({}))).relay)[0]["error"],
                BUSY,
                "none added mid-hold: {m}"
            );
        }

        for (id, method, params) in [
            (3, "Input.dispatchMouseEvent", json!({})),
            (4, "Page.navigate", json!({"url": "https://x"})),
            (5, "Runtime.evaluate", json!({"expression": "document.querySelector('input').value"})),
            (6, "Runtime.callFunctionOn", json!({"functionDeclaration": "function(){this.focus()}"})),
            (7, "Accessibility.getFullAXTree", json!({})),
            (8, "DOM.setOuterHTML", json!({})),
            (9, "Fetch.continueRequest", json!({"requestId": "r", "url": "https://elsewhere"})),
        ] {
            let busy = b.on_relay(command(id, 7, method, params));
            assert!(busy.extension.is_empty(), "{method}");
            assert_eq!(sent(&busy.relay)[0]["error"], BUSY, "{method}");
        }
        let alive = b.on_relay(command(10, 7, "Fetch.continueRequest", json!({"requestId": "r"})));
        assert_eq!(alive.extension.len(), 1, "a request let through unchanged keeps the tab alive");
        b.on_extension(json!({"id": 10, "result": {}}).to_string());
        let other =
            b.on_relay(command(11, 8, "Runtime.evaluate", json!({"expression": "w.document.forms[0].password.value"})));
        assert_eq!(sent(&other.relay)[0]["error"], BUSY, "nor from another tab: window.open gives it the held page");

        let shown = b.on_extension(frame_at(7, 41, 0.0));
        assert!(shown.relay.is_empty(), "Playwright never sees the view's frames");
        let f = &sent(&shown.view)[0]["frame"];
        assert_eq!((f["n"].as_u64(), f["w"].as_f64()), (Some(1), Some(800.0)));
        let ack = b.on_view(r#"{"ack":{"frame":1}}"#, now);
        assert_eq!(sent(&ack.extension)[0]["params"][2]["sessionId"], 41);
        assert!(b.on_view(r#"{"ack":{"frame":1}}"#, now).extension.is_empty(), "acked once");

        let tap = b.on_view(r#"{"tap":{"frame":1,"x":0.5,"y":0.25}}"#, now);
        let t = sent(&tap.extension);
        assert_eq!((t[0]["params"][2]["x"].as_f64(), t[0]["params"][2]["y"].as_f64()), (Some(400.0), Some(150.0)));
        // Scrolled since: the older picture no longer shows what's under the point.
        b.on_extension(frame_at(7, 42, 300.0));
        let stale = b.on_view(r#"{"tap":{"frame":1,"x":0.5,"y":0.5}}"#, now);
        assert!(
            stale.extension.is_empty() && sent(&stale.view)[0]["dropped"]["why"].as_str().unwrap().contains("changed")
        );
        assert_eq!(b.on_view(r#"{"tap":{"frame":2,"x":0.5,"y":0.5}}"#, now).extension.len(), 2, "the newest");
        b.on_extension(frame_at(7, 43, 300.0));
        assert_eq!(b.on_view(r#"{"tap":{"frame":2,"x":0.5,"y":0.5}}"#, now).extension.len(), 2, "the page as it is");
        assert!(b.on_view(r#"{"tap":{"frame":3,"x":1.5,"y":0.5}}"#, now).extension.is_empty(), "off the screen");

        // Going somewhere: the phone hears where, and no picture from before can be aimed at.
        let went = b.on_extension(page_event(
            "Page.navigatedWithinDocument",
            json!({"frameId": "MAIN", "url": "https://example.com/next"}),
        ));
        assert_eq!(sent(&went.view)[0]["at"]["url"], "https://example.com/next");
        assert!(b.on_view(r#"{"tap":{"frame":3,"x":0.5,"y":0.5}}"#, now).extension.is_empty());
        let nav = b.on_extension(page_event(
            "Page.frameNavigated",
            json!({"frame": {"id": "MAIN", "url": "https://example.com/done"}}),
        ));
        assert_eq!(sent(&nav.view)[0]["at"]["url"], "https://example.com/done");
        assert_eq!(nav.relay.len(), 1, "Playwright still hears its tab navigated");

        assert_eq!(methods(&b.on_view(r#"{"text":{"s":"hello"}}"#, now)), ["Input.insertText"]);
        assert!(b.on_view("{\"text\":{\"s\":\"a\\u0007\"}}", now).extension.is_empty(), "no control characters");
        assert_eq!(methods(&b.on_view(r#"{"key":{"name":"Enter"}}"#, now)).len(), 2);
        assert!(b.on_view(r#"{"key":{"name":"F12"}}"#, now).extension.is_empty());

        let ended = b.on_view(r#"{"end":{}}"#, now);
        assert_eq!(methods(&ended), ["Page.stopScreencast"]);
        assert!(sent(&ended.view)[0]["ended"].is_object());
        assert_eq!(
            b.on_relay(command(12, 7, "Input.dispatchMouseEvent", json!({}))).extension.len(),
            1,
            "the agent's again"
        );
    }

    /// The person's input waits for the agent's commands already sent; the phone's trusted input never counts as the
    /// person at the computer, during the hold or just after; the hold ends without the phone for 10 seconds, when the
    /// tab closes, when the agent detaches it, when a dialog opens, or when the tab goes to one of the fleet's pages.
    #[test]
    fn a_hold_waits_for_the_agent_and_ends_on_its_own() {
        let mut b = bridge();
        let now = Instant::now();
        b.on_extension(page_event(
            "Runtime.executionContextCreated",
            json!({"context": {"id": 1, "name": "fleetlayer"}}),
        ));
        b.on_relay(command(3, 7, "Page.getNavigationHistory", json!({})));
        hold(&mut b, "https://example.com/", now);
        let waiting = b.on_view(r#"{"text":{"s":"hi"}}"#, now);
        assert!(waiting.extension.is_empty(), "the agent's command is still in flight");
        assert!(b.view_flush().extension.is_empty());
        b.on_extension(json!({"id": 3, "result": {}}).to_string());
        let flushed = b.view_flush();
        assert_eq!(methods(&flushed), ["Runtime.evaluate", "Input.insertText"]);
        let word = sent(&flushed.extension)[0]["params"][2]["expression"].as_str().unwrap().to_string();
        assert!(
            word.contains(".agent("),
            "the page counts the phone's input as the agent's, so the marks stay on: {word}"
        );

        let binding = page_event(
            "Runtime.bindingCalled",
            json!({"name": super::super::PERSON_BINDING, "payload": "", "executionContextId": 1}),
        );
        let answered = b.on_extension(binding.clone());
        assert!(!b.tabs[&7].person, "the phone's trusted input isn't the person at the computer");
        let on = sent(&answered.extension);
        assert_eq!(on[0]["params"][2]["expression"], "globalThis.__fleetlayerQuiet?.set(true)", "the marks go back on");
        assert!(answered.relay.is_empty());

        assert!(b.view_expire(now + Duration::from_secs(5)).view.is_empty());
        let late = b.view_expire(now + LEASE);
        assert_eq!(methods(&late), ["Page.stopScreencast"]);
        assert!(b.view.held.is_none());
        b.on_extension(binding);
        assert!(!b.tabs[&7].person, "nor just after the hold: the page's word may lag the phone's last tap");

        let ends = |b: &mut Bridge, what: &str, event: String| {
            hold(b, "https://example.com/", now);
            let out = b.on_extension(event);
            assert!(b.view.held.is_none(), "{what}");
            sent(&out.view).last().unwrap()["ended"]["why"].as_str().unwrap().to_string()
        };
        let closed =
            json!({"method": "chrome.debugger.onDetach", "params": [{"tabId": 7}, "canceled_by_user"]}).to_string();
        assert!(ends(&mut b, "closed", closed).contains("closed"));
        b = bridge();
        let dialog = page_event("Page.javascriptDialogOpening", json!({"type": "confirm", "message": "Leave?"}));
        assert!(ends(&mut b, "a dialog", dialog).contains("dialog"));
        let answer = b.on_relay(command(5, 7, "Page.handleJavaScriptDialog", json!({"accept": true})));
        assert_eq!(answer.extension.len(), 1, "the agent's handler answers it");
        b.on_extension(json!({"id": 5, "result": {}}).to_string());
        b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
        let fleet =
            page_event("Page.frameNavigated", json!({"frame": {"id": "MAIN", "url": "https://dash.example/approve"}}));
        assert!(ends(&mut b, "a fleet page", fleet).contains("fleet's own pages"));

        // The agent detaching the tab ends the hold too.
        let mut b = bridge();
        hold(&mut b, "https://example.com/", now);
        let detach = json!({"id": 9, "method": "chrome.debugger.detach", "params": [{"tabId": 7}]}).to_string();
        let out = b.on_relay(detach);
        assert!(b.view.held.is_none() && out.extension.iter().any(|m| m.contains("chrome.debugger.detach")));

        let mut none = Bridge::new(None);
        assert!(
            sent(&none.on_view(r#"{"start":{"who":"x"}}"#, now).view)[0]["ended"]["why"]
                .as_str()
                .unwrap()
                .contains("no tab")
        );
    }

    /// What the person's page posts while they hold it never reaches the agent's records, nor can it ask for it later;
    /// switching off the domains the bridge follows the tab with, or a tab call naming it, is refused; a navigation
    /// that comes while the bridge asks where the tab is wins over the answer; an earlier hold's answer is ignored.
    #[test]
    fn the_agent_never_sees_what_a_held_page_posts() {
        let now = Instant::now();
        let mut b = bridge();
        hold(&mut b, "https://example.com/sign-in", now);
        let posted = page_event(
            "Network.requestWillBeSent",
            json!({"requestId": "r1",
            "request": {"url": "https://example.com/session", "method": "POST", "postData": "password=hunter2", "hasPostData": true,
                "postDataEntries": [{"bytes": "cGFzc3dvcmQ="}]}}),
        );
        let out = b.on_extension(posted);
        let seen = &sent(&out.relay)[0]["params"][2]["request"];
        assert!(
            seen.get("postData").is_none() && seen.get("postDataEntries").is_none() && seen["hasPostData"] == false,
            "{seen}"
        );
        assert!(!out.relay[0].contains("hunter2"), "Playwright hears the request, bare");
        let extra =
            page_event("Network.requestWillBeSentExtraInfo", json!({"requestId": "r1", "headers": {"Cookie": "s=1"}}));
        assert!(b.on_extension(extra).relay.is_empty(), "the events that carry headers never reach it");
        for quiet in [
            page_event(
                "Runtime.consoleAPICalled",
                json!({"type": "log", "args": [{"type": "string", "value": "hunter2"}]}),
            ),
            page_event("Log.entryAdded", json!({"entry": {"text": "GET /cb?code=abc"}})),
            page_event("Runtime.exceptionThrown", json!({"exceptionDetails": {"text": "hunter2"}})),
        ] {
            assert!(b.on_extension(quiet).relay.is_empty(), "nor what it logs or throws");
        }
        let paused = page_event(
            "Fetch.requestPaused",
            json!({"requestId": "i1", "networkId": "r3",
            "request": {"url": "https://example.com/cb?code=abc#t", "method": "GET", "headers": {"Referer": "https://example.com/?q=hunter2"}}}),
        );
        let out = b.on_extension(paused);
        let seen = &sent(&out.relay)[0]["params"][2]["request"];
        assert_eq!(seen["url"], "https://example.com/cb", "a paused request reaches Playwright bare: {seen}");
        assert_eq!(seen["headers"], json!({}));
        assert!(!out.relay[0].contains("hunter2") && !out.relay[0].contains("code=abc"));
        b.on_view(r#"{"end":{}}"#, now);
        let ask = b.on_relay(command(20, 7, "Network.getRequestPostData", json!({"requestId": "r1"})));
        assert_eq!(sent(&ask.relay)[0]["error"], BUSY, "not after the hand-back either");
        let other = b.on_relay(command(21, 7, "Network.getRequestPostData", json!({"requestId": "r2"})));
        assert_eq!(other.extension.len(), 1, "a request from before the hold is the agent's as ever");
        b.on_extension(json!({"id": 21, "result": {}}).to_string());

        // A body Chrome left out of the event, and an interception: still never the agent's.
        let mut b = bridge();
        hold(&mut b, "https://example.com/sign-in", now);
        b.on_extension(page_event(
            "Network.requestWillBeSent",
            json!({"requestId": "big",
            "request": {"url": "https://example.com/session", "method": "POST", "hasPostData": true}}),
        ));
        b.on_extension(page_event(
            "Fetch.requestPaused",
            json!({"requestId": "interception-1", "networkId": "net-1",
            "request": {"url": "https://example.com/session", "method": "POST", "postData": "password=hunter2"}}),
        ));
        b.on_view(r#"{"end":{}}"#, now);
        for id in ["big", "net-1"] {
            let ask = b.on_relay(command(22, 7, "Network.getRequestPostData", json!({"requestId": id})));
            assert_eq!(sent(&ask.relay)[0]["error"], BUSY, "{id}");
        }
        // The same command with its name written in JSON escapes is read as what it is (sc-10114).
        let escaped = command(23, 7, "Network.getRequestPostData", json!({"requestId": "big"}))
            .replace("getRequestPostData", "getRequestPost\\u0044ata");
        assert_eq!(sent(&b.on_relay(escaped).relay)[0]["error"], BUSY);

        // A sign-in that needs HTTP auth: what the request carries never reaches Playwright (sc-10114).
        let mut b = bridge();
        hold(&mut b, "https://example.com/", now);
        let auth = page_event(
            "Fetch.authRequired",
            json!({"requestId": "a1", "authChallenge": {"origin": "https://example.com"},
            "request": {"url": "https://example.com/login?u=me", "method": "POST", "postData": "password=hunter2", "headers": {"X": "y"}}}),
        );
        let out = b.on_extension(auth);
        assert!(!out.relay[0].contains("hunter2") && !out.relay[0].contains("u=me"), "{}", out.relay[0]);
        let passkey =
            page_event("WebAuthn.credentialAdded", json!({"authenticatorId": "a", "credential": {"privateKey": "k"}}));
        assert!(b.on_extension(passkey).relay.is_empty(), "a passkey made in the held tab never reaches the agent");

        // A page that floods the hold with requests pushes the oldest out of what's remembered: from then on, no request's
        // posted data is the agent's (sc-10114).
        let mut b = bridge();
        hold(&mut b, "https://example.com/", now);
        for i in 0..=POSTED_MAX {
            b.on_extension(page_event(
                "Network.requestWillBeSent",
                json!({"requestId": format!("f{i}"), "request": {"url": "https://example.com/", "method": "GET"}}),
            ));
        }
        b.on_view(r#"{"end":{}}"#, now);
        let ask = b.on_relay(command(24, 7, "Network.getRequestPostData", json!({"requestId": "f0"})));
        assert_eq!(sent(&ask.relay)[0]["error"], BUSY, "the first request, pushed out");
        let before = b.on_relay(command(25, 7, "Network.getRequestPostData", json!({"requestId": "from-before"})));
        assert_eq!(sent(&before.relay)[0]["error"], BUSY, "nor any other, once something was pushed out");

        let mut b = bridge();
        hold(&mut b, "https://example.com/", now);
        for m in ["Page.disable", "Runtime.disable", "Network.disable"] {
            assert_eq!(sent(&b.on_relay(command(30, 7, m, json!({}))).relay)[0]["error"], BUSY, "{m}");
        }
        assert_eq!(b.on_relay(command(31, 7, "Network.enable", json!({}))).extension.len(), 1);
        b.on_extension(json!({"id": 31, "result": {}}).to_string());
        // Only the domains a page needs: not the ones that would take the person's passkeys, prompts or autofill (sc-10114).
        for m in ["WebAuthn.enable", "FedCm.enable", "DeviceAccess.enable", "Autofill.enable", "Debugger.enable"] {
            assert_eq!(sent(&b.on_relay(command(38, 7, m, json!({}))).relay)[0]["error"], BUSY, "{m}");
        }
        let update = json!({"id": 32, "method": "chrome.tabs.update", "params": [7, {"url": "https://elsewhere"}]});
        assert_eq!(sent(&b.on_relay(update.to_string()).relay)[0]["error"], BUSY);
        let create = json!({"id": 33, "method": "chrome.tabs.create", "params": [{"url": "https://example.com/"}]});
        assert_eq!(b.on_relay(create.to_string()).extension.len(), 1, "a new tab of its own is fine");
        let active = json!({"id": 34, "method": "chrome.tabs.reload", "params": []});
        assert_eq!(sent(&b.on_relay(active.to_string()).relay)[0]["error"], BUSY, "no tab named: maybe the held one");
        let both = json!({"id": 35, "method": "chrome.tabs.remove", "params": [[7, 8]]});
        assert_eq!(sent(&b.on_relay(both.to_string()).relay)[0]["error"], BUSY);
        let elsewhere =
            json!({"id": 36, "method": "chrome.tabs.update", "params": [8, {"url": "https://example.com/"}]});
        assert_eq!(
            sent(&b.on_relay(elsewhere.to_string()).relay)[0]["error"],
            BUSY,
            "nor another tab: the whole browser is held"
        );
        let window = json!({"id": 37, "method": "chrome.windows.remove", "params": [3]});
        assert_eq!(sent(&b.on_relay(window.to_string()).relay)[0]["error"], BUSY, "a window ID isn't a tab ID");

        // A navigation while the bridge asks where the tab is: the newer address is the one shown.
        let mut b = bridge();
        let asked = b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        let id = sent(&asked.extension)[0]["id"].clone();
        b.on_extension(page_event(
            "Page.frameNavigated",
            json!({"frame": {"id": "MAIN", "url": "https://example.com/new"}}),
        ));
        let out = b.on_extension(
            json!({"id": id, "result": {"targetInfo": {"url": "https://example.com/old", "targetId": "MAIN"}}})
                .to_string(),
        );
        assert_eq!(sent(&out.view)[0]["started"]["url"], "https://example.com/new");

        // An answer for an earlier hold never starts a later one.
        let mut b = bridge();
        let first = b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        let old = sent(&first.extension)[0]["id"].clone();
        b.on_view(r#"{"end":{}}"#, now);
        b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        let out = b.on_extension(
            json!({"id": old, "result": {"targetInfo": {"url": "https://example.com/", "targetId": "MAIN"}}})
                .to_string(),
        );
        assert!(out.view.is_empty() && out.extension.is_empty(), "the second hold waits for its own answer");
    }

    /// No hold on one of the fleet's own pages, on a tab the agent is recording, or while one is already held; a focus
    /// marker for a held tab is refused like any other command.
    #[test]
    fn some_tabs_are_never_held() {
        let now = Instant::now();
        let mut b = bridge();
        b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
        let out = hold(&mut b, "https://dash.example/access", now);
        assert!(sent(&out.view)[0]["ended"]["why"].as_str().unwrap().contains("fleet's own pages"));
        assert!(out.extension.is_empty(), "no screencast of it");

        let mut b = bridge();
        b.on_relay(command(3, 7, "Page.startScreencast", json!({})));
        b.on_extension(json!({"id": 3, "result": {}}).to_string());
        let out = b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        assert!(sent(&out.view)[0]["ended"]["why"].as_str().unwrap().contains("recording"));
        b.on_relay(command(4, 7, "Page.stopScreencast", json!({})));
        b.on_extension(json!({"id": 4, "result": {}}).to_string());
        hold(&mut b, "https://example.com/", now);
        let again = b.on_view(r#"{"start":{"who":"Dana"}}"#, now);
        assert!(sent(&again.view)[0]["ended"]["why"].as_str().unwrap().contains("already"));

        let mut b = Bridge::new(Some("secret".into()));
        b.on_relay(attach(1, 7));
        b.on_extension(json!({"id": 1, "result": {}}).to_string());
        b.on_relay(command(2, 7, "Page.getFrameTree", json!({})));
        b.on_extension(json!({"id": 2, "result": {}}).to_string());
        hold(&mut b, "https://example.com/", now);
        let marked = command(
            3,
            7,
            "Runtime.evaluate",
            json!({"expression": format!("'{}'", super::super::marker("secret", 1, "pending"))}),
        );
        let out = b.on_relay(marked);
        assert!(
            out.extension.is_empty() && sent(&out.relay)[0]["error"] == BUSY,
            "no bringing a held tab to the front"
        );
    }
}

#[cfg(test)]
mod socket_tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

    /// The socket: only the owner may open it; a connection that can't answer the challenge is cut off before a line
    /// is read; one that can is heard, and told when it ends.
    #[tokio::test]
    async fn the_view_socket_hears_only_a_node_with_the_key() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("view.sock");
        let listener = bind(&path).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        tokio::spawn(listen(listener, "key-1".into(), tx));
        let connect = |key: &'static str| {
            let path = path.clone();
            async move {
                let s = tokio::net::UnixStream::connect(&path).await.unwrap();
                let (r, mut w) = s.into_split();
                let mut r = tokio::io::BufReader::new(r);
                let mut challenge = String::new();
                r.read_line(&mut challenge).await.unwrap();
                let c = hex::decode(challenge.trim()).unwrap();
                w.write_all(format!("{}\n", answer(key, &c)).as_bytes()).await.unwrap();
                (r, w)
            }
        };
        let (_r, mut w) = connect("wrong").await;
        w.write_all(b"{\"start\":{}}\n").await.unwrap();
        drop(w);
        let (mut r, mut w) = connect("key-1").await;
        let Some(FromNode::Connected(back)) = rx.recv().await else { panic!("the right key connects") };
        w.write_all(b"{\"start\":{\"who\":\"Nathan\"}}\n").await.unwrap();
        let Some(FromNode::Line(l)) = rx.recv().await else { panic!("a line") };
        assert_eq!(l, r#"{"start":{"who":"Nathan"}}"#, "the wrong key's line never arrived");
        back.send("{\"started\":{}}".into()).await.unwrap();
        let mut heard = String::new();
        r.read_line(&mut heard).await.unwrap();
        assert_eq!(heard.trim(), r#"{"started":{}}"#);
        drop(w);
        assert!(matches!(rx.recv().await, Some(FromNode::Gone)));
    }
}
