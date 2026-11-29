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
//! - after each `chrome.debugger.attach` that succeeded, `Emulation.setFocusEmulationEnabled` for that tab;
//! - `Page.bringToFront` for the tab that receives a command carrying the focus marker ([`marker`]): the node's
//!   `browser_focus` tool makes Playwright evaluate a string with the marker in the session's current tab, which is
//!   how the bridge learns which tab that is. The marker holds a key only the node and the bridge know
//!   ([`KEY_ENV`]), and the bridge rewrites its last word to say what happened, so the node reads the result in the
//!   evaluation's answer.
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
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// Set by the node for a shared browser: this binary's path. The opener runs it as the bridge.
pub const BRIDGE_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE";
/// The connection's focus key: a random word in the marker, so only the node can ask for a tab to be shown.
pub const KEY_ENV: &str = "FLEETLAYER_BROWSER_FOCUS_KEY";
/// A file the bridge appends what it did to (Playwright starts it with no output of its own).
pub const LOG_ENV: &str = "FLEETLAYER_BROWSER_BRIDGE_LOG";
/// The browser to open the connect page in: an app bundle (`…/Google Chrome Beta.app`) or a program. Default on
/// macOS: Google Chrome. Needed everywhere else.
pub const CHROME_ENV: &str = "FLEETLAYER_CHROME";

/// How long the extension has to connect after the page is opened. Playwright itself gives up after 30 seconds.
const CONNECT: Duration = Duration::from_secs(60);
/// How long a command waits for the tab to come to the front before it goes on as `refused`.
const FOCUS: Duration = Duration::from_secs(5);
/// The bridge's own command ids start here, far above the relay's (which count from 1) and exact in JavaScript.
const OWN_IDS: u64 = 9_000_000_000_000_000;

/// What the node has Playwright evaluate, and what comes back: `fleetlayer-focus:<key>:<state>`.
pub fn marker(key: &str, state: &str) -> String {
    format!("fleetlayer-focus:{key}:{state}")
}
/// As the node sends it.
pub const PENDING: &str = "pending";
/// The tab was brought to the front.
pub const FOCUSED: &str = "focused";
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
    /// The relay's command that carried the marker, held until the tab has come to the front.
    Focus {
        held: String,
        since: Instant,
    },
}

/// The bridge's bookkeeping, apart from the sockets: which messages pass, and which it adds.
pub struct Bridge {
    key: Option<String>,
    next: u64,
    /// `chrome.debugger.attach` commands not answered yet: command id to tab id.
    attaching: HashMap<u64, i64>,
    own: HashMap<u64, Own>,
    /// What happened, for the log: never a message's text (it can hold the token, the key or page content).
    pub events: Vec<String>,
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
            next: OWN_IDS,
            attaching: HashMap::new(),
            own: HashMap::new(),
            events: vec![],
        }
    }

    fn own(&mut self, what: Own, tab: i64, method: &str, params: Value) -> String {
        self.next += 1;
        self.own.insert(self.next, what);
        json!({"id": self.next, "method": "chrome.debugger.sendCommand", "params": [{"tabId": tab}, method, params]})
            .to_string()
    }

    /// A message from Playwright's relay, on its way to the extension.
    pub fn on_relay(&mut self, text: String) -> Out {
        let mut out = Out::default();
        let pending = self.key.as_deref().map(|k| marker(k, PENDING));
        let marked = pending.as_deref().is_some_and(|p| text.contains(p));
        // Only two commands matter; the rest pass without being read.
        if !marked && !text.contains("chrome.debugger.attach") {
            out.extension.push(text);
            return out;
        }
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            out.extension.push(text);
            return out;
        };
        let tab = v["params"][0]["tabId"].as_i64();
        match (v["method"].as_str(), v["id"].as_u64(), tab) {
            (Some("chrome.debugger.attach"), Some(id), Some(tab)) => {
                self.attaching.insert(id, tab);
                out.extension.push(text);
            }
            (Some("chrome.debugger.sendCommand"), _, Some(tab)) if marked => {
                self.events.push(format!("asked to bring tab {tab} to the front"));
                let own =
                    self.own(Own::Focus { held: text, since: Instant::now() }, tab, "Page.bringToFront", json!({}));
                out.extension.push(own);
            }
            _ => out.extension.push(text),
        }
        out
    }

    /// A message from the extension, on its way to Playwright's relay.
    pub fn on_extension(&mut self, text: String) -> Out {
        let mut out = Out::default();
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
                Own::Focus { held, .. } => out.extension.push(self.settle(held, !failed)),
            }
        } else if let Some(tab) = self.attaching.remove(&id) {
            if !failed {
                // Before the relay hears the tab is attached, so it's on for the tab's first command.
                let own =
                    self.own(Own::Emulate { tab }, tab, "Emulation.setFocusEmulationEnabled", json!({"enabled": true}));
                out.extension.push(own);
            }
            out.relay.push(text);
        } else {
            out.relay.push(text);
        }
        out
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
            if let Some(Own::Focus { held, .. }) = self.own.remove(&id) {
                out.extension.push(self.settle(held, false));
            }
        }
        out
    }

    fn settle(&mut self, held: String, focused: bool) -> String {
        self.events.push(if focused {
            "brought a tab to the front".into()
        } else {
            "the browser didn't bring the tab to the front".into()
        });
        match &self.key {
            Some(k) => held.replace(&marker(k, PENDING), &marker(k, if focused { FOCUSED } else { REFUSED })),
            None => held,
        }
    }
}

