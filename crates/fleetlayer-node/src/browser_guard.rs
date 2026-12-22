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
//!   failed here before Playwright sees it. A navigation of the tab itself gets a page saying why instead of Chrome's
//!   bare `ERR_BLOCKED_BY_CLIENT` ([`refused_page`], sc-9418): the person meets it when they use a tab in an agent's
//!   group. It's written by the guard, never fetched, and the tab counts as on the fleet's pages from that moment.
//! - **A tab already on one can't be used.** A tab whose page is on a refused origin (one the person gave the agent,
//!   or one a page restored from the back-forward cache, which loads nothing) takes no input, runs no script, and
//!   gives no snapshot or screenshot until it's somewhere else. The one exception is the guard's own [`refused_page`]
//!   once it has committed in the tab (sc-12812): it holds nothing of the fleet's (written here, sandboxed to an
//!   opaque origin, and every request from it to a refused host is still intercepted), and Playwright waits out its
//!   whole timeout on a page it can't read. So an agent sent there by a redirect (a site's sign-in that expired, which
//!   goes to the fleet's sign-in service) reads why at once instead of timing out.
//! - **Asking to go there is refused at once**, with words saying why: `Page.navigate` and `chrome.tabs.create` to a
//!   refused origin.
//! - **Nothing is rewritten or answered into them.** Playwright can intercept requests itself (`page.route`) and let
//!   one go on to another address, or answer it with a redirect. A `Fetch.continueRequest` to a refused host, or a
//!   `Fetch.fulfillRequest` (or the older `Network.continueInterceptedRequest`) whose answer points at one, is refused
//!   before Chrome sees it: a rewritten request isn't intercepted again.
//!
//! - **Their cookies and storage stay theirs** (sc-12034). On any tab, a cookie read's answer (`Network.getAllCookies`,
//!   `Network.getCookies`, `Storage.getCookies`) loses every cookie sent to a refused host, so Playwright's own cookie
//!   reads go on working; setting or deleting one of those, clearing every cookie, and any storage call naming a refused
//!   origin are refused.
//! - **Nothing but web pages** (sc-12017). A tab on a page that isn't on the web (an extension's own page, Chrome's
//!   `chrome://` pages, DevTools, `view-source:`, a local file) is refused the same way, and going or opening there is
//!   refused at once: on Fleetlayer for Chrome's own page a script runs with the extension's privileges (the debugger on
//!   any tab, every cookie), outside everything above. Web pages, `about:blank`, `data:` and web `blob:` URLs are fine
//!   ([`off_web`]). A frame off the web anywhere in the tab refuses the whole tab. This holds even when the node names
//!   no hosts to refuse (`allow_fleet_pages`). A script a page added for later (`Page.addScriptToEvaluateOnNewDocument`)
//!   would still run at the start of such a page if the tab reached one some other way (Back), before the guard sees
//!   it: the extension, which refuses its own pages to agents, is the backstop there.
//!
//! Hosts are matched whatever the scheme or port, so the same service under a LAN address, a tailnet name or another
//! port is refused as well, as long as the control plane's `/.well-known/fleetlayer` lists that name (`hosts`).
//!
//! The node passes the list in [`ORIGINS_ENV`]; no caller reaches the bridge's environment. When it can't learn the
//! list at all (no answer from the control plane and nothing kept from before), the node doesn't start the browser:
//! it fails closed. The guard is no defence against the person, or against agents running as the person's own Unix
//! user on the machine with the browser, which can drive Chrome without the bridge (`docs/approvals.md`).

use std::collections::{BTreeSet, HashMap};

use serde_json::{Value, json};

/// Set by the node for a shared browser's bridge: the hosts (or addresses) to refuse, separated by spaces
/// (`cp.example https://signin.example 10.0.0.5`): each is refused on every scheme and port.
pub const ORIGINS_ENV: &str = "FLEETLAYER_BROWSER_REFUSED_ORIGINS";

/// What an agent is told when the guard refuses something.
pub const REFUSAL: &str = "Fleetlayer refused this: it's one of the fleet's own control pages (the control plane, the \
    sign-in service or the dashboard), which an agent never uses through the person's browser, because there it would \
    act as the person on Fleetlayer itself (approving its own requests, adding devices). Ask the person to do it \
    themselves; don't look for another way in.";

/// What an agent is told when it would use a page that isn't on the web.
pub const OFF_WEB_REFUSAL: &str = "Fleetlayer refused this: it isn't a web page (an extension's own page, one of \
    Chrome's pages, DevTools or a local file). An agent only uses web pages in the person's browser: on the browser's \
    or an extension's own pages it would act with their privileges (every tab, every cookie). Ask the person to do it \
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
    "Page.startScreencast",
    "Page.screencastFrameAck",
    "Page.printToPDF",
];

/// What a tab that isn't on a web page doesn't take besides [`REFUSED_ON_TAB`]: scripts for later, bindings into the
/// page, its debugger, and its cookies and storage (sc-12017).
const REFUSED_OFF_WEB: &[&str] = &[
    "Page.addScriptToEvaluateOnNewDocument",
    "Page.createIsolatedWorld",
    "Page.setDocumentContent",
    "Runtime.addBinding",
    "Debugger.",
    "Network.getCookies",
    "Network.getAllCookies",
    "Network.setCookie",
    "Network.deleteCookies",
    "Network.clearBrowserCookies",
    "Storage.",
    "IndexedDB.",
    "CacheStorage.",
    "DOMStorage.",
    "IO.",
];

/// Fleetlayer for Chrome's extension ID, fixed by the `key` in `apps/chrome/manifest.json`: the extension whose own
/// pages hold the debugger (sc-12017).
pub const EXTENSION_ID: &str = fleetlayer_protocol::local::CHROME_EXTENSION_ID;
/// The Chrome Web Store's build of Fleetlayer for Chrome, which has an ID of its own (sc-12065): its pages hold the
/// debugger too.
pub const STORE_EXTENSION_ID: &str = fleetlayer_protocol::local::CHROME_STORE_EXTENSION_ID;

/// A URL as Chrome reads it: tabs and line breaks anywhere dropped, control characters and spaces at either end trimmed.
fn as_chrome_reads(url: &str) -> String {
    let url: String = url.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect();
    url.trim_matches(|c: char| c <= ' ').to_string()
}

/// Whether a frame inside a page at `url` refuses its whole tab: a frame off the web, except another extension's
/// (a password manager's menu, which Chrome keeps the debugger out of, and which mustn't stop agents whenever the person
/// fills a form). Fleetlayer for Chrome's own pages refuse it.
pub fn frame_off_web(url: &str) -> bool {
    if !off_web(url) {
        return false;
    }
    let url = as_chrome_reads(url).to_ascii_lowercase();
    match url.strip_prefix("chrome-extension://") {
        Some(rest) => {
            rest.split(['/', '?', '#']).next().is_some_and(|id| [EXTENSION_ID, STORE_EXTENSION_ID].contains(&id))
        }
        None => true,
    }
}

/// The sign-in service's forward-auth cookie, under both its names (`cookie_name` in `plugins/signin/src/forward.rs`):
/// set on a parent domain every service behind forward-auth shares, so the browser sends it to hosts that aren't the
/// fleet's own too, and CDP's network events would show it to an agent there (sc-12049).
pub const FORWARD_AUTH_COOKIES: [&str; 2] = ["__Secure-fleetlayer-fwd", "fleetlayer-fwd"];

/// What both names have in them: a cheap look before reading a message.
const FORWARD_AUTH_MARK: &str = "fleetlayer-fwd";

/// The cookie as it's written in headers and header text: `name=value`, with the `; ` after it.
static FORWARD_AUTH_PAIR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?:__Secure-)?fleetlayer-fwd=[^;\r\n]*(?:;[ \t]*)?").expect("a valid pattern")
});

/// A `Set-Cookie` line that sets it (in a header list, one a line, or in raw header text): dropped whole, attributes
/// and all.
static FORWARD_AUTH_LINE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?mi)^(?:set-cookie:[ \t]*)?(?:__Secure-)?fleetlayer-fwd=[^\n]*(?:\n|$)")
        .expect("a valid pattern")
});

/// Whether `v` is the forward-auth cookie as CDP writes a cookie (`{"name": …, "value": …}`), or an entry about one
/// (`{"cookie": {…}}`: `associatedCookies`, `blockedCookies`, `exemptedCookies`).
fn forward_auth_cookie(v: &Value) -> bool {
    let named = |c: &Value| c["name"].as_str().is_some_and(|n| FORWARD_AUTH_COOKIES.contains(&n));
    (named(v) && v.get("value").is_some()) || named(&v["cookie"])
}

