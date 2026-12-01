//! The browser guard: the fleet's own control pages are out of reach of agents driving the person's browser.
//!
//! An agent using the shared browser acts in the person's signed-in Chrome. On the fleet's own pages that would let it
//! act as the person on Fleetlayer itself: approve its own request in the dashboard, confirm a step-up on the sign-in
//! service, add a device. So the browser bridge (`browser_bridge.rs`), which sees every message between Playwright's
//! relay and its Chrome extension, refuses the fleet's own origins (the control plane, the sign-in service, the
//! dashboard, and any the tool's settings add) for every tab the connection uses:
//!
//! - **Nothing loads from them.** Each attached tab (and each frame Playwright attaches to in it) gets CDP `Fetch`
//!   interception for those origins, and every request to them fails as blocked by the client: a navigation, a
//!   redirect, a link clicked, a form posted, a script's fetch. When Playwright enables `Fetch` itself (for its own
//!   routes), its patterns are merged with the guard's, never replacing them, and a request to a refused origin is
//!   failed here before Playwright sees it.
//! - **A tab already on one can't be used.** A tab whose page is on a refused origin (one the person gave the agent,
//!   or one a page restored from the back-forward cache, which loads nothing) takes no input, runs no script, and
//!   gives no snapshot or screenshot until it's somewhere else.
//! - **Asking to go there is refused at once**, with words saying why: `Page.navigate` and `chrome.tabs.create` to a
//!   refused origin.
//!
//! The node passes the list in [`ORIGINS_ENV`]; no caller reaches the bridge's environment. The guard is no defence
//! against the person: it's only in the agents' path.

use std::collections::{BTreeSet, HashMap};

use serde_json::{Value, json};

/// Set by the node for a shared browser's bridge: the origins to refuse, separated by spaces
/// (`https://cp.example https://signin.example`).
pub const ORIGINS_ENV: &str = "FLEETLAYER_BROWSER_REFUSED_ORIGINS";

/// What an agent is told when the guard refuses something.
pub const REFUSAL: &str = "Fleetlayer refused this: it's one of the fleet's own control pages (the control plane, the \
    sign-in service or the dashboard), which an agent never uses through the person's browser, because there it would \
    act as the person on Fleetlayer itself (approving its own requests, adding devices). Ask the person to do it \
    themselves; don't look for another way in.";

/// CDP methods a tab on a refused origin doesn't take: input, scripts, and reading the page.
const REFUSED_ON_TAB: &[&str] = &[
    "Input.",
    "Runtime.evaluate",
    "Runtime.callFunctionOn",
    "Runtime.compileScript",
    "Runtime.runScript",
    "DOM.",
    "DOMSnapshot.",
    "Accessibility.",
    "Page.captureScreenshot",
    "Page.captureSnapshot",
    "Page.printToPDF",
];

/// The control plane's HTTPS address from its link URL: `wss://cp.example/v1/link` → `https://cp.example`.
pub fn http_base(link: &str) -> Option<String> {
    let (scheme, rest) = link.split_once("://")?;
    let scheme = match scheme {
        "wss" | "https" => "https",
        "ws" | "http" => "http",
        _ => return None,
    };
    let host = rest.split('/').next().filter(|h| !h.is_empty())?;
    Some(format!("{scheme}://{host}"))
}

/// The origins a shared browser refuses: the control plane's, the sign-in service's and the dashboard's (from its
/// `/.well-known/fleetlayer`), and `extra` from the tool's settings. When the control plane can't be asked, the
/// addresses it gave last time (kept in `cache`), and always the control plane's own: never nothing. The second part
/// says what couldn't be learned, for the node's log.
pub async fn fleet_origins(
    link: Option<&str>,
    extra: &[String],
    cache: &std::path::Path,
) -> (Vec<String>, Option<String>) {
    let mut out: Vec<String> = extra.iter().filter_map(|e| origin(e)).collect();
    let mut problem = None;
    if let Some(base) = link.and_then(http_base) {
        out.extend(origin(&base));
        let asked = async {
            let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(3)).build().ok()?;
            let r = client.get(format!("{base}/.well-known/fleetlayer")).send().await.ok()?;
            r.status().is_success().then_some(())?;
            r.json::<Value>().await.ok()
        };
        let named = match asked.await {
            Some(v) => {
                let _ = fleetlayer_secrets::write::atomic(cache, &v.to_string());
                Some(v)
            }
            None => {
                problem = Some(format!("couldn't ask {base} where its sign-in service and dashboard are"));
                std::fs::read_to_string(cache).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
            }
        };
        for key in ["signin", "dashboard"] {
            if let Some(o) = named.as_ref().and_then(|v| v[key].as_str()).and_then(origin) {
                out.push(o);
            }
        }
    }
    out.sort();
    out.dedup();
    (out, problem)
}

