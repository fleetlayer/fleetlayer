//! The dashboard inside Fleetlayer for Chrome's side panel (apps/chrome, docs/chrome.md).
//!
//! The extension shows the dashboard's own pages in a frame: the session's page, to chat with the agent whose tab the
//! person is on, with the dashboard's sign-in and its checks, so the extension keeps no token and the control plane
//! nothing new. Three things make that work:
//!
//! - **Only that extension may frame the dashboard, and only the panel's pages** ([`FRAME_ANCESTORS`], [`frameable`]):
//!   its ID is fixed (it keeps the Playwright Extension's, which Playwright MCP opens), and no web page can frame it.
//!   Every other page (approvals, settings, people, rules) keeps `frame-ancestors 'none'` and `X-Frame-Options: DENY`,
//!   and a form sent from the panel to anything but the panel's own actions is refused, so nothing that grants or takes
//!   away rights can be clicked inside a frame. The session page in the panel leaves out its share, model and restart
//!   controls, and a permission prompt is answered in a tab of its own.
//! - **A framed page is laid out for a narrow panel** ([`layer`], [`framed`]): no sidebar, links to other pages open
//!   in a tab of their own. The browser says a page is loaded in a frame (`Sec-Fetch-Dest: iframe`, on every
//!   navigation in it, a form's redirect included), so no address changes and every page works framed as it is.
//! - **Signing in happens in a tab** ([`sign_in`]): a passkey can't be asked for inside another site's frame, so the
//!   framed sign-in page opens the usual one in a tab and comes back by itself once the cookie is there.
//!
//! The extension knows a tab's session as its node named it (`<tab>@<node>`, or `<session ID>@<node>` while names
//! are sealed); [`open_session`] turns that into the session's page.

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::views::{enc, esc};
use crate::web::{App, simple, viewer};

/// The pages that may frame the panel's pages: Fleetlayer for Chrome's own (its ID is the one its manifest's key gives
/// it, apps/chrome/manifest.json), and no others.
pub const FRAME_ANCESTORS: &str = "frame-ancestors chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm";

tokio::task_local! {
    pub(crate) static FRAMED: bool;
}

/// Whether the page being made is for the extension's panel.
pub fn framed() -> bool {
    FRAMED.try_with(|f| *f).unwrap_or(false)
}

/// The header the dashboard's script adds to its own requests from a page in the panel (web/dashboard.js), so a
/// page's live updates are laid out for the panel too. It can only take controls away, never add any.
pub const PANEL_HEADER: &str = "x-fleetlayer-panel";

/// Whether this request is the panel's: the browser loading a page into a frame (only the extension may frame the
/// dashboard, [`FRAME_ANCESTORS`]), or the script of a page there.
pub fn is_framed(headers: &HeaderMap) -> bool {
    headers.get("sec-fetch-dest").and_then(|v| v.to_str().ok()) == Some("iframe") || headers.contains_key(PANEL_HEADER)
}

/// Whether the extension may frame this path, and the panel send to it: the panel's own pages, a session's page with
/// its live updates and pictures, writing to it (say, stop, send now, a prompt's answer), answering its questions, and
/// the framed sign-in. Nothing else, so approvals, sharing, restarts, rules and people never show in a frame.
pub fn frameable(path: &str) -> bool {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["_", "panel", _] | ["_", "login"] => true,
        ["sessions", node, id] => !node.is_empty() && !id.is_empty(),
        ["_", "sessions", node, id, act] => {
            !node.is_empty()
                && !id.is_empty()
                && matches!(*act, "chat" | "image" | "say" | "interrupt" | "send-now" | "answer")
        }
        ["_", "questions", node, id, form] => !node.is_empty() && !id.is_empty() && !form.is_empty(),
        _ => false,
    }
}

/// Notes, for the pages made while answering, whether this request is the panel's; refuses the panel's sends to
/// anything but its own actions; and lets the extension frame the panel's pages (every other page keeps the
/// dashboard's `frame-ancestors 'none'` and `X-Frame-Options: DENY`).
pub async fn layer(req: Request, next: Next) -> Response {
    let framed = is_framed(req.headers());
    let ok = frameable(req.uri().path());
    if framed && !ok && req.method() != axum::http::Method::GET && req.method() != axum::http::Method::HEAD {
        return simple(
            StatusCode::FORBIDDEN,
            "Open the dashboard for this",
            "<p>This is done in the dashboard's own tab, never inside the panel.</p>",
        );
    }
    let mut res = FRAMED.scope(framed, next.run(req)).await;
    if ok {
        let csp = crate::web::CSP.replace("frame-ancestors 'none'", FRAME_ANCESTORS);
        let h = res.headers_mut();
        h.insert(axum::http::header::CONTENT_SECURITY_POLICY, axum::http::HeaderValue::from_str(&csp).expect("a header value"));
        h.remove("x-frame-options");
    }
    res
}

