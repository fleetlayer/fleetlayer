//! Signing in with a browser key (sc-9994, `docs/browser-keys.md`): a view-only dashboard with no sign-in service lets
//! the plane's owner pair a browser from the Fleetlayer app, and signs that browser in as the person it was paired for.
//!
//! The browser makes an ECDSA P-256 key with WebCrypto that it can't export, keeps it for this origin
//! (`web/browser-key.js`), and shows it as a code ([`code`]). Once the owner's app enrols it with the control plane,
//! the browser signs a single-use challenge and the dashboard sends the signature to the control plane, which answers
//! who it is. The dashboard never holds the key and never decides who it is: the control plane does, with the
//! dashboard's `view` token. Each signed-in browser's key is rechecked at least every minute ([`status`]), and a
//! session lasts 12 hours, after which the browser signs a new challenge.
//!
//! Only a `view_only` dashboard offers this, so a browser key never signs anyone in to a dashboard that can change
//! anything.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::control::Failed;
use crate::model::Source;
use crate::views::esc;
use crate::web::{App, simple};

/// The longest label a browser gives itself, in bytes (the control plane's limit).
const MAX_LABEL: usize = 64;

/// The most requests to the page's own routes per address per minute: a browser waiting to be paired asks every 3
/// seconds (20 a minute).
const PER_MINUTE: u32 = 60;

/// A dashboard that signs browsers in with their keys: its own origin, the one browser keys are paired for.
#[derive(Debug, Clone)]
pub struct Browser {
    pub origin: String,
    /// Requests per address this minute, for [`PER_MINUTE`].
    hits: Arc<std::sync::Mutex<HashMap<IpAddr, (u32, Instant)>>>,
}

impl Browser {
    /// From the dashboard's `base_url`: its origin, as a browser writes it (lowercase, no path, no default port).
    pub fn new(base_url: &str) -> anyhow::Result<Browser> {
        let (scheme, rest) =
            base_url.split_once("://").ok_or_else(|| anyhow::anyhow!("base_url isn't an address: {base_url}"))?;
        let scheme = scheme.to_ascii_lowercase();
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default().to_ascii_lowercase();
        let default = if scheme == "https" { ":443" } else { ":80" };
        let host = host.strip_suffix(default).unwrap_or(&host);
        anyhow::ensure!(!host.is_empty() && !host.contains('@'), "base_url has no host: {base_url}");
        Ok(Browser { origin: format!("{scheme}://{host}"), hits: Arc::default() })
    }

    /// Whether `ip` may make another request this minute.
    fn allow(&self, ip: IpAddr) -> bool {
        let mut hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        if hits.len() > 10_000 {
            hits.retain(|_, (_, at)| at.elapsed() < MINUTE);
        }
        let n = hits.entry(ip).or_insert((0, Instant::now()));
        if n.1.elapsed() >= MINUTE {
            *n = (0, Instant::now());
        }
        n.0 += 1;
        n.0 <= PER_MINUTE
    }
}

const MINUTE: Duration = Duration::from_secs(60);