/// `v` without the forward-auth cookie anywhere: taken out of every header and header text (`Cookie`, `Set-Cookie`,
/// raw `headersText`), and every cookie or entry about one dropped from its list. Returns true when `v` itself is one.
fn strip_forward_auth(v: &mut Value) -> bool {
    match v {
        Value::String(t) if t.contains(FORWARD_AUTH_MARK) => {
            let lines = FORWARD_AUTH_LINE.replace_all(t, "");
            *t = FORWARD_AUTH_PAIR.replace_all(&lines, "").into_owned();
            false
        }
        Value::Array(a) => {
            a.retain_mut(|x| !strip_forward_auth(x));
            false
        }
        Value::Object(_) if forward_auth_cookie(v) => true,
        Value::Object(o) => {
            for x in o.values_mut() {
                if strip_forward_auth(x) {
                    *x = Value::Null;
                }
            }
            false
        }
        _ => false,
    }
}

/// CDP calls that answer with cookies (`result.cookies`): the fleet's are taken out of the answer (sc-12034).
const COOKIE_READS: &[&str] = &["Network.getAllCookies", "Network.getCookies", "Storage.getCookies", "Page.getCookies"];

/// CDP calls that set or delete cookies: refused when they name one of the fleet's hosts (planting a cookie there signs
/// the person in as someone else; deleting one signs them out), and the ones that clear every cookie always (sc-12034).
const COOKIE_WRITES: &[&str] =
    &["Network.setCookie", "Network.setCookies", "Storage.setCookies", "Network.deleteCookies"];
const COOKIE_WIPES: &[&str] = &[
    "Network.clearBrowserCookies",
    "Storage.clearCookies",
    "Storage.clearDataForOrigin",
    "Storage.clearDataForStorageKey",
];

/// Domains whose storage an agent mustn't read or change by its origin: any call there naming one of the fleet's
/// origins is refused (sc-12034).
const STORAGE_DOMAINS: &[&str] = &["Storage.", "DOMStorage.", "IndexedDB.", "CacheStorage."];

/// Whether `url` is somewhere an agent never goes: anything but a web page (`http`, `https`), `about:blank` and
/// `about:srcdoc`, `data:`, and a `blob:` made by a web page. An extension's pages (`chrome-extension:`), Chrome's own
/// (`chrome:`, `chrome-untrusted:`, `chrome-search:`, `devtools:`), `view-source:`, `file:`, `javascript:` and any
/// scheme not named here are off the web (sc-12017). The URL is read as Chrome reads it: tabs and line breaks anywhere
/// dropped, control characters and spaces at either end trimmed. Then a URL with no `:` at all (empty: a new tab,
/// Chrome's choice) isn't off the web, and a scheme Chrome wouldn't read as one (`chrome%2Dextension`) is.
pub fn off_web(url: &str) -> bool {
    let url = as_chrome_reads(url);
    let Some((scheme, rest)) = url.split_once(':') else { return false };
    let valid = scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !valid {
        return true;
    }
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" | "data" => false,
        "about" => {
            let page = rest.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
            !matches!(page.as_str(), "blank" | "srcdoc")
        }
        // A blob runs with the origin that made it: an extension's blob is the extension's page.
        "blob" => {
            !matches!(rest.split_once(':').map(|(s, _)| s.to_ascii_lowercase()).as_deref(), Some("http" | "https"))
        }
        _ => true,
    }
}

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

/// The hosts a shared browser refuses: the control plane's, the sign-in service's and the dashboard's, every other name
/// the control plane's `/.well-known/fleetlayer` lists for them (`hosts`: a LAN address, a tailnet name), and `extra`
/// from the tool's settings. When the control plane can't be asked, what it said last time (kept in `cache`). The
/// second part is None when the list is known; otherwise why it isn't, and then the node must not start the browser
/// (only the control plane's own host and the tool's extras are known: not enough).
pub async fn fleet_origins(
    link: Option<&str>,
    extra: &[String],
    cache: &std::path::Path,
) -> (Vec<String>, Option<String>) {
    let mut out: Vec<String> = extra.iter().filter_map(|e| host(e)).collect();
    let mut problem = None;
    if let Some(base) = link.and_then(http_base) {
        out.extend(host(&base));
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
                let kept = std::fs::read_to_string(cache).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
                problem = Some(match kept {
                    Some(_) => format!("couldn't ask {base} for the fleet's own addresses: using what it said before"),
                    None => format!(
                        "couldn't ask {base} for the fleet's own addresses, and none are kept from before: the shared \
                         browser stays off until it can (it would otherwise let agents reach the dashboard and \
                         sign-in service)"
                    ),
                });
                kept
            }
        };
        if let Some(v) = &named {
            for key in ["signin", "dashboard"] {
                out.extend(v[key].as_str().and_then(host));
            }
            for h in v["hosts"].as_array().into_iter().flatten() {
                out.extend(h.as_str().and_then(host));
            }
        }
    } else {
        problem = Some("this node has no control plane, so it can't know the fleet's own addresses".into());
    }
    out.sort();
    out.dedup();
    (out, problem)
}

/// Whether [`fleet_origins`]'s note means the list isn't known at all (fail closed), rather than taken from before.
pub fn unknown_list(problem: Option<&str>) -> bool {
    problem.is_some_and(|p| !p.contains("what it said before"))
}

/// A host as the guard compares them: lower case, from a URL or a bare host or address, without scheme, port or
/// path. None for anything else.
pub fn host(s: &str) -> Option<String> {
    let s = s.trim();
    // A bare IPv6 address, which only parses in a URL inside brackets: written as URLs write it.
    if let Ok(ip) = s.trim_start_matches('[').trim_end_matches(']').parse::<std::net::Ipv6Addr>() {
        return Some(format!("[{ip}]"));
    }
    let url = if s.contains("://") { s.to_string() } else { format!("https://{s}") };
    let u = reqwest::Url::parse(&url).ok()?;
    if !matches!(u.scheme(), "http" | "https" | "ws" | "wss") {
        return None;
    }
    u.host_str().filter(|h| !h.is_empty()).map(|h| h.to_ascii_lowercase())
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
    /// Tabs whose page is on a refused origin now, or off the web.
    blocked_tabs: BTreeSet<i64>,
    /// Of those, the tabs on a page that isn't on the web ([`off_web`]).
    off_web_tabs: BTreeSet<i64>,
    /// Of those, the tabs refused only because where they are couldn't be learned: looked at again when a command
    /// comes for them ([`Guard::unknown_tab`]).
    unknown_tabs: BTreeSet<i64>,
    /// Debuggees where Playwright enabled `Fetch` itself, with its patterns.
    playwright_fetch: HashMap<Debuggee, Value>,
    /// Each tab's main frame (its target ID), from [`Guard::inspected`]: only a navigation of that frame gets
    /// [`refused_page`], so the page never lands in a frame inside another site's page.
    main_frames: HashMap<i64, String>,
    /// Tabs given [`refused_page`]: the navigation's loader ID (the request's `networkId`) and its address, until the
    /// tab's main frame next commits. Only a commit of that navigation counts, never a later one of the same address.
    refusing: HashMap<i64, (String, String)>,
    /// Of the blocked tabs, those whose page is [`refused_page`] itself, committed from [`Guard::refusing`]: read like
    /// any page, since it holds nothing of the fleet's (sc-12812).
    on_refused_page: BTreeSet<i64>,
}

/// The page the person sees in place of one of the fleet's own, in a tab an agent is using: what happened and what to
/// do, with the address to open in a tab of their own. No script and nothing loaded (its own policy says so), so it
/// does nothing on the origin it's shown under.
pub fn refused_page(url: &str) -> String {
    // Its fonts would be requests to the refused host, which its policy forbids: without the faces, nothing is asked
    // for and nothing fails on the page's console (sc-12812).
    fleetlayer_web::pane_page(
        "Open this in your own tab · Fleetlayer",
        Some(fleetlayer_web::Mark::Locked),
        "Open this in a tab of your own",
        &format!(
            "<p>This tab is in an agent's tab group, and Fleetlayer keeps its own pages (the control plane, sign-in \
             and the dashboard) out of an agent's tabs, so an agent can't act as you on Fleetlayer itself.</p>\
             <p>Open the address in a new tab outside the group:</p><p class=\"why\">{}</p>\
             <p>If you're an agent: a site you were using sent this tab here, most likely because its sign-in in this \
             browser has expired. Only the person signs in. Ask them to open the site in a tab of their own, then try \
             again. Don't look for another way in.</p>",
            fleetlayer_web::esc(url)
        ),
    )
    .replacen(fleetlayer_web::FONT_FACES, "", 1)
}