/// The framed sign-in page: the usual sign-in opens in a tab, and this page tries `next` again every few seconds, which
/// comes back here until the person is signed in.
pub fn sign_in(next: &str) -> Response {
    let enc_next: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
    let mut r = simple(
        StatusCode::OK,
        "Sign in to chat here",
        &format!(
            r#"<p class="hint">Sign in to your dashboard in a new tab, then come back: this panel follows.</p><a class="btn btn-primary btn-block" href="/_/login?next={n}" target="_blank" rel="noopener">Sign in</a><meta http-equiv="refresh" content="4;url={next}">"#,
            n = esc(&enc_next),
            next = esc(next),
        ),
    );
    r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

#[derive(Deserialize)]
pub struct To {
    /// `<tab>@<node>` or `<session ID>@<node>`, as the node named the session for its browser connection.
    to: Option<String>,
}

/// `/_/panel/session?to=<tab>@<node>`: the session's page, for the extension's panel.
pub async fn open_session(State(app): State<std::sync::Arc<App>>, headers: HeaderMap, Query(q): Query<To>) -> Response {
    let to = q.to.unwrap_or_default();
    let here = format!("/_/panel/session?to={}", enc(&to));
    let v = match viewer(&app, &headers, &here).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some((name, node)) = to.rsplit_once('@').filter(|(n, d)| !n.is_empty() && !d.is_empty()) else {
        return simple(
            StatusCode::BAD_REQUEST,
            "No agent here",
            "<p>This tab doesn't belong to an agent. Invite one to it instead.</p>",
        );
    };
    let snap = app.snapshot(&v).await;
    // The live session of that name on that node, or the session with that ID: the newest when a name was reused.
    let found = snap
        .sessions
        .iter()
        .filter(|s| s.node == node && (s.session_id == name || s.name() == name))
        .max_by_key(|s| (s.session_id == name, s.is_live()));
    match found {
        Some(s) => Redirect::to(&format!("/sessions/{}/{}", enc(&s.node), enc(&s.session_id))).into_response(),
        None => simple(
            StatusCode::NOT_FOUND,
            "This agent has gone",
            &format!(
                "<p>{} isn't running now, or isn't one you can see. Its tabs stay yours.</p>",
                esc(&format!("{name} on {node}"))
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use tower::ServiceExt;

    use crate::auth::Auth;
    use crate::model::Source;
    use crate::web::{App, router};

    fn demo() -> Arc<App> {
        Arc::new(App::new(Source::Demo(crate::demo::Demo::new()), Auth::open(), None, vec![]))
    }

    fn keyed() -> Arc<App> {
        let key = crate::auth::LoginKey::new("k".repeat(40)).unwrap();
        let auth = Auth::new(Some(key), None, None, "dashboard".into(), false).unwrap();
        Arc::new(App::new(Source::Demo(crate::demo::Demo::new()), auth, Some("https://d.example".into()), vec![]))
    }

    async fn get(app: &Arc<App>, path: &str, framed: bool) -> (StatusCode, axum::http::HeaderMap, String) {
        let mut req = Request::get(path);
        if framed {
            req = req.header("sec-fetch-dest", "iframe");
        }
        let r = router(app.clone()).oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let (status, headers) = (r.status(), r.headers().clone());
        let b = axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap();
        (status, headers, String::from_utf8_lossy(&b).into())
    }

    fn framing(h: &axum::http::HeaderMap) -> (String, Option<String>) {
        let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        let fa = csp.split(';').map(str::trim).find(|d| d.starts_with("frame-ancestors")).unwrap().to_string();
        (fa, h.get("x-frame-options").map(|v| v.to_str().unwrap().to_string()))
    }

    #[tokio::test]
    async fn only_the_extension_may_frame_only_the_panels_pages() {
        let ext = "frame-ancestors chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm".to_string();
        for path in ["/sessions/workers/a7c2", "/_/panel/session?to=docs-site%40workers", "/_/sessions/workers/a7c2/chat"] {
            for framed in [true, false] {
                let (_, h, _) = get(&demo(), path, framed).await;
                assert_eq!(framing(&h), (ext.clone(), None), "{path}");
            }
        }
        // Everything else, framed or not: never in a frame.
        for path in ["/", "/approvals", "/people", "/rules", "/access", "/sessions", "/sessions/new", "/questions"] {
            for framed in [true, false] {
                let (_, h, _) = get(&demo(), path, framed).await;
                assert_eq!(framing(&h), ("frame-ancestors 'none'".into(), Some("DENY".into())), "{path}");
            }
        }
    }

    #[test]
    fn frameable_paths() {
        for p in [
            "/_/panel/session",
            "/_/login",
            "/sessions/n/s",
            "/_/sessions/n/s/say",
            "/_/sessions/n/s/answer",
            "/_/questions/n/s/f",
        ] {
            assert!(super::frameable(p), "{p}");
        }
        for p in [
            "/approvals",
            "/_/approvals/a1",
            "/_/sessions/n/s/share",
            "/_/sessions/n/s/shares/x/end",
            "/_/sessions/n/s/restart",
            "/_/sessions/n/s/model",
            "/_/sessions/n/s/command",
            "/_/sessions/start",
            "/_/people/add",
            "/_/windows/r/close",
            "/sessions//s",
            "/sessions/n/s/x",
            "/_/panel/a/b",
        ] {
            assert!(!super::frameable(p), "{p}");
        }
    }

    async fn post(app: &Arc<App>, path: &str, h: Option<(&str, &str)>) -> StatusCode {
        let mut req = Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some((k, v)) = h {
            req = req.header(k, v);
        }
        router(app.clone()).oneshot(req.body(Body::from("csrf=demo")).unwrap()).await.unwrap().status()
    }

    #[tokio::test]
    async fn the_panel_cant_send_to_anything_but_its_own_actions() {
        for h in [("sec-fetch-dest", "iframe"), (super::PANEL_HEADER, "1")] {
            for path in ["/_/sessions/workers/a7c2/restart", "/_/sessions/workers/a7c2/share", "/_/approvals/a1"] {
                assert_eq!(post(&demo(), path, Some(h)).await, StatusCode::FORBIDDEN, "{path} {h:?}");
                assert_ne!(post(&demo(), path, None).await, StatusCode::FORBIDDEN, "{path} from its own tab");
            }
            assert_ne!(post(&demo(), "/_/sessions/workers/a7c2/say", Some(h)).await, StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn the_session_page_in_the_panel_leaves_out_its_admin_controls() {
        let (_, _, own) = get(&demo(), "/sessions/workers/a7c2", false).await;
        let (_, _, panel) = get(&demo(), "/sessions/workers/a7c2", true).await;
        for action in ["/restart\"", "/model\"", "/share\""] {
            assert!(own.contains(action), "{action} in its own tab");
            assert!(!panel.contains(action), "{action} in the panel");
        }
        assert!(panel.contains("/say\""), "the message box stays");
    }

    #[tokio::test]
    async fn a_framed_page_is_the_page_alone() {
        let (status, _, page) = get(&demo(), "/sessions/workers/a7c2", true).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains(r#"<body class="app framed""#));
        fleetlayer_web::check_page(&page, Some("/_/assets/dashboard.css")).unwrap();
        let (_, _, page) = get(&demo(), "/sessions/workers/a7c2", false).await;
        assert!(page.contains(r#"<body class="app""#), "a page in its own tab keeps its sidebar");
    }

    #[tokio::test]
    async fn the_panel_opens_a_session_by_the_name_its_node_gave() {
        let (status, h, _) = get(&demo(), "/_/panel/session?to=docs-site%40workers", true).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(h[header::LOCATION], "/sessions/workers/a7c2");
        // By its ID too, as a node names a session while names are sealed.
        let (_, h, _) = get(&demo(), "/_/panel/session?to=a7c2%40workers", true).await;
        assert_eq!(h[header::LOCATION], "/sessions/workers/a7c2");
        // The same name on another machine isn't it.
        let (status, _, page) = get(&demo(), "/_/panel/session?to=docs-site%40elsewhere", true).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(page.contains("This agent has gone"), "{page}");
        let (status, _, _) = get(&demo(), "/_/panel/session?to=nobody", true).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn signing_in_from_the_panel_happens_in_a_tab_and_comes_back() {
        let app = keyed();
        let (status, h, _) = get(&app, "/_/panel/session?to=docs-site%40workers", true).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        let login = h[header::LOCATION].to_str().unwrap().to_string();
        assert_eq!(login, "/_/login?next=%2F_%2Fpanel%2Fsession%3Fto%3Ddocs-site%2540workers");
        let (status, _, page) = get(&app, &login, true).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains(r#"target="_blank""#), "the sign-in opens in a tab: {page}");
        assert!(page.contains("/_/login?next=%2F_%2Fpanel%2Fsession%3Fto%3Ddocs-site%2540workers"), "{page}");
        assert!(page.contains(r#"content="4;url=/_/panel/session?to=docs-site%40workers""#), "{page}");
        fleetlayer_web::check_page(&page, Some("/_/assets/dashboard.css")).unwrap();
        // In a tab of its own, the usual sign-in page.
        let (_, _, page) = get(&app, &login, false).await;
        assert!(!page.contains(r#"target="_blank""#));
        assert!(page.contains("Login key"));
    }
}
