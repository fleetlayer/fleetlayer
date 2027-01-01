//! Fleetlayer's browser pages, shared by every web service (the dashboard, sign-in, pages and apps, the AI auth hub,
//! the gateway, the control plane): nothing a browser can land on is unstyled, and nothing flashes white when the
//! person's system is dark.
//!
//! - [`HEAD`]: what every HTML page's `<head>` starts with: `color-scheme: light dark`, so the browser paints a dark
//!   canvas from the first frame, and an inline background for both schemes before any stylesheet arrives. A page
//!   with its own stylesheet (the dashboard's shell) puts it in its head too.
//! - [`pane_page`]: a page with one centred pane (the Fleetlayer mark, a card): refusals, confirmations, notices.
//! - [`continue_page`]: the sign-in hop ("Signing you in…"), a page that moves the browser on where a redirect
//!   can't.
//! - [`error_page`] and [`style_errors`]: a styled page for an error status, and a layer that puts one in place of a
//!   plain-text or empty error body (axum's own rejections, a bare `404`) when a browser navigated there. API clients
//!   keep their JSON and text.
//!
//! - [`FONT_FACES`] and [`font_response`]: Fleetlayer's three faces (Inter, Space Grotesk, JetBrains Mono), served at
//!   `/_/fonts/<name>.woff2` by [`style_errors`] itself, so every service that has the layer serves them and no page
//!   falls back to the system's fonts. A service's policy needs `font-src 'self'`.
//!
//! - [`SELECT_CSS`], [`SELECT_SCRIPT`] and [`SELECT_PATH`]: Fleetlayer's one select. No page shows the browser's own
//!   select control (Nathan, 8 Dec 2026): every `<select>` has the class `input`, which web/select.css styles even
//!   without a script, and a page with one loads [`SELECT_SCRIPT`] (web/select.js, served by [`style_errors`] at
//!   [`SELECT_PATH`]), which draws a designed listbox beside it. A service's policy needs `script-src 'self'`.
//!   [`check_page`] fails a page with a `<select>` that isn't.
//!
//! - [`Kind`], [`notice`] and [`MESSAGE_SLOT`]: every message a page shows (a banner, a note under a form, the line
//!   a page's script fills in after a request) names its kind: success, info, warning or error. There's no default
//!   look that a message falls into, so good news is never painted red. [`check_page`] fails a page with a notice
//!   that names no kind, a message slot not made with [`MESSAGE_SLOT`], or a script that writes into one directly.
//!
//! Every style is inline, in two `<style>` elements whose hashes are [`STYLE_SRC`]: a service whose
//! Content-Security-Policy doesn't allow `'unsafe-inline'` styles adds `STYLE_SRC` to its `style-src`.

pub mod markdown;
pub mod typeset;

pub use typeset::{typeset, typeset_html, typeset_pages};

use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use sha2::{Digest, Sha256};

/// The page's background and text colour for both schemes, before any stylesheet loads (fleetlayer.css's paper and
/// ink, with a hex value first for a browser without oklch).
pub const HEAD_STYLE: &str = "html{background:#f8f9fb;background:oklch(98.5% 0.004 250);color:#1d2430}\
@media (prefers-color-scheme:dark){html{background:#101318;background:oklch(17.5% 0.012 260);color:#eef0f3}}";

/// Fleetlayer's shared look and the pane's own styles, inline in every page this crate writes: the faces
/// ([`FONT_FACES`]), web/fleetlayer.css, the select ([`SELECT_CSS`]), web/pane.css.
pub const CSS: &str = concat!(
    include_str!("../../../web/fonts.css"),
    include_str!("../../../web/fleetlayer.css"),
    include_str!("../../../web/select.css"),
    include_str!("../../../web/pane.css")
);

/// The select's look (web/select.css): every service's stylesheet includes it, after its own tokens.
pub const SELECT_CSS: &str = include_str!("../../../web/select.css");

/// The select's script (web/select.js), served at [`SELECT_PATH`].
pub const SELECT_JS: &str = include_str!("../../../web/select.js");

/// Where every service with [`style_errors`] serves [`SELECT_JS`].
pub const SELECT_PATH: &str = "/_/select.js";

/// The tag that loads the select's script, for the `<head>` of a page that has (or may draw) a `<select>`. The
/// script's hash is in the address, so it's cached for a year and a new build's script is a new address.
pub static SELECT_SCRIPT: LazyLock<String> = LazyLock::new(|| {
    let hash = Sha256::digest(SELECT_JS.as_bytes());
    let v: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("<script src=\"{SELECT_PATH}?v={v}\" defer></script>")
});