/// A key's ID, as the control plane names it (`fleetlayer_plane::kid_of`): the first 16 base32 letters of its SHA-256.
pub fn kid_of(public: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for b in Sha256::digest(public) {
        buf = (buf << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 && out.len() < 16 {
            out.push(ALPHABET[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    out
}

/// A key's fingerprint, as the Fleetlayer app shows it: the first 32 hex digits of its SHA-256, in groups of four.
pub fn fingerprint(public: &[u8]) -> String {
    let d = Sha256::digest(public);
    d[..16].chunks(2).map(|c| format!("{:02x}{:02x}", c[0], c[1])).collect::<Vec<_>>().join(" ")
}

/// A browser key as the browser sends it: base64url of the uncompressed P-256 point (65 bytes).
fn public_key(b64: &str) -> Option<Vec<u8>> {
    let k = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(b64).ok()?;
    (k.len() == 65 && k[0] == 4).then_some(k)
}

/// The label a browser gives itself, made safe to show: no control or invisible formatting characters (the control
/// plane refuses those), at most [`MAX_LABEL`] bytes.
fn label(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}')
                && !matches!(c, '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
        })
        .collect();
    let mut out = String::new();
    for c in clean.trim().chars() {
        if out.len() + c.len_utf8() > MAX_LABEL {
            break;
        }
        out.push(c);
    }
    if out.trim().is_empty() { "A browser".into() } else { out.trim().to_string() }
}

/// The text of the code the app scans or pastes: `fleetlayer-browser:1?plane=…&key=…&origin=…&label=…`.
pub fn code(plane: &str, key: &str, origin: &str, label: &str) -> String {
    let enc = |s: &str| form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    format!("fleetlayer-browser:1?plane={}&key={}&origin={}&label={}", enc(plane), enc(key), enc(origin), enc(label))
}

/// The code as a QR code, an inline SVG.
pub fn qr_svg(text: &str) -> String {
    let Ok(qr) = qrcode::QrCode::new(text.as_bytes()) else { return String::new() };
    let svg = qr
        .render::<qrcode::render::svg::Color<'_>>()
        .min_dimensions(232, 232)
        .dark_color(qrcode::render::svg::Color("#000000"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    // Without its XML declaration, to sit inside the page
    let svg = svg.find("<svg").map_or(svg.as_str(), |at| &svg[at..]);
    svg.replacen("<svg", r#"<svg class="pair-qr" role="img" aria-label="The code, as a QR code""#, 1)
}

/// These POSTs are made by the dashboard's own page and nothing else: an `Origin` of the dashboard's, and a JSON
/// body (which a form on another site can't send).
fn from_the_page(browser: &Browser, headers: &HeaderMap) -> bool {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    origin == Some(browser.origin.as_str()) && json
}

/// Where the request came from (through a trusted proxy, its `X-Forwarded-For`).
type Peer = Option<axum::Extension<ConnectInfo<SocketAddr>>>;

/// The checks before each of the page's own routes: browser keys are on, the request is the page's own, and its
/// address hasn't asked too often.
#[allow(clippy::result_large_err, reason = "an axum Response as the error, returned at once, never stored")]
fn gate<'a>(app: &'a App, headers: &HeaderMap, peer: &Peer) -> Result<&'a Browser, Response> {
    let Some(browser) = app.browser.as_ref() else { return Err(StatusCode::NOT_FOUND.into_response()) };
    if !from_the_page(browser, headers) {
        return Err(answer(StatusCode::FORBIDDEN, json!({"error": "only this dashboard's page asks"})));
    }
    let peer = peer.as_ref().map_or(IpAddr::from([0, 0, 0, 0]), |p| p.0.0.ip());
    if !browser.allow(crate::auth::client_ip(peer, headers, &app.trusted_proxies)) {
        return Err(answer(StatusCode::TOO_MANY_REQUESTS, json!({"error": "too many requests: wait a minute"})));
    }
    Ok(browser)
}

fn answer(status: StatusCode, v: Value) -> Response {
    (status, Json(v)).into_response()
}

/// The plane's ID, from the control plane's public record of its root.
async fn plane(app: &App) -> Result<String, String> {
    match &app.source {
        Source::Control(c) => c
            .get("/.well-known/fleetlayer-plane-root")
            .await
            .map_err(|e| e.to_string())?
            .get("plane")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| "the fleet key doesn't name a control plane".to_string()),
        Source::Demo(_) => Ok(DEMO_PLANE.into()),
    }
}

const DEMO_PLANE: &str = "fp_demodemodemodemodemodemode";
/// The demo's browser key, so its pairing page is the same on every run: the test vector's (`docs/browser-keys.md`),
/// in two halves so secret scanners don't take a public key for a token.
const DEMO_KEY: &str =
    concat!("BM4NSUEPcqvdXqYZl0hPk_t8PyYmSVJjjjFJh0avbrmwea", "-DkGxwP6SFy1G8Q0Kxw2GVG8pm9O8H2QNr8SRfhbk");

#[derive(Deserialize)]
pub struct PairQuery {
    next: Option<String>,
}

/// `GET /_/browser`: sign this browser in with its key, or pair it first. The page's script does the work; the demo
/// shows a made-up code.
pub async fn page(State(app): State<Arc<App>>, axum::extract::Query(q): axum::extract::Query<PairQuery>) -> Response {
    let next = crate::web::safe_next(q.next.as_deref());
    let demo = matches!(app.source, Source::Demo(_));
    let Some(browser) = app.browser.as_ref().filter(|_| !demo).cloned().or_else(|| {
        demo.then(|| Browser::new(app.base_url.as_deref().unwrap_or("http://127.0.0.1:7690")).ok()).flatten()
    }) else {
        return simple(StatusCode::NOT_FOUND, "Not here", "<p>This dashboard doesn't sign browsers in with keys.</p>");
    };
    let (svg, fp, text) = if demo {
        let key = public_key(DEMO_KEY).unwrap_or_default();
        let text = code(DEMO_PLANE, DEMO_KEY, &browser.origin, "Chrome on Mac");
        (qr_svg(&text), fingerprint(&key), text)
    } else {
        (String::new(), String::new(), String::new())
    };
    let body = format!(
        r#"<div id="browser-key" class="pair" data-next="{next}"{demo}>
<p class="hint" id="pair-status" role="status">{status}</p>
<button class="btn btn-primary btn-block" type="button" id="pair-again" hidden>Sign in with this browser</button>
<div class="pair-code" id="pair-code"{hidden}>
<p>Pair this browser from the Fleetlayer app: open this control plane there, then <b>Settings</b>, <b>Recovery kit</b>, <b>Browsers</b>, <b>Pair a browser</b>, and scan this code. On the phone itself, copy the code and paste it there.</p>
<div class="pair-qr-box" id="pair-qr">{svg}</div>
<p class="pair-fp">Fingerprint <span class="mono" id="pair-fp">{fp}</span></p>
<p class="hint">The app shows the same fingerprint. Pair only if they match.</p>
<input type="hidden" id="pair-text" value="{text}">
<button class="btn btn-primary btn-block" type="button" id="pair-copy">Copy code</button>
<button class="btn btn-ghost btn-block" type="button" id="pair-new">Make a new key for this browser</button>
</div>
<noscript><p class="field-error">Signing in with this browser needs JavaScript.</p></noscript>
</div><script src="/_/assets/browser-key.js" defer></script>"#,
        next = esc(&next),
        demo = if demo { r#" data-demo="1""# } else { "" },
        status = if demo { "Waiting for the app to pair this browser." } else { "Checking this browser's key." },
        hidden = if demo { "" } else { " hidden" },
        text = esc(&text),
        fp = esc(&fp),
    );
    simple(StatusCode::OK, "Sign in with this browser", &body)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeRequest {
    key: String,
    label: String,
}

/// `POST /_/browser/code` `{key, label}` (the page's own): `{code, fingerprint, svg}` for the app to scan.
pub async fn code_for(
    State(app): State<Arc<App>>,
    peer: Peer,
    headers: HeaderMap,
    Json(r): Json<CodeRequest>,
) -> Response {
    let browser = match gate(&app, &headers, &peer) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(key) = public_key(&r.key) else {
        return answer(StatusCode::BAD_REQUEST, json!({"error": "a browser key is a P-256 point"}));
    };
    let plane = match plane(&app).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("reading the control plane's ID for a browser's code: {e}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "the control plane can't be reached"}));
        }
    };
    let text = code(&plane, &r.key, &browser.origin, &label(&r.label));
    answer(StatusCode::OK, json!({"code": text, "fingerprint": fingerprint(&key), "svg": qr_svg(&text)}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    key: String,
}

/// `POST /_/browser/challenge` `{key}` (the page's own): `{challenge, plane, origin, kid}` to sign, or 403 while the
/// key isn't paired (or can't sign in any more).
pub async fn challenge(
    State(app): State<Arc<App>>,
    peer: Peer,
    headers: HeaderMap,
    Json(r): Json<ChallengeRequest>,
) -> Response {
    let browser = match gate(&app, &headers, &peer) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(key) = public_key(&r.key) else {
        return answer(StatusCode::BAD_REQUEST, json!({"error": "a browser key is a P-256 point"}));
    };
    let Source::Control(c) = &app.source else { return StatusCode::NOT_FOUND.into_response() };
    let kid = kid_of(&key);
    match c.post_for("/v1/browser_keys/challenge", &json!({"kid": kid}), None).await {
        Ok(v) => answer(
            StatusCode::OK,
            json!({"challenge": v["challenge"], "plane": v["plane"], "origin": browser.origin, "kid": kid}),
        ),
        Err(Failed::Refused(_) | Failed::Unauthorized(_) | Failed::Missing(_)) => {
            answer(StatusCode::FORBIDDEN, json!({"paired": false}))
        }
        Err(Failed::Down(e)) => {
            tracing::warn!("asking for a browser key challenge: {e}");
            answer(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "the control plane can't be reached"}))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyRequest {
    key: String,
    challenge: String,
    sig: String,
}

/// `POST /_/browser/verify` `{key, challenge, sig}` (the page's own): signs the browser in when the control plane
/// accepts the signature, for the dashboard's own origin (never one the browser names).
pub async fn verify(
    State(app): State<Arc<App>>,
    peer: Peer,
    headers: HeaderMap,
    Json(r): Json<VerifyRequest>,
) -> Response {
    let browser = match gate(&app, &headers, &peer) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(key) = public_key(&r.key) else {
        return answer(StatusCode::BAD_REQUEST, json!({"error": "a browser key is a P-256 point"}));
    };
    let Source::Control(c) = &app.source else { return StatusCode::NOT_FOUND.into_response() };
    let kid = kid_of(&key);
    let body = json!({"kid": kid, "challenge": r.challenge, "origin": browser.origin, "sig": r.sig});
    let v = match c.post_for("/v1/browser_keys/verify", &body, None).await {
        Ok(v) => v,
        Err(Failed::Refused(_) | Failed::Unauthorized(_) | Failed::Missing(_)) => {
            return answer(StatusCode::FORBIDDEN, json!({"signedIn": false}));
        }
        Err(Failed::Down(e)) => {
            tracing::warn!("verifying a browser key's signature: {e}");
            return answer(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "the control plane can't be reached"}));
        }
    };
    let (Some(person), Some(handle)) = (v["person"].as_str(), v["handle"].as_str()) else {
        return answer(StatusCode::BAD_GATEWAY, json!({"error": "the control plane's answer names nobody"}));
    };
    // The tenant the dashboard shows, which every page checks: without it, no session (it would be turned away)
    let Some(tenant) = app.token_tenant().await.filter(|t| !t.is_empty()) else {
        return answer(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "the control plane can't be reached"}));
    };
    let person =
        fleetlayer_oidc::Person { sub: person.into(), tenant, handle: Some(handle.into()), name: None, sid: None };
    tracing::info!(who = %person.sub, kid, "a browser signed in with its key");
    let sid = app.auth.start_browser(person, kid).await;
    (
        StatusCode::OK,
        [(header::SET_COOKIE, crate::auth::cookie(&sid, app.secure_cookies()))],
        Json(json!({"signedIn": true})),
    )
        .into_response()
}

/// Whether browser key `kid` can still sign in, from the control plane (the dashboard's recheck).
pub async fn status(app: &App, kid: &str) -> Result<bool, String> {
    // The demo's made-up person (`demo --browser-keys`)
    if matches!(app.source, Source::Demo(_)) {
        return Ok(kid == "demo");
    }
    if kid.len() != 16 || !kid.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)) {
        return Ok(false);
    }
    let Source::Control(c) = &app.source else { return Ok(false) };
    match c.get(&format!("/v1/browser_keys/{kid}/status")).await {
        Ok(_) => Ok(true),
        Err(Failed::Refused(_) | Failed::Unauthorized(_) | Failed::Missing(_)) => Ok(false),
        Err(Failed::Down(e)) => Err(e),
    }
}

#[cfg(test)]
#[path = "browser_keys_tests.rs"]
mod tests;
