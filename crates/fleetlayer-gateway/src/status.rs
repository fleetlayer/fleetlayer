//! The status page (`fleetlayer.<domain>`, and the bare domain): what's running and where, each check's state, and
//! where alerts go, with the routes and settings under Advanced. Also `/api/status` (JSON), the heartbeat endpoint
//! (`POST /api/v1/endpoints/<key>/external?success=…&error=…`, Gatus's own path) and the gateway's `/healthz`.

use std::collections::HashMap;

use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use serde_json::json;

use crate::monitor::{Check, Kind};
use crate::registry::Route;
use crate::{App, html_escape as esc};

pub async fn api_status(app: &App) -> Response {
    let routes = app.reg.routes().await;
    let s = app.monitor.state.lock().await;
    let checks: Vec<_> =
        s.checks.values().map(|(kind, name, c)| json!({"kind": kind, "name": name, "check": c})).collect();
    let services: Vec<_> = routes
        .iter()
        .map(|r| {
            json!({"name": r.name, "address": app.reg.cfg.address(&r.name), "backend": r.url,
            "health": r.health, "hosts": r.hosts, "source": r.source})
        })
        .collect();
    let status_page = app.reg.cfg.address(crate::registry::STATUS);
    axum::Json(json!({"services": services, "statusPage": status_page, "checks": checks, "queuedAlerts": s.queued.len(), "deliveryError": s.delivery_error})).into_response()
}

pub async fn healthz(app: &App) -> Response {
    // The gateway is healthy when it can answer; say whether it can read the node, for whoever looks.
    let node = app.reg.node_ok.read().await.clone();
    let body = json!({"ok": true, "node": match node { Some(Ok(())) => json!("ok"), Some(Err(e)) => json!(e), None => json!(null) }});
    (StatusCode::OK, axum::Json(body)).into_response()
}

