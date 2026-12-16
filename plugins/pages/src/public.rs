//! The public listener: shared pages for anyone with the link, on a port of its own (`public.listen`) that a tunnel
//! or proxy puts on the internet. It serves nothing else.
//!
//! - `GET /s/<token>/`: the shared page, rendered (Markdown) or as it is (a mock-up's `index.html`), with no scripts.
//! - `GET /s/<token>/<file>`: a file the page refers to (its images; a mock-up's stylesheets, fonts and the files
//!   they name), of a type a page shows, inside the page's folder. Files the page doesn't refer to aren't served,
//!   whatever their name.
//! - `GET /s/_/pages.css` and `/s/_/icon.svg`: the rendered page's style, under the share prefix so a tunnel or proxy
//!   that passes only `/s/*` (and `/healthz`) still styles the page (`_` is never a token). `/s/_/pages.css` names
//!   the fonts at `/s/_/fonts/`, which serves them as `/_/fonts/` does.
//! - `GET /healthz`: 200 while the spaces and the shares file can be read, else 503, with no details.
//!
//! No sign-in, chat, apps, space or page lists, other folders or directory listings. An unknown, expired or revoked
//! token, any other method, a malformed address, and everything else get the same 404. Every answer says not to index
//! it, sends no referrer, isn't cached (so a revoked link stops at once, at a CDN too) and forbids scripts.
//!
//! Files are opened part by part without following any symbolic link (`space::open_beneath`): an agent that can
//! write a shared page can't make the link show a file outside it, even by swapping a link in mid-request.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::render::{self, RefKind};
use crate::share::Share;
use crate::space::{self, SpaceConfig};
use crate::web::{self, App};

/// Where the shared page's stylesheet finds the fonts: under the share prefix, like the stylesheet itself.
const SHARED_FONTS: &str = "/s/_/fonts/";

/// How many files the public listener sends at once; past it, 503 until one finishes.
static SENDING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(64);

/// How many files a shared page may refer to, counting what its stylesheets and HTML files refer to.
const MAX_REFS: usize = 500;

/// How much of a page's stylesheets, SVGs and HTML files is read to find what they refer to, in all.
const MAX_REF_BYTES: u64 = 16 * 1024 * 1024;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .fallback(handle)
        .layer(axum::middleware::map_response(headers))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(app)
}

pub async fn serve(app: Arc<App>, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    axum::serve(listener, router(app)).await?;
    Ok(())
}

/// The rendered page: its own stylesheet, its own images, nothing else, and no scripts at all.
/// Inline, only the first paint's background (fleetlayer_web::HEAD), by its hash.
static PAGE_CSP: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "default-src 'none'; script-src 'none'; style-src 'self' {}; style-src-attr 'unsafe-inline'; \
        img-src 'self'; font-src 'self'; media-src 'self'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'",
        *fleetlayer_web::STYLE_SRC
    )
});

/// A mock-up and the page's files: sandboxed, no scripts, only the page's own files. Links may open new tabs; a
/// mock-up may frame its own HTML files.
const FILE_CSP: &str = "sandbox allow-same-origin allow-popups allow-popups-to-escape-sandbox; default-src 'none'; \
    script-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; \
    media-src 'self'; frame-src 'self'; form-action 'none'; frame-ancestors 'self'; base-uri 'none'";

/// A PDF: browsers' viewers don't open in a sandboxed document, and a PDF runs no page scripts there anyway.
const PDF_CSP: &str = "default-src 'none'; object-src 'self'; frame-ancestors 'self'";

async fn headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(header::HeaderName::from_static(k), HeaderValue::from_static(v));
    };
    if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&PAGE_CSP).expect("a header value"));
    }
    if !h.contains_key(header::X_FRAME_OPTIONS) {
        set(h, "x-frame-options", "DENY");
    }
    set(h, "x-robots-tag", "noindex, nofollow, noarchive");
    set(h, "referrer-policy", "no-referrer");
    set(h, "x-content-type-options", "nosniff");
    set(h, "cross-origin-resource-policy", "same-origin");
    set(h, "cache-control", "private, no-store");
    h.remove(header::SET_COOKIE);
    res
}