/// The policy [`refused_page`] is served with: the shared pages' own, with `sandbox`, so the document gets an opaque
/// origin, not the fleet page's (whatever ran in it would reach none of that origin's cookies, storage or sockets),
/// and no fonts, which would be requests to the refused host.
fn refused_csp() -> String {
    format!("{}; sandbox", fleetlayer_web::PAGE_CSP.replace("font-src 'self'", "font-src 'none'"))
}

/// [`refused_page`] as a `Fetch.fulfillRequest`'s parameters.
fn fulfil_refused(request: &Value, url: &str) -> Value {
    use base64::Engine;
    json!({
        "requestId": request,
        "responseCode": 403,
        "responseHeaders": [
            {"name": "Content-Type", "value": "text/html; charset=utf-8"},
            {"name": "Cache-Control", "value": "no-store"},
            {"name": "Content-Security-Policy", "value": refused_csp()},
            {"name": "X-Frame-Options", "value": "DENY"},
            {"name": "X-Content-Type-Options", "value": "nosniff"},
        ],
        "body": base64::engine::general_purpose::STANDARD.encode(refused_page(url)),
    })
}

impl Guard {
    /// A guard for these hosts (any form [`host`] reads; others are dropped).
    pub fn new(origins: &[String]) -> Self {
        let mut o: Vec<String> = origins.iter().filter_map(|x| host(x)).collect();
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

    /// Whether a cookie for `domain` (as a cookie names it: `dash.example`, or `.example` for every name under it) is
    /// sent to one of the refused hosts.
    pub fn cookie_refused(&self, domain: &str) -> bool {
        let d = domain.trim().trim_start_matches('.').trim_end_matches('.').to_ascii_lowercase();
        let d = d.trim_start_matches('[').trim_end_matches(']');
        !d.is_empty()
            && self.origins.iter().any(|h| {
                let h = h.trim_start_matches('[').trim_end_matches(']');
                h == d || h.strip_suffix(d).is_some_and(|rest| rest.ends_with('.'))
            })
    }

    /// Whether a cookie (as CDP writes one: `domain`, or a `url` it's for) is the fleet's.
    fn fleet_cookie(&self, c: &Value) -> bool {
        c["domain"].as_str().is_some_and(|d| self.cookie_refused(d))
            || c["url"].as_str().is_some_and(|u| self.refuses(u))
    }

    /// Any string in `v` that names one of the fleet's origins (an origin, a URL, a storage key: `https://dash.example/`).
    fn names_fleet(&self, v: &Value) -> bool {
        match v {
            Value::String(t) => self.refuses(t),
            Value::Array(a) => a.iter().any(|x| self.names_fleet(x)),
            Value::Object(o) => o.values().any(|x| self.names_fleet(x)),
            _ => false,
        }
    }

    /// A cookie or storage call the guard refuses (sc-12034), with why. Reads are let through, their answers filtered.
    fn storage_refusal(&self, method: &str, params: &Value) -> Option<String> {
        if COOKIE_WIPES.contains(&method) {
            return Some(format!("{method} would clear the fleet's own sign-ins too"));
        }
        if COOKIE_WRITES.contains(&method) {
            let cookies: Vec<&Value> = match params["cookies"].as_array() {
                Some(list) => list.iter().collect(),
                None => vec![params],
            };
            // One naming no domain or address at all can't be told apart from one for the fleet's.
            let named = |c: &&Value| c["domain"].is_string() || c["url"].is_string();
            if cookies.iter().any(|c| !named(c) || self.fleet_cookie(c)) {
                return Some(format!("{method} for one of the fleet's own pages"));
            }
            return None;
        }
        if STORAGE_DOMAINS.iter().any(|d| method.starts_with(d))
            && !COOKIE_READS.contains(&method)
            && self.names_fleet(params)
        {
            return Some(format!("{method} on one of the fleet's own pages"));
        }
        None
    }

    /// A message from the extension (an event or an answer) without the forward-auth cookie (sc-12049): None when it
    /// doesn't carry it.
    pub fn without_forward_auth(&self, text: &str) -> Option<String> {
        if !self.active() || !text.contains(FORWARD_AUTH_MARK) {
            return None;
        }
        let mut v: Value = serde_json::from_str(text).ok()?;
        strip_forward_auth(&mut v);
        Some(v.to_string())
    }

    /// Whether a command would hand the forward-auth cookie to a request or the cookie store: in its parameters, or in
    /// the base64 headers of an intercepted request's answer.
    fn plants_forward_auth(params: &Value) -> bool {
        use base64::Engine;
        params.to_string().contains(FORWARD_AUTH_MARK)
            || ["binaryResponseHeaders", "rawResponse", "postData"].iter().any(|k| {
                params[*k]
                    .as_str()
                    .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
                    .is_some_and(|bytes| String::from_utf8_lossy(&bytes).contains(FORWARD_AUTH_MARK))
            })
    }

    /// Whether the guard needs to read this answer from the extension: any that may carry cookies. Every one is looked
    /// at, whatever its id: an id is the client's to choose, so matching answers to the reads sent would let a client
    /// that reused one get an answer through unfiltered.
    pub fn reads_answer(&self, text: &str) -> bool {
        self.active() && text.contains("cookies")
    }

    /// An answer from the extension with cookies in it (`result.cookies`), without the fleet's (sc-12034); None when it
    /// has none.
    pub fn on_answer(&self, v: &Value) -> Option<String> {
        v["result"]["cookies"].as_array()?;
        let mut v = v.clone();
        if let Some(cookies) = v["result"]["cookies"].as_array_mut() {
            cookies.retain(|c| !self.fleet_cookie(c));
        }
        Some(v.to_string())
    }

    /// Whether `url` is on a refused host, whatever its scheme or port.
    pub fn refuses(&self, url: &str) -> bool {
        origin(url).and_then(|o| host(&o)).is_some_and(|h| self.origins.contains(&h))
    }

    /// The guard's `Fetch` patterns: every URL on each refused host, on http and https, on any port.
    fn patterns(&self) -> Vec<Value> {
        let mut out = vec![];
        for h in &self.origins {
            let h = if h.contains(':') && !h.starts_with('[') { format!("[{h}]") } else { h.clone() };
            for scheme in ["http", "https"] {
                for rest in ["/*", ":*"] {
                    out.push(json!({"urlPattern": format!("{scheme}://{h}{rest}"), "requestStage": "Request"}));
                }
            }
        }
        out
    }

    /// Where an intercepted request's answer would send the browser: a `Location` header in a `Fetch.fulfillRequest`
    /// (plain or base64 `binaryResponseHeaders`), or the raw response of `Network.continueInterceptedRequest`.
    fn redirects_into(&self, params: &Value) -> bool {
        use base64::Engine;
        let mut texts: Vec<String> = vec![];
        for h in params["responseHeaders"].as_array().into_iter().flatten() {
            texts.push(h["value"].as_str().unwrap_or_default().to_string());
        }
        for key in ["binaryResponseHeaders", "rawResponse"] {
            if let Some(b) = params[key].as_str()
                && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b)
            {
                texts.push(String::from_utf8_lossy(&bytes).to_string());
            }
        }
        // Any address in them on a refused host: a header value is a URL, or text with URLs in it.
        texts.iter().any(|t| {
            t.split(|c: char| c.is_whitespace() || c == '\0' || c == '"' || c == '\'' || c == ',')
                .filter(|w| w.contains("://"))
                .any(|w| self.refuses(w))
        })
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
        let d = (tab, None);
        let look = Command { to: debuggee_value(&d), method: "Target.getTargetInfo", params: json!({}) };
        // With no hosts to refuse (`allow_fleet_pages`), still a look: a page off the web is refused all the same.
        if !self.active() {
            return vec![look];
        }
        vec![Command { to: debuggee_value(&d), method: "Fetch.enable", params: self.fetch_enable(&d, None) }, look]
    }

    /// The answer to `Target.getTargetInfo` for a tab just attached.
    pub fn inspected(&mut self, tab: i64, answer: &Value) -> Option<String> {
        if let Some(id) = answer["result"]["targetInfo"]["targetId"].as_str() {
            self.main_frames.insert(tab, id.to_string());
        }
        let url = answer["result"]["targetInfo"]["url"].as_str()?;
        self.page_at(tab, url)
    }

    /// Where a tab is couldn't be learned: it counts as on a refused origin until its page moves (fail closed).
    pub fn unknown(&mut self, tab: i64) -> Option<String> {
        self.blocked_tabs.insert(tab);
        self.unknown_tabs.insert(tab);
        self.on_refused_page.remove(&tab);
        Some(format!("couldn't tell where tab {tab} is: refused until it's known"))
    }

    /// The tab is refused only because where it is couldn't be learned (not because it's on one of the fleet's own
    /// pages): worth looking at again.
    pub fn unknown_tab(&self, tab: i64) -> bool {
        self.unknown_tabs.contains(&tab)
    }

