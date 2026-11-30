//! The public listener: shared pages for anyone with the link, on a port of its own (`public.listen`) that a tunnel
//! or proxy puts on the internet. It serves nothing else.
//!
//! - `GET /s/<token>/`: the shared page, rendered (Markdown) or as it is (a mock-up's `index.html`), with no scripts.
//! - `GET /s/<token>/<file>`: one of that page's own files, of a type a page shows (images, CSS, fonts, PDF, video,
//!   plain text, the mock-up's other HTML files), checked inside the page's folder, symbolic links included.
//! - `GET /_/assets/pages.css` and `/_/assets/icon.svg`: the rendered page's style.
//! - `GET /healthz`: 200 while the spaces and the shares file can be read, else 503, with no details.
//!
//! No sign-in, chat, apps, space or page lists, other folders or directory listings. An unknown, expired or revoked
//! token, and everything else, gets the same 404. Every answer says not to index it, sends no referrer, isn't cached
//! (so a revoked link stops at once, at a CDN too) and forbids scripts.

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;

use crate::render::{self, Kind};
use crate::share::Share;
use crate::space;
use crate::web::{self, App};

type Ctx = State<Arc<App>>;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/_/assets/{name}", get(asset))
        .route("/s/{token}", get(add_slash))
        .route("/s/{token}/", get(page))
        .route("/s/{token}/{*file}", get(file))
        .fallback(not_found)
        .layer(axum::middleware::map_response(headers))
        .with_state(app)
}

pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    axum::serve(listener, router(app)).await?;
    Ok(())
}

/// The rendered page: its own stylesheet, its own images, nothing else, and no scripts at all.
const PAGE_CSP: &str = "default-src 'none'; script-src 'none'; style-src 'self'; style-src-attr 'unsafe-inline'; \
    img-src 'self'; font-src 'self'; media-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'";

/// A mock-up and the page's files: sandboxed, no scripts, only the page's own files. Links may open new tabs.
const FILE_CSP: &str = "sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox; default-src 'none'; \
    script-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; \
    media-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'";

async fn headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(header::HeaderName::from_static(k), HeaderValue::from_static(v));
    };
    if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        set(h, "content-security-policy", PAGE_CSP);
    }
    set(h, "x-robots-tag", "noindex, nofollow, noarchive");
    set(h, "referrer-policy", "no-referrer");
    set(h, "x-content-type-options", "nosniff");
    set(h, "x-frame-options", "DENY");
    set(h, "cross-origin-resource-policy", "same-origin");
    set(h, "cache-control", "private, no-store");
    h.remove(header::SET_COOKIE);
    res
}

async fn healthz(State(app): Ctx) -> Response {
    let ok = app.problems().is_empty() && app.shares.as_ref().is_some_and(|s| s.readable());
    if ok {
        (StatusCode::OK, "ok").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable").into_response()
    }
}

async fn asset(UrlPath(name): UrlPath<String>) -> Response {
    match name.as_str() {
        "pages.css" | "icon.svg" => web::asset(UrlPath(name)).await,
        _ => not_found().await,
    }
}

const NOT_FOUND: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="light dark"><meta name="robots" content="noindex, nofollow">
<title>Not found</title><link rel="stylesheet" href="/_/assets/pages.css"></head>
<body class="shared"><main class="wrap empty-page"><div class="empty"><h1>Not found</h1><p>There's nothing at this address.</p></div></main></body></html>
"#;

/// The one answer for anything that isn't a live shared page or one of its files.
async fn not_found() -> Response {
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], NOT_FOUND).into_response()
}

async fn add_slash(UrlPath(token): UrlPath<String>) -> Response {
    if !crate::share::valid_token(&token) {
        return not_found().await;
    }
    Redirect::permanent(&format!("/s/{token}/")).into_response()
}

/// The live share a token opens, and its page's folder, when both are there.
fn shared(app: &App, token: &str) -> Option<(Share, std::path::PathBuf)> {
    let s = app.shares.as_ref()?.find(token)?;
    let cfg = app.spaces.get(&s.space)?;
    if !space::valid_folder(&s.folder) {
        return None;
    }
    let dir = space::resolve(&cfg.dir, &s.folder)?;
    dir.is_dir().then_some((s, dir))
}