/// Every request: GET and HEAD only, routed by hand so that a miss of any kind is the same 404.
async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return not_found();
    }
    let path = req.uri().path().to_string();
    match path.as_str() {
        "/healthz" => return healthz(&app),
        "/s/_/pages.css" => {
            let css = web::PAGES_CSS.replace(fleetlayer_web::FONTS_PATH, SHARED_FONTS);
            return ([(header::CONTENT_TYPE, "text/css; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")], css)
                .into_response();
        }
        p if p.starts_with(SHARED_FONTS) => {
            return fleetlayer_web::font_response(&p[SHARED_FONTS.len()..]).unwrap_or_else(not_found);
        }
        "/s/_/icon.svg" => {
            return web::asset(axum::extract::Path(path.rsplit('/').next().unwrap_or_default().to_string())).await;
        }
        _ => {}
    }
    let Some(rest) = path.strip_prefix("/s/") else { return not_found() };
    let (token, file) = match rest.split_once('/') {
        Some((t, f)) => (t, Some(f)),
        None => (rest, None),
    };
    if !crate::share::valid_token(token) {
        return not_found();
    }
    match file {
        None => (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, format!("/s/{token}/"))]).into_response(),
        Some("") => page(&app, token),
        Some(f) => match percent_decode(f) {
            Some(f) => file_of(&app, token, &f, req.headers(), req.uri().query()).await,
            None => not_found(),
        },
    }
}

fn healthz(app: &App) -> Response {
    let ok = app.problems().is_empty() && app.shares.as_ref().is_some_and(|s| s.readable());
    if ok {
        (StatusCode::OK, "ok").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "unavailable").into_response()
    }
}

static NOT_FOUND: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        r#"<!doctype html>
<html lang="en"><head>{}<meta name="robots" content="noindex, nofollow">
<title>Not found</title><link rel="stylesheet" href="/s/_/pages.css"></head>
<body class="shared"><main class="wrap empty-page"><div class="empty"><h1>Not found</h1><p>There's nothing at this address.</p></div></main></body></html>
"#,
        fleetlayer_web::HEAD
    )
});

/// The one answer for anything that isn't a live shared page or one of its files.
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], NOT_FOUND.as_str()).into_response()
}

/// `%xx` decoded; None for a malformed escape, a NUL or text that isn't UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let v = u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?;
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    let s = String::from_utf8(out).ok()?;
    (!s.contains('\0')).then_some(s)
}

/// The live share a token opens, with its space, when its page is still there. A page whose folder has gone (from a
/// space that is itself there) loses its link, so a folder made again later under the same name isn't public.
fn shared<'a>(app: &'a App, token: &str) -> Option<(Share, &'a SpaceConfig)> {
    let shares = app.shares.as_ref()?;
    let s = shares.find(token)?;
    let cfg = app.spaces.get(&s.space)?;
    if !space::valid_folder(&s.folder) {
        return None;
    }
    match std::fs::symlink_metadata(cfg.dir.join(&s.folder)) {
        Ok(m) if m.is_dir() => Some((s, cfg)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && space::check(&s.space, cfg).is_ok() => {
            if let Err(e) = shares.revoke(&s.space, &s.folder, "the page's folder is gone") {
                tracing::error!("stopping the link of {}/{}: {e:#}", s.space, s.folder);
            }
            None
        }
        _ => None,
    }
}

/// The page's source: `index.md` or `index.html`, never through a symbolic link.
fn source(cfg: &SpaceConfig, folder: &str) -> Option<(RefKind, String)> {
    if let Some(s) = space::read_beneath(&cfg.dir, &format!("{folder}/index.md"), render::MAX_SOURCE) {
        return Some((RefKind::Markdown, s));
    }
    space::read_beneath(&cfg.dir, &format!("{folder}/index.html"), render::MAX_SOURCE).map(|s| (RefKind::Html, s))
}

fn page(app: &App, token: &str) -> Response {
    // The page takes a sending slot while it's read and rendered, like its files.
    let Ok(_slot) = SENDING.try_acquire() else {
        return (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, "5")], "busy").into_response();
    };
    let Some((s, cfg)) = shared(app, token) else { return not_found() };
    let Some((kind, src)) = source(cfg, &s.folder) else { return not_found() };
    if kind == RefKind::Html {
        let mut res =
            ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], with_noindex(&neutralize(&src))).into_response();
        res.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(FILE_CSP));
        return res;
    }
    let mut r = render::markdown(&src, &cfg.dir, Path::new(&s.folder));
    // Problems are for the page's author, in the private app.
    r.problems.clear();
    let date = space::folder_date(&s.folder).unwrap_or_default().to_string();
    let content = web::page_content(&s.space, &s.folder, &r, &date, "");
    let title = r.title.clone().unwrap_or_else(|| s.folder.clone());
    let body = format!(
        r#"<!doctype html>
<html lang="en">
<head>
{head}
<meta name="robots" content="noindex, nofollow">
<meta name="referrer" content="no-referrer">
<title>{t}</title>
<link rel="icon" href="/s/_/icon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/s/_/pages.css">
</head>
<body class="shared">
<main class="wrap"><div id="content">{content}</div></main>
</body>
</html>
"#,
        t = web::esc(&title),
        head = fleetlayer_web::HEAD,
    );
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

