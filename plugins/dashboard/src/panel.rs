//! The dashboard inside Fleetlayer for Chrome's side panel (apps/chrome, docs/chrome.md).
//!
//! The extension shows the dashboard's own pages in a frame: the session's page, to chat with the agent whose tab the
//! person is on, with the dashboard's sign-in and its checks, so the extension keeps no token and the control plane
//! nothing new. Three things make that work:
//!
//! - **Only that extension may frame the dashboard** ([`FRAME_ANCESTORS`]): its ID is fixed (it keeps the Playwright
//!   Extension's, which Playwright MCP opens), and no web page can frame it.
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

/// Fleetlayer for Chrome's ID, the one its manifest's key gives it (apps/chrome/manifest.json).
pub const EXTENSION_ID: &str = "mmlmfjhmonkocbjadbfplnigmagldckm";

/// The pages that may frame the dashboard: the extension's own, and no others.
pub const FRAME_ANCESTORS: &str = "frame-ancestors chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm";

tokio::task_local! {
    static FRAMED: bool;
}

/// Whether the page being made is for the extension's panel.
pub fn framed() -> bool {
    FRAMED.try_with(|f| *f).unwrap_or(false)
}

/// Whether the browser is loading this into a frame. Only the extension may frame the dashboard ([`FRAME_ANCESTORS`]),
/// so a framed page is the panel's.
pub fn is_framed(headers: &HeaderMap) -> bool {
    headers.get("sec-fetch-dest").and_then(|v| v.to_str().ok()) == Some("iframe")
}

/// Notes, for the pages made while answering, whether this request is the panel's.
pub async fn layer(req: Request, next: Next) -> Response {
    let framed = is_framed(req.headers());
    FRAMED.scope(framed, next.run(req)).await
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

    #[tokio::test]
    async fn only_the_extension_may_frame_the_dashboard() {
        let (_, h, _) = get(&demo(), "/", false).await;
        let csp = h[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("frame-ancestors chrome-extension://mmlmfjhmonkocbjadbfplnigmagldckm;"), "{csp}");
        assert!(!csp.contains("frame-ancestors 'none'"));
        assert!(h.get("x-frame-options").is_none(), "its DENY would refuse the panel too");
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