async fn page(State(app): Ctx, UrlPath(token): UrlPath<String>) -> Response {
    let Some((s, dir)) = shared(&app, &token) else { return not_found().await };
    let cfg = &app.spaces[&s.space];
    let mut r = render::page(&cfg.dir, Path::new(&s.folder));
    match r.kind {
        Kind::Html => match std::fs::read_to_string(dir.join("index.html")) {
            Ok(src) => {
                let mut res =
                    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], with_noindex(&src)).into_response();
                res.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(FILE_CSP));
                res
            }
            Err(_) => not_found().await,
        },
        Kind::Markdown => {
            // Problems are for the page's author, in the private app.
            r.problems.clear();
            let date = space::folder_date(&s.folder).unwrap_or_default().to_string();
            let content = web::page_content(&s.space, &s.folder, &r, &date, "");
            let title = r.title.clone().unwrap_or_else(|| s.folder.clone());
            let body = format!(
                r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="color-scheme" content="light dark">
<meta name="robots" content="noindex, nofollow">
<meta name="referrer" content="no-referrer">
<title>{t}</title>
<link rel="icon" href="/_/assets/icon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/_/assets/pages.css">
</head>
<body class="shared">
<main class="wrap"><div id="content">{content}</div></main>
</body>
</html>
"#,
                t = web::esc(&title),
            );
            ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
        }
        Kind::Empty => not_found().await,
    }
}

/// A mock-up's HTML with `<meta name="robots" content="noindex">` at the start of its `<head>`, when it has one (the
/// `X-Robots-Tag` header says the same either way).
fn with_noindex(src: &str) -> String {
    let lower = src.to_ascii_lowercase();
    let mut at = 0;
    while let Some(p) = lower[at..].find("<head") {
        let start = at + p;
        let after = lower.as_bytes().get(start + 5).copied();
        if matches!(after, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r'))
            && let Some(end) = lower[start..].find('>')
        {
            let i = start + end + 1;
            return format!(r#"{}<meta name="robots" content="noindex, nofollow">{}"#, &src[..i], &src[i..]);
        }
        at = start + 5;
    }
    src.to_string()
}

/// The types of file a shared page may show. The page's source (`index.md`), scripts, data files and anything
/// unknown stay private.
fn public_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "svg" | "ico" | "css" | "html" | "htm" | "txt" | "log"
        | "csv" | "diff" | "patch" | "pdf" | "mp4" | "webm" | "woff2" | "woff" | "ttf" | "otf" => {
            Some(web::content_type(path))
        }
        _ => None,
    }
}