/// The answer for `GET` or `HEAD` of [`SELECT_PATH`].
fn serve_select(method: &axum::http::Method, path: &str) -> Option<Response> {
    if path != SELECT_PATH || (method != axum::http::Method::GET && method != axum::http::Method::HEAD) {
        return None;
    }
    Some(
        (
            [
                (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
            ],
            SELECT_JS,
        )
            .into_response(),
    )
}

/// The `@font-face` rules for Fleetlayer's three faces (web/fonts.css), at [`FONTS_PATH`]. A service with its own
/// stylesheet includes web/fonts.css before it (or puts this in front when serving it).
pub const FONT_FACES: &str = include_str!("../../../web/fonts.css");

/// Where every service serves the faces: [`style_errors`] answers `GET` there.
pub const FONTS_PATH: &str = "/_/fonts/";

/// The faces themselves (web/fonts/, SIL Open Font License, in NOTICE).
const FONTS: &[(&str, &[u8])] = &[
    ("inter.woff2", include_bytes!("../../../web/fonts/inter.woff2")),
    ("space-grotesk.woff2", include_bytes!("../../../web/fonts/space-grotesk.woff2")),
    ("jetbrains-mono.woff2", include_bytes!("../../../web/fonts/jetbrains-mono.woff2")),
];

/// The answer for a font, `name` being the part after [`FONTS_PATH`] (`inter.woff2`): the file, cached for a year
/// (they change only with a release, and a changed face can take a new name), or None for any other name.
pub fn font_response(name: &str) -> Option<Response> {
    let (_, bytes) = FONTS.iter().find(|(n, _)| *n == name)?;
    Some(
        (
            [
                (header::CONTENT_TYPE, "font/woff2"),
                (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            ],
            *bytes,
        )
            .into_response(),
    )
}

/// The font a request asks for, when it's a `GET` or `HEAD` of [`FONTS_PATH`]`<name>`: Some(the answer, a 404 for
/// a name that isn't one of the faces).
pub fn serve_font(method: &axum::http::Method, path: &str) -> Option<Response> {
    let name = path.strip_prefix(FONTS_PATH)?;
    if method != axum::http::Method::GET && method != axum::http::Method::HEAD {
        return None;
    }
    Some(font_response(name).unwrap_or_else(|| error_response(StatusCode::NOT_FOUND, "")))
}

/// Font names that are the system's own (or its stand-ins): a page that names one renders in whatever the machine
/// has (a Linux default in CI's screenshots) instead of Fleetlayer's faces. [`check_page`] refuses them.
pub const SYSTEM_FONTS: &[&str] = &[
    "system-ui",
    "-apple-system",
    "BlinkMacSystemFont",
    "ui-sans-serif",
    "ui-serif",
    "ui-monospace",
    "ui-rounded",
    "SFMono",
    "SF Mono",
    "SF Pro",
    "Segoe UI",
    "Roboto",
    "Helvetica",
    "Arial",
    "Menlo",
    "Monaco",
    "Consolas",
    "Liberation Mono",
    "Courier",
];

/// The first system font (from [`SYSTEM_FONTS`]) that a `font-family`, `font` or `--font-…` declaration names in
/// `text` (a page, a stylesheet, an SVG's `font-family="…"`), if any. A family counts when its name starts with one
/// of them (`SFMono-Regular`, `Helvetica Neue`), in any case.
pub fn system_font_in(text: &str) -> Option<&'static str> {
    for (i, _) in text.match_indices("font") {
        let rest = &text[i..];
        let Some(start) = rest.find([':', '=']) else { continue };
        // `font-family:`, `font:`, `--font-mono:`, `font-family="`: the property's name is short and has no space.
        if rest[..start].len() > 16 || rest[..start].contains(char::is_whitespace) {
            continue;
        }
        let value = &rest[start + 1..];
        let end = value.find([';', '}', '>', '\n', '<']).unwrap_or(value.len());
        let lower = value[..end].to_ascii_lowercase();
        for family in lower.split(',') {
            // The `font` shorthand puts the size before the first family (`400 15px/1.5 arial`).
            let family = family.trim().trim_matches(|c| c == '"' || c == '\'' || c == '\\').trim();
            if let Some(f) = SYSTEM_FONTS.iter().find(|f| {
                let f = f.to_ascii_lowercase();
                family.starts_with(&f) || family.contains(&format!(" {f}")) || family.contains(&format!("/{f}"))
            }) {
                return Some(f);
            }
        }
    }
    None
}

/// What every page's `<head>` starts with: charset, viewport, `color-scheme`, and [`HEAD_STYLE`].
pub const HEAD: &str = concat!(
    "<meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">",
    "<meta name=\"color-scheme\" content=\"light dark\">",
    "<style>html{background:#f8f9fb;background:oklch(98.5% 0.004 250);color:#1d2430}",
    "@media (prefers-color-scheme:dark){html{background:#101318;background:oklch(17.5% 0.012 260);color:#eef0f3}}</style>"
);

fn csp_hash(s: &str) -> String {
    format!("'sha256-{}'", base64::engine::general_purpose::STANDARD.encode(Sha256::digest(s.as_bytes())))
}

/// The CSP sources that allow this crate's inline styles: [`HEAD_STYLE`]'s hash and [`CSS`]'s. Add them to a
/// `style-src` that doesn't say `'unsafe-inline'` (where it does, a hash would switch that off).
pub static STYLE_SRC: LazyLock<String> = LazyLock::new(|| format!("{} {}", csp_hash(HEAD_STYLE), csp_hash(CSS)));

/// The policy for a page this crate writes and nothing else serves: its inline styles, links and forms back to the
/// same site, never framed.
pub static PAGE_CSP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "default-src 'none'; style-src {}; img-src data:; font-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        *STYLE_SRC
    )
});