/// The connect page's address with the bridge's address in place of the relay's, and the relay's address. None when
/// the address isn't a connect page's (no `mcpRelayUrl`), or the relay isn't on this machine.
pub fn reroute(page: &str, port: u16) -> Option<(String, String)> {
    let mut url = reqwest::Url::parse(page).ok()?;
    let pairs: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let relay = pairs.iter().find(|(k, _)| k == "mcpRelayUrl").map(|(_, v)| v.clone())?;
    let parsed = reqwest::Url::parse(&relay).ok()?;
    let host = parsed.host_str()?.trim_matches(['[', ']']);
    if parsed.scheme() != "ws" || !host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) {
        return None;
    }
    // The same path: its random part is what lets the extension, and nobody else on this machine, in.
    let own = format!("ws://127.0.0.1:{port}{}", parsed.path());
    url.query_pairs_mut().clear().extend_pairs(
        pairs.iter().map(|(k, v)| (k.as_str(), if k == "mcpRelayUrl" { own.as_str() } else { v.as_str() })),
    );
    Some((url.to_string(), relay))
}

/// The command that opens `page` in the browser, given the arguments Playwright passed before it
/// (`--profile-directory=…`, `--open-in-background`).
///
/// On macOS the page goes through Launch Services (`open -n … --args`): the short-lived second Chrome it starts hands
/// its arguments to the Chrome that's running and exits, and macOS counts it as Chrome, not as the node, so it asks
/// nothing about other apps' data. `-g` keeps the browser behind whatever is in front.
pub fn opener(chrome: Option<&str>, macos: bool, args: &[String], page: &str) -> Result<Vec<String>, String> {
    let mut cmd: Vec<String> = match chrome {
        Some(app) if app.trim_end_matches('/').ends_with(".app") => {
            vec!["/usr/bin/open".into(), "-g".into(), "-n".into(), "-a".into(), app.into(), "--args".into()]
        }
        Some(program) => vec![program.into()],
        None if macos => {
            vec![
                "/usr/bin/open".into(),
                "-g".into(),
                "-n".into(),
                "-b".into(),
                "com.google.Chrome".into(),
                "--args".into(),
            ]
        }
        None => return Err(format!("set {CHROME_ENV} to the browser's program: only macOS has a default")),
    };
    cmd.extend(args.iter().cloned());
    cmd.push(page.into());
    Ok(cmd)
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
}