async fn file(State(app): Ctx, UrlPath((token, rest)): UrlPath<(String, String)>) -> Response {
    let Some((_, dir)) = shared(&app, &token) else { return not_found().await };
    // Inside the page's folder only: no hidden or private parts, no `..`, no symbolic link out of it.
    let Some(path) = space::resolve(&dir, &rest) else { return not_found().await };
    if !path.is_file() {
        return not_found().await;
    }
    let Some(kind) = public_type(&path) else { return not_found().await };
    let Ok(body) = tokio::fs::read(&path).await else { return not_found().await };
    let mut res = (StatusCode::OK, body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(FILE_CSP));
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn app() -> (Arc<App>, tempfile::TempDir) {
        let (app, d) = web::tests::app_with_shares();
        let page = d.path().join("2026-11-27-qa");
        std::fs::write(page.join("notes.txt"), "plain notes").unwrap();
        std::fs::write(page.join("data.json"), "{}").unwrap();
        std::fs::write(page.join(".secret"), "hidden").unwrap();
        std::fs::create_dir_all(page.join("_drafts")).unwrap();
        std::fs::write(page.join("_drafts/x.txt"), "draft").unwrap();
        std::fs::create_dir_all(d.path().join("2026-11-25-private/img")).unwrap();
        std::fs::write(d.path().join("2026-11-25-private/index.md"), "# Private\n\nNot shared.\n").unwrap();
        std::fs::write(d.path().join("2026-11-25-private/img/b.png"), "png").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.path().join("2026-11-25-private"), page.join("link")).unwrap();
        (app, d)
    }

    fn share(app: &App, folder: &str) -> String {
        let (_, link) = app.shares.as_ref().unwrap().create("personal", folder, "person:alice", None).unwrap();
        link.strip_prefix("https://share.example.com").unwrap().to_string()
    }

    async fn get(app: &Arc<App>, path: &str) -> Response {
        router(app.clone()).oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap()
    }

    async fn body(r: Response) -> String {
        String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
    }

    #[tokio::test]
    async fn a_shared_page_renders_without_scripts_and_says_not_to_index_it() {
        let (app, _d) = app();
        let at = share(&app, "2026-11-27-qa");
        let r = get(&app, &at).await;
        assert_eq!(r.status(), StatusCode::OK);
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        assert!(csp.contains("script-src 'none'") && csp.contains("default-src 'none'"), "{csp}");
        assert_eq!(r.headers()["x-robots-tag"], "noindex, nofollow, noarchive");
        assert_eq!(r.headers()["referrer-policy"], "no-referrer");
        assert_eq!(r.headers()[header::CACHE_CONTROL], "private, no-store");
        let b = body(r).await;
        assert!(b.contains("<h1>QA round</h1>"), "{b}");
        assert!(b.contains(r#"<meta name="robots" content="noindex, nofollow">"#));
        assert!(!b.contains("<script"), "{b}");
        assert!(!b.contains("Sign out") && !b.contains("/_/logout") && !b.contains("data-chat"));
        // Its own image, sandboxed.
        let img = b.split(r#"<img src=""#).nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&");
        let r = get(&app, &format!("{at}{img}")).await;
        assert_eq!(r.status(), StatusCode::OK, "{at}{img}");
        assert!(r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().starts_with("sandbox"));
        assert_eq!(get(&app, &format!("{at}notes.txt")).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/_/assets/pages.css").await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/_/assets/pages.js").await.status(), StatusCode::NOT_FOUND);
        // Without the slash, to the slash (relative links need it).
        let r = get(&app, at.trim_end_matches('/')).await;
        assert_eq!(r.headers()[header::LOCATION], at.as_str());
    }

    #[tokio::test]
    async fn an_unshared_or_revoked_page_and_everything_else_is_the_same_404() {
        let (app, _d) = app();
        let at = share(&app, "2026-11-27-qa");
        let not_found = body(get(&app, "/nope").await).await;
        let unknown = format!("/s/{}/", "A".repeat(43));
        for p in [unknown.as_str(), "/s/short/", "/", "/personal/", "/personal/2026-11-27-qa/", "/_/login", "/_/events"]
        {
            let r = get(&app, p).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{p}");
            assert_eq!(body(r).await, not_found, "{p}");
        }
        app.shares.as_ref().unwrap().revoke("personal", "2026-11-27-qa", "person:alice").unwrap();
        let r = get(&app, &at).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(body(r).await, not_found);
        assert_eq!(get(&app, &format!("{at}notes.txt")).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn only_the_shared_page_s_own_files_are_reachable() {
        let (app, _d) = app();
        let at = share(&app, "2026-11-27-qa");
        for p in [
            "../2026-11-25-private/",
            "../2026-11-25-private/index.md",
            "../2026-11-25-private/img/b.png",
            "%2e%2e/2026-11-25-private/img/b.png",
            "..%2f2026-11-25-private%2fimg%2fb.png",
            "link/img/b.png",
            "link/index.md",
            "index.md",
            "data.json",
            ".secret",
            "_drafts/x.txt",
            "img/",
            "img",
            "../.fleetlayer-space",
            "../../../../etc/passwd",
        ] {
            let r = get(&app, &format!("{at}{p}")).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{at}{p}");
        }
    }

    #[tokio::test]
    async fn a_shared_mock_up_is_served_sandboxed_with_no_scripts() {
        let (app, d) = app();
        std::fs::write(
            d.path().join("2026-11-26-mock/index.html"),
            "<!doctype html><html><HEAD><title>Mock</title></HEAD><body><p>hi</p><script>alert(1)</script></body></html>",
        )
        .unwrap();
        let at = share(&app, "2026-11-26-mock");
        let r = get(&app, &at).await;
        assert_eq!(r.status(), StatusCode::OK);
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        assert!(csp.starts_with("sandbox ") && !csp.contains("allow-scripts") && csp.contains("script-src 'none'"));
        let b = body(r).await;
        assert!(b.starts_with(r#"<!doctype html><html><HEAD><meta name="robots" content="noindex, nofollow"><title>"#));
    }

    #[test]
    fn noindex_goes_into_the_head_only() {
        assert_eq!(with_noindex("<p>x</p>"), "<p>x</p>");
        assert_eq!(with_noindex("<header>h</header>"), "<header>h</header>");
        assert!(
            with_noindex("<header></header><head lang=x>")
                .ends_with(r#"<head lang=x><meta name="robots" content="noindex, nofollow">"#)
        );
    }

    #[tokio::test]
    async fn health_answers_without_details() {
        let (app, _d) = app();
        let r = get(&app, "/healthz").await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(body(r).await, "ok");
    }
}