/// The Fleetlayer mark (a light tile, the cells lit as an F), inline: these pages load nothing.
pub const MARK: &str = "<svg viewBox=\"0 0 1024 1024\" aria-hidden=\"true\">\
<rect width=\"1024\" height=\"1024\" rx=\"224\" fill=\"#f6f7fa\"/><g fill=\"#2f5fe0\">\
<rect x=\"200\" y=\"200\" width=\"176\" height=\"176\" rx=\"40\"/><rect x=\"424\" y=\"200\" width=\"176\" height=\"176\" rx=\"40\"/>\
<rect x=\"648\" y=\"200\" width=\"176\" height=\"176\" rx=\"40\"/><rect x=\"200\" y=\"424\" width=\"176\" height=\"176\" rx=\"40\"/>\
<rect x=\"424\" y=\"424\" width=\"176\" height=\"176\" rx=\"40\"/><rect x=\"200\" y=\"648\" width=\"176\" height=\"176\" rx=\"40\"/>\
</g><g fill=\"#cfdcfa\"><rect x=\"648\" y=\"424\" width=\"176\" height=\"176\" rx=\"40\"/>\
<rect x=\"424\" y=\"648\" width=\"176\" height=\"176\" rx=\"40\"/><rect x=\"648\" y=\"648\" width=\"176\" height=\"176\" rx=\"40\"/>\
</g></svg>";

/// HTML-escape text for an element or an attribute.
/// A 1Password reveal as one sentence and its reason set apart, the same on the dashboard's card and the sign-in
/// service's passkey page, so the touch that approves always follows the words the card showed (hosted audit, 9 Dec
/// 2026). `lead` is HTML ("<who> wants", "It wants"); the rest is escaped here.
pub fn reveal_words(
    lead: &str,
    items: &[String],
    command: Option<&str>,
    dir: Option<&str>,
    why: Option<&str>,
) -> String {
    let items = items.iter().map(|i| format!("<strong>{}</strong>", esc(i))).collect::<Vec<_>>().join(", ");
    let what = match (command, dir) {
        (Some(c), Some(d)) => format!(" to run <code>{}</code> in <span class=\"addr\">{}</span>", esc(c), esc(d)),
        (Some(c), None) => format!(" to run <code>{}</code>", esc(c)),
        _ => String::new(),
    };
    let why = why.map(|w| format!("<p class=\"why\">{}</p>", esc(w))).unwrap_or_default();
    format!("<p class=\"ask-plain\">{lead} {items} from 1Password{what}.</p>{why}")
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// What a message on a page is. Each has its look in web/fleetlayer.css (`.notice.is-ok` and the rest) and its role
/// for screen readers: errors and warnings interrupt (`alert`), successes and information wait (`status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It worked: green.
    Success,
    /// Something to know: blue.
    Info,
    /// It worked, or will, but something needs a look: amber.
    Warning,
    /// It didn't happen: red.
    Error,
}

/// The classes that name a notice's kind, one per [`Kind`].
pub const KIND_CLASSES: [&str; 4] = ["is-ok", "is-info", "is-warn", "is-bad"];

impl Kind {
    /// The class beside `notice`.
    pub fn class(self) -> &'static str {
        match self {
            Kind::Success => "is-ok",
            Kind::Info => "is-info",
            Kind::Warning => "is-warn",
            Kind::Error => "is-bad",
        }
    }

    /// The ARIA role.
    pub fn role(self) -> &'static str {
        match self {
            Kind::Success | Kind::Info => "status",
            Kind::Warning | Kind::Error => "alert",
        }
    }
}