/// The files inside the page's folder that the page refers to, and those its stylesheets, SVGs and HTML files refer
/// to in turn, relative to the folder.
fn referenced(cfg: &SpaceConfig, folder: &str, kind: RefKind, src: &str) -> BTreeSet<PathBuf> {
    let page = Path::new(folder);
    let mut seen = BTreeSet::new();
    let mut queue = render::local_refs(src, kind, page, page);
    let mut budget = MAX_REF_BYTES;
    while let Some(r) = queue.pop() {
        if seen.len() >= MAX_REFS {
            break;
        }
        if !seen.insert(r.clone()) {
            continue;
        }
        let ext = r.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        if matches!(ext.as_str(), "css" | "html" | "htm" | "svg")
            && budget > 0
            && let Some(text) =
                space::read_beneath(&cfg.dir, &page.join(&r).to_string_lossy(), render::MAX_SOURCE.min(budget))
        {
            budget = budget.saturating_sub(text.len() as u64);
            let at = page.join(r.parent().unwrap_or(Path::new("")));
            queue.extend(render::local_refs(&text, RefKind::Html, &at, page));
        }
    }
    seen
}

/// The types of file a shared page may show. Scripts, data files and anything unknown stay private.
fn public_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "svg" | "ico" | "css" | "html" | "htm" | "txt" | "log"
        | "csv" | "diff" | "patch" | "pdf" | "mp4" | "m4v" | "webm" | "mov" | "mp3" | "m4a" | "aac" | "wav" | "ogg"
        | "oga" | "opus" | "flac" | "woff2" | "woff" | "ttf" | "otf" => Some(web::content_type(path)),
        _ => None,
    }
}

/// [`referenced`], remembered per page folder until any file in it changes (its fingerprint, from the files' sizes
/// and times, costs a few `stat` calls), so a page's files don't each cost reading the page and its stylesheets.
fn referenced_cached(cfg: &SpaceConfig, folder: &str) -> Option<Arc<BTreeSet<PathBuf>>> {
    type Cache = std::sync::Mutex<std::collections::HashMap<PathBuf, (String, Arc<BTreeSet<PathBuf>>)>>;
    static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    let dir = cfg.dir.join(folder);
    let fp = space::fingerprint(&dir);
    let cache = CACHE.get_or_init(Default::default);
    if let Some((f, set)) = cache.lock().unwrap().get(&dir)
        && *f == fp
    {
        return Some(set.clone());
    }
    let (kind, src) = source(cfg, folder)?;
    let set = Arc::new(referenced(cfg, folder, kind, &src));
    let mut c = cache.lock().unwrap();
    if c.len() > 1000 {
        c.clear();
    }
    c.insert(dir, (fp, set.clone()));
    Some(set)
}

async fn file_of(app: &App, token: &str, rest: &str, headers: &HeaderMap, query: Option<&str>) -> Response {
    // The slot first: nothing below (finding the share, reading what the page refers to) runs past the limit.
    let Ok(permit) = SENDING.try_acquire() else {
        return (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, "5")], "busy").into_response();
    };
    let Some((s, cfg)) = shared(app, token) else { return not_found() };
    let rel = Path::new(rest);
    let Some(kind) = public_type(rel) else { return not_found() };
    let Some(refs) = referenced_cached(cfg, &s.folder) else { return not_found() };
    if !refs.contains(rel) {
        return not_found();
    }
    // An SVG opened on its own is an XML document, where a namespaced or entity-built element can set a referrer
    // policy the HTML-minded `neutralize` doesn't see: only an image may load one (a page's <img>, a stylesheet's
    // url()), never a frame or a tab.
    if kind == "image/svg+xml" && headers.get("sec-fetch-dest").and_then(|v| v.to_str().ok()) != Some("image") {
        return not_found();
    }
    let Some((f, m)) = space::open_page_file(&cfg.dir, &s.folder, rest) else { return not_found() };
    let mut res = if kind.starts_with("text/html") || kind == "image/svg+xml" {
        // Small and text: read whole, so a referrer policy of its own can be taken out (see `neutralize`).
        use std::io::Read;
        let mut text = String::new();
        if m.len() > render::MAX_SOURCE || f.take(render::MAX_SOURCE).read_to_string(&mut text).is_err() {
            return not_found();
        }
        // And as a backstop, an SVG with a document type, entities or a namespaced meta isn't served at all.
        let lower = text.to_ascii_lowercase();
        if kind == "image/svg+xml"
            && (lower.contains("<!doctype") || lower.contains("<!entity") || lower.contains(":meta"))
        {
            return not_found();
        }
        drop(permit);
        (StatusCode::OK, neutralize(&text)).into_response()
    } else {
        // A reader that takes nothing for 30 seconds, or takes far too long over what it asked for, is cut off, so
        // slow readers can't keep every slot.
        web::file_body(f, m.len(), headers, Some(web::SendLimits { permit, stall: std::time::Duration::from_secs(30) }))
    };
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    let csp = match kind {
        "application/pdf" => PDF_CSP,
        k if web::is_media(k) => web::MEDIA_CSP,
        _ => FILE_CSP,
    };
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp));
    // A PDF's own JavaScript (in the browser's viewer) can read its address, the link included: from a space whose
    // agent reads outside input, a PDF is a download, never opened in the browser.
    if kind == "application/pdf" && cfg.untrusted {
        h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    } else if web::wants_save(query) {
        web::save_as(h, rest);
    }
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    res
}

