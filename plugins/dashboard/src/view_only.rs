//! A view-only dashboard (`view_only: true`): `web::router` leaves out every route that changes something, and this
//! layer takes the forms for them off every page.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;

use crate::web::{App, simple};

/// What a view-only dashboard says where a message box or a form would be.
pub const SAYS: &str = "This dashboard is view-only.";

/// Above every page of a view-only dashboard.
pub const BANNER: &str =
    r#"<div class="notice is-info" role="status"><p class="notice-text">This dashboard is view-only.</p></div>"#;

/// A view-only dashboard's pages, without the forms that would change something (they'd answer 404 anyway: the
/// routes aren't served) and without links to pages that exist only for that. Applied to every HTML answer, the live
/// view's fragments too, so a form added later needs no gate of its own.
pub async fn layer(State(app): State<Arc<App>>, req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    // The live view's `?fragment=1` replaces the whole of <main>, so the banner comes with it.
    let fragment = req.uri().query().is_some_and(|q| q.split('&').any(|p| p.starts_with("fragment=")));
    let res = next.run(req).await;
    let html = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if !app.view_only || !html {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 16 << 20).await else {
        return simple(StatusCode::INTERNAL_SERVER_ERROR, "Too big", "<p>That page is too big to show.</p>");
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(strip_writes(&String::from_utf8_lossy(&bytes), fragment)))
}

/// The page without its forms that post anywhere but signing out, signing in and search, and without links to the
/// New session page; with the view-only banner at the top of a page's `<main>`, or of a live-view `fragment`.
fn strip_writes(html: &str, fragment: bool) -> String {
    const KEEP: [&str; 3] = [r#"action="/_/logout""#, r#"action="/_/login""#, r#"action="/_/search""#];
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let form = rest.find("<form");
        let link = rest.find(r#"<a class="btn btn-sm btn-primary" href="/sessions/new"#);
        let (at, close) = match (form, link) {
            (Some(f), Some(l)) if l < f => (l, "</a>"),
            (Some(f), _) => (f, "</form>"),
            (None, Some(l)) => (l, "</a>"),
            (None, None) => break,
        };
        let tag_end = rest[at..].find('>').map_or(rest.len(), |e| at + e + 1);
        let tag = &rest[at..tag_end];
        let drop = close == "</a>" || (tag.contains(r#"method="post""#) && !KEEP.iter().any(|k| tag.contains(k)));
        let end = rest[tag_end..].find(close).map_or(rest.len(), |e| tag_end + e + close.len());
        out.push_str(&rest[..at]);
        if !drop {
            out.push_str(&rest[at..end]);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    if fragment {
        out.insert_str(0, BANNER);
    } else if let Some(at) = out.find(r#"<main id="main""#).and_then(|m| out[m..].find('>').map(|e| m + e + 1)) {
        out.insert_str(at, BANNER);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Forms that post a change go, with the New session button; sign-in, sign-out and search stay; the banner goes at
    /// the top of <main>, or of a fragment.
    #[test]
    fn writes_are_taken_off_the_page() {
        let page = concat!(
            r#"<main id="main" class="wrap"><form method="post" action="/_/approvals/a"><button>Approve</button></form>"#,
            r#"<form method="post" action="/_/logout"><button>Sign out</button></form>"#,
            r#"<form class="search" method="post" action="/_/search"><input name="q"></form>"#,
            r#"<form method="get" action="/sessions"><select class="input" name="node"></select></form>"#,
            r#"<a class="btn btn-sm btn-primary" href="/sessions/new?node=a">New session</a><p>kept</p></main>"#
        );
        let out = strip_writes(page, false);
        assert!(out.starts_with(&format!(r#"<main id="main" class="wrap">{BANNER}"#)), "{out}");
        assert!(!out.contains("/_/approvals/a") && !out.contains("/sessions/new"), "{out}");
        assert!(out.contains("/_/logout") && out.contains("/_/search") && out.contains(r#"action="/sessions""#));
        assert!(out.ends_with("<p>kept</p></main>"), "{out}");
        assert!(strip_writes("<p>x</p>", true).starts_with(BANNER));
        assert_eq!(strip_writes("<p>x</p>", false), "<p>x</p>", "no <main>, no fragment: no banner");
    }
}