/// A notice of its kind around `body_html`, which the caller has escaped.
pub fn notice(kind: Kind, body_html: &str) -> String {
    format!(r#"<div class="notice {}" role="{}">{body_html}</div>"#, kind.class(), kind.role())
}

/// The line a page's script fills in after a request (`#msg`), and `showMessage(kind, text)`, the only way to fill
/// it: `kind` is `'success'`, `'info'`, `'warning'` or `'error'`, and anything else throws, so a script can't leave a
/// message without a kind. An empty `text` hides the line. Put it where the message goes, before the script that
/// uses it. `showMessageAfter(kind, text, go)` says it on the page `go` leads to (a reload, by default), for a change
/// a page shows by loading again: the list changes and a line says what changed, never a silent reload (sc-12723).
pub const MESSAGE_SLOT: &str = "<p id=\"msg\" data-message aria-live=\"polite\" hidden></p><script>\
function showMessageAfter(kind, text, go) {\
  try { sessionStorage.setItem('fleetlayer-message', JSON.stringify([kind, text])); } catch (e) {}\
  if (go) location.href = go; else location.reload();\
}\
function showMessage(kind, text) {\
  const c = {success: 'is-ok', info: 'is-info', warning: 'is-warn', error: 'is-bad'}[kind];\
  if (!c) throw new Error('showMessage: the kind is success, info, warning or error, not ' + kind);\
  const m = document.getElementById('msg');\
  m.className = 'notice ' + c;\
  m.setAttribute('role', kind === 'success' || kind === 'info' ? 'status' : 'alert');\
  m.textContent = text;\
  m.hidden = !text;\
}\
try {\
  const left = sessionStorage.getItem('fleetlayer-message');\
  if (left) { sessionStorage.removeItem('fleetlayer-message'); const [k, t] = JSON.parse(left); showMessage(k, t); }\
} catch (e) {}</script>";

/// Why `html` has a message with no kind: a notice without one of [`KIND_CLASSES`], an `alert` that's good news, a
/// `#msg` not made with [`MESSAGE_SLOT`], or a script writing `#msg`'s text itself.
fn kindless_message(html: &str) -> Option<String> {
    for tag in html.split('<').skip(1).filter_map(|t| t.split_once('>').map(|(t, _)| t)) {
        if !tag.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let attr = |name: &str| {
            let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
            tag[at..].split('"').next()
        };
        let classes: Vec<&str> = attr("class").map(|c| c.split_whitespace().collect()).unwrap_or_default();
        let kinds = classes.iter().filter(|c| KIND_CLASSES.contains(c)).count();
        if classes.contains(&"notice") && kinds != 1 {
            return Some(format!(
                "a notice that names {kinds} kinds, not one (<{tag}>): use fleetlayer_web::notice(Kind::…)"
            ));
        }
        if attr("role") == Some("alert") && (classes.contains(&"is-ok") || classes.contains(&"is-info")) {
            return Some(format!("good news in an alert (<{tag}>): a success or information is role=\"status\""));
        }
        if attr("id") == Some("msg") && !tag.contains(" data-message") {
            return Some(format!(
                "a #msg with no kind (<{tag}>): use fleetlayer_web::MESSAGE_SLOT and showMessage(kind, text)"
            ));
        }
    }
    let direct = ["getElementById('msg').textContent", "getElementById(\"msg\").textContent", "$('msg').textContent"];
    direct.iter().find(|d| html.contains(*d)).map(|d| {
        format!("a script writes #msg's text itself ({d}): call showMessage(kind, text), which names the kind")
    })
}

/// Why `html` would show the browser's own select control (Nathan, 8 Dec 2026: no default HTML selects in any of his
/// products): a `<select>` without the class `input` (which web/select.css styles and web/select.js enhances), or a
/// page with a `<select>` that doesn't load [`SELECT_SCRIPT`]. A fragment (no `<head>`) is checked only for the class:
/// its page brings the script.
pub fn bare_select(html: &str) -> Option<String> {
    let mut any = false;
    for (i, _) in html.match_indices("<select") {
        // In backticks it's prose: web/select.css's own comment, inline in a page, names the element.
        if html[..i].ends_with('`') {
            continue;
        }
        let tag = &html[i..];
        let tag = &tag[..tag.find('>').map_or(tag.len(), |e| e + 1)];
        if !tag[7..].starts_with([' ', '>', '\n', '\t']) {
            continue;
        }
        any = true;
        let classes = tag.split_once(" class=\"").and_then(|(_, c)| c.split_once('"')).map(|(c, _)| c).unwrap_or("");
        if !classes.split_whitespace().any(|c| c == "input") {
            return Some(format!(
                "a select without the class \"input\" ({tag}): it would show the browser's own control. Give it                  class=\"input\" (web/select.css, web/select.js)"
            ));
        }
    }
    // The script's tag, not just its address: an inline copy of web/select.css names the address in a comment.
    if any && html.contains("</head>") && !html.contains(&format!("src=\"{SELECT_PATH}")) {
        return Some(format!(
            "a page with a select that doesn't load the select's script: put fleetlayer_web::SELECT_SCRIPT ({SELECT_PATH}) in its <head>"
        ));
    }
    None
}

/// A status mark at the top of a pane's card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// Something isn't where it was asked for (a 404).
    Missing,
    /// Not allowed, or not signed in.
    Locked,
    /// Something went wrong.
    Problem,
    /// Information.
    Info,
}

impl Mark {
    fn html(self) -> &'static str {
        match self {
            Mark::Missing => {
                "<div class=\"pane-mark\"><svg class=\"i\" viewBox=\"0 0 24 24\"><circle cx=\"11\" cy=\"11\" r=\"6\"/><path d=\"M20 20l-4.5-4.5\"/></svg></div>"
            }
            Mark::Locked => {
                "<div class=\"pane-mark is-bad\"><svg class=\"i\" viewBox=\"0 0 24 24\"><rect x=\"5\" y=\"11\" width=\"14\" height=\"9\" rx=\"2\"/><path d=\"M8.5 11V8a3.5 3.5 0 0 1 7 0v3\"/></svg></div>"
            }
            Mark::Problem => {
                "<div class=\"pane-mark is-warn\"><svg class=\"i\" viewBox=\"0 0 24 24\"><path d=\"M12 4l9 16H3z\"/><path d=\"M12 10v4M12 17h.01\"/></svg></div>"
            }
            Mark::Info => {
                "<div class=\"pane-mark\"><svg class=\"i\" viewBox=\"0 0 24 24\"><circle cx=\"12\" cy=\"12\" r=\"9\"/><path d=\"M12 11v5M12 8h.01\"/></svg></div>"
            }
        }
    }
}