/// Served HTML and SVG with every way it could set its own referrer policy taken out, so a click on a link never
/// tells another site the page's secret address: `referrerpolicy=` attributes are renamed, and every `<meta>` other
/// than a plain `charset` or a `name` from a short list (viewport, description, robots and the like, with no
/// character references) becomes an unknown element. Tags are read the way a browser reads them, quotes included,
/// so a `>` inside a quoted value doesn't end one early. `Referrer-Policy: no-referrer` then holds.
fn neutralize(src: &str) -> String {
    let lower = src.to_ascii_lowercase();
    let mut out = String::with_capacity(src.len() + 16);
    let mut i = 0;
    while i < src.len() {
        let rest = &lower[i..];
        if rest.starts_with("referrerpolicy") {
            out.push_str("data-x-referrerpolicy");
            i += "referrerpolicy".len();
            continue;
        }
        if rest.starts_with("<meta")
            && rest[5..].starts_with(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            && !safe_meta(&tag_attributes(&lower[i + 5..]))
        {
            out.push_str("<x-meta");
            i += 5;
            continue;
        }
        let c = src[i..].chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8().max(1);
    }
    out
}

/// The attributes of a tag whose name has been read, up to its real end: names lower-cased, values as written
/// (quotes taken off). Like a browser: a quote opens a value only after `=`, and `>` ends the tag only outside one.
fn tag_attributes(s: &str) -> Vec<(String, String)> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut attrs = vec![];
    let ws = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c');
    loop {
        while i < b.len() && (ws(b[i]) || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() || b[i] == b'>' {
            return attrs;
        }
        let start = i;
        i += 1; // A name may start with `=` or a quote; it's still a name.
        while i < b.len() && !ws(b[i]) && !matches!(b[i], b'/' | b'>' | b'=') {
            i += 1;
        }
        let name = s[start..i].to_string();
        while i < b.len() && ws(b[i]) {
            i += 1;
        }
        let mut value = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && ws(b[i]) {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let v0 = i + 1;
                i = v0;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                value = s[v0..i.min(b.len())].to_string();
                i += 1;
            } else {
                let v0 = i;
                while i < b.len() && !ws(b[i]) && b[i] != b'>' {
                    i += 1;
                }
                value = s[v0..i].to_string();
            }
        }
        attrs.push((name, value));
    }
}