    /// The tab's page is at `url` now: never [`refused_page`] unless the navigation that brought it says so after.
    fn page_at(&mut self, tab: i64, url: &str) -> Option<String> {
        self.unknown_tabs.remove(&tab);
        self.on_refused_page.remove(&tab);
        if off_web(url) {
            self.off_web_tabs.insert(tab);
            self.blocked_tabs.insert(tab).then(|| format!("tab {tab} is on a page that isn't on the web: refused"))
        } else if self.refuses(url) {
            self.off_web_tabs.remove(&tab);
            self.blocked_tabs.insert(tab).then(|| format!("tab {tab} is on one of the fleet's own pages: refused"))
        } else {
            self.off_web_tabs.remove(&tab);
            self.blocked_tabs.remove(&tab).then(|| format!("tab {tab} is on a web page again"))
        }
    }

    /// A frame in tab `tab` is off the web: the whole tab is refused until its own page moves.
    fn frame_refused(&mut self, tab: i64) -> Option<String> {
        self.off_web_tabs.insert(tab);
        self.blocked_tabs.insert(tab).then(|| format!("a frame in tab {tab} isn't on the web: the tab is refused"))
    }

    /// A tab closed or the connection lost it.
    pub fn forget(&mut self, tab: i64) {
        self.blocked_tabs.remove(&tab);
        self.off_web_tabs.remove(&tab);
        self.unknown_tabs.remove(&tab);
        self.main_frames.remove(&tab);
        self.refusing.remove(&tab);
        self.on_refused_page.remove(&tab);
        self.playwright_fetch.retain(|(t, _), _| *t != tab);
    }

    /// Whether the guard needs to read this message from the relay (a cheap look at its text first).
    pub fn reads_relay(&self, text: &str) -> bool {
        text.contains("chrome.tabs.create")
            || text.contains("Page.navigate")
            || text.contains("Target.createTarget")
            || (self.active()
                && (text.contains("Fetch.")
                    || text.contains("Network.continueInterceptedRequest")
                    || text.contains("Cookie")
                    || text.contains(FORWARD_AUTH_MARK)
                    || STORAGE_DOMAINS.iter().any(|d| text.contains(d))))
            || (!self.blocked_tabs.is_empty() && text.contains("chrome.debugger.sendCommand"))
            // A name written with JSON escapes is read too: what isn't picked here passes unread (sc-10114).
            || text.contains("\\u")
    }

    fn refusal(id: &Value, what: &str) -> FromRelay {
        FromRelay::Refuse(json!({"id": id, "error": format!("{what}: {REFUSAL}")}).to_string())
    }

    fn off_web_refusal(id: &Value, what: &str) -> FromRelay {
        FromRelay::Refuse(json!({"id": id, "error": format!("{what}: {OFF_WEB_REFUSAL}")}).to_string())
    }

    /// Where an agent may not open or send a tab: a page off the web, or one of the fleet's own.
    fn refuse_going(&self, id: &Value, verb: &str, url: &str) -> Option<FromRelay> {
        if off_web(url) {
            let scheme = url.trim().split(':').next().unwrap_or_default().to_ascii_lowercase();
            return Some(Self::off_web_refusal(id, &format!("{verb} a {scheme}: page")));
        }
        self.refuses(url).then(|| Self::refusal(id, &format!("{verb} {}", origin(url).unwrap_or_default())))
    }

