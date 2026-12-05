//! A person's view of an agent's tab: the bridge's half (sc-9817, stage B2).
//!
//! The node connects to the bridge's view socket ([`VIEW_ENV`]) for a phone it has sealed a view with
//! (`browser_view.rs`), proves it holds the connection's key ([`answer`]), and passes the phone's messages on as JSON
//! lines. The bridge then:
//!
//! - **holds the agent's tab**: the one the agent last sent a command to, once it knows where the tab is (never one
//!   of the fleet's own pages, never one the agent is recording). While it's held, every command of the agent's for
//!   the tab is answered with [`BUSY`] except what keeps the tab alive ([`held_allows`]): no input, navigation,
//!   scripts, reads of the page or changes to it, so the agent can neither move the person's focus nor look at the
//!   page while they type; what the page posts meanwhile reaches the agent's records without its data. The bridge
//!   waits for the agent's commands already sent before the person's input goes in;
//! - **shows it**: the tab's address first, and again whenever its top frame navigates, then Chrome's screencast of
//!   it, each frame swallowed before Playwright sees it and sent to the node, numbered, and acked to Chrome only when
//!   the phone acks it (one frame in flight);
//! - **takes the person's input**: a tap or a scroll names the frame it aimed at, and is dropped unless that frame is
//!   the newest or shows the page at the same scroll and scale (a navigation clears them all); text and a few keys go
//!   to the focused field. Phone input never counts as the person at the computer: the password-manager marks stay on,
//!   and for a moment after the hold too;
//! - **lets go**: when the node says so, when the node's connection goes, when nothing comes from the phone for
//!   [`LEASE`], when the tab goes, the agent detaches it or goes to one of the fleet's own pages, or the page opens a
//!   dialog (the agent's handler answers it).
//!
//! Messages from the node: `start {who}`, `tap {frame, x, y}`, `scroll {frame, x, y, dx, dy}` (x and y are fractions of
//! the frame), `text {s}`, `key {name}`, `ack {frame}`, `ping`, `end`. To the node: `started {tab, url}`,
//! `at {url}`, `frame {n, jpeg, w, h}`, `dropped {why}`, `ended {why}`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use hmac::{KeyInit as _, Mac as _};
use serde_json::{Value, json};

use super::{Bridge, ON_EVENT, Out, Own, event};

/// The bridge's view socket: a Unix socket path the node chose, in its own state folder.
pub const VIEW_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE_VIEW";
/// What the agent is told while a person holds its tab.
pub const BUSY: &str = "the person is using this tab from their phone: every call in it fails until they hand it back \
                        (you'll be told)";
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
        m => m.ends_with(".enable"),
    }
}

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
    /// Requests the person's page sent while they held it (the newest [`POSTED_MAX`]): the agent never gets their
    /// posted data.
    posted: std::collections::HashSet<String>,
    posted_order: VecDeque<String>,
}