/// An origin as the guard compares them: `scheme://host[:port]`, lower case, the default port left out. None for
/// anything that isn't an http(s) URL.
pub fn origin(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return None;
    }
    Some(u.origin().ascii_serialization())
}

/// A tool result from the browser that failed with Chrome's `ERR_BLOCKED_BY_CLIENT`, with a line saying what the guard
/// refuses (another extension, an ad blocker, can block a page too, so it says "if"). None when it's anything else.
pub fn explain(line: &str) -> Option<String> {
    if !line.contains("ERR_BLOCKED_BY_CLIENT") {
        return None;
    }
    let mut v: Value = serde_json::from_str(line).ok()?;
    let content = v["result"]["content"].as_array_mut()?;
    content.push(json!({"type": "text", "text": format!(
        "If that page is one of the fleet's own (its control plane, sign-in service or dashboard): {REFUSAL}")}));
    Some(v.to_string())
}

/// A tab, or a frame session in it: the debuggee Playwright and the extension name.
type Debuggee = (i64, Option<String>);

fn debuggee(v: &Value) -> Option<Debuggee> {
    Some((v["tabId"].as_i64()?, v["sessionId"].as_str().map(str::to_string)))
}

fn debuggee_value((tab, session): &Debuggee) -> Value {
    match session {
        Some(s) => json!({"tabId": tab, "sessionId": s}),
        None => json!({"tabId": tab}),
    }
}

/// A command of the guard's own, for the bridge to send to the extension.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub to: Value,
    pub method: &'static str,
    pub params: Value,
}

/// What to do with a message from the relay.
#[derive(Debug, PartialEq)]
pub enum FromRelay {
    /// Send it on, as it is or rewritten.
    Pass(String),
    /// Answer the relay with this error response; the extension never sees the command.
    Refuse(String),
}

/// What to do with an event from the extension.
#[derive(Debug, Default, PartialEq)]
pub struct FromExtension {
    /// Pass the event on to the relay.
    pub pass: bool,
    pub commands: Vec<Command>,
    pub log: Option<String>,
}

#[derive(Debug, Default)]
pub struct Guard {
    origins: Vec<String>,
    /// Tabs whose page is on a refused origin now.
    blocked_tabs: BTreeSet<i64>,
    /// Debuggees where Playwright enabled `Fetch` itself, with its patterns.
    playwright_fetch: HashMap<Debuggee, Value>,
}

impl Guard {
    /// A guard for `origins` (any form [`origin`] reads; others are dropped).
    pub fn new(origins: &[String]) -> Self {
        let mut o: Vec<String> = origins.iter().filter_map(|x| origin(x)).collect();
        o.sort();
        o.dedup();
        Self { origins: o, ..Default::default() }
    }