/// A whole page: [`HEAD`], the title, `extra_head` (a meta refresh), [`CSS`], and `body` in a `<body class="pane-body">`.
fn document(title: &str, extra_head: &str, body: &str) -> String {
    // Its prose's quotes curled, as every page of Fleetlayer's own draws them (sc-13341).
    typeset_html(&format!(
        "<!doctype html><html lang=\"en\"><head>{HEAD}<meta name=\"robots\" content=\"noindex\">{extra_head}\
         <title>{}</title><style>{CSS}</style></head><body class=\"pane-body\"><main class=\"pane\">\
         <a class=\"pane-brand\" href=\"/\">{MARK}<span>Fleetlayer</span></a>{body}</main></body></html>",
        esc(title)
    ))
}

/// A page with one centred card: a mark, a heading, then `body_html` (paragraphs, a `.pane-actions` with `.btn`
/// links), which the caller has escaped. `title` is the browser tab's.
pub fn pane_page(title: &str, mark: Option<Mark>, heading: &str, body_html: &str) -> String {
    document(
        title,
        "",
        &format!(
            "<section class=\"pane-card\">{}<h1>{}</h1>{body_html}</section>",
            mark.map(Mark::html).unwrap_or(""),
            esc(heading)
        ),
    )
}

/// [`pane_page`] as a response: the status, `no-store`, and [`PAGE_CSP`].
pub fn pane_response(status: StatusCode, title: &str, mark: Option<Mark>, heading: &str, body_html: &str) -> Response {
    let mut res = (status, axum::response::Html(pane_page(title, mark, heading, body_html))).into_response();
    own_page_headers(res.headers_mut());
    res
}

fn own_page_headers(h: &mut HeaderMap) {
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&PAGE_CSP).expect("a header value"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
}

/// Where a [`continue_page`] is taking the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hop {
    /// Back from the sign-in service, signed in.
    SignIn,
    /// On to the sign-in service to sign out there too.
    SignOut,
    /// Round once more so the browser sends the session cookie.
    Continue,
}

/// A page that moves the browser on to `url`, for the places a redirect doesn't work: after the sign-in callback (a
/// `SameSite=Strict` session cookie isn't sent with a redirect that's still the issuer's cross-site navigation), when
/// signing out (a form's `form-action 'self'` stops a redirect to the sign-in service), and a step back from the
/// sign-in service. A meta refresh moves on at once; a quiet spinner shows meanwhile, and a button to go on by hand
/// appears only if the browser is still here a couple of seconds later. No script: it works under any policy that
/// allows [`STYLE_SRC`]. `service` names where the person is going ("Pages", "the AI auth hub"), in the tab title.
pub fn continue_page(url: &str, hop: Hop, service: &str) -> String {
    let (doing, button) = match hop {
        Hop::SignIn => ("Signing you in…", "Continue"),
        Hop::SignOut => ("Signing you out…", "Continue signing out"),
        Hop::Continue => ("One moment…", "Continue"),
    };
    let title = format!("{} · {service}", doing.trim_end_matches('…'));
    document(
        &title,
        &format!("<meta http-equiv=\"refresh\" content=\"0;url={}\">", esc(url)),
        &format!(
            "<section class=\"pane-card is-hop\" aria-live=\"polite\"><div class=\"pane-hop\">\
             <span class=\"spinner\" role=\"status\" aria-label=\"Loading\"></span><h1>{doing}</h1></div>\
             <div class=\"pane-later\"><p>This is taking longer than it should.</p>\
             <a class=\"btn btn-primary btn-block\" href=\"{}\">{button}</a></div></section>",
            esc(url)
        ),
    )
}

/// What an error page says for a status: a heading and a sentence.
fn wording(status: StatusCode) -> (Mark, &'static str, &'static str) {
    match status.as_u16() {
        400 | 422 => (
            Mark::Problem,
            "That didn't work",
            "Something in the address or the form wasn't right. Go back and try again.",
        ),
        401 => (Mark::Locked, "Sign in first", "You need to be signed in to open this page."),
        403 => (Mark::Locked, "You can't open this", "Your account doesn't have access to this page."),
        404 | 410 => (
            Mark::Missing,
            "Nothing here",
            "There's no page at this address. It may have moved, or the link may be wrong.",
        ),
        405 => (Mark::Problem, "Not like that", "This address doesn't open in a browser this way."),
        408 | 429 => (Mark::Problem, "Too many requests", "Wait a moment and try again."),
        413 => (Mark::Problem, "That's too big", "What you sent is larger than this page takes."),
        502..=504 => (
            Mark::Problem,
            "Not answering right now",
            "This service isn't answering. It may be starting or restarting: try again in a moment.",
        ),
        _ if status.is_server_error() => {
            (Mark::Problem, "Something went wrong", "This service hit a problem. Try again in a moment.")
        }
        _ => (Mark::Problem, "That didn't work", "Go back and try again."),
    }
}

/// A styled page for an error status, with the service's own explanation (`detail`, plain text) under it when
/// there is one.
pub fn error_page(status: StatusCode, detail: &str) -> String {
    let (mark, heading, sentence) = wording(status);
    let detail = detail.trim();
    let detail = if detail.is_empty() {
        String::new()
    } else {
        let cut: String = detail.chars().take(400).collect();
        format!("<p class=\"why\">{}</p>", esc(&cut))
    };
    let title = format!("{heading} · Fleetlayer");
    pane_page(
        &title,
        Some(mark),
        heading,
        &format!(
            "<p>{sentence}</p>{detail}<div class=\"pane-actions\"><a class=\"btn btn-block\" href=\"/\">Go to the start</a></div>"
        ),
    )
}