    /// A message from the relay that [`Guard::reads_relay`] picked.
    pub fn on_relay(&mut self, v: &Value, text: String) -> FromRelay {
        let id = &v["id"];
        match v["method"].as_str() {
            Some("chrome.tabs.create") => {
                let url = v["params"][0]["url"].as_str().unwrap_or_default();
                self.refuse_going(id, "opening", url).unwrap_or(FromRelay::Pass(text))
            }
            Some("chrome.debugger.sendCommand") => {
                let Some(d) = debuggee(&v["params"][0]) else { return FromRelay::Pass(text) };
                let method = v["params"][1].as_str().unwrap_or_default();
                let params = &v["params"][2];
                if matches!(method, "Page.navigate" | "Target.createTarget")
                    && let Some(url) = params["url"].as_str()
                    && let Some(refused) = self.refuse_going(id, "going to", url)
                {
                    return refused;
                }
                if self.off_web_tabs.contains(&d.0)
                    && REFUSED_ON_TAB.iter().chain(REFUSED_OFF_WEB).any(|m| method.starts_with(m))
                {
                    return Self::off_web_refusal(id, &format!("{method} in a tab that isn't on a web page"));
                }
                // A request let go on to another address, or answered with a redirect: never into the fleet's own
                // pages, since Chrome doesn't intercept a rewritten request again.
                let rewritten = match method {
                    "Fetch.continueRequest" | "Network.continueInterceptedRequest" => {
                        params["url"].as_str().is_some_and(|u| self.refuses(u)) || self.redirects_into(params)
                    }
                    "Fetch.fulfillRequest" => self.redirects_into(params),
                    _ => false,
                };
                if rewritten {
                    return Self::refusal(id, &format!("{method} into one of the fleet's own pages"));
                }
                if self.blocked_tabs.contains(&d.0)
                    && !self.on_refused_page.contains(&d.0)
                    && REFUSED_ON_TAB.iter().any(|m| method.starts_with(m))
                {
                    return Self::refusal(id, &format!("{method} in a tab on one of the fleet's own pages"));
                }
                // With no hosts to refuse, nothing below applies.
                if !self.active() {
                    return FromRelay::Pass(text);
                }
                if let Some(why) = self.storage_refusal(method, params) {
                    return Self::refusal(id, &why);
                }
                // Planting the forward-auth cookie: an interception answer or a cookie call carrying it (sc-12049).
                if ["Fetch.", "Network.", "Storage."].iter().any(|d| method.starts_with(d))
                    && Self::plants_forward_auth(params)
                {
                    return Self::refusal(id, &format!("{method} with the fleet's forward-auth cookie"));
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
        text.contains("chrome.debugger.onEvent")
            && (text.contains("Page.frameNavigated")
                || text.contains("Target.attachedToTarget")
                || (self.active() && text.contains("Fetch.")))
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
            "Fetch.requestPaused" if !self.active() => pass,
            "Fetch.requestPaused" => {
                let url = params["request"]["url"].as_str().unwrap_or_default();
                let request = params["requestId"].clone();
                if self.refuses(url) {
                    let log = format!("refused a request to {} in tab {}", host(url).unwrap_or_default(), d.0);
                    // The tab's own page going there: the person sees why. Anything else (a frame, a script's fetch,
                    // an image) fails as blocked.
                    let main = d.1.is_none()
                        && params["resourceType"] == "Document"
                        && params["frameId"]
                            .as_str()
                            .is_some_and(|f| self.main_frames.get(&d.0).is_some_and(|m| m == f));
                    let (method, params) = if main {
                        // Refused from now on, before the page commits: nothing of the agent's runs in it.
                        self.blocked_tabs.insert(d.0);
                        // With no loader ID the commit can't be tied to this navigation: the tab stays refused.
                        match params["networkId"].as_str() {
                            Some(loader) => self.refusing.insert(d.0, (loader.to_string(), url.to_string())),
                            None => self.refusing.remove(&d.0),
                        };
                        ("Fetch.fulfillRequest", fulfil_refused(&request, url))
                    } else {
                        ("Fetch.failRequest", json!({"requestId": request, "errorReason": "BlockedByClient"}))
                    };
                    return FromExtension {
                        pass: false,
                        commands: vec![Command { to: debuggee_value(&d), method, params }],
                        log: Some(log),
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
                let url = frame["url"].as_str().unwrap_or_default();
                let log = if d.1.is_none() && frame["parentId"].is_null() {
                    // The page the guard wrote, committed by the navigation it answered (its loader and address):
                    // never a later navigation to the same address, nor a page the back-forward cache brings back,
                    // either of which could be the fleet's own.
                    let ours = self
                        .refusing
                        .remove(&d.0)
                        .is_some_and(|(loader, u)| frame["loaderId"].as_str() == Some(loader.as_str()) && u == url)
                        && params["type"] != "BackForwardCacheRestore";
                    let log = self.page_at(d.0, url);
                    if ours && self.blocked_tabs.contains(&d.0) && !self.off_web_tabs.contains(&d.0) {
                        self.on_refused_page.insert(d.0);
                    }
                    log
                } else if frame_off_web(url) {
                    // A frame off the web (Fleetlayer for Chrome's page in a frame, in its own process or not) refuses
                    // the whole tab, every session in it, until the tab's own page moves again.
                    self.frame_refused(d.0)
                } else {
                    None
                };
                FromExtension { pass: true, commands: vec![], log }
            }
            // A frame in its own process: interception there too, before Playwright lets it run.
            "Target.attachedToTarget" => {
                let url = params["targetInfo"]["url"].as_str().unwrap_or_default();
                let log = if frame_off_web(url) { self.frame_refused(d.0) } else { None };
                if !self.active() {
                    return FromExtension { pass: true, commands: vec![], log };
                }
                let Some(session) = params["sessionId"].as_str() else { return FromExtension { log, ..pass } };
                let child = (d.0, Some(session.to_string()));
                FromExtension {
                    pass: true,
                    commands: vec![Command {
                        to: debuggee_value(&child),
                        method: "Fetch.enable",
                        params: self.fetch_enable(&child, None),
                    }],
                    log,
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
    async fn the_fleets_hosts_come_from_the_control_plane_or_the_browser_stays_off() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("fleet-origins.json");
        // The control plane can't be reached and nothing is kept: the list isn't known, so the browser stays off.
        let (_, problem) = fleet_origins(Some("ws://127.0.0.1:9/v1/link"), &[], &cache).await;
        assert!(unknown_list(problem.as_deref()), "{problem:?}");
        // What it said before, every name it listed included.
        std::fs::write(
            &cache,
            r#"{"signin": "https://signin.example", "dashboard": "https://dash.example/", "hosts": ["10.0.0.5", "fleet.tail.ts.net"]}"#,
        )
        .unwrap();
        let (o, problem) =
            fleet_origins(Some("ws://127.0.0.1:9/v1/link"), &["https://extra.example/x".into()], &cache).await;
        assert!(problem.is_some() && !unknown_list(problem.as_deref()));
        assert_eq!(
            o,
            ["10.0.0.5", "127.0.0.1", "dash.example", "extra.example", "fleet.tail.ts.net", "signin.example"]
        );
        let (_, problem) = fleet_origins(None, &[], &dir.path().join("none.json")).await;
        assert!(unknown_list(problem.as_deref()), "no control plane: nothing known");
    }

    #[test]
    fn hosts_are_refused_on_every_scheme_and_port() {
        let g = guard();
        assert_eq!(g.origins(), ["cp.example", "dash.example", "signin.example"]);
        assert!(g.refuses("https://cp.example/v1/approvals?x=1"));
        assert!(g.refuses("https://DASH.example/_/approvals/ap_1/confirm"));
        assert!(g.refuses("https://cp.example:443/"));
        assert!(g.refuses("https://signin.example/stepup"), "another port");
        assert!(g.refuses("http://cp.example:8080/"), "another scheme and port");
        assert!(!g.refuses("https://cp.example.evil.com/"));
        assert!(!g.refuses("https://evil.com/?u=https://cp.example/"));
        assert!(!g.refuses("about:blank") && !g.refuses("chrome://settings"));
        assert!(!Guard::new(&[]).active());
        assert!(!Guard::from_env_value("http:// ftp://x.example").active(), "nothing that is a host");
        let ip = Guard::from_env_value("10.0.0.5");
        assert!(ip.refuses("http://10.0.0.5:7680/access"));
        assert_eq!(ip.patterns().len(), 4, "http and https, any port");
        // An IPv6 address, bare or in a URL: refused on any port, and its patterns bracket it as URLs do.
        let v6 = Guard::from_env_value("fd7a:115c:a1e0::5 https://[FD7A:115C:A1E0::6]:8443/");
        assert_eq!(v6.origins(), ["[fd7a:115c:a1e0::5]", "[fd7a:115c:a1e0::6]"]);
        assert!(v6.refuses("http://[fd7a:115c:a1e0::5]:7680/access"));
        assert!(v6.refuses("https://[fd7a:115c:a1e0::6]/stepup"));
        assert!(!v6.refuses("https://[fd7a:115c:a1e0::7]/"));
        let urls: Vec<String> =
            v6.patterns().iter().map(|p| p["urlPattern"].as_str().unwrap_or_default().to_string()).collect();
        assert!(urls.contains(&"https://[fd7a:115c:a1e0::5]:*".to_string()), "{urls:?}");
    }

    #[test]
    fn a_request_is_never_rewritten_or_answered_into_the_fleets_pages() {
        let mut g = guard();
        let to_dash = command(
            20,
            7,
            "Fetch.continueRequest",
            json!({"requestId": "r9", "url": "https://dash.example/_/approvals/ap_1"}),
        );
        assert!(g.reads_relay(&to_dash.to_string()));
        assert!(
            matches!(g.on_relay(&to_dash, to_dash.to_string()), FromRelay::Refuse(_)),
            "page.route to the dashboard"
        );
        let redirect = command(
            21,
            7,
            "Fetch.fulfillRequest",
            json!({"requestId": "r9", "responseCode": 302,
                "responseHeaders": [{"name": "Location", "value": "https://signin.example/stepup?approval=ap_1"}]}),
        );
        assert!(matches!(g.on_relay(&redirect, redirect.to_string()), FromRelay::Refuse(_)), "a redirect answer");
        use base64::Engine;
        let binary = base64::engine::general_purpose::STANDARD.encode("Location: http://cp.example:8080/x\0");
        let raw = command(
            22,
            7,
            "Fetch.fulfillRequest",
            json!({"requestId": "r9", "responseCode": 302, "binaryResponseHeaders": binary}),
        );
        assert!(matches!(g.on_relay(&raw, raw.to_string()), FromRelay::Refuse(_)), "headers in base64");
        let old = command(
            23,
            7,
            "Network.continueInterceptedRequest",
            json!({"interceptionId": "i", "url": "https://cp.example/"}),
        );
        assert!(g.reads_relay(&old.to_string()));
        assert!(matches!(g.on_relay(&old, old.to_string()), FromRelay::Refuse(_)));
        // Elsewhere is fine.
        let fine = command(24, 7, "Fetch.continueRequest", json!({"requestId": "r9", "url": "https://example.com/"}));
        assert!(matches!(g.on_relay(&fine, fine.to_string()), FromRelay::Pass(_)));
        let ok = command(
            25,
            7,
            "Fetch.fulfillRequest",
            json!({"requestId": "r9", "responseCode": 200, "responseHeaders": [{"name": "Content-Type", "value": "text/html"}]}),
        );
        assert!(matches!(g.on_relay(&ok, ok.to_string()), FromRelay::Pass(_)));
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
        assert_eq!(attached[0].params["patterns"][0]["urlPattern"], "http://cp.example/*");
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
        assert_eq!(patterns.len(), 13, "the guard's twelve (three hosts) and Playwright's");
        assert_eq!(merged["params"][2]["handleAuthRequests"], true);
        assert_eq!(merged["id"], 10);
        assert!(g.on_event(&other).pass);
        assert!(!g.on_event(&paused).pass, "still failed here, never handed to Playwright");
        // Playwright turning it off leaves the guard's on.
        let disable = command(11, 7, "Fetch.disable", json!({}));
        let FromRelay::Pass(kept) = g.on_relay(&disable, disable.to_string()) else { panic!() };
        let kept: Value = serde_json::from_str(&kept).unwrap();
        assert_eq!(kept["params"][1], "Fetch.enable");
        assert_eq!(kept["params"][2]["patterns"].as_array().unwrap().len(), 12);
        // A frame in its own process gets interception too.
        let child =
            event(7, None, "Target.attachedToTarget", json!({"sessionId": "S1", "targetInfo": {"type": "iframe"}}));
        let out = g.on_event(&child);
        assert_eq!(out.commands[0].to, json!({"tabId": 7, "sessionId": "S1"}));
        assert_eq!(out.commands[0].method, "Fetch.enable");
    }

    #[test]
    fn the_tab_going_to_a_refused_page_shows_why_and_nothing_else_does() {
        let mut g = guard();
        let info = json!({"id": 1, "result": {"targetInfo": {"targetId": "MAIN", "url": "https://example.com/"}}});
        assert!(g.inspected(7, &info).is_none());
        let url = "https://signin.example:8443/link?t=<x>";
        let nav = |frame: &str, kind: &str| {
            event(
                7,
                None,
                "Fetch.requestPaused",
                json!({"requestId": "r1", "frameId": frame, "resourceType": kind, "request": {"url": url}}),
            )
        };
        // A frame inside the page, or the page's own script or image: failed as before.
        for (frame, kind) in [("CHILD", "Document"), ("MAIN", "Fetch"), ("MAIN", "Image")] {
            let out = g.on_event(&nav(frame, kind));
            assert_eq!(out.commands[0].method, "Fetch.failRequest", "{frame} {kind}");
        }
        assert!(!g.blocked_tabs.contains(&7));
        // The tab's own page: a page saying why, and the tab is refused before it commits.
        let out = g.on_event(&nav("MAIN", "Document"));
        assert!(!out.pass);
        let c = &out.commands[0];
        assert_eq!((c.method, &c.to), ("Fetch.fulfillRequest", &json!({"tabId": 7})));
        assert_eq!(c.params["requestId"], "r1");
        let headers = c.params["responseHeaders"].as_array().unwrap();
        let header = |n: &str| headers.iter().find(|h| h["name"] == n).map(|h| h["value"].as_str().unwrap());
        let csp = header("Content-Security-Policy").unwrap();
        assert!(csp.starts_with("default-src 'none'") && !csp.contains("script"), "{csp}");
        assert!(
            csp.ends_with("; sandbox") && csp.contains("font-src 'none'"),
            "an opaque origin, nothing loaded: {csp}"
        );
        assert_eq!(header("Cache-Control"), Some("no-store"));
        use base64::Engine;
        let body = base64::engine::general_purpose::STANDARD.decode(c.params["body"].as_str().unwrap()).unwrap();
        let page = String::from_utf8(body).unwrap();
        assert!(page.contains("https://signin.example:8443/link?t=&lt;x&gt;"), "the address, escaped");
        assert!(!page.contains("<script"));
        fleetlayer_web::check_page(&page, None).unwrap();
        assert!(g.blocked_tabs.contains(&7));
        let input = command(3, 7, "Input.dispatchMouseEvent", json!({}));
        assert!(matches!(g.on_relay(&input, input.to_string()), FromRelay::Refuse(_)));
        // A frame session's navigation never gets the page, nor a tab whose main frame isn't known.
        let child = event(
            7,
            Some("S1"),
            "Fetch.requestPaused",
            json!({"requestId": "r2", "frameId": "MAIN", "resourceType": "Document", "request": {"url": url}}),
        );
        assert_eq!(g.on_event(&child).commands[0].method, "Fetch.failRequest");
        g.forget(7);
        assert_eq!(g.on_event(&nav("MAIN", "Document")).commands[0].method, "Fetch.failRequest");
    }

    /// An agent whose tab a redirect sends to the fleet's sign-in (a site's sign-in that expired) reads the guard's own
    /// page at once, since Playwright otherwise waits out its whole timeout on a page it can't read (sc-12812). Only
    /// that page, committed by the navigation the guard answered: the fleet's own pages stay unreadable.
    #[test]
    fn an_agent_reads_the_guards_own_page_and_nothing_of_the_fleets() {
        let mut g = guard();
        let info = json!({"id": 1, "result": {"targetInfo": {"targetId": "MAIN", "url": "https://example.com/"}}});
        g.inspected(7, &info);
        let url = "https://signin.example/authorize?client_id=pages";
        let paused = event(
            7,
            None,
            "Fetch.requestPaused",
            json!({"requestId": "r1", "networkId": "L1", "frameId": "MAIN", "resourceType": "Document",
                "request": {"url": url}}),
        );
        let commit = |url: &str, loader: &str, kind: &str| {
            event(
                7,
                None,
                "Page.frameNavigated",
                json!({"frame": {"id": "MAIN", "url": url, "loaderId": loader}, "type": kind}),
            )
        };
        let committed = |url: &str, kind: &str| commit(url, "L1", kind);
        let reads = [
            "Runtime.callFunctionOn",
            "Runtime.evaluate",
            "Accessibility.getFullAXTree",
            "DOM.describeNode",
            "Page.captureScreenshot",
        ];
        let refused = |g: &mut Guard, method: &str| {
            let c = command(3, 7, method, json!({}));
            matches!(g.on_relay(&c, c.to_string()), FromRelay::Refuse(_))
        };

        assert_eq!(g.on_event(&paused).commands[0].method, "Fetch.fulfillRequest");
        assert!(reads.iter().all(|m| refused(&mut g, m)), "nothing before the page commits");
        g.on_event(&committed(url, "Navigation"));
        assert!(g.blocked_tabs.contains(&7));
        assert!(reads.iter().all(|m| !refused(&mut g, m)), "the guard's page reads like any page");
        // Still no going to the fleet's pages, and none of their cookies.
        let go = command(4, 7, "Page.navigate", json!({"url": "https://dash.example/"}));
        assert!(matches!(g.on_relay(&go, go.to_string()), FromRelay::Refuse(_)));
        let plant = command(5, 7, "Network.setCookie", json!({"name": "s", "domain": "signin.example"}));
        assert!(matches!(g.on_relay(&plant, plant.to_string()), FromRelay::Refuse(_)));
        // Moving on and coming back through the cache: a page of the fleet's, maybe, so refused again.
        g.on_event(&committed("https://example.com/", "Navigation"));
        assert!(!g.blocked_tabs.contains(&7));
        g.on_event(&committed(url, "BackForwardCacheRestore"));
        assert!(reads.iter().all(|m| refused(&mut g, m)), "a page the cache brought back");
        // Another address than the one the guard answered, or a commit with no answer before it.
        g.on_event(&paused);
        g.on_event(&committed("https://signin.example/other", "Navigation"));
        assert!(reads.iter().all(|m| refused(&mut g, m)), "another page");
        g.on_event(&committed(url, "Navigation"));
        assert!(reads.iter().all(|m| refused(&mut g, m)), "no answer from the guard for this one");
        // The guard's navigation never committed (stopped, or overtaken): a later commit of the same address, another
        // navigation, is refused, and so is one whose request carried no loader ID.
        g.on_event(&paused);
        g.on_event(&commit(url, "L2", "Navigation"));
        assert!(reads.iter().all(|m| refused(&mut g, m)), "another navigation to the same address");
        let no_loader = event(
            7,
            None,
            "Fetch.requestPaused",
            json!({"requestId": "r2", "frameId": "MAIN", "resourceType": "Document", "request": {"url": url}}),
        );
        g.on_event(&no_loader);
        g.on_event(&commit(url, "", "Navigation"));
        assert!(reads.iter().all(|m| refused(&mut g, m)), "no loader ID to tie the commit to");
        // Where the tab is can't be learned: refused, whatever it showed before.
        g.on_event(&paused);
        g.on_event(&committed(url, "Navigation"));
        assert!(!refused(&mut g, "Runtime.evaluate"));
        g.unknown(7);
        assert!(refused(&mut g, "Runtime.evaluate"));
    }

    /// The guard's page asks for no fonts, which its policy refuses (they'd come from the refused host), and tells an
    /// agent what to do (sc-12812).
    #[test]
    fn the_refused_page_loads_nothing_and_speaks_to_agents_too() {
        let page = refused_page("https://signin.example/authorize");
        assert!(!page.contains("@font-face") && !page.contains("url("), "no fonts asked for");
        assert!(page.contains("If you're an agent") && page.contains("Only the person signs in"));
        fleetlayer_web::check_page(&page, None).unwrap();
    }

    /// The extension's ID is the first 16 bytes of the SHA-256 of its manifest's `key`, each hex digit written as
    /// `a`-`p`: a new key (or a store build under another ID) fails here until [`EXTENSION_ID`] follows it.
    #[test]
    fn the_extension_id_is_the_manifests() {
        use base64::Engine;
        use sha2::Digest;
        let manifest: Value = serde_json::from_str(include_str!("../../../apps/chrome/manifest.json")).unwrap();
        let key = base64::engine::general_purpose::STANDARD.decode(manifest["key"].as_str().unwrap()).unwrap();
        let id: String = sha2::Sha256::digest(&key)[..16]
            .iter()
            .flat_map(|b| [b >> 4, b & 15])
            .map(|n| char::from(b'a' + n))
            .collect();
        assert_eq!(id, EXTENSION_ID);
    }

    /// The fleet's sign-in cookies never reach an agent through CDP's cookie calls on any tab, and an agent can't plant,
    /// delete or wipe them, or reach the fleet's storage by its origin (sc-12034). Everyone else's cookies still come
    /// back, so Playwright's `context.cookies()` works.
    #[test]
    fn the_fleets_cookies_and_storage_are_out_of_reach_on_every_tab() {
        let mut g = guard();
        let cookies = json!([
            {"name": "session", "domain": "dash.example", "httpOnly": true},
            {"name": "sso", "domain": ".signin.example", "httpOnly": true},
            {"name": "wide", "domain": ".example", "httpOnly": true},
            {"name": "cp", "domain": "cp.example"},
            {"name": "mine", "domain": ".example.com"},
            {"name": "theirs", "domain": "notdash.example.org"},
        ]);
        for (id, method, params) in [
            (10, "Network.getAllCookies", json!({})),
            (11, "Storage.getCookies", json!({})),
            (12, "Network.getCookies", json!({"urls": ["https://dash.example/", "https://example.com/"]})),
            (13, "Network.getCookies", json!({})),
        ] {
            let c = command(id, 7, method, params);
            assert!(g.reads_relay(&c.to_string()), "{method}");
            assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)), "{method}");
            let answer = json!({"id": id, "result": {"cookies": cookies}});
            assert!(g.reads_answer(&answer.to_string()));
            let filtered: Value = serde_json::from_str(&g.on_answer(&answer).unwrap()).unwrap();
            let names: Vec<&str> =
                filtered["result"]["cookies"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
            assert_eq!(names, ["mine", "theirs"], "{method}");
        }
        // Any answer with cookies is filtered, whatever its id (one the client chose again, or never sent); one without
        // is left alone.
        let unasked: Value =
            serde_json::from_str(&g.on_answer(&json!({"id": 99, "result": {"cookies": cookies}})).unwrap()).unwrap();
        assert_eq!(unasked["result"]["cookies"].as_array().unwrap().len(), 2);
        assert_eq!(g.on_answer(&json!({"id": 99, "result": {}})), None);
        assert!(!g.reads_answer(r#"{"id":1,"result":{}}"#));

        for (method, params) in [
            ("Network.setCookie", json!({"name": "s", "value": "x", "domain": "dash.example"})),
            ("Network.setCookie", json!({"name": "s", "value": "x", "url": "https://signin.example:8443/"})),
            ("Network.setCookie", json!({"name": "s", "value": "x", "domain": ".example"})),
            ("Network.setCookie", json!({"name": "s", "value": "x"})),
            (
                "Network.setCookies",
                json!({"cookies": [{"name": "a", "domain": "example.com"}, {"name": "s", "domain": "cp.example"}]}),
            ),
            ("Storage.setCookies", json!({"cookies": [{"name": "s", "domain": "dash.example"}]})),
            ("Network.deleteCookies", json!({"name": "session", "domain": "dash.example"})),
            ("Network.deleteCookies", json!({"name": "session"})),
            ("Network.clearBrowserCookies", json!({})),
            ("Storage.clearCookies", json!({})),
            ("Storage.clearDataForOrigin", json!({"origin": "https://example.com", "storageTypes": "all"})),
            (
                "DOMStorage.getDOMStorageItems",
                json!({"storageId": {"securityOrigin": "https://dash.example", "isLocalStorage": true}}),
            ),
            (
                "DOMStorage.setDOMStorageItem",
                json!({"storageId": {"storageKey": "https://cp.example/", "isLocalStorage": true}, "key": "k", "value": "v"}),
            ),
            ("IndexedDB.requestDatabaseNames", json!({"securityOrigin": "https://dash.example"})),
            ("CacheStorage.requestCacheNames", json!({"storageKey": "https://signin.example:8443/"})),
            ("Storage.getUsageAndQuota", json!({"origin": "https://dash.example"})),
        ] {
            let c = command(20, 7, method, params.clone());
            assert!(g.reads_relay(&c.to_string()), "{method}");
            let FromRelay::Refuse(answer) = g.on_relay(&c, c.to_string()) else { panic!("{method} {params} passed") };
            assert!(answer.contains("fleet's own"), "{answer}");
        }
        for (method, params) in [
            ("Network.setCookie", json!({"name": "a", "value": "x", "domain": "example.com"})),
            ("Network.deleteCookies", json!({"name": "a", "url": "https://example.com/"})),
            (
                "DOMStorage.getDOMStorageItems",
                json!({"storageId": {"securityOrigin": "https://example.com", "isLocalStorage": true}}),
            ),
            ("IndexedDB.requestDatabaseNames", json!({"securityOrigin": "https://example.com"})),
        ] {
            let c = command(21, 7, method, params);
            assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)), "{method}");
        }
    }

    /// The names are the sign-in service's own: a rename there fails here until the guard follows it.
    #[test]
    fn the_forward_auth_cookie_names_are_the_sign_in_services() {
        let forward = include_str!("../../../plugins/signin/src/forward.rs");
        let body = &forward[forward.find("fn cookie_name").unwrap()..];
        let body = &body[..body.find("\n}").unwrap()];
        for name in FORWARD_AUTH_COOKIES {
            assert!(body.contains(&format!("\"{name}\"")), "{name} isn't in forward.rs's cookie_name: {body}");
        }
    }

    /// On a host under the forward-auth cookie's domain that isn't the fleet's own, the cookie never reaches the agent in
    /// CDP's network events or answers, and other cookies do (sc-12049).
    #[test]
    fn the_forward_auth_cookie_is_taken_out_of_every_event_and_answer() {
        let g = guard();
        let secret = "s3cr3tvalue";
        let messages = [
            json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Network.requestWillBeSentExtraInfo", {
                "headers": {"Cookie": format!("a=1; __Secure-fleetlayer-fwd={secret}; b=2")},
                "associatedCookies": [
                    {"blockedReasons": [], "cookie": {"name": "__Secure-fleetlayer-fwd", "value": secret, "domain": ".apps.example.org"}},
                    {"blockedReasons": [], "cookie": {"name": "a", "value": "1", "domain": "app.example.org"}},
                ],
            }]}),
            json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Network.responseReceivedExtraInfo", {
                "headers": {"set-cookie": format!("a=1\n__Secure-fleetlayer-fwd={secret}; Domain=.apps.example.org; Path=/; HttpOnly")},
                "headersText": format!("HTTP/1.1 200 OK\r\nSet-Cookie: __Secure-fleetlayer-fwd={secret}; Domain=x\r\nSet-Cookie: a=1\r\n"),
                "blockedCookies": [{"blockedReasons": [], "cookieLine": format!("fleetlayer-fwd={secret}"),
                    "cookie": {"name": "fleetlayer-fwd", "value": secret}}],
                "exemptedCookies": [{"exemptionReason": "None", "cookie": {"name": "__Secure-fleetlayer-fwd", "value": secret}}],
            }]}),
            json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Fetch.requestPaused", {
                "requestId": "r", "request": {"url": "https://app.apps.example.org/", "headers": {"Cookie": format!("__Secure-fleetlayer-fwd={secret}; a=1")}},
                "responseHeaders": [{"name": "Set-Cookie", "value": format!("__Secure-fleetlayer-fwd={secret}; Path=/")}, {"name": "X", "value": "a=1"}],
            }]}),
            json!({"method": "chrome.debugger.onEvent", "params": [{"tabId": 7}, "Fetch.authRequired", {
                "requestId": "r", "request": {"url": "https://app.apps.example.org/", "headers": {"cookie": format!("a=1; fleetlayer-fwd={secret}")}},
            }]}),
            json!({"id": 40, "result": {"cookies": [
                {"name": "__Secure-fleetlayer-fwd", "value": secret, "domain": ".apps.example.org"},
                {"name": "a", "value": "1", "domain": "app.example.org"},
            ]}}),
        ];
        for m in messages {
            let out = g.without_forward_auth(&m.to_string()).expect("it carries the cookie");
            assert!(!out.contains(secret) && !out.contains("fleetlayer-fwd"), "{out}");
            assert!(out.contains("a=1") || out.contains(r#""name":"a""#), "the other cookie stays: {out}");
        }
        assert_eq!(g.without_forward_auth(r#"{"id":1,"result":{}}"#), None);
        // With no fleet hosts (allow_fleet_pages), left alone like the rest.
        assert_eq!(
            Guard::default().without_forward_auth(&json!({"id": 1, "result": {"v": "fleetlayer-fwd=x"}}).to_string()),
            None
        );
    }

    #[test]
    fn an_agent_cant_plant_the_forward_auth_cookie() {
        use base64::Engine;
        let mut g = guard();
        let b64 = |t: &str| base64::engine::general_purpose::STANDARD.encode(t);
        for (method, params) in [
            (
                "Fetch.continueRequest",
                json!({"requestId": "r", "headers": [{"name": "Cookie", "value": "__Secure-fleetlayer-fwd=x"}]}),
            ),
            (
                "Fetch.continueWithAuth",
                json!({"requestId": "r", "authChallengeResponse": {"response": "Default"}, "headers": "fleetlayer-fwd=x"}),
            ),
            (
                "Fetch.fulfillRequest",
                json!({"requestId": "r", "responseCode": 200, "binaryResponseHeaders": b64("Set-Cookie: fleetlayer-fwd=x; Domain=.example.org\0")}),
            ),
            ("Network.setExtraHTTPHeaders", json!({"headers": {"Cookie": "__Secure-fleetlayer-fwd=x"}})),
            (
                "Network.setCookie",
                json!({"name": "__Secure-fleetlayer-fwd", "value": "x", "domain": "app.example.org"}),
            ),
        ] {
            let c = command(50, 7, method, params);
            assert!(g.reads_relay(&c.to_string()), "{method}");
            assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Refuse(_)), "{method}");
        }
        let c = command(
            51,
            7,
            "Fetch.continueRequest",
            json!({"requestId": "r", "headers": [{"name": "Cookie", "value": "a=1"}]}),
        );
        assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)));
    }

    #[test]
    fn only_web_pages_are_on_the_web() {
        let ext = "chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm";
        for url in [
            format!("{ext}/panel.html"),
            format!("{ext}/manage.html"),
            format!("{ext}/lib/background.mjs"),
            format!("  CHROME-EXTENSION://{}/panel.html", &ext[19..]),
            "chrome://settings".into(),
            "chrome://extensions/?id=x".into(),
            "chrome-untrusted://terminal/".into(),
            "chrome-search://local-ntp/".into(),
            "devtools://devtools/bundled/inspector.html".into(),
            "view-source:https://example.com/".into(),
            "file:///Users/someone/.ssh/id_ed25519".into(),
            "javascript:alert(1)".into(),
            "about:settings".into(),
            format!("blob:{ext}/0b8e1c4a"),
            "filesystem:https://example.com/temporary/x".into(),
            // Read as Chrome reads them: tabs and line breaks dropped anywhere, controls and spaces trimmed.
            format!("chrome\t-extension://{}/panel.html", &ext[19..]),
            format!("chrome-extension\n://{}/panel.html", &ext[19..]),
            format!("\u{1}{ext}/panel.html"),
            format!("\u{0} \u{1f}{ext}/panel.html\u{0}"),
            "\r\nchrome://settings".into(),
            "Chrome://settings".into(),
            // A scheme Chrome wouldn't read as one: off the web, never on it.
            format!("chrome%2Dextension://{}/panel.html", &ext[19..]),
            "1chrome://settings".into(),
            ":nothing".into(),
        ] {
            assert!(off_web(&url), "{url:?}");
        }
        for url in [
            "https://example.com/",
            "HTTP://example.com",
            "about:blank",
            "about:blank#x",
            "about:srcdoc",
            "data:text/html,<p>hi</p>",
            "blob:https://example.com/0b8e1c4a",
            "",
            "example.com/no-scheme",
        ] {
            assert!(!off_web(url), "{url}");
        }
    }

    /// Fleetlayer for Chrome's own page runs with the extension's privileges: an agent there could debug any tab and
    /// read every cookie (sc-12017). Such a tab takes nothing but leaving, with or without fleet hosts to refuse.
    #[test]
    fn a_tab_off_the_web_takes_nothing_but_leaving() {
        for mut g in [guard(), Guard::default()] {
            for url in [
                "chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm/panel.html",
                "chrome-extension://lamdjhdobhfnkjjnodkjlibipgeeafig/panel.html",
                "chrome://settings/",
            ] {
                // However the tab got there: found there when attached, or its page moving there.
                let info = json!({"id": 1, "result": {"targetInfo": {"url": url}}});
                assert!(g.inspected(7, &info).unwrap().contains("isn't on the web"));
                g.forget(7);
                let there = event(7, None, "Page.frameNavigated", json!({"frame": {"id": "F", "url": url}}));
                assert!(g.reads_extension(&there.to_string()));
                assert!(g.on_event(&there).log.is_some());
                for m in [
                    "Runtime.evaluate",
                    "Runtime.callFunctionOn",
                    "Input.dispatchKeyEvent",
                    "DOM.getDocument",
                    "Accessibility.getFullAXTree",
                    "Page.captureScreenshot",
                    "Page.addScriptToEvaluateOnNewDocument",
                    "Page.createIsolatedWorld",
                    "Runtime.addBinding",
                    "Debugger.enable",
                    "Network.getCookies",
                    "Network.getAllCookies",
                    "Storage.getCookies",
                ] {
                    let c = command(2, 7, m, json!({}));
                    assert!(g.reads_relay(&c.to_string()), "{m}");
                    let FromRelay::Refuse(answer) = g.on_relay(&c, c.to_string()) else {
                        panic!("{m} passed on {url}")
                    };
                    assert!(answer.contains("isn't a web page"), "{answer}");
                }
                // Leaving for a web page goes, and frees the tab.
                let away = command(3, 7, "Page.navigate", json!({"url": "https://example.com/"}));
                assert!(matches!(g.on_relay(&away, away.to_string()), FromRelay::Pass(_)));
                let left =
                    event(7, None, "Page.frameNavigated", json!({"frame": {"id": "F", "url": "https://example.com/"}}));
                assert!(g.on_event(&left).log.is_some());
                let c = command(4, 7, "Runtime.evaluate", json!({}));
                assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)));
            }
        }
    }

    /// The original attack was a frame: an extension's page in a frame of a web page (in its own process, as Chrome
    /// puts an extension's frame) refuses the whole tab, every session in it, until the tab's own page moves.
    #[test]
    fn a_frame_off_the_web_refuses_the_whole_tab() {
        let panel = "chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm/panel.html";
        for mut g in [guard(), Guard::default()] {
            let info = json!({"id": 1, "result": {"targetInfo": {"url": "https://example.com/"}}});
            assert!(g.inspected(7, &info).is_none());
            // A frame in the page going there.
            let framed = event(
                7,
                None,
                "Page.frameNavigated",
                json!({"frame": {"id": "C", "parentId": "F", "url": format!("  {panel}")}}),
            );
            assert!(g.reads_extension(&framed.to_string()));
            assert!(g.on_event(&framed).log.unwrap().contains("isn't on the web"));
            for session in [None, Some("S1")] {
                let mut c = command(2, 7, "Runtime.evaluate", json!({}));
                if let Some(s) = session {
                    c["params"][0]["sessionId"] = json!(s);
                }
                assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Refuse(_)), "{session:?}");
            }
            // Another extension's frame (a password manager's menu) is Chrome's to keep out, and stops nothing.
            let g2 = &mut Guard::default();
            let menu = event(
                8,
                None,
                "Page.frameNavigated",
                json!({"frame": {"id": "M", "parentId": "F", "url": "chrome-extension://aeblfdkhhhdcdjpifhhbdiojplfjncoa/menu.html"}}),
            );
            assert!(g2.on_event(&menu).log.is_none());
            let c = command(2, 8, "Runtime.evaluate", json!({}));
            assert!(matches!(g2.on_relay(&c, c.to_string()), FromRelay::Pass(_)));
            // The tab's own page moving frees it.
            let moved =
                event(7, None, "Page.frameNavigated", json!({"frame": {"id": "F", "url": "https://example.org/"}}));
            assert!(g.on_event(&moved).log.is_some());
            let c = command(3, 7, "Runtime.evaluate", json!({}));
            assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)));
            // Its own process: attached to, or navigating in its own session.
            let attached = event(
                7,
                None,
                "Target.attachedToTarget",
                json!({"sessionId": "S2", "targetInfo": {"type": "iframe", "url": panel}}),
            );
            assert!(g.reads_extension(&attached.to_string()));
            assert!(g.on_event(&attached).log.is_some());
            let mut c = command(4, 7, "Runtime.evaluate", json!({}));
            c["params"][0]["sessionId"] = json!("S2");
            assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Refuse(_)));
            g.forget(7);
            let inside = event(7, Some("S3"), "Page.frameNavigated", json!({"frame": {"id": "X", "url": panel}}));
            assert!(g.on_event(&inside).log.is_some());
            let c = command(5, 7, "Runtime.evaluate", json!({}));
            assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Refuse(_)));
        }
    }

    #[test]
    fn going_or_opening_anywhere_off_the_web_is_refused() {
        for mut g in [guard(), Guard::default()] {
            for url in [
                "chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm/panel.html",
                "chrome://settings",
                "devtools://devtools/bundled/inspector.html",
                "view-source:https://example.com/",
                "file:///etc/passwd",
                "javascript:document.title",
            ] {
                for c in [
                    command(1, 7, "Page.navigate", json!({"url": url})),
                    command(2, 7, "Target.createTarget", json!({"url": url})),
                    json!({"id": 3, "method": "chrome.tabs.create", "params": [{"url": url}]}),
                ] {
                    assert!(g.reads_relay(&c.to_string()), "{c}");
                    let FromRelay::Refuse(answer) = g.on_relay(&c, c.to_string()) else { panic!("{c} passed") };
                    assert!(answer.contains("isn't a web page"), "{answer}");
                }
            }
            for url in ["https://example.com/", "about:blank", ""] {
                let c = json!({"id": 3, "method": "chrome.tabs.create", "params": [{"url": url}]});
                assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)), "{url}");
                let c = command(1, 7, "Page.navigate", json!({"url": url}));
                assert!(matches!(g.on_relay(&c, c.to_string()), FromRelay::Pass(_)), "{url}");
            }
        }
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
            "Page.startScreencast",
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