    /// From the node's [`ORIGINS_ENV`].
    pub fn from_env_value(v: &str) -> Self {
        Self::new(&v.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }

    pub fn active(&self) -> bool {
        !self.origins.is_empty()
    }

    pub fn origins(&self) -> &[String] {
        &self.origins
    }

    /// Whether `url` is on a refused origin.
    pub fn refuses(&self, url: &str) -> bool {
        origin(url).is_some_and(|o| self.origins.contains(&o))
    }

    /// The guard's `Fetch` patterns: every URL on each refused origin.
    fn patterns(&self) -> Vec<Value> {
        self.origins.iter().map(|o| json!({"urlPattern": format!("{o}/*"), "requestStage": "Request"})).collect()
    }

    /// `Fetch.enable` for a debuggee: the guard's patterns, with Playwright's when it enabled `Fetch` there.
    fn fetch_enable(&self, d: &Debuggee, base: Option<&Value>) -> Value {
        let mut params = base.cloned().unwrap_or_else(|| json!({}));
        let mut patterns = self.patterns();
        match self.playwright_fetch.get(d) {
            // Playwright's own `patterns` absent means every request: keep that, the guard's on top.
            Some(p) if p.is_null() => patterns.push(json!({"urlPattern": "*"})),
            Some(p) => patterns.extend(p.as_array().cloned().unwrap_or_default()),
            None => {}
        }
        params["patterns"] = Value::Array(patterns);
        params
    }

    /// The commands for a tab the extension just attached: interception, and a look at where its page is (answered
    /// to [`Guard::inspected`]).
    pub fn on_attached(&self, tab: i64) -> Vec<Command> {
        if !self.active() {
            return vec![];
        }
        let d = (tab, None);
        vec![
            Command { to: debuggee_value(&d), method: "Fetch.enable", params: self.fetch_enable(&d, None) },
            Command { to: debuggee_value(&d), method: "Target.getTargetInfo", params: json!({}) },
        ]
    }

    /// The answer to `Target.getTargetInfo` for a tab just attached.
    pub fn inspected(&mut self, tab: i64, answer: &Value) -> Option<String> {
        let url = answer["result"]["targetInfo"]["url"].as_str()?;
        self.page_at(tab, url)
    }

    /// Where a tab is couldn't be learned: it counts as on a refused origin until its page moves (fail closed).
    pub fn unknown(&mut self, tab: i64) -> Option<String> {
        if !self.active() {
            return None;
        }
        self.blocked_tabs.insert(tab);
        Some(format!("couldn't tell where tab {tab} is: refused until its page moves"))
    }

    fn page_at(&mut self, tab: i64, url: &str) -> Option<String> {
        if self.refuses(url) {
            self.blocked_tabs.insert(tab).then(|| format!("tab {tab} is on one of the fleet's own pages: refused"))
        } else {
            self.blocked_tabs.remove(&tab).then(|| format!("tab {tab} left the fleet's own pages"))
        }
    }

    /// A tab closed or the connection lost it.
    pub fn forget(&mut self, tab: i64) {
        self.blocked_tabs.remove(&tab);
        self.playwright_fetch.retain(|(t, _), _| *t != tab);
    }

    /// Whether the guard needs to read this message from the relay (a cheap look at its text first).
    pub fn reads_relay(&self, text: &str) -> bool {
        self.active()
            && (text.contains("chrome.tabs.create")
                || text.contains("Page.navigate")
                || text.contains("Fetch.")
                || (!self.blocked_tabs.is_empty() && text.contains("chrome.debugger.sendCommand")))
    }

    fn refusal(id: &Value, what: &str) -> FromRelay {
        FromRelay::Refuse(json!({"id": id, "error": format!("{what}: {REFUSAL}")}).to_string())
    }

    /// A message from the relay that [`Guard::reads_relay`] picked.
    pub fn on_relay(&mut self, v: &Value, text: String) -> FromRelay {
        let id = &v["id"];
        match v["method"].as_str() {
            Some("chrome.tabs.create") => {
                let url = v["params"][0]["url"].as_str().unwrap_or_default();
                if self.refuses(url) {
                    return Self::refusal(id, &format!("opening {}", origin(url).unwrap_or_default()));
                }
                FromRelay::Pass(text)
            }
            Some("chrome.debugger.sendCommand") => {
                let Some(d) = debuggee(&v["params"][0]) else { return FromRelay::Pass(text) };
                let method = v["params"][1].as_str().unwrap_or_default();
                let params = &v["params"][2];
                if method == "Page.navigate"
                    && let Some(url) = params["url"].as_str()
                    && self.refuses(url)
                {
                    return Self::refusal(id, &format!("going to {}", origin(url).unwrap_or_default()));
                }
                if self.blocked_tabs.contains(&d.0) && REFUSED_ON_TAB.iter().any(|m| method.starts_with(m)) {
                    return Self::refusal(id, &format!("{method} in a tab on one of the fleet's own pages"));
                }
                match method {
                    // Playwright's own interception: merged with the guard's, never in place of it.
                    "Fetch.enable" => {
                        self.playwright_fetch.insert(d.clone(), params["patterns"].clone());
                        let merged = self.fetch_enable(&d, Some(params));
                        FromRelay::Pass(
                            json!({"id": id, "method": "chrome.debugger.sendCommand",
                                "params": [v["params"][0], "Fetch.enable", merged]})
                            .to_string(),
                        )
                    }
                    "Fetch.disable" => {
                        self.playwright_fetch.remove(&d);
                        let ours = self.fetch_enable(&d, None);
                        FromRelay::Pass(
                            json!({"id": id, "method": "chrome.debugger.sendCommand",
                                "params": [v["params"][0], "Fetch.enable", ours]})
                            .to_string(),
                        )
                    }
                    _ => FromRelay::Pass(text),
                }
            }
            _ => FromRelay::Pass(text),
        }
    }

    /// Whether the guard needs to read this event from the extension.
    pub fn reads_extension(&self, text: &str) -> bool {
        self.active()
            && text.contains("chrome.debugger.onEvent")
            && (text.contains("Fetch.")
                || text.contains("Page.frameNavigated")
                || text.contains("Target.attachedToTarget"))
    }

    /// A `chrome.debugger.onEvent` from the extension that [`Guard::reads_extension`] picked.
    pub fn on_event(&mut self, v: &Value) -> FromExtension {
        let pass = FromExtension { pass: true, ..Default::default() };
        if v["method"] != "chrome.debugger.onEvent" {
            return pass;
        }
        let Some(d) = debuggee(&v["params"][0]) else { return pass };
        let event = v["params"][1].as_str().unwrap_or_default();
        let params = &v["params"][2];
        match event {
            "Fetch.requestPaused" => {
                let url = params["request"]["url"].as_str().unwrap_or_default();
                let request = params["requestId"].clone();
                if self.refuses(url) {
                    return FromExtension {
                        pass: false,
                        commands: vec![Command {
                            to: debuggee_value(&d),
                            method: "Fetch.failRequest",
                            params: json!({"requestId": request, "errorReason": "BlockedByClient"}),
                        }],
                        log: Some(format!("refused a request to {} in tab {}", origin(url).unwrap_or_default(), d.0)),
                    };
                }
                if self.playwright_fetch.contains_key(&d) {
                    return pass;
                }
                // Only the guard intercepts here, so nobody else will let it go on.
                FromExtension {
                    pass: false,
                    commands: vec![Command {
                        to: debuggee_value(&d),
                        method: "Fetch.continueRequest",
                        params: json!({"requestId": request}),
                    }],
                    log: None,
                }
            }
            "Page.frameNavigated" => {
                let frame = &params["frame"];
                let log = if d.1.is_none() && frame["parentId"].is_null() {
                    frame["url"].as_str().and_then(|u| self.page_at(d.0, u))
                } else {
                    None
                };
                FromExtension { pass: true, commands: vec![], log }
            }
            // A frame in its own process: interception there too, before Playwright lets it run.
            "Target.attachedToTarget" => {
                let Some(session) = params["sessionId"].as_str() else { return pass };
                let child = (d.0, Some(session.to_string()));
                FromExtension {
                    pass: true,
                    commands: vec![Command {
                        to: debuggee_value(&child),
                        method: "Fetch.enable",
                        params: self.fetch_enable(&child, None),
                    }],
                    log: None,
                }
            }
            _ => pass,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        Guard::from_env_value("https://cp.example https://signin.example:8443/ HTTPS://Dash.Example")
    }

    fn command(id: u64, tab: i64, method: &str, params: Value) -> Value {
        json!({"id": id, "method": "chrome.debugger.sendCommand", "params": [{"tabId": tab}, method, params]})
    }

    fn event(tab: i64, session: Option<&str>, method: &str, params: Value) -> Value {
        let mut d = json!({"tabId": tab});
        if let Some(s) = session {
            d["sessionId"] = json!(s);
        }
        json!({"method": "chrome.debugger.onEvent", "params": [d, method, params]})
    }

    #[test]
    fn a_blocked_page_in_a_result_is_explained_and_nothing_else_is_touched() {
        let failed = json!({"jsonrpc": "2.0", "id": 4, "result": {"isError": true, "content": [{"type": "text",
            "text": "page.goto: net::ERR_BLOCKED_BY_CLIENT at https://dash.example/"}]}})
        .to_string();
        let v: Value = serde_json::from_str(&explain(&failed).unwrap()).unwrap();
        assert!(v["result"]["content"][1]["text"].as_str().unwrap().contains("Fleetlayer refused this"));
        assert!(explain(r#"{"id":1,"result":{"content":[]}}"#).is_none());
        assert_eq!(http_base("wss://cp.example/v1/link").as_deref(), Some("https://cp.example"));
        assert_eq!(http_base("ws://10.0.0.2:8080/v1/link").as_deref(), Some("http://10.0.0.2:8080"));
        assert_eq!(http_base("nonsense"), None);
    }

    #[tokio::test]
    async fn the_fleets_origins_never_come_to_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("fleet-origins.json");
        // The control plane can't be reached: its own origin still, and what it said last time.
        std::fs::write(&cache, r#"{"signin": "https://signin.example", "dashboard": "https://dash.example/"}"#)
            .unwrap();
        let (o, problem) =
            fleet_origins(Some("ws://127.0.0.1:9/v1/link"), &["https://extra.example/x".into()], &cache).await;
        assert!(problem.is_some());
        assert_eq!(
            o,
            ["http://127.0.0.1:9", "https://dash.example", "https://extra.example", "https://signin.example"]
        );
        let (o, _) = fleet_origins(None, &[], &dir.path().join("none.json")).await;
        assert!(o.is_empty(), "no control plane, nothing configured");
    }

    #[test]
    fn origins_compare_by_scheme_host_and_port() {
        let g = guard();
        assert_eq!(g.origins(), ["https://cp.example", "https://dash.example", "https://signin.example:8443"]);
        assert!(g.refuses("https://cp.example/v1/approvals?x=1"));
        assert!(g.refuses("https://DASH.example/_/approvals/ap_1/confirm"));
        assert!(g.refuses("https://cp.example:443/"));
        assert!(!g.refuses("https://signin.example/stepup"), "another port");
        assert!(g.refuses("https://signin.example:8443/stepup?approval=ap_1"));
        assert!(!g.refuses("http://cp.example/"), "another scheme");
        assert!(!g.refuses("https://cp.example.evil.com/"));
        assert!(!g.refuses("https://evil.com/?u=https://cp.example/"));
        assert!(!g.refuses("about:blank") && !g.refuses("chrome://settings"));
        assert!(!Guard::new(&[]).active());
        assert!(!Guard::from_env_value("not-a-url").active());
    }

    #[test]
    fn going_to_a_refused_origin_is_refused_up_front_with_the_reason() {
        let mut g = guard();
        let nav = command(5, 7, "Page.navigate", json!({"url": "https://dash.example/access"}));
        assert!(g.reads_relay(&nav.to_string()));
        let FromRelay::Refuse(r) = g.on_relay(&nav, nav.to_string()) else { panic!("not refused") };
        let r: Value = serde_json::from_str(&r).unwrap();
        assert_eq!(r["id"], 5);
        assert!(r["error"].as_str().unwrap().contains("fleet's own control pages"), "{r}");
        let open = json!({"id": 6, "method": "chrome.tabs.create", "params": [{"url": "https://cp.example/", "active": false}]});
        assert!(matches!(g.on_relay(&open, open.to_string()), FromRelay::Refuse(_)));
        let fine = command(8, 7, "Page.navigate", json!({"url": "https://example.com/"}));
        assert_eq!(g.on_relay(&fine, fine.to_string()), FromRelay::Pass(fine.to_string()));
        // Other commands aren't even read while no tab is on a refused origin.
        assert!(!g.reads_relay(&command(9, 7, "Runtime.evaluate", json!({})).to_string()));
    }

    #[test]
    fn requests_to_refused_origins_fail_and_others_go_on() {
        let mut g = guard();
        let attached = g.on_attached(7);
        assert_eq!(attached[0].method, "Fetch.enable");
        assert_eq!(attached[0].params["patterns"][0]["urlPattern"], "https://cp.example/*");
        let paused = event(
            7,
            None,
            "Fetch.requestPaused",
            json!({"requestId": "r1",
            "request": {"url": "https://signin.example:8443/stepup/match", "method": "POST"}}),
        );
        assert!(g.reads_extension(&paused.to_string()));
        let out = g.on_event(&paused);
        assert!(!out.pass, "Playwright never sees it");
        assert_eq!(out.commands[0].method, "Fetch.failRequest");
        assert_eq!(out.commands[0].params, json!({"requestId": "r1", "errorReason": "BlockedByClient"}));
        // A request only the guard paused (it shouldn't match, but if it does) goes on.
        let other = event(
            7,
            None,
            "Fetch.requestPaused",
            json!({"requestId": "r2", "request": {"url": "https://example.com/"}}),
        );
        let out = g.on_event(&other);
        assert_eq!((out.pass, out.commands[0].method), (false, "Fetch.continueRequest"));
        // With Playwright's own interception on, its requests are its own.
        let enable =
            command(10, 7, "Fetch.enable", json!({"patterns": [{"urlPattern": "*"}], "handleAuthRequests": true}));
        let FromRelay::Pass(merged) = g.on_relay(&enable, enable.to_string()) else { panic!() };
        let merged: Value = serde_json::from_str(&merged).unwrap();
        let patterns = merged["params"][2]["patterns"].as_array().unwrap();
        assert_eq!(patterns.len(), 4, "the guard's three and Playwright's");
        assert_eq!(merged["params"][2]["handleAuthRequests"], true);
        assert_eq!(merged["id"], 10);
        assert!(g.on_event(&other).pass);
        assert!(!g.on_event(&paused).pass, "still failed here, never handed to Playwright");
        // Playwright turning it off leaves the guard's on.
        let disable = command(11, 7, "Fetch.disable", json!({}));
        let FromRelay::Pass(kept) = g.on_relay(&disable, disable.to_string()) else { panic!() };
        let kept: Value = serde_json::from_str(&kept).unwrap();
        assert_eq!(kept["params"][1], "Fetch.enable");
        assert_eq!(kept["params"][2]["patterns"].as_array().unwrap().len(), 3);
        // A frame in its own process gets interception too.
        let child =
            event(7, None, "Target.attachedToTarget", json!({"sessionId": "S1", "targetInfo": {"type": "iframe"}}));
        let out = g.on_event(&child);
        assert_eq!(out.commands[0].to, json!({"tabId": 7, "sessionId": "S1"}));
        assert_eq!(out.commands[0].method, "Fetch.enable");
    }

    #[test]
    fn a_tab_on_a_refused_origin_takes_no_input_or_scripts_until_it_leaves() {
        let mut g = guard();
        let info = json!({"id": 1, "result": {"targetInfo": {"url": "https://dash.example/access"}}});
        assert!(g.inspected(7, &info).is_some());
        for m in [
            "Input.dispatchMouseEvent",
            "Runtime.callFunctionOn",
            "Runtime.evaluate",
            "Page.captureScreenshot",
            "DOM.getDocument",
        ] {
            let c = command(2, 7, m, json!({}));
            assert!(g.reads_relay(&c.to_string()));
            assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Refuse(_)), "{m}");
        }
        // Another tab is untouched, and so is going somewhere else.
        let elsewhere = command(3, 8, "Runtime.evaluate", json!({}));
        assert!(matches!(g.on_relay(&elsewhere, elsewhere.to_string()), FromRelay::Pass(_)));
        let away = command(4, 7, "Page.navigate", json!({"url": "https://example.com/"}));
        assert!(matches!(g.on_relay(&away, away.to_string()), FromRelay::Pass(_)));
        // Its main frame moving elsewhere frees it; a page restored onto a refused origin blocks it again.
        let moved = event(7, None, "Page.frameNavigated", json!({"frame": {"id": "F", "url": "https://example.com/"}}));
        assert!(g.on_event(&moved).log.is_some());
        let c = command(5, 7, "Runtime.evaluate", json!({}));
        assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)));
        let back = event(7, None, "Page.frameNavigated", json!({"frame": {"id": "F", "url": "https://cp.example/x"}}));
        assert!(g.on_event(&back).pass);
        assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Refuse(_)));
        // A child frame's navigation doesn't count as the tab's page.
        let sub = event(
            7,
            None,
            "Page.frameNavigated",
            json!({"frame": {"id": "G", "parentId": "F", "url": "https://example.com/"}}),
        );
        assert!(g.on_event(&sub).log.is_none());
        g.forget(7);
        assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)));
    }
}