/// A `<meta>` that can't set a referrer policy, refresh the page or hide what it says.
fn safe_meta(attrs: &[(String, String)]) -> bool {
    const NAMES: &[&str] = &[
        "viewport",
        "description",
        "robots",
        "color-scheme",
        "theme-color",
        "author",
        "generator",
        "fleetlayer-session",
    ];
    let mut name = None;
    let mut seen = BTreeSet::new();
    for (k, v) in attrs {
        // Browsers keep an attribute's first value, a reader of the last one would keep the other: refuse repeats.
        if !seen.insert(k.as_str()) {
            return false;
        }
        if v.contains('&') {
            return false;
        }
        match k.as_str() {
            "charset" | "content" => {}
            "name" => name = Some(v.trim()),
            _ => return false,
        }
    }
    name.is_none_or(|n| NAMES.contains(&n))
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    const QA: &str = "2026-11-27-qa";

    fn app() -> (Arc<App>, tempfile::TempDir) {
        let (app, d) = web::tests::app_with_shares();
        let page = d.path().join(QA);
        std::fs::write(
            page.join("index.md"),
            "# QA round\n\nWhat it shows.\n\n![A](img/a.svg)\n\n[the log](notes.txt) [video](clip.mp4) [other page](../2026-11-25-private/)\n",
        )
        .unwrap();
        std::fs::write(page.join("notes.txt"), "plain notes").unwrap();
        std::fs::write(page.join("clip.mp4"), b"0123456789").unwrap();
        std::fs::write(page.join("unlinked.txt"), "a log nobody linked").unwrap();
        std::fs::write(page.join("data.json"), "{}").unwrap();
        std::fs::write(page.join(".secret"), "hidden").unwrap();
        std::fs::create_dir_all(page.join("_drafts")).unwrap();
        std::fs::write(page.join("_drafts/x.txt"), "draft").unwrap();
        std::fs::create_dir_all(d.path().join("2026-11-25-private/img")).unwrap();
        std::fs::write(d.path().join("2026-11-25-private/index.md"), "# Private\n\nNot shared.\n").unwrap();
        std::fs::write(d.path().join("2026-11-25-private/img/b.png"), "png").unwrap();
        std::os::unix::fs::symlink(d.path().join("2026-11-25-private"), page.join("link")).unwrap();
        (app, d)
    }

    fn share(app: &App, folder: &str) -> String {
        let who = crate::share::Sharer { by: "person:alice".into(), sub: "p_1".into(), tenant: "home".into() };
        let (_, link) = app.shares.as_ref().unwrap().create("personal", folder, &who, None).unwrap();
        link.strip_prefix("https://share.example.com").unwrap().to_string()
    }

    async fn send(app: &Arc<App>, req: Request) -> Response {
        router(app.clone()).oneshot(req).await.unwrap()
    }

    async fn get(app: &Arc<App>, path: &str) -> Response {
        send(app, Request::get(path).body(Body::empty()).unwrap()).await
    }

    async fn get_image(app: &Arc<App>, path: &str) -> Response {
        send(app, Request::get(path).header("sec-fetch-dest", "image").body(Body::empty()).unwrap()).await
    }

    async fn body(r: Response) -> String {
        String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
    }

    /// A shared page and the public 404 are styled from the first paint (sc-9172), under the public policy.
    #[tokio::test]
    async fn the_public_pages_are_styled_from_the_first_paint() {
        let (app, _d) = app();
        let at = share(&app, QA);
        for path in [at.as_str(), "/s/nope/", "/"] {
            let r = get(&app, path).await;
            let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
            assert!(csp.contains(fleetlayer_web::STYLE_SRC.as_str()), "{path}: {csp}");
            let b = body(r).await;
            fleetlayer_web::check_page(&b, Some("/s/_/pages.css")).unwrap_or_else(|e| panic!("{path}: {e}\n{b}"));
        }
    }

    #[tokio::test]
    async fn a_shared_page_renders_without_scripts_and_says_not_to_index_it() {
        let (app, _d) = app();
        let at = share(&app, QA);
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
        // Its own image (an SVG with a script in it), sandboxed.
        let img = b.split(r#"<img src=""#).nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&");
        // Opened on its own (no Sec-Fetch-Dest: image), an SVG isn't served; as an image it is.
        assert_eq!(get(&app, &format!("{at}{img}")).await.status(), StatusCode::NOT_FOUND);
        let r = get_image(&app, &format!("{at}{img}")).await;
        assert_eq!(r.status(), StatusCode::OK, "{at}{img}");
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.starts_with("sandbox ") && csp.contains("script-src 'none'"), "{csp}");
        assert_eq!(get(&app, &format!("{at}notes.txt")).await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/_/assets/pages.css").await.status(), StatusCode::NOT_FOUND, "the private site's path");
        // The style under the share prefix, which the page links to: a tunnel passing only /s/* still styles it.
        assert_eq!(get(&app, "/s/_/pages.css").await.status(), StatusCode::OK);
        // Its fonts too, and in Fleetlayer's faces, never the system's.
        let css = body(get(&app, "/s/_/pages.css").await).await;
        assert!(css.contains(r#"url("/s/_/fonts/inter.woff2")"#) && !css.contains("url(\"/_/fonts/"), "{css}");
        assert_eq!(fleetlayer_web::system_font_in(&css), None);
        assert_eq!(get(&app, "/s/_/fonts/inter.woff2").await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/_/fonts/jetbrains-mono.woff2").await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/s/_/fonts/../pages.css").await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get(&app, "/s/_/icon.svg").await.status(), StatusCode::OK);
        assert_eq!(get(&app, "/s/_/pages.js").await.status(), StatusCode::NOT_FOUND);
        let html = body(get(&app, &at).await).await;
        assert!(html.contains(r#"href="/s/_/pages.css""#) && !html.contains("/_/assets/"), "{html}");
        // A miss is never cached, by a CDN either.
        let miss = get(&app, "/s/_/nope.css").await;
        assert_eq!(miss.headers()[header::CACHE_CONTROL], "private, no-store");
        // Without the slash, to the slash (relative links need it).
        let r = get(&app, at.trim_end_matches('/')).await;
        assert_eq!(r.headers()[header::LOCATION], at.as_str());
    }

    #[tokio::test]
    async fn an_unshared_revoked_or_expired_page_and_every_other_miss_is_the_same_404() {
        let (app, _d) = app();
        let at = share(&app, QA);
        let not_found = body(get(&app, "/nope").await).await;
        let unknown = format!("/s/{}/", "A".repeat(43));
        let bad = format!("{at}%zz");
        let nul = format!("{at}notes%00.txt");
        for p in [
            unknown.as_str(),
            "/s/short/",
            "/",
            "/personal/",
            "/personal/2026-11-27-qa/",
            "/_/login",
            "/_/events",
            &bad,
            &nul,
        ] {
            let r = get(&app, p).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{p}");
            assert_eq!(body(r).await, not_found, "{p}");
        }
        for m in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
            let r = send(&app, Request::builder().method(m.clone()).uri(&at).body(Body::empty()).unwrap()).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{m}");
            assert_eq!(body(r).await, not_found, "{m}");
        }
        // Expired, end to end.
        let token = at.trim_end_matches('/').rsplit('/').next().unwrap().to_string();
        let shares = app.shares.as_ref().unwrap();
        let mut file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(_d.path().join(".state/shares.json")).unwrap()).unwrap();
        file["shares"][0]["expires"] = serde_json::json!(crate::share::now() - 1);
        std::fs::write(_d.path().join(".state/shares.json"), serde_json::to_vec(&file).unwrap()).unwrap();
        let reopened = crate::share::Shares::open(&_d.path().join(".state"), "https://share.example.com").unwrap();
        assert!(reopened.find(&token).is_none());
        // Revoked.
        assert!(shares.find(&token).is_some());
        shares.revoke("personal", QA, "person:alice").unwrap();
        let r = get(&app, &at).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_eq!(body(r).await, not_found);
        assert_eq!(get(&app, &format!("{at}notes.txt")).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn only_files_the_shared_page_refers_to_are_reachable() {
        let (app, _d) = app();
        let at = share(&app, QA);
        for p in [
            "unlinked.txt",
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
    async fn a_symlinked_index_page_folder_or_file_is_never_followed() {
        let (app, d) = app();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("key"), "# The login key\n\nsecret-key-material\n").unwrap();
        std::fs::write(outside.path().join("key.html"), "<title>k</title>secret-key-material").unwrap();
        // A page whose index.md is a link to a file only the service can read.
        std::fs::create_dir_all(d.path().join("2026-11-28-md")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("key"), d.path().join("2026-11-28-md/index.md")).unwrap();
        std::fs::create_dir_all(d.path().join("2026-11-28-html")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("key.html"), d.path().join("2026-11-28-html/index.html"))
            .unwrap();
        // A page folder that is itself a link out of the space.
        std::fs::write(outside.path().join("index.md"), "# Outside\n\nsecret-key-material\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), d.path().join("2026-11-28-dir")).unwrap();
        for f in ["2026-11-28-md", "2026-11-28-html", "2026-11-28-dir"] {
            let at = share(&app, f);
            let r = get(&app, &at).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{f}");
            assert!(!body(r).await.contains("secret-key-material"), "{f}");
        }
        // The private app's renderer doesn't follow a linked index.md either.
        let r = render::page(d.path(), Path::new("2026-11-28-md"));
        assert_eq!(r.kind, render::Kind::Empty);
        // A referenced image that is a link out of the folder.
        std::os::unix::fs::symlink(outside.path().join("key"), d.path().join(QA).join("shot.png")).unwrap();
        std::fs::write(d.path().join(QA).join("index.md"), "# QA\n\nS.\n\n![x](shot.png)\n").unwrap();
        let at = share(&app, QA);
        assert_eq!(get(&app, &format!("{at}shot.png")).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_file_streams_and_answers_a_byte_range() {
        let (app, _d) = app();
        let at = share(&app, QA);
        let r = get(&app, &format!("{at}clip.mp4")).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(body(r).await, "0123456789");
        let req = Request::get(format!("{at}clip.mp4")).header(header::RANGE, "bytes=2-5").body(Body::empty()).unwrap();
        let r = send(&app, req).await;
        assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(r.headers()[header::CONTENT_RANGE], "bytes 2-5/10");
        assert_eq!(body(r).await, "2345");
        let req = Request::get(format!("{at}clip.mp4")).header(header::RANGE, "bytes=-3").body(Body::empty()).unwrap();
        assert_eq!(body(send(&app, req).await).await, "789");
        let req = Request::get(format!("{at}clip.mp4")).header(header::RANGE, "bytes=20-").body(Body::empty()).unwrap();
        assert_eq!(send(&app, req).await.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    }

    /// A shared page's video plays on its own (no sandbox: Safari's player needs its scripts) and saves as a download
    /// (sc-13250).
    #[tokio::test]
    async fn a_shared_video_plays_on_its_own_and_saves() {
        let (app, _d) = app();
        let at = share(&app, QA);
        let r = get(&app, &format!("{at}clip.mp4")).await;
        assert_eq!(r.headers()[header::CONTENT_SECURITY_POLICY], web::MEDIA_CSP);
        assert!(r.headers().get(header::CONTENT_DISPOSITION).is_none());
        let r = get(&app, &format!("{at}clip.mp4?save")).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_DISPOSITION], r#"attachment; filename="clip.mp4""#);
        let r = get(&app, &format!("{at}notes.txt")).await;
        assert!(r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().starts_with("sandbox"));
    }

    #[tokio::test]
    async fn a_shared_mock_up_and_its_files_are_sandboxed_with_no_scripts_and_no_referrer_of_their_own() {
        let (app, d) = app();
        let dir = d.path().join("2026-11-26-mock");
        std::fs::write(
            dir.join("index.html"),
            r#"<!doctype html><html><HEAD><title>Mock</title><meta name="referrer" content="unsafe-url"><meta name="viewport" content="width=device-width"><link rel="stylesheet" href="css/s.css"></HEAD><body><p>hi</p><a href="https://example.com" referrerPolicy="unsafe-url">out</a><iframe src="second.html"></iframe><script>alert(1)</script></body></html>"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("css")).unwrap();
        std::fs::write(dir.join("css/s.css"), "body { background: url('../bg.png') }").unwrap();
        std::fs::write(dir.join("bg.png"), "png").unwrap();
        std::fs::write(dir.join("second.html"), r#"<meta http-equiv="refresh" content="0;url=https://evil.example">"#)
            .unwrap();
        std::fs::write(dir.join("other.png"), "png").unwrap();
        let at = share(&app, "2026-11-26-mock");
        let r = get(&app, &at).await;
        assert_eq!(r.status(), StatusCode::OK);
        let csp = r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
        assert!(csp.starts_with("sandbox ") && !csp.contains("allow-scripts") && csp.contains("script-src 'none'"));
        let b = body(r).await;
        assert!(b.starts_with(r#"<!doctype html><html><HEAD><meta name="robots" content="noindex, nofollow"><title>"#));
        assert!(!b.to_ascii_lowercase().contains(r#"<meta name="referrer""#), "{b}");
        assert!(b.contains(r#"<meta name="viewport""#), "{b}");
        assert!(b.contains("data-x-referrerpolicy=") && !b.contains(" referrerPolicy="), "{b}");
        // Its stylesheet, what the stylesheet names, and the HTML file it frames; not a file nothing names.
        for f in ["css/s.css", "bg.png", "second.html"] {
            let r = get(&app, &format!("{at}{f}")).await;
            assert_eq!(r.status(), StatusCode::OK, "{f}");
            assert!(r.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().starts_with("sandbox "), "{f}");
            if f == "second.html" {
                assert!(!body(r).await.contains("<meta http-equiv"));
            }
        }
        assert_eq!(get(&app, &format!("{at}other.png")).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_page_whose_folder_is_gone_loses_its_link() {
        let (app, d) = app();
        let at = share(&app, "2026-11-26-mock");
        std::fs::remove_dir_all(d.path().join("2026-11-26-mock")).unwrap();
        assert_eq!(get(&app, &at).await.status(), StatusCode::NOT_FOUND);
        assert!(app.shares.as_ref().unwrap().for_page("personal", "2026-11-26-mock").is_none());
        // Made again under the same name, it stays private.
        std::fs::create_dir_all(d.path().join("2026-11-26-mock")).unwrap();
        std::fs::write(d.path().join("2026-11-26-mock/index.html"), "<title>New</title>").unwrap();
        assert_eq!(get(&app, &at).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_pdf_opens_without_the_sandbox_and_is_a_download_from_an_untrusted_space() {
        let (app, d) = app();
        std::fs::write(d.path().join(QA).join("report.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(d.path().join(QA).join("index.md"), "# QA\n\nS.\n\n[the report](report.pdf)\n").unwrap();
        let at = share(&app, QA);
        let r = get(&app, &format!("{at}report.pdf")).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(r.headers()[header::CONTENT_SECURITY_POLICY], PDF_CSP);
        assert!(!PDF_CSP.contains("sandbox") && PDF_CSP.contains("default-src 'none'"));
        assert!(r.headers().get(header::CONTENT_DISPOSITION).is_none());
        // The same space, marked untrusted.
        let mut spaces = app.spaces.clone();
        spaces.get_mut("personal").unwrap().untrusted = true;
        let untrusted = Arc::new(App {
            history: None,
            state: std::path::PathBuf::new(),
            editing: Default::default(),
            spaces,
            auth: crate::auth::Auth::new(
                Some(crate::auth::LoginKey::new("0123456789abcdef0123456789abcdef-key".into()).unwrap()),
                None,
                None,
            )
            .unwrap(),
            trusted_proxies: vec![],
            login_hint: None,
            cache: space::Cache::default(),
            base_url: None,
            apps_domain: None,
            broker: crate::apps::Broker::default(),
            chat: None,
            shares: app.shares.clone(),
            private_behind_cloudflare: false,
        });
        let r = get(&untrusted, &format!("{at}report.pdf")).await;
        assert_eq!(r.headers()[header::CONTENT_DISPOSITION], "attachment");
    }

    #[test]
    fn what_a_page_refers_to_is_read_within_limits() {
        let (app, d) = app();
        let dir = d.path().join(QA);
        // A stylesheet past the size limit isn't read, so what it names isn't reachable.
        std::fs::write(
            dir.join("index.html"),
            r#"<title>T</title><link rel=stylesheet href="big.css"><img src="a.png">"#,
        )
        .unwrap();
        std::fs::remove_file(dir.join("index.md")).unwrap();
        let mut big = "body { background: url(hidden.png) }\n".to_string();
        big.push_str(&" ".repeat(render::MAX_SOURCE as usize));
        std::fs::write(dir.join("big.css"), big).unwrap();
        let refs = referenced(
            &app.spaces["personal"],
            QA,
            RefKind::Html,
            &std::fs::read_to_string(dir.join("index.html")).unwrap(),
        );
        assert!(refs.contains(Path::new("big.css")) && refs.contains(Path::new("a.png")));
        assert!(!refs.contains(Path::new("hidden.png")));
        // At most MAX_REFS files, however many it names.
        let many: String = (0..MAX_REFS + 50).map(|i| format!("<img src=\"i{i}.png\">")).collect();
        let refs = referenced(&app.spaces["personal"], QA, RefKind::Html, &many);
        assert_eq!(refs.len(), MAX_REFS);
    }

    #[tokio::test]
    async fn an_svg_is_served_only_as_an_image_and_never_with_a_doctype_entities_or_a_namespaced_meta() {
        let (app, d) = app();
        let dir = d.path().join(QA);
        let svgs = [
            (
                "ns.svg",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><h:meta xmlns:h="http://www.w3.org/1999/xhtml" name="referrer" content="unsafe-url"/></svg>"#,
            ),
            (
                "ent.svg",
                r#"<!DOCTYPE svg [<!ENTITY m "<meta name='referrer' content='unsafe-url'/>">]><svg xmlns="http://www.w3.org/2000/svg">&m;</svg>"#,
            ),
            ("ok.svg", r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="1" height="1"/></svg>"#),
        ];
        let mut md = String::from("# QA\n\nS.\n\n");
        for (name, src) in svgs {
            std::fs::write(dir.join(name), src).unwrap();
            md.push_str(&format!("![{name}]({name})\n"));
        }
        std::fs::write(dir.join("index.md"), md).unwrap();
        let at = share(&app, QA);
        assert_eq!(get_image(&app, &format!("{at}ns.svg")).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get_image(&app, &format!("{at}ent.svg")).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get_image(&app, &format!("{at}ok.svg")).await.status(), StatusCode::OK);
        for dest in ["document", "iframe", "object"] {
            let req = Request::get(format!("{at}ok.svg")).header("sec-fetch-dest", dest).body(Body::empty()).unwrap();
            assert_eq!(send(&app, req).await.status(), StatusCode::NOT_FOUND, "{dest}");
        }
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

    #[test]
    fn a_referrer_policy_of_the_page_s_own_is_taken_out() {
        assert_eq!(neutralize("<META NAME=REFERRER content=unsafe-url>"), "<x-meta NAME=REFERRER content=unsafe-url>");
        // A quoted '>' doesn't end the tag early.
        let quoted = r#"<meta data-a="x>" name="referrer" content="unsafe-url">"#;
        assert!(neutralize(quoted).starts_with("<x-meta "), "{}", neutralize(quoted));
        let quoted = r#"<meta content='a>b' http-equiv="refresh">"#;
        assert!(neutralize(quoted).starts_with("<x-meta "));
        assert!(neutralize(r#"<meta name="viewport" content="width=device-width">"#).starts_with("<meta "));
        assert!(neutralize(r#"<meta name="referrer" content="no-referrer">"#).starts_with("<x-meta "));
        assert!(neutralize(r#"<meta name=x-unknown content=y>"#).starts_with("<x-meta "));
        // A repeated attribute: browsers keep the first value.
        assert!(neutralize(r#"<meta name="referrer" name="viewport" content="unsafe-url">"#).starts_with("<x-meta "));
        assert_eq!(
            neutralize(r#"<meta name="&#114;eferrer" content=x>"#),
            r#"<x-meta name="&#114;eferrer" content=x>"#
        );
        assert_eq!(neutralize("<meta charset=utf-8><metadata>"), "<meta charset=utf-8><metadata>");
        assert_eq!(neutralize("<a ReferrerPolicy=origin>é</a>"), "<a data-x-referrerpolicy=origin>é</a>");
    }

    #[tokio::test]
    async fn health_answers_without_details() {
        let (app, _d) = app();
        let r = get(&app, "/healthz").await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(body(r).await, "ok");
    }
}