/// [`error_page`] as a response, with [`PAGE_CSP`].
pub fn error_response(status: StatusCode, detail: &str) -> Response {
    let mut res = (status, axum::response::Html(error_page(status, detail))).into_response();
    own_page_headers(res.headers_mut());
    res
}

/// Whether a request is a browser opening a page (a link, the address bar, a form): `Sec-Fetch-Mode: navigate`, or
/// with no fetch metadata (an older browser, a proxy that drops it) an `Accept` that asks for HTML.
pub fn is_navigation(h: &HeaderMap) -> bool {
    match h.get("sec-fetch-mode") {
        Some(v) => v.as_bytes() == b"navigate",
        None => h.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.contains("text/html")),
    }
}

/// A layer (`axum::middleware::from_fn(style_errors)`) that puts a styled [`error_page`] in place of an error
/// response whose body is plain text or empty, when a browser navigated there: axum's own rejections ("Missing
/// request header", "Failed to deserialize form"), a bare `StatusCode`, a handler's short text. JSON, HTML and
/// anything else keeps its body, and so does every response to a script or an API client. The headers the service
/// set (cookies, redirects' targets, cache rules) stay; the policy becomes [`PAGE_CSP`], since the body is now this
/// crate's.
///
/// It also serves Fleetlayer's faces at [`FONTS_PATH`] ([`serve_font`]) and the select's script at [`SELECT_PATH`], so
/// every service with the layer has them.
pub async fn style_errors(req: Request, next: Next) -> Response {
    if let Some(res) = serve_font(req.method(), req.uri().path()) {
        return res;
    }
    if let Some(res) = serve_select(req.method(), req.uri().path()) {
        return res;
    }
    let navigation = is_navigation(req.headers()) && req.method() != axum::http::Method::HEAD;
    restyle(navigation, next.run(req).await).await
}

/// What [`style_errors`] does to one response, for a service that can't use it as a layer on everything (the
/// gateway, which must pass its backends' answers through as they are): `navigation` is [`is_navigation`] of the
/// request (and not a HEAD).
pub async fn restyle(navigation: bool, res: Response) -> Response {
    if !navigation || !(res.status().is_client_error() || res.status().is_server_error()) {
        return res;
    }
    let plain = match res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
        None => true,
        Some(t) => t.starts_with("text/plain"),
    };
    if !plain {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let detail = axum::body::to_bytes(body, 8 * 1024)
        .await
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let html = error_page(parts.status, &detail);
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    own_page_headers(&mut parts.headers);
    Response::from_parts(parts, Body::from(html))
}