impl Views {
    fn remember_posted(&mut self, id: &str) {
        if self.posted.insert(id.to_string()) {
            self.posted_order.push_back(id.to_string());
            while self.posted_order.len() > POSTED_MAX {
                if let Some(old) = self.posted_order.pop_front() {
                    self.posted.remove(&old);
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
        let Some((kind, body)) = v.as_object().and_then(|o| o.iter().next()).filter(|_| v.as_object().is_some_and(|o| o.len() == 1)) else {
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
            "tap" | "scroll" | "text" | "key" => {
                let input = json!({kind.as_str(): body});
                let tab = held.tab;
                if self.sent.values().any(|t| *t == tab) {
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
        let mut out = Out::default();
        let Some(held) = self.view.held.as_mut() else { return out };
        let tab = held.tab;
        if held.queued.is_empty() || self.sent.values().any(|t| *t == tab) {
            return out;
        }
        let queued = std::mem::take(&mut held.queued);
        for input in queued {
            self.view_input(&input, &mut out);
        }
        out
    }

    /// The hold ends after [`LEASE`] with nothing from the phone.
    pub fn view_expire(&mut self, now: Instant) -> Out {
        let mut out = Out::default();
        if self.view.held.as_ref().is_some_and(|h| now.duration_since(h.heard) >= LEASE) {
            self.view_end("nothing came from the phone for 10 seconds", &mut out);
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
        if self.view.held.is_some() && !text.contains("chrome.debugger.") {
            let v = serde_json::from_str::<Value>(text).ok()?;
            if let Some(o) = self.view_tab_call(&v) {
                return Some(o);
            }
        }
        let worth = self.view.held.is_some() || text.contains("Screencast") || text.contains("getRequestPostData");
        if !worth || !text.contains("chrome.debugger.") {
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
            && v["params"][2]["requestId"].as_str().is_some_and(|r| self.view.posted.contains(r))
        {
            self.events.push("refused the agent the data a person's page posted while they held it".into());
            return Some(Out { relay: vec![json!({"id": v["id"], "error": BUSY}).to_string()], ..Default::default() });
        }
        if !self.held_by_phone(tab) {
            return None;
        }
        let mut out = Out::default();
        match v["method"].as_str() {
            Some("chrome.debugger.sendCommand") if !held_allows(method, &v["params"][2]) => {
                self.events.push(format!("refused the agent's {method}: a person holds tab {tab}"));
                out.relay.push(json!({"id": v["id"], "error": BUSY}).to_string());
                Some(out)
            }
            Some("chrome.debugger.detach") => {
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
        if p.first().and_then(|t| t["tabId"].as_i64()) != Some(tab) || !p[0].get("sessionId").is_none_or(Value::is_null) {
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
        let names = |p: &Value| {
            p.as_i64() == Some(tab)
                || p["tabId"].as_i64() == Some(tab)
                || p.as_array().is_some_and(|a| a.iter().any(|t| t.as_i64() == Some(tab)))
        };
        let some_tab = |p: &Value| p.is_i64() || p.get("tabId").is_some() || p.as_array().is_some_and(|a| a.iter().any(Value::is_i64));
        let params = v["params"].as_array().cloned().unwrap_or_default();
        // A window's ID is a number too: no window call while a tab is held.
        let refused = method.starts_with("chrome.windows.") || params.iter().any(names) || !params.iter().any(some_tab);
        refused.then(|| {
            self.events.push(format!("refused the agent's {method}: a person holds tab {tab}"));
            Out { relay: vec![json!({"id": v["id"], "error": BUSY}).to_string()], ..Default::default() }
        })
    }

    /// A request event from the extension for a tab a phone holds or just held: every request is remembered (under its
    /// network ID and its interception ID), so the agent can never ask for what it posted, and any posted data comes
    /// out before Playwright (and so the agent) sees it.
    pub(super) fn view_scrub(&mut self, text: String) -> String {
        if !text.contains("Network.requestWillBeSent\"")
            && !text.contains("Fetch.requestPaused")
            && !text.contains("Network.requestIntercepted")
        {
            return text;
        }
        let Ok(mut v) = serde_json::from_str::<Value>(&text) else { return text };
        let Some(tab) = v["params"][0]["tabId"].as_i64() else { return text };
        let method = v["params"][1].as_str().unwrap_or_default();
        if v["method"] != ON_EVENT
            || !matches!(method, "Network.requestWillBeSent" | "Fetch.requestPaused" | "Network.requestIntercepted")
            || !self.phone_input(tab)
        {
            return text;
        }
        let p = &mut v["params"][2];
        for k in ["requestId", "networkId", "interceptionId"] {
            if let Some(r) = p[k].as_str() {
                self.view.remember_posted(r);
            }
        }
        if let Some(req) = p["request"].as_object_mut() {
            req.remove("postData");
            req.remove("postDataEntries");
            if req.contains_key("hasPostData") {
                req.insert("hasPostData".into(), Value::Bool(false));
            }
        }
        v.to_string()
    }

    /// The held tab is no longer the bridge's (detached or closed).
    pub(super) fn view_tab_gone(&mut self, tab: i64, out: &mut Out) {
        if self.held_by_phone(tab) {
            self.view.held = None;
            self.view.released = Some((tab, Instant::now()));
            out.view.push(line(json!({"ended": {"why": "the agent's tab closed"}})));
            self.events.push(format!("tab {tab} went while a person held it"));
        }
    }

    /// An answer to one of the view's own commands: where the tab is (then, unless it's one of the fleet's own pages,
    /// the phone hears where and the screencast starts), or a screencast that wouldn't start (the view ends).
    pub(super) fn view_answered(&mut self, (what, hold): (&'static str, u64), answer: &Value, failed: bool, out: &mut Out) {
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
                let held = self.view.held.as_mut().expect("held");
                held.url = Some(url.to_string());
                held.main = info["targetId"].as_str().unwrap_or_default().to_string();
                let tab = held.tab;
                out.view.push(line(json!({"started": {"tab": tab, "url": url}})));
                let params = json!({"format": "jpeg", "quality": 60, "maxWidth": 1280, "maxHeight": 1280, "everyNthFrame": 1});
                out.extension.push(self.own(Own::View { what: "start", hold }, tab, "Page.startScreencast", params));
            }
            "start" if failed && this_hold => {
                self.view_end("the browser wouldn't show the tab", out);
                self.events.push("the screencast for a person's view didn't start".into());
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
        let who: String = body["who"].as_str().unwrap_or("a person").chars().filter(|c| !c.is_control()).take(80).collect();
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
            frames: VecDeque::new(),
            next_frame: 1,
            queued: vec![],
        });
        self.events.push(format!("{who} holds tab {tab} from their phone"));
        // Where it is first: nothing is shown before the phone can say which page it is.
        out.extension.push(self.own(Own::View { what: "where", hold: n }, tab, "Target.getTargetInfo", json!({})));
    }

    fn view_end(&mut self, why: &str, out: &mut Out) {
        let Some(held) = self.view.held.take() else { return };
        self.view.released = Some((held.tab, Instant::now()));
        self.events.push(format!("{} handed tab {} back to the agent: {why}", held.who, held.tab));
        if held.url.is_some() {
            out.extension.push(self.own(Own::View { what: "stop", hold: held.n }, held.tab, "Page.stopScreencast", json!({})));
        }
        out.view.push(line(json!({"ended": {"why": why}})));
    }

    fn view_frame(&mut self, p: &Value, out: &mut Out) {
        let Some(held) = self.view.held.as_mut().filter(|h| h.url.is_some()) else { return };
        let (Some(data), Some(ack)) = (p["data"].as_str(), p["sessionId"].as_i64()) else { return };
        let m = &p["metadata"];
        let f = |k: &str| m[k].as_f64().filter(|v| v.is_finite() && *v >= 0.0);
        let (Some(w), Some(h)) = (f("deviceWidth"), f("deviceHeight")) else { return };
        let n = held.next_frame;
        held.next_frame += 1;
        let at = (f("scrollOffsetX").unwrap_or(0.0), f("scrollOffsetY").unwrap_or(0.0), f("pageScaleFactor").unwrap_or(1.0));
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
        out.extension.push(self.own(Own::View { what: "ack", hold }, tab, "Page.screencastFrameAck", json!({"sessionId": ack})));
    }

    /// The commands for one input, or why it's dropped.
    fn view_input(&mut self, input: &Value, out: &mut Out) {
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
                Some(s) if !s.is_empty() && s.chars().count() <= TEXT_MAX && !s.chars().any(|c| c.is_control() && c != '\n') => {
                    Ok(vec![("Input.insertText", json!({"text": s}))])
                }
                _ => Err("text the bridge can't type"),
            }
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
                for (method, params) in cs {
                    out.extension.push(self.own(Own::View { what: "input", hold }, tab, method, params));
                }
            }
            Err(why) => out.view.push(line(json!({"dropped": {"why": why}}))),
        }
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
pub async fn listen(
    listener: tokio::net::UnixListener,
    key: String,
    to_bridge: tokio::sync::mpsc::Sender<FromNode>,
) {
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
    pub(in crate::browser_bridge) async fn hold_through_the_socket<E, R>(path: &std::path::Path, ext: &mut E, relay_ws: &mut R)
    where
        E: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + futures::Sink<Message> + Unpin,
        R: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + futures::Sink<Message> + Unpin,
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
            let info = json!({"id": look["id"], "result": {"targetInfo": {"url": "https://example.com/", "targetId": "M"}}});
            ext.send(Message::Text(info.to_string().into())).await.unwrap();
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

    /// The whole hold: the phone hears where the tab is before any picture; every command of the agent's for it is
    /// refused but what keeps it alive, focus markers included; frames are swallowed and acked only when the phone
    /// acks; a tap aims only at the newest picture or one of the page as it is now; navigations say where; the end
    /// lets go.
    #[test]
    fn a_person_holds_the_agents_tab_and_hands_it_back() {
        let mut b = bridge();
        let now = Instant::now();
        let started = hold(&mut b, "https://example.com/sign-in", now);
        assert_eq!(methods(&started), ["Page.startScreencast"]);
        assert_eq!(sent(&started.view)[0]["started"], json!({"tab": 7, "url": "https://example.com/sign-in"}));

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
        let other = b.on_relay(command(11, 8, "Runtime.evaluate", json!({"expression": "1"})));
        assert!(other.relay.is_empty(), "another tab is the agent's as ever");
        b.on_extension(json!({"id": 11, "result": {}}).to_string());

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
        assert!(stale.extension.is_empty() && sent(&stale.view)[0]["dropped"]["why"].as_str().unwrap().contains("changed"));
        assert_eq!(b.on_view(r#"{"tap":{"frame":2,"x":0.5,"y":0.5}}"#, now).extension.len(), 2, "the newest");
        b.on_extension(frame_at(7, 43, 300.0));
        assert_eq!(b.on_view(r#"{"tap":{"frame":2,"x":0.5,"y":0.5}}"#, now).extension.len(), 2, "the page as it is");
        assert!(b.on_view(r#"{"tap":{"frame":3,"x":1.5,"y":0.5}}"#, now).extension.is_empty(), "off the screen");

        // Going somewhere: the phone hears where, and no picture from before can be aimed at.
        let went = b.on_extension(page_event("Page.navigatedWithinDocument", json!({"frameId": "MAIN", "url": "https://example.com/next"})));
        assert_eq!(sent(&went.view)[0]["at"]["url"], "https://example.com/next");
        assert!(b.on_view(r#"{"tap":{"frame":3,"x":0.5,"y":0.5}}"#, now).extension.is_empty());
        let nav = b.on_extension(page_event("Page.frameNavigated", json!({"frame": {"id": "MAIN", "url": "https://example.com/done"}})));
        assert_eq!(sent(&nav.view)[0]["at"]["url"], "https://example.com/done");
        assert_eq!(nav.relay.len(), 1, "Playwright still hears its tab navigated");

        assert_eq!(methods(&b.on_view(r#"{"text":{"s":"hello"}}"#, now)), ["Input.insertText"]);
        assert!(b.on_view("{\"text\":{\"s\":\"a\\u0007\"}}", now).extension.is_empty(), "no control characters");
        assert_eq!(methods(&b.on_view(r#"{"key":{"name":"Enter"}}"#, now)).len(), 2);
        assert!(b.on_view(r#"{"key":{"name":"F12"}}"#, now).extension.is_empty());

        let ended = b.on_view(r#"{"end":{}}"#, now);
        assert_eq!(methods(&ended), ["Page.stopScreencast"]);
        assert!(sent(&ended.view)[0]["ended"].is_object());
        assert_eq!(b.on_relay(command(12, 7, "Input.dispatchMouseEvent", json!({}))).extension.len(), 1, "the agent's again");
    }

    /// The person's input waits for the agent's commands already sent; the phone's trusted input never counts as the
    /// person at the computer, during the hold or just after; the hold ends without the phone for 10 seconds, when the
    /// tab closes, when the agent detaches it, when a dialog opens, or when the tab goes to one of the fleet's pages.
    #[test]
    fn a_hold_waits_for_the_agent_and_ends_on_its_own() {
        let mut b = bridge();
        let now = Instant::now();
        b.on_relay(command(3, 7, "Page.getNavigationHistory", json!({})));
        hold(&mut b, "https://example.com/", now);
        let waiting = b.on_view(r#"{"text":{"s":"hi"}}"#, now);
        assert!(waiting.extension.is_empty(), "the agent's command is still in flight");
        assert!(b.view_flush().extension.is_empty());
        b.on_extension(json!({"id": 3, "result": {}}).to_string());
        assert_eq!(methods(&b.view_flush()), ["Input.insertText"]);

        let binding = page_event("Runtime.bindingCalled", json!({"name": super::super::PERSON_BINDING, "payload": "", "executionContextId": 1}));
        b.on_extension(binding.clone());
        assert!(!b.tabs[&7].person, "the phone's trusted input isn't the person at the computer");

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
        let closed = json!({"method": "chrome.debugger.onDetach", "params": [{"tabId": 7}, "canceled_by_user"]}).to_string();
        assert!(ends(&mut b, "closed", closed).contains("closed"));
        b = bridge();
        let dialog = page_event("Page.javascriptDialogOpening", json!({"type": "confirm", "message": "Leave?"}));
        assert!(ends(&mut b, "a dialog", dialog).contains("dialog"));
        let answer = b.on_relay(command(5, 7, "Page.handleJavaScriptDialog", json!({"accept": true})));
        assert_eq!(answer.extension.len(), 1, "the agent's handler answers it");
        b.on_extension(json!({"id": 5, "result": {}}).to_string());
        b.guard = crate::browser_guard::Guard::from_env_value("https://dash.example");
        let fleet = page_event("Page.frameNavigated", json!({"frame": {"id": "MAIN", "url": "https://dash.example/approve"}}));
        assert!(ends(&mut b, "a fleet page", fleet).contains("fleet's own pages"));

        // The agent detaching the tab ends the hold too.
        let mut b = bridge();
        hold(&mut b, "https://example.com/", now);
        let detach = json!({"id": 9, "method": "chrome.debugger.detach", "params": [{"tabId": 7}]}).to_string();
        let out = b.on_relay(detach);
        assert!(b.view.held.is_none() && out.extension.iter().any(|m| m.contains("chrome.debugger.detach")));

        let mut none = Bridge::new(None);
        assert!(sent(&none.on_view(r#"{"start":{"who":"x"}}"#, now).view)[0]["ended"]["why"].as_str().unwrap().contains("no tab"));
    }

    /// What the person's page posts while they hold it never reaches the agent's records, nor can it ask for it later;
    /// switching off the domains the bridge follows the tab with, or a tab call naming it, is refused; a navigation
    /// that comes while the bridge asks where the tab is wins over the answer; an earlier hold's answer is ignored.
    #[test]
    fn the_agent_never_sees_what_a_held_page_posts() {
        let now = Instant::now();
        let mut b = bridge();
        hold(&mut b, "https://example.com/sign-in", now);
        let posted = page_event("Network.requestWillBeSent", json!({"requestId": "r1",
            "request": {"url": "https://example.com/session", "method": "POST", "postData": "password=hunter2", "hasPostData": true,
                "postDataEntries": [{"bytes": "cGFzc3dvcmQ="}]}}));
        let out = b.on_extension(posted);
        let seen = &sent(&out.relay)[0]["params"][2]["request"];
        assert!(seen.get("postData").is_none() && seen.get("postDataEntries").is_none(), "{seen}");
        assert_eq!(seen["hasPostData"], false);
        assert!(!out.relay[0].contains("hunter2"));
        b.on_view(r#"{"end":{}}"#, now);
        let ask = b.on_relay(command(20, 7, "Network.getRequestPostData", json!({"requestId": "r1"})));
        assert_eq!(sent(&ask.relay)[0]["error"], BUSY, "not after the hand-back either");
        let other = b.on_relay(command(21, 7, "Network.getRequestPostData", json!({"requestId": "r2"})));
        assert_eq!(other.extension.len(), 1, "a request from before the hold is the agent's as ever");
        b.on_extension(json!({"id": 21, "result": {}}).to_string());

        // A body Chrome left out of the event, and an interception: still never the agent's.
        let mut b = bridge();
        hold(&mut b, "https://example.com/sign-in", now);
        b.on_extension(page_event("Network.requestWillBeSent", json!({"requestId": "big",
            "request": {"url": "https://example.com/session", "method": "POST", "hasPostData": true}})));
        b.on_extension(page_event("Fetch.requestPaused", json!({"requestId": "interception-1", "networkId": "net-1",
            "request": {"url": "https://example.com/session", "method": "POST", "postData": "password=hunter2"}})));
        b.on_view(r#"{"end":{}}"#, now);
        for id in ["big", "net-1"] {
            let ask = b.on_relay(command(22, 7, "Network.getRequestPostData", json!({"requestId": id})));
            assert_eq!(sent(&ask.relay)[0]["error"], BUSY, "{id}");
        }

        let mut b = bridge();
        hold(&mut b, "https://example.com/", now);
        for m in ["Page.disable", "Runtime.disable", "Network.disable"] {
            assert_eq!(sent(&b.on_relay(command(30, 7, m, json!({}))).relay)[0]["error"], BUSY, "{m}");
        }
        assert_eq!(b.on_relay(command(31, 7, "Network.enable", json!({}))).extension.len(), 1);
        b.on_extension(json!({"id": 31, "result": {}}).to_string());
        let update = json!({"id": 32, "method": "chrome.tabs.update", "params": [7, {"url": "https://elsewhere"}]});
        assert_eq!(sent(&b.on_relay(update.to_string()).relay)[0]["error"], BUSY);
        let create = json!({"id": 33, "method": "chrome.tabs.create", "params": [{"url": "https://example.com/"}]});
        assert_eq!(b.on_relay(create.to_string()).extension.len(), 1, "a new tab of its own is fine");
        let active = json!({"id": 34, "method": "chrome.tabs.reload", "params": []});
        assert_eq!(sent(&b.on_relay(active.to_string()).relay)[0]["error"], BUSY, "no tab named: maybe the held one");
        let both = json!({"id": 35, "method": "chrome.tabs.remove", "params": [[7, 8]]});
        assert_eq!(sent(&b.on_relay(both.to_string()).relay)[0]["error"], BUSY);
        let elsewhere = json!({"id": 36, "method": "chrome.tabs.update", "params": [8, {"url": "https://example.com/"}]});
        assert_eq!(b.on_relay(elsewhere.to_string()).extension.len(), 1, "another tab of its own is fine");
        let window = json!({"id": 37, "method": "chrome.windows.remove", "params": [3]});
        assert_eq!(sent(&b.on_relay(window.to_string()).relay)[0]["error"], BUSY, "a window ID isn't a tab ID");

        // A navigation while the bridge asks where the tab is: the newer address is the one shown.
        let mut b = bridge();
        let asked = b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        let id = sent(&asked.extension)[0]["id"].clone();
        b.on_extension(page_event("Page.frameNavigated", json!({"frame": {"id": "MAIN", "url": "https://example.com/new"}})));
        let out = b.on_extension(json!({"id": id, "result": {"targetInfo": {"url": "https://example.com/old", "targetId": "MAIN"}}}).to_string());
        assert_eq!(sent(&out.view)[0]["started"]["url"], "https://example.com/new");

        // An answer for an earlier hold never starts a later one.
        let mut b = bridge();
        let first = b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        let old = sent(&first.extension)[0]["id"].clone();
        b.on_view(r#"{"end":{}}"#, now);
        b.on_view(r#"{"start":{"who":"Nathan"}}"#, now);
        let out = b.on_extension(json!({"id": old, "result": {"targetInfo": {"url": "https://example.com/", "targetId": "MAIN"}}}).to_string());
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
        let marked = command(3, 7, "Runtime.evaluate", json!({"expression": format!("'{}'", super::super::marker("secret", 1, "pending"))}));
        let out = b.on_relay(marked);
        assert!(out.extension.is_empty() && sent(&out.relay)[0]["error"] == BUSY, "no bringing a held tab to the front");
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