impl Settings {
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self { chrome: var(CHROME_ENV), key: var(KEY_ENV), log: var(LOG_ENV).map(Into::into) }
    }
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

/// `fleetlayer-node browser-bridge <the browser's arguments…> <connect page>`: run by the Chrome opener.
pub async fn run(args: Vec<String>, settings: Settings) -> anyhow::Result<()> {
    let to = settings.log.clone();
    let result = bridge(args, settings).await;
    if let Err(e) = &result {
        log(to.as_deref(), &format!("failed: {e:#}"));
    }
    result
}

async fn bridge(mut args: Vec<String>, settings: Settings) -> anyhow::Result<()> {
    let Settings { chrome, key, log: to } = settings;
    let log = |line: &str| log(to.as_deref(), line);
    let macos = cfg!(target_os = "macos");
    let page = args.pop().filter(|a| !a.starts_with('-'));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let Some((page, relay)) = page.as_deref().and_then(|p| reroute(p, port)) else {
        // Not a connect page: open what was asked, as the opener did before there was a bridge.
        let cmd =
            opener(chrome.as_deref(), macos, &args, page.as_deref().unwrap_or_default()).map_err(anyhow::Error::msg)?;
        spawn(&cmd)?;
        return Ok(());
    };
    let path = reqwest::Url::parse(&relay)?.path().to_string();
    let cmd = opener(chrome.as_deref(), macos, &args, &page).map_err(anyhow::Error::msg)?;
    spawn(&cmd).map_err(|e| anyhow::anyhow!("starting {}: {e}", cmd[0]))?;
    log(&format!("opened the connect page with {} ({} arguments before it)", cmd[0], args.len()));

    // The extension connects once the page has loaded. Anything asking for another path isn't the extension.
    let accept = async {
        loop {
            let (tcp, _) = listener.accept().await?;
            // The type tungstenite's handshake callback takes.
            #[allow(clippy::result_large_err)]
            let check = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                if req.uri().path() == path {
                    Ok(resp)
                } else {
                    let mut no = ErrorResponse::new(None);
                    *no.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::NOT_FOUND;
                    Err(no)
                }
            };
            if let Ok(ws) = tokio_tungstenite::accept_hdr_async_with_config(tcp, check, Some(limits())).await {
                return anyhow::Ok(ws);
            }
        }
    };
    let extension = tokio::time::timeout(CONNECT, accept).await.map_err(|_| {
        anyhow::anyhow!("the extension didn't connect within {}s of opening its page", CONNECT.as_secs())
    })??;
    let (relay_ws, _) = tokio_tungstenite::connect_async_with_config(relay.as_str(), Some(limits()), true)
        .await
        .map_err(|e| anyhow::anyhow!("connecting to Playwright's relay: {e}"))?;
    log("the extension is connected");

    let mut state = Bridge::new(key);
    let (mut ext_tx, mut ext_rx) = extension.split();
    let (mut relay_tx, mut relay_rx) = relay_ws.split();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let why = loop {
        let out = tokio::select! {
            m = relay_rx.next() => match m {
                Some(Ok(Message::Text(t))) => state.on_relay(t.as_str().to_string()),
                Some(Ok(m @ Message::Binary(_))) => {
                    if ext_tx.send(m).await.is_err() { break "the extension went away" }
                    continue;
                }
                Some(Ok(Message::Close(_))) | None => break "Playwright closed the connection",
                Some(Ok(_)) => continue,
                Some(Err(_)) => break "the connection to Playwright failed",
            },
            m = ext_rx.next() => match m {
                Some(Ok(Message::Text(t))) => state.on_extension(t.as_str().to_string()),
                Some(Ok(m @ Message::Binary(_))) => {
                    if relay_tx.send(m).await.is_err() { break "Playwright went away" }
                    continue;
                }
                Some(Ok(Message::Close(_))) | None => break "the extension closed the connection",
                Some(Ok(_)) => continue,
                Some(Err(_)) => break "the connection to the extension failed",
            },
            _ = tick.tick() => state.expire(Instant::now()),
        };
        for e in state.events.drain(..) {
            log(&e);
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
            break why;
        }
    };
    log(&format!("closing: {why}"));
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = ext_tx.close().await;
        let _ = relay_tx.close().await;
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

    #[test]
    fn every_attached_tab_gets_focus_emulation_before_the_relay_hears_its_attached() {
        let mut b = Bridge::new(Some("k".into()));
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
        assert_eq!(own.len(), 1);
        assert_eq!(own[0]["method"], "chrome.debugger.sendCommand");
        assert_eq!(own[0]["params"], json!([{"tabId": 7}, "Emulation.setFocusEmulationEnabled", {"enabled": true}]));
        let id = own[0]["id"].as_u64().unwrap();
        assert!(id > OWN_IDS, "an id the relay never uses");
        // Its answer is the bridge's own: the relay never sees it.
        assert_eq!(b.on_extension(json!({"id": id, "result": {}}).to_string()), Out::default());
        assert!(b.events.is_empty());
    }

    #[test]
    fn a_tab_that_couldnt_be_attached_gets_nothing() {
        let mut b = Bridge::new(None);
        b.on_relay(attach(3, 9));
        let refused = r#"{"id":3,"error":"Tab 9 is not owned by this client"}"#.to_string();
        assert_eq!(b.on_extension(refused.clone()), Out { extension: vec![], relay: vec![refused] });
    }

    #[test]
    fn the_marker_brings_its_tab_to_the_front_and_says_so() {
        let mut b = Bridge::new(Some("secret".into()));
        let eval = command(
            40,
            7,
            "Runtime.callFunctionOn",
            json!({"arguments": [{"value": "() => 'fleetlayer-focus:secret:pending'"}]}),
        );
        let out = b.on_relay(eval);
        let own = sent(&out);
        assert_eq!(own.len(), 1, "the command waits; only the bridge's own goes out");
        assert_eq!(own[0]["params"], json!([{"tabId": 7}, "Page.bringToFront", {}]));
        let id = own[0]["id"].as_u64().unwrap();
        let out = b.on_extension(json!({"id": id, "result": {}}).to_string());
        assert!(out.relay.is_empty());
        let held = sent(&out);
        assert_eq!(held[0]["id"], 40);
        assert_eq!(held[0]["params"][2]["arguments"][0]["value"], "() => 'fleetlayer-focus:secret:focused'");
    }

    #[test]
    fn a_refusal_or_no_answer_goes_on_as_refused() {
        let mut b = Bridge::new(Some("secret".into()));
        let eval = |id| command(id, 7, "Runtime.evaluate", json!({"expression": "'fleetlayer-focus:secret:pending'"}));
        let own = sent(&b.on_relay(eval(1)));
        let out = b.on_extension(json!({"id": own[0]["id"], "error": "No tab"}).to_string());
        assert_eq!(sent(&out)[0]["params"][2]["expression"], "'fleetlayer-focus:secret:refused'");
        // No answer: nothing yet, then refused once the wait is over.
        b.on_relay(eval(2));
        assert_eq!(b.expire(Instant::now()), Out::default());
        let out = b.expire(Instant::now() + FOCUS);
        assert_eq!(sent(&out)[0]["params"][2]["expression"], "'fleetlayer-focus:secret:refused'");
        assert_eq!(b.expire(Instant::now() + FOCUS), Out::default(), "sent on once");
    }

    #[test]
    fn only_the_connections_own_key_counts() {
        // A page, or a caller, that writes the marker with another key (or with none set) changes nothing.
        for key in [Some("secret".to_string()), None] {
            let mut b = Bridge::new(key);
            let typed = command(5, 7, "Input.insertText", json!({"text": "fleetlayer-focus:guess:pending"}));
            assert_eq!(b.on_relay(typed.clone()), Out { extension: vec![typed], relay: vec![] });
        }
        // And text that isn't JSON passes untouched.
        let mut b = Bridge::new(Some("secret".into()));
        let odd = "fleetlayer-focus:secret:pending".to_string();
        assert_eq!(b.on_relay(odd.clone()), Out { extension: vec![odd], relay: vec![] });
    }

    #[test]
    fn the_connect_page_names_the_bridge_and_keeps_everything_else() {
        let page = "chrome-extension://abc/connect.html?mcpRelayUrl=ws%3A%2F%2F%5B%3A%3A1%5D%3A62890%2Fextension%2F7b69&\
                    client=%7B%22name%22%3A%22my+tab%22%7D&protocolVersion=2&tabGroupTitle=my+tab&background=true&token=t0k";
        let (rerouted, relay) = reroute(page, 5000).unwrap();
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
            s(opener(None, true, &args, "chrome-extension://a/connect.html").unwrap()),
            "/usr/bin/open -g -n -b com.google.Chrome --args --profile-directory=Default --open-in-background \
             chrome-extension://a/connect.html"
        );
        assert_eq!(
            s(opener(Some("/Applications/Google Chrome Beta.app"), true, &[], "x").unwrap()),
            "/usr/bin/open -g -n -a /Applications/Google Chrome Beta.app --args x"
        );
        assert_eq!(
            s(opener(Some("/usr/bin/google-chrome"), false, &args, "x").unwrap()),
            "/usr/bin/google-chrome --profile-directory=Default --open-in-background x"
        );
        assert!(opener(None, false, &args, "x").unwrap_err().contains(CHROME_ENV));
    }

    /// The whole bridge between a stand-in relay and a stand-in extension, over real sockets.
    #[tokio::test]
    async fn messages_pass_both_ways_between_the_extension_and_the_relay() {
        let dir = tempfile::tempdir().unwrap();
        // The "browser": a script that records the page it was asked to open.
        let opened = dir.path().join("opened");
        let browser = dir.path().join("browser");
        std::fs::write(
            &browser,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do last=$a; done\necho \"$last\" > {}.tmp\nmv {}.tmp {}\n",
                opened.display(),
                opened.display(),
                opened.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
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
        // Attach: the extension sees it, answers, gets the emulation command, and the relay gets the answer.
        relay_ws.send(Message::Text(attach(1, 7).into())).await.unwrap();
        assert_eq!(text(ext.next().await)["method"], "chrome.debugger.attach");
        ext.send(Message::Text(r#"{"id":1,"result":{}}"#.into())).await.unwrap();
        let emulate = text(ext.next().await);
        assert_eq!(emulate["params"][1], "Emulation.setFocusEmulationEnabled");
        assert_eq!(text(relay_ws.next().await), json!({"id": 1, "result": {}}));
        ext.send(Message::Text(json!({"id": emulate["id"], "result": {}}).to_string().into())).await.unwrap();
        // The marker: the tab comes to the front first, then the command arrives saying so.
        let eval = command(2, 7, "Runtime.evaluate", json!({"expression": "'fleetlayer-focus:secret:pending'"}));
        relay_ws.send(Message::Text(eval.into())).await.unwrap();
        let front = text(ext.next().await);
        assert_eq!(front["params"][1], "Page.bringToFront");
        ext.send(Message::Text(json!({"id": front["id"], "result": {}}).to_string().into())).await.unwrap();
        assert_eq!(text(ext.next().await)["params"][2]["expression"], "'fleetlayer-focus:secret:focused'");
        // An event goes straight to the relay.
        ext.send(Message::Text(r#"{"method":"chrome.tabs.onRemoved","params":[7,{}]}"#.into())).await.unwrap();
        assert_eq!(text(relay_ws.next().await)["method"], "chrome.tabs.onRemoved");
        // The relay leaves: the bridge closes the extension's side and ends.
        relay_ws.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), bridge).await.unwrap().unwrap().unwrap();
        let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
        assert!(log.contains("brought a tab to the front") && log.contains("closing: Playwright closed"), "{log}");
        assert!(!log.contains("secret") && !log.contains("token"), "the log holds no key or token: {log}");
    }
}