/// For tests across the services: whether `html` is a whole page that can't paint unstyled or flash white in dark
/// mode. Its `<head>` declares `color-scheme`, sets a background before anything loads, and brings Fleetlayer's
/// look (inline, or the service's stylesheet when `stylesheet` names it). And it names no system font
/// ([`SYSTEM_FONTS`]): text is in Fleetlayer's own faces, on every machine. And every message on it names its kind
/// ([`Kind`]). And it shows no browser select control ([`bare_select`]). The reason when it isn't.
pub fn check_page(html: &str, stylesheet: Option<&str>) -> Result<(), String> {
    if let Some(why) = kindless_message(html) {
        return Err(why);
    }
    if let Some(why) = bare_select(html) {
        return Err(why);
    }
    if let Some(f) = system_font_in(html) {
        return Err(format!(
            "names the system font {f:?}: use var(--font-sans) or var(--font-mono) (Inter, JetBrains Mono)"
        ));
    }
    let Some(head_end) = html.find("</head>") else { return Err("no </head>".into()) };
    let head = &html[..head_end];
    if !head.contains(r#"<meta name="color-scheme" content="light dark">"#) {
        return Err("no color-scheme meta in <head>".into());
    }
    if !head.contains(HEAD_STYLE) {
        return Err("no inline background (fleetlayer_web::HEAD) in <head>".into());
    }
    let styled = head.contains("--color-paper")
        || stylesheet.is_some_and(|s| head.contains(&format!(r#"rel="stylesheet" href="{s}""#)));
    if !styled {
        return Err("no Fleetlayer stylesheet in <head>".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;
    use tower::ServiceExt;

    #[test]
    fn head_style_is_heads() {
        assert!(HEAD.contains(&format!("<style>{HEAD_STYLE}</style>")));
        assert!(STYLE_SRC.starts_with("'sha256-") && STYLE_SRC.matches("'sha256-").count() == 2);
        // The hash a browser checks is over the element's exact text.
        assert_eq!(csp_hash("a"), "'sha256-ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs='");
    }

    #[test]
    fn every_page_is_styled_from_the_first_paint() {
        for html in [
            pane_page("T", Some(Mark::Info), "H", "<p>x</p>"),
            continue_page("/x", Hop::SignIn, "Pages"),
            error_page(StatusCode::NOT_FOUND, ""),
        ] {
            check_page(&html, None).unwrap();
            assert!(html.contains(&format!("<style>{CSS}</style>")));
        }
        assert!(check_page("<!doctype html><head><title>x</title></head>", None).is_err());
    }

    #[test]
    fn every_message_names_its_kind() {
        let page = |body: &str| pane_page("T", None, "H", body);
        // A success renders as one, an error as one.
        let ok = notice(Kind::Success, "Recorded 6.");
        assert_eq!(ok, r#"<div class="notice is-ok" role="status">Recorded 6.</div>"#);
        let bad = notice(Kind::Error, "That didn't work.");
        assert_eq!(bad, r#"<div class="notice is-bad" role="alert">That didn't work.</div>"#);
        for good in [ok.as_str(), bad.as_str(), &notice(Kind::Info, "x"), &notice(Kind::Warning, "x"), MESSAGE_SLOT] {
            check_page(&page(good), None).unwrap_or_else(|e| panic!("{good}: {e}"));
        }
        // Each kind's look is in the shared stylesheet, and the slot has none until a kind is named.
        for k in [Kind::Success, Kind::Info, Kind::Warning, Kind::Error] {
            assert!(CSS.contains(&format!(".notice.{} {{", k.class())), "{k:?}");
        }
        assert!(!CSS.contains("#msg"), "no look for #msg itself: showMessage gives it its kind's");
        for js_kind in
            ["success: 'is-ok'", "info: 'is-info'", "warning: 'is-warn'", "error: 'is-bad'", "throw new Error"]
        {
            assert!(MESSAGE_SLOT.contains(js_kind), "{js_kind}");
        }
        for (bad, why) in [
            (r#"<div class="notice" role="note">x</div>"#, "names 0 kinds"),
            (r#"<div class="notice is-ok is-bad">x</div>"#, "names 2 kinds"),
            (r#"<p class="notice is-ok" role="alert">Recorded 6.</p>"#, "good news in an alert"),
            (r#"<p id="msg" role="alert"></p>"#, "a #msg with no kind"),
            (
                &format!("{MESSAGE_SLOT}<script>document.getElementById('msg').textContent = 'Recorded 6.';</script>"),
                "writes #msg's text itself",
            ),
        ] {
            let e = check_page(&page(bad), None).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn system_fonts_are_refused() {
        assert_eq!(system_font_in(CSS), None);
        assert!(CSS.starts_with(FONT_FACES) && FONT_FACES.contains("url(\"/_/fonts/inter.woff2\")"));
        for bad in [
            "body { font-family: system-ui, sans-serif; }",
            "--font-sans: ui-sans-serif, sans-serif;",
            "--font-mono: \"JetBrains Mono\", SFMono-Regular, monospace;",
            "<body style=\"font-family: -apple-system, Segoe UI, sans-serif\">",
            "<text font-family=\"system-ui, sans-serif\">F</text>",
            "p{font:400 15px/1.5 Helvetica Neue}",
        ] {
            assert!(system_font_in(bad).is_some(), "{bad}");
        }
        for good in [
            "--font-sans: \"Inter Variable\", \"Inter\", sans-serif; font-size: 15px",
            "font: 400 var(--text-md) / 1.5 var(--font-sans);",
            "<text font-family=\"Inter, sans-serif\">F</text>",
            "the fonts: system UI and system mono, in prose",
        ] {
            assert_eq!(system_font_in(good), None, "{good}");
        }
        let page = pane_page("T", None, "H", "").replace("</head>", "<style>p{font-family:Menlo}</style></head>");
        assert!(check_page(&page, None).unwrap_err().contains("Menlo"));
    }

    #[test]
    fn the_hop_moves_on_and_keeps_a_way_by_hand() {
        let p = continue_page("https://signin.example/x?a=1&b=\"2\"", Hop::SignOut, "Pages");
        assert!(p.contains(
            r#"<meta http-equiv="refresh" content="0;url=https://signin.example/x?a=1&amp;b=&quot;2&quot;">"#
        ));
        assert!(p.contains("Signing you out…") && p.contains("<title>Signing you out · Pages</title>"));
        assert!(p.contains(r#"class="pane-later""#) && p.contains("Continue signing out</a>"));
        assert!(!p.contains("<script"));
        assert!(continue_page("/", Hop::SignIn, "Fleetlayer").contains("Signing you in…"));
    }

    #[test]
    fn errors_escape_the_detail() {
        let p = error_page(StatusCode::FORBIDDEN, "<b>no</b>");
        assert!(p.contains("You can’t open this") && p.contains("&lt;b&gt;no&lt;/b&gt;"));
    }

    /// Every page this crate writes, printed between `=== <name>.html` lines, to look at in a browser:
    /// `cargo test -p fleetlayer-web gallery -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn gallery() {
        let pages = [
            ("signing-in", continue_page("about:blank", Hop::SignIn, "Fleetlayer")),
            ("signing-out", continue_page("about:blank", Hop::SignOut, "Pages")),
            ("not-found", error_page(StatusCode::NOT_FOUND, "")),
            ("unauthorized", error_page(StatusCode::UNAUTHORIZED, "Missing request header `authorization`")),
            ("forbidden", error_page(StatusCode::FORBIDDEN, "person:sam may not read s1@laptop: deny[0]")),
            ("bad-gateway", error_page(StatusCode::BAD_GATEWAY, "")),
        ];
        for (name, html) in pages {
            println!("=== {name}.html\n{html}");
        }
    }

    fn app() -> Router {
        Router::new()
            .route(
                "/text",
                get(|| async { (StatusCode::UNAUTHORIZED, [(header::SET_COOKIE, "a=b")], "Missing token") }),
            )
            .route("/json", get(|| async { (StatusCode::FORBIDDEN, axum::Json(serde_json_free())) }))
            .route("/ok", get(|| async { "fine" }))
            .route("/_/fonts/{name}", get(|| async { "the service's own" }))
            .layer(axum::middleware::from_fn(style_errors))
    }

    fn serde_json_free() -> std::collections::BTreeMap<&'static str, &'static str> {
        [("error", "no")].into()
    }

    async fn go(path: &str, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
        let mut req = Request::builder().uri(path);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = app().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let (p, b) = res.into_parts();
        (p.status, p.headers, String::from_utf8(axum::body::to_bytes(b, usize::MAX).await.unwrap().to_vec()).unwrap())
    }

    const NAV: &[(&str, &str)] = &[("sec-fetch-mode", "navigate"), ("accept", "text/html,*/*")];

    #[tokio::test]
    async fn browsers_get_a_page_api_clients_keep_their_text() {
        let (s, h, b) = go("/text", NAV).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(h[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
        assert_eq!(h[header::SET_COOKIE], "a=b");
        assert!(h[header::CONTENT_SECURITY_POLICY].to_str().unwrap().contains(STYLE_SRC.as_str()));
        assert!(b.contains("Sign in first") && b.contains("Missing token"));
        check_page(&b, None).unwrap();

        let (_, _, b) = go("/nowhere", &[("accept", "text/html")]).await;
        assert!(b.contains("Nothing here"), "{b}");

        assert_eq!(go("/text", &[("sec-fetch-mode", "cors"), ("accept", "text/html")]).await.2, "Missing token");
        assert_eq!(go("/text", &[]).await.2, "Missing token");
        assert_eq!(go("/json", NAV).await.2, r#"{"error":"no"}"#);
        assert_eq!(go("/ok", NAV).await.2, "fine");
    }

    #[tokio::test]
    async fn every_service_with_the_layer_serves_the_fonts() {
        for name in ["inter.woff2", "space-grotesk.woff2", "jetbrains-mono.woff2"] {
            let res =
                app().oneshot(Request::get(format!("/_/fonts/{name}")).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            assert_eq!(res.headers()[header::CONTENT_TYPE], "font/woff2");
            assert!(res.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("max-age=31536000"));
            let b = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
            assert_eq!(&b[..4], b"wOF2");
        }
        let (s, _, b) = go("/_/fonts/../secret", NAV).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert!(b.contains("Nothing here"));
        assert_eq!(go("/_/fonts/other.woff2", &[]).await.0, StatusCode::NOT_FOUND);
        assert!(PAGE_CSP.contains("font-src 'self'"));
    }

    #[tokio::test]
    async fn every_service_with_the_layer_serves_the_select() {
        let path = SELECT_SCRIPT.split('"').nth(1).unwrap().to_string();
        assert!(path.starts_with("/_/select.js?v=") && SELECT_SCRIPT.ends_with(" defer></script>"));
        let res = app().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert!(res.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/javascript"));
        let b = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&b[..], SELECT_JS.as_bytes());
        assert!(CSS.contains(SELECT_CSS) && SELECT_CSS.contains("select.input"));
        assert_eq!(system_font_in(SELECT_CSS), None);
    }

    #[test]
    fn browser_selects_are_refused() {
        let page =
            |body: &str, head: &str| pane_page("T", None, "H", body).replace("</head>", &format!("{head}</head>"));
        let good = r#"<label class="field"><span class="label">Role</span><select class="input" name="role"><option>a</option></select></label>"#;
        check_page(&page(good, &SELECT_SCRIPT), None).unwrap();
        let e = check_page(&page(good, ""), None).unwrap_err();
        assert!(e.contains("SELECT_SCRIPT"), "{e}");
        // Bare selects, built so scripts/check-selects doesn't take this test for a page.
        let bare = |rest: &str| format!("<{}{rest}", "select");
        for bad in [bare(r#" name="role"></select>"#), bare(r#" class="input-sm"></select>"#), bare(">")] {
            let e = check_page(&page(&bad, &SELECT_SCRIPT), None).unwrap_err();
            assert!(e.contains("class=\"input\""), "{bad}: {e}");
        }
        // A fragment is checked only for the class; a <selected> or <selectmenu> isn't a select.
        assert_eq!(bare_select(good), None);
        assert!(bare_select(&bare(r#" id="b"></select>"#)).is_some());
        assert_eq!(bare_select(&format!("<style>{CSS}</style><p>`{}`</p>", bare(">"))), None, "prose");
        assert_eq!(bare_select("<selected>x</selected>"), None);
    }

    /// A page that loads again after a change says what changed there: the message is kept for the next page and
    /// shown once (sc-12723).
    #[test]
    fn a_message_can_outlive_a_reload() {
        assert!(MESSAGE_SLOT.contains("function showMessageAfter(kind, text, go)"));
        assert!(MESSAGE_SLOT.contains("sessionStorage.removeItem('fleetlayer-message')"), "shown once");
        check_page(&pane_page("T", None, "H", MESSAGE_SLOT), None).unwrap();
    }
}