pub async fn heartbeat(app: &App, key: &str, query: &HashMap<String, String>, headers: &HeaderMap) -> Response {
    // Gatus keys are `<group>_<name>`; take the config's name either way.
    let name = if app.reg.cfg.heartbeats.contains_key(key) {
        key.to_string()
    } else {
        match key.rsplit_once('_') {
            Some((_, n)) if app.reg.cfg.heartbeats.contains_key(n) => n.to_string(),
            _ => return (StatusCode::NOT_FOUND, "no heartbeat by that key in gateway.yaml\n").into_response(),
        }
    };
    let hb = &app.reg.cfg.heartbeats[&name];
    if let Some(file) = &hb.token_file {
        let want = std::fs::read_to_string(crate::config::expand(file)).unwrap_or_default();
        let got =
            headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
        if want.trim().is_empty() || !got.is_some_and(|g| constant_eq(g.as_bytes(), want.trim().as_bytes())) {
            return (StatusCode::UNAUTHORIZED, "wrong or missing bearer token\n").into_response();
        }
    }
    let Some(success) = query.get("success").map(|s| s == "true") else {
        return (StatusCode::BAD_REQUEST, "success=true|false is required\n").into_response();
    };
    app.monitor.push(&name, success, query.get("error").cloned()).await;
    StatusCode::OK.into_response()
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// One word: the reason a check failed goes under the name instead (`error_line`), so a row stays two lines.
fn state_cell(c: Option<&Check>) -> String {
    match c.and_then(|c| c.up) {
        Some(true) => "<span class=up>up</span>".into(),
        Some(false) => "<span class=down>down</span>".into(),
        None => "<span class=wait>checking</span>".into(),
    }
}

/// Why a check that's down failed, as a line under the row's name; nothing when it's up or has no reason.
/// Why a check that's down failed, as a line under the row's name; nothing when it's up or has no reason. The line is in
/// plain words ("Not answering on port 7681"); the system's own message is its tooltip. `backend` is the service's own
/// address, when it has one.
fn error_line(c: Option<&Check>, backend: Option<&str>) -> String {
    match c.filter(|c| c.up == Some(false)).and_then(|c| c.last_error.as_deref()) {
        Some(e) if !e.is_empty() => {
            format!("<small class=err title=\"{}\">{}</small>", esc(e), esc(&plain_error(e, backend)))
        }
        _ => String::new(),
    }
}

/// A check's error in the reader's words: what the service did, not the operating system's message.
fn plain_error(e: &str, backend: Option<&str>) -> String {
    let port = backend.and_then(port_of).or_else(|| port_of(e));
    let on = port.map(|p| format!(" on port {p}")).unwrap_or_default();
    if e.contains("Connection refused") || e.contains("connection refused") {
        format!("Not answering{on}")
    } else if e.contains("timed out") || e.contains("deadline") {
        format!("Took too long to answer{on}")
    } else if let Some((_, status)) = e.split_once(" answered ") {
        format!("Answered {status}")
    } else {
        e.to_string()
    }
}

/// The port of the first `scheme://host:port` in `s`.
fn port_of(s: &str) -> Option<u16> {
    let rest = &s[s.find("://")? + 3..];
    let authority = rest.split(['/', ' ', ':']).next().map(|h| &rest[h.len()..])?;
    authority.strip_prefix(':')?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// A clock pinned by `demo`, so its page says the same "N s ago" on every run (for screenshots).
/// In tests it holds for the thread that set it only (each `#[tokio::test]` runs on a thread of its own), so the demo's
/// test never moves the clock under the crate's other tests.
#[cfg(not(test))]
static FROZEN: std::sync::OnceLock<jiff::Timestamp> = std::sync::OnceLock::new();
#[cfg(test)]
thread_local! {
    static FROZEN: std::cell::Cell<Option<jiff::Timestamp>> = const { std::cell::Cell::new(None) };
}

pub fn freeze(at: jiff::Timestamp) {
    #[cfg(not(test))]
    let _ = FROZEN.set(at);
    #[cfg(test)]
    FROZEN.with(|f| f.set(Some(at)));
}

#[cfg(not(test))]
fn frozen() -> Option<jiff::Timestamp> {
    FROZEN.get().copied()
}

#[cfg(test)]
fn frozen() -> Option<jiff::Timestamp> {
    FROZEN.with(|f| f.get())
}

fn ago(t: Option<jiff::Timestamp>) -> String {
    match t {
        // Not answered yet: a dash, since "never" on a fresh page reads as broken.
        None => "—".into(),
        Some(t) => {
            let now = frozen().unwrap_or_else(jiff::Timestamp::now);
            let s = now.duration_since(t).as_secs().max(0);
            match s {
                0..60 => format!("{s} s ago"),
                60..3600 => format!("{} min ago", s / 60),
                _ => format!("{} h ago", s / 3600),
            }
        }
    }
}

pub async fn page(app: &App, unknown: Option<&str>) -> Response {
    let cfg = &app.reg.cfg;
    let routes: Vec<Route> = app.reg.routes().await;
    let s = app.monitor.state.lock().await;
    let find = |kind: Kind, name: &str| s.checks.values().find(|(k, n, _)| *k == kind && n == name).map(|(_, _, c)| c);

    let mut rows = String::new();
    for r in &routes {
        let c = find(Kind::Service, &r.name);
        let addr = cfg.address(&r.name);
        // A service without a health check says so quietly, rather than showing a blank that reads like a fault.
        let state = if r.health.is_some() { state_cell(c) } else { "<span class=wait>not checked</span>".into() };
        rows.push_str(&format!(
            "<tr><td><a href=\"{a}/\">{n}</a><small class=addr>{a}</small>{err}</td><td>{state}</td><td>{last}</td></tr>",
            err = error_line(c, Some(&r.url)),
            a = esc(&addr),
            n = esc(&r.name),
            last = ago(c.and_then(|c| c.last_ok)),
        ));
    }
    // Services that were here and aren't now.
    for (kind, name, c) in s.checks.values() {
        if *kind == Kind::Service && !routes.iter().any(|r| &r.name == name) {
            rows.push_str(&format!(
                "<tr><td>{n}<br><small>gone from the registry</small>{err}</td><td>{st}</td><td>{last}</td></tr>",
                n = esc(name),
                err = error_line(Some(c), None),
                st = state_cell(Some(c)),
                last = ago(c.last_ok)
            ));
        }
    }
    let mut others = String::new();
    if cfg.node {
        let c = find(Kind::Node, "node");
        others.push_str(&format!(
            "<tr><td>Connected to your fleet{}</td><td>{}</td><td>{}</td></tr>",
            error_line(c, None),
            state_cell(c),
            ago(c.and_then(|c| c.last_ok))
        ));
    }
    for name in cfg.heartbeats.keys() {
        let c = find(Kind::Heartbeat, name);
        others.push_str(&format!(
            "<tr><td>Heartbeat {}{}</td><td>{}</td><td>{}</td></tr>",
            esc(name),
            error_line(c, None),
            state_cell(c),
            ago(c.and_then(|c| c.last_push))
        ));
    }
    let alerts = match (&cfg.alerts.session, cfg.alerts.desktop) {
        (Some(s), true) => format!("a desktop notification and a message to <b>{}</b>", esc(s)),
        (Some(s), false) => format!("a message to <b>{}</b>", esc(s)),
        (None, true) => {
            "a desktop notification. Set <code>alerts.session</code> in gateway.yaml so an agent hears about it too"
                .into()
        }
        (None, false) => "<b>nowhere</b>: set <code>alerts.session</code> in gateway.yaml".into(),
    };
    let mut queued = if s.queued.is_empty() {
        String::new()
    } else {
        format!("<p class=note>{} alert message(s) wait for the node to come back.</p>", s.queued.len())
    };
    if let Some(e) = &s.delivery_error {
        queued.push_str(&format!("<p class=note>The last alert message wasn't delivered: {}</p>", esc(e)));
    }
    // Right after `fleetlayer up`: nothing with a health check has answered yet.
    let starting = routes.iter().any(|r| r.health.is_some())
        && routes
            .iter()
            .filter(|r| r.health.is_some())
            .all(|r| find(Kind::Service, &r.name).and_then(|c| c.up).is_none());
    let (headline, lead) = if starting {
        (
            "Fleetlayer is starting on this machine",
            "<p>Each service shows up here as it answers. This page refreshes by itself.</p>",
        )
    } else {
        ("Fleetlayer is running on this machine", "")
    };
    // The one thing to do next: open the dashboard, when this machine runs it, and only once it answers (before then
    // the link would land on an error; the page refreshes itself, so the button turns on by itself).
    let open = routes
        .iter()
        .find(|r| r.name == "dashboard")
        .map(|r| {
            let answers = r.health.is_none() || find(Kind::Service, &r.name).and_then(|c| c.up) == Some(true);
            if answers {
                format!(
                    r#"<p class=next><a class="btn btn-primary" href="{}/">Open the dashboard</a></p>"#,
                    esc(&cfg.address(&r.name))
                )
            } else {
                r#"<p class=next><button class="btn btn-primary" type="button" disabled>Open the dashboard</button> <small>The dashboard opens here once it answers.</small></p>"#.to_string()
            }
        })
        .unwrap_or_default();
    let missing = unknown
        .map_or(String::new(), |n| format!("<p class=note>Nothing called <b>{}</b> runs here. These do:</p>", esc(n)));
    let mut advanced = String::new();
    for r in &routes {
        advanced.push_str(&format!(
            "<tr><td>{}</td><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
            esc(&r.name),
            esc(&r.url),
            esc(&r.hosts.iter().map(|h| format!("{h}.{}", cfg.domain)).collect::<Vec<_>>().join(", ")),
            esc(&r.source),
        ));
    }
    let body = format!(
        r#"<!doctype html><html lang=en><head>{head}<meta name="robots" content="noindex">
<title>Fleetlayer on this machine</title><meta http-equiv=refresh content=15><style>{shared}{CSS}</style></head><body class=status><main>
<a class="pane-brand" href="/">{mark}<span>Fleetlayer</span></a>
<h1>{headline}</h1>{lead}{open}
{missing}
<div class=card><table class=cols><thead><tr><th>Service</th><th>State</th><th>Last answered</th></tr></thead><tbody>{rows}</tbody></table></div>
<div class=card><table class=cols><tbody>{others}</tbody></table></div>
{queued}
<details><summary>Advanced</summary>
<p>When something goes down or comes back: {alerts}.</p>
<p>Moving a piece to a server: see the guide “Start on your laptop” in Fleetlayer's docs.</p>
<p>Gateway on {listen} (this machine only), services at <code>&lt;name&gt;.{domain}</code>. Settings: <code>{cfgpath}</code>. State: <code>{state}</code>.</p>
<div class=card><table><thead><tr><th>Name</th><th>Backend</th><th>Other hosts</th><th>From</th></tr></thead><tbody>{advanced}</tbody></table></div>
<p>For a server's proxy and monitor: <code>fleetlayer-gateway emit traefik</code>, <code>fleetlayer-gateway emit gatus</code>. JSON: <a href="/api/status">/api/status</a>.</p>
</details></main></body></html>"#,
        head = fleetlayer_web::HEAD,
        shared = fleetlayer_web::CSS,
        mark = fleetlayer_web::MARK,
        listen = {
            let mut l = app.listening.lock().expect("not poisoned").clone();
            if l.is_empty() {
                l.push(cfg.listen.to_string());
            }
            l.iter().map(|a| format!("<code>{}</code>", esc(a))).collect::<Vec<_>>().join(" and ")
        },
        domain = esc(&cfg.domain),
        cfgpath = esc(&app.config_path.display().to_string()),
        state = esc(&cfg.state_dir().display().to_string()),
    );
    let status = if unknown.is_some() { StatusCode::NOT_FOUND } else { StatusCode::OK };
    (status, [(header::CACHE_CONTROL, "no-store")], Html(body)).into_response()
}

/// A route whose backend doesn't answer: say so, with the way to the status page.
pub fn backend_down(app: &App, name: &str, why: &str) -> Response {
    fleetlayer_web::pane_response(
        StatusCode::BAD_GATEWAY,
        &format!("{name} isn't answering"),
        Some(fleetlayer_web::Mark::Problem),
        &format!("{name} isn't answering"),
        &format!(
            r#"<p>It may be starting or restarting: try again in a moment.</p><p class="why">{why}</p>
<div class="pane-actions"><a class="btn btn-block" href="{status}/">What's running on this machine</a></div>"#,
            why = esc(why),
            status = esc(&app.reg.cfg.address(crate::registry::STATUS)),
        ),
    )
}

/// Fleetlayer's look (fleetlayer_web::CSS), then the status page's tables and states.
const CSS: &str = r#".status main{max-width:52rem;margin:0 auto;padding:var(--space-lg) var(--space-sm) var(--space-xl)}
.status .pane-brand{margin-bottom:var(--space-md)}
.status h1{font-size:var(--text-xl);margin-bottom:var(--space-sm)}
.status p{color:var(--color-ink-2);font-size:var(--text-sm);margin:var(--space-sm) 0}
.status .card{border:1px solid var(--color-rule);border-radius:var(--radius-lg);background:var(--color-surface);box-shadow:var(--shadow-card);overflow:clip;margin:var(--space-sm) 0}
.status table{width:100%;border-collapse:collapse;font-size:var(--text-sm)}
.status td,.status th{text-align:left;padding:var(--space-2xs) var(--space-sm);border-bottom:1px solid var(--color-rule);vertical-align:top;overflow-wrap:anywhere}
.status tr:last-child td{border-bottom:0}
.status th{color:var(--color-ink-3);font-weight:500;font-size:var(--text-xs);background:var(--color-surface-2)}
.status td a{font-weight:550;text-decoration:none}
.status small{color:var(--color-ink-3);font-size:var(--text-xs)}
.status code{font-family:var(--font-mono);font-size:var(--text-xs)}
.status .up{color:var(--color-ok);font-weight:600}.status .down{color:var(--color-bad);font-weight:600}.status .wait{color:var(--color-ink-3)}
.status small.addr,.status small.err{display:block}.status small.err{color:color-mix(in oklch,var(--color-bad) 75%,var(--color-ink-3))}
.status .note{padding:var(--space-xs);border-radius:var(--radius-md);background:var(--color-warn-soft);color:var(--color-warn-ink)}
.status .next{margin:var(--space-sm) 0 var(--space-md)}.status .next .btn:not(:disabled){color:var(--color-accent-ink)}
.status details{margin-top:var(--space-lg)}.status summary{cursor:pointer;color:var(--color-ink-3);font-size:var(--text-sm)}
.status th,.status td:last-child{white-space:nowrap}
/* The services table and the row under it (the fleet link, heartbeats) share their State and Last answered columns. */
.status table.cols{table-layout:fixed}.status .cols :is(td,th):nth-child(2){width:7.5rem}.status .up,.status .down,.status .wait{white-space:nowrap}.status .cols :is(td,th):nth-child(3){width:7.5rem}
@media (max-width:600px){.status small.addr{display:none}.status td{overflow-wrap:break-word}}"#;

#[cfg(test)]
mod plain_tests {
    use super::{plain_error, port_of};

    #[test]
    fn a_check_error_reads_in_plain_words() {
        let refused =
            "http://127.0.0.1:7681/healthz: error sending request: tcp connect error: Connection refused (os error 111)";
        assert_eq!(plain_error(refused, None), "Not answering on port 7681");
        assert_eq!(
            plain_error("Connection refused (os error 111)", Some("http://127.0.0.1:7690")),
            "Not answering on port 7690"
        );
        assert_eq!(plain_error("http://h:9/x answered 503 Service Unavailable", None), "Answered 503 Service Unavailable");
        assert_eq!(plain_error("operation timed out", None), "Took too long to answer");
        assert_eq!(plain_error("something else", None), "something else");
        assert_eq!(port_of("https://example.com/x"), None);
    }
}
