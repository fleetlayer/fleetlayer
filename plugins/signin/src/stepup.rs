//! Passkey step-up for an approval (`docs/plugins/signin.md`, "Confirming a request with a passkey"). Some requests
//! need a fresh passkey from the person approving them, not only a signed-in browser: opening an admin window, for
//! one. The control plane asks for it; this page shows the request, runs a new passkey check (user verification
//! required, a fresh challenge, a passkey of the signed-in person), and tells the control plane over the sign-in
//! token that this person just confirmed this approval. The control plane holds the record (five minutes, single use)
//! and accepts the approval only from that person.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;
use webauthn_rs::prelude::*;

use fleetlayer_secrets::workload as wl;

use crate::store::now_ms;
use crate::web::{App, KEY_ICON, Mark, PASSKEY_JS, bad, esc, page, page_with, random};

const CEREMONY_MS: i64 = 5 * 60_000;
/// Where the Fleetlayer phone app's sign-in sheet comes back to after a step-up (enrolling its approver key).
pub(crate) const APP_RETURN: &str = "ai.fleetlayer.mobile:/stepup";

/// A step-up under way: whose, for which approval, what its page showed, and where to go after.
pub(crate) struct Stepping {
    state: DiscoverableAuthentication,
    person: String,
    tenant: String,
    approval: String,
    /// The fleet as the page named it: its ID and how it was shown.
    fleet: Fleet,
    /// `view_sha` of the request as the page showed it: the passkey confirms that, and only that.
    shown_sha: String,
    /// On an enrolment, the key whose fingerprints the page showed: the passkey says they match, and pins this key.
    key: Option<ShownKey>,
    ret: Option<String>,
    pub(crate) expires: i64,
}

/// An approver key as an enrolment page showed its fingerprints: its ID and its signing key.
#[derive(Clone)]
pub(crate) struct ShownKey {
    id: String,
    sign_key: String,
}

/// What a step-up page showed the person, kept here (never trusted from the browser or the control plane later).
pub(crate) struct Shown {
    person: String,
    tenant: String,
    approval: String,
    fleet: Fleet,
    sha: String,
    key: Option<ShownKey>,
    pub(crate) expires: i64,
}

/// The fleet a page is about, as the person's membership names it: its tenant ID and its name.
#[derive(Clone)]
pub(crate) struct Fleet {
    pub id: String,
    pub name: String,
}

impl Fleet {
    /// How the page names it: its name and its ID, so two fleets with one name can be told apart.
    fn label(&self) -> String {
        format!("{} ({})", self.name, self.id)
    }
}

/// An approver key's public halves as a device sent them when signing in (`fleetlayer_approver_sign` and
/// `fleetlayer_approver_read` on `/authorize`), checked: each a P-256 key, base64 of its 65-byte uncompressed form.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NewKeys {
    pub sign: String,
    pub read: String,
}

impl NewKeys {
    /// Both or neither: `Err` when only one came, or either isn't a key.
    pub(crate) fn from(sign: Option<&str>, read: Option<&str>) -> Result<Option<Self>, ()> {
        let key = |k: &str| {
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, k)
                .ok()
                .filter(|b| b.len() == 65 && b[0] == 4)
                .map(|_| k.to_string())
        };
        match (sign.filter(|s| !s.is_empty()), read.filter(|s| !s.is_empty())) {
            (None, None) => Ok(None),
            (Some(s), Some(r)) => match (key(s), key(r)) {
                (Some(sign), Some(read)) if sign != read => Ok(Some(Self { sign, read })),
                _ => Err(()),
            },
            _ => Err(()),
        }
    }

    /// The two fingerprints ("Approves", "Reads"), worked out here from the keys.
    pub(crate) fn prints(&self) -> (String, String) {
        let print = |k: &str| {
            wl::approver_fingerprint(
                &base64::Engine::decode(&base64::engine::general_purpose::STANDARD, k).unwrap_or_default(),
            )
        };
        (print(&self.sign), print(&self.read))
    }
}

/// A device signing in with its approver keys, after the person's passkey on the page that showed their fingerprints
/// ("They match: …"): the device, holding the token the control plane just gave it, enrols the key, and that passkey
/// is the person's step-up and "they match" for it. One passkey for the whole setup (Nathan, 3 Dec 2026). What the
/// app gets: `{id, request, fleet, active, waiting}` (`waiting: "vouch"` while another of their devices must say yes).
pub(crate) async fn enrol_new(
    app: &App,
    tenant: &str,
    person: &str,
    device_token: &str,
    name: &str,
    keys: &NewKeys,
) -> Result<Value, String> {
    let e = app.control.enrol_as_device(device_token, name, &keys.sign, &keys.read).await.map_err(|e| e.to_string())?;
    let (Some(id), Some(request)) = (e["id"].as_str(), e["request"].as_str()) else {
        return Err("the control plane's answer names no key".into());
    };
    let s = app.control.stepup(tenant, person, request).await?;
    if s["confirm"] != "enrol" {
        return Err(format!("request {request} isn't this person's enrolment"));
    }
    // Pinned for the fleet this sign-in is for, never one the control plane's answer names instead.
    let fleet_id = tenant;
    if e["fleet"]["id"].as_str().is_some_and(|f| f != tenant) {
        return Err("the control plane named another fleet for this device's key".into());
    }
    let k = ShownKey { id: id.to_string(), sign_key: keys.sign.clone() };
    let answer = activate(app, tenant, person, request, fleet_id, &k).await?;
    Ok(json!({"id": id, "request": request, "fleet": e["fleet"], "active": answer["enrolled"].is_string(),
        "waiting": answer["waiting"]}))
}

/// The approver key a "Do these match" page showed the fingerprints of: the one key "These match" pins.
pub(crate) struct Matching {
    person: String,
    tenant: String,
    approval: String,
    fleet: Fleet,
    key_id: String,
    sign_key: String,
    /// From a step-up page, before any passkey: it can only say they don't match.
    only_refuses: bool,
    pub(crate) expires: i64,
}

/// At most this many pages' records wait at once, and this many for one person.
const SHOWN_MAX: usize = 10_000;
const SHOWN_PER_PERSON: usize = 20;

/// Whether a request enrols an approver key (the control plane's `approvers::enrols`): only then is its `approverKey`
/// shown, never in place of another request's detail.
fn enrols(v: &Value) -> bool {
    v["verb"] == "enroll" && v["to"].as_str().is_some_and(|t| t.starts_with("approver:"))
}

/// Whether a request reads as it should: an `approverKey` only on an enrolment.
fn coherent(v: &Value) -> bool {
    v.get("approverKey").is_none_or(Value::is_null) || enrols(v)
}

/// Exactly what a page shows of a request: the fleet, then the request.
pub(crate) fn shown(v: &Value, fleet: &Fleet) -> String {
    format!("<table class=\"kv\"><tr><th>Fleet</th><td>{}</td></tr></table>{}", esc(&fleet.label()), describe(v))
}

/// What a page shows of a request, hashed: everything the person reads, as it was rendered.
pub(crate) fn view_sha(v: &Value, fleet: &Fleet) -> String {
    wl::sha256_hex(&shown(v, fleet))
}

/// The fleet `tenant` (a slug or an ID) as the person's membership names it, or None when they're not in it.
pub(crate) async fn fleet(app: &App, person: &str, tenant: &str) -> Result<Option<Fleet>, ()> {
    match app.control.person(person).await {
        // Exactly one membership may answer to the value, by ID or by slug: a membership whose slug is another
        // fleet's ID (or one fleet named twice) is refused, so an approver key is never pinned for a fleet other
        // than the one asked about (sc-9080). Links carry slugs, so slugs stay.
        Ok(Some(p)) => {
            let mut hits = p.tenants.iter().filter(|m| m.tenant == tenant || m.slug == tenant);
            Ok(match (hits.next(), hits.next()) {
                (Some(m), None) => Some(Fleet { id: m.tenant.clone(), name: m.name.clone() }),
                _ => None,
            })
        }
        Ok(None) => Ok(None),
        Err(_) => Err(()),
    }
}

/// An approver key's fingerprint, worked out here from the key the control plane sent (never its own fingerprint).
fn key_print(key: &Value, field: &str) -> Option<String> {
    let b = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, key[field].as_str()?).ok()?;
    Some(wl::approver_fingerprint(&b))
}

/// The `stepup_return_origins` setting, checked: each an `https://` origin (or `http://localhost`), nothing more.
pub fn origins(list: &[String]) -> anyhow::Result<Vec<String>> {
    list.iter()
        .map(|o| {
            let u = Url::parse(o).map_err(|e| anyhow::anyhow!("stepup_return_origins: {o}: {e}"))?;
            anyhow::ensure!(
                u.scheme() == "https" || (u.scheme() == "http" && u.host_str() == Some("localhost")),
                "stepup_return_origins: {o} isn't https"
            );
            anyhow::ensure!(
                u.path() == "/" && u.query().is_none() && u.fragment().is_none(),
                "stepup_return_origins: {o} must be only an origin, such as https://deck.example.com"
            );
            Ok(u.origin().ascii_serialization())
        })
        .collect()
}

/// Where a step-up may send the browser afterwards: a path here, or an address at the issuer's origin, a client's
/// redirect origin or a `stepup_return_origins` entry. Anything else gets the "you can close this tab" page.
pub(crate) fn allowed_return(app: &App, ret: Option<&str>) -> Option<String> {
    let r = ret?.trim();
    if r.starts_with('/') && !r.starts_with("//") && !r.contains('\\') {
        return Some(r.to_string());
    }
    // The Fleetlayer phone app's own address for coming back from the system sign-in sheet: that exact one, never
    // another custom scheme (an open redirect into any app).
    if r == APP_RETURN {
        return Some(r.to_string());
    }
    let u = Url::parse(r).ok()?;
    if !matches!(u.scheme(), "https" | "http") {
        return None;
    }
    let origin = u.origin().ascii_serialization();
    let of = |s: &str| Url::parse(s).ok().map(|u| u.origin().ascii_serialization());
    let ok = of(&app.settings.issuer).as_deref() == Some(origin.as_str())
        || app
            .settings
            .clients
            .iter()
            .flat_map(|c| &c.redirect_uris)
            .any(|r| of(r).as_deref() == Some(origin.as_str()))
        || app.settings.stepup_return_origins.contains(&origin);
    ok.then(|| u.to_string())
}

#[derive(Deserialize)]
pub struct StepupQuery {
    tenant: Option<String>,
    approval: Option<String>,
    #[serde(rename = "return")]
    ret: Option<String>,
}

fn enc(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// How long, in words: `holdMs` of a request (the control plane won't approve longer than the page showed).
fn duration(ms: i64) -> String {
    let mins = (ms + 59_999) / 60_000;
    match mins {
        m if m < 60 => format!("{m} minute{}", if m == 1 { "" } else { "s" }),
        m if m % 60 == 0 => format!("{} hour{}", m / 60, if m == 60 { "" } else { "s" }),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

/// A request's detail with several lines (a proposed change's diff and text), as HTML: line for line in a box that
/// scrolls (`.detail-block`), with the added and removed lines of a diff's hunks marked. Only inside a hunk (from an
/// `@@` line to the next empty line), so a list's "- item" elsewhere isn't shown as removed.
pub fn detail_block(d: &str) -> String {
    let mut out = String::from("<pre class=\"detail-block\">");
    let mut in_hunk = false;
    for line in d.lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if line.is_empty() {
            in_hunk = false;
        }
        let class = match line.chars().next() {
            Some('+') if in_hunk => Some("add"),
            Some('-') if in_hunk => Some("del"),
            _ => None,
        };
        match class {
            Some(c) => out.push_str(&format!("<span class=\"{c}\">{}</span>", esc(line))),
            None => {
                out.push_str(&esc(line));
                out.push('\n');
            }
        }
    }
    out.push_str("</pre>");
    out
}

/// The request's lines, for the page.
fn describe(v: &Value) -> String {
    let field = |k: &str| v[k].as_str().map(esc).unwrap_or_default();
    let hold = v["holdMs"]
        .as_i64()
        .filter(|h| *h > 0)
        .map(|h| format!("<tr><th>For</th><td>{}</td></tr>", duration(h)))
        .unwrap_or_default();
    // A detail of several lines (a proposed change's diff and text) as written, line for line; one line as a sentence.
    let detail = v["detail"]
        .as_str()
        .map(|d| if d.trim_end().contains('\n') { detail_block(d) } else { format!("<p class=\"why\">{}</p>", esc(d)) })
        .unwrap_or_default();
    // An enrolment: the device's key, to compare with what the device itself shows. The fingerprints are worked out
    // here from the keys themselves.
    let key = &v["approverKey"];
    let detail = if key.is_object() && enrols(v) {
        let k = |f: &str| key[f].as_str().map(esc).unwrap_or_default();
        let print = |f: &str| key_print(key, f).unwrap_or_else(|| "(the request doesn't name this key)".into());
        format!(
            "<table class=\"kv\"><tr><th>Device</th><td>{}</td></tr><tr><th>From</th><td>{}</td></tr>\
             <tr><th>Approves</th><td><code>{}</code></td></tr><tr><th>Reads</th><td><code>{}</code></td></tr></table>",
            k("name"),
            k("node"),
            esc(&print("signKey")),
            esc(&print("readKey"))
        )
    } else {
        detail
    };
    format!(
        "<table class=\"kv\"><tr><th>From</th><td>{}</td></tr><tr><th>Asks to</th><td>{}</td></tr><tr><th>On</th><td>{}</td></tr>\
         {hold}</table>{detail}",
        field("from"),
        field("verb"),
        field("to")
    )
}

pub async fn page_for(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<StepupQuery>) -> Response {
    let (Some(tenant), Some(approval)) = (q.tenant.as_deref(), q.approval.as_deref()) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Incomplete link",
            "<p>This link doesn't say which request it's for.</p>",
        );
    };
    let Some(person) = app.signed_in(&headers).await else {
        let mut here = format!("/stepup?tenant={}&approval={}", enc(tenant), enc(approval));
        if let Some(r) = &q.ret {
            here.push_str(&format!("&return={}", enc(r)));
        }
        return Redirect::to(&format!("/login?return={}", enc(&here))).into_response();
    };
    let view = match app.control.approval_view(tenant, approval).await {
        Ok(Some(v)) => v,
        Ok(None) => {
            return page(StatusCode::NOT_FOUND, "No such request", "<p>There's no such request waiting here.</p>");
        }
        Err(e) => {
            tracing::error!("reading approval {approval} in {tenant}: {e:#}");
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach the rest of Fleetlayer right now.</p>",
            );
        }
    };
    if !coherent(&view) {
        return page(
            StatusCode::BAD_GATEWAY,
            "This request doesn't read right",
            "<p>The request names a device's key but doesn't enrol one. Don't confirm it, and tell whoever looks after \
             your fleet.</p>",
        );
    }
    let fleet = match fleet(&app, &person, tenant).await {
        Ok(Some(f)) => f,
        Ok(None) => return page(StatusCode::FORBIDDEN, "Not your fleet", "<p>You're not in that fleet.</p>"),
        Err(()) => {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach Fleetlayer now.</p>",
            );
        }
    };
    if view["status"].as_str() != Some("pending") {
        let status = view["status"].as_str().unwrap_or("closed");
        return page(
            StatusCode::CONFLICT,
            "Already decided",
            &format!("<p>This request was already {}.</p>{}", esc(status), shown(&view, &fleet)),
        );
    }
    let ret = q.ret.as_deref().and_then(|r| allowed_return(&app, Some(r))).unwrap_or_default();
    // An enrolment: the fingerprints are on this page, so the passkey is also the person's "they match" (one step,
    // Nathan, 3 Dec 2026). The key they're worked out from is kept here and is the one the passkey pins.
    let key = if enrols(&view) {
        let k = &view["approverKey"];
        match (k["id"].as_str(), k["signKey"].as_str(), key_print(k, "signKey"), key_print(k, "readKey")) {
            (Some(id), Some(sign_key), Some(_), Some(_)) => {
                Some(ShownKey { id: id.to_string(), sign_key: sign_key.to_string() })
            }
            _ => {
                return page(
                    StatusCode::BAD_GATEWAY,
                    "Can't check this device",
                    "<p>The request doesn't name the device's keys, so there's nothing to compare. Don't enrol it.</p>",
                );
            }
        }
    } else {
        None
    };
    // What this page shows, kept here: the passkey confirms this, and finishing refuses if the request has changed.
    let shown_id = random(16);
    let ticket = random(16);
    let html = shown(&view, &fleet);
    {
        let mut p = app.pending.lock().await;
        p.sweep();
        if p.shown.len() >= SHOWN_MAX
            || p.shown.values().filter(|s| s.person == person).count() >= SHOWN_PER_PERSON
            || p.matching.len() >= SHOWN_MAX
            || p.matching.values().filter(|m| m.person == person).count() >= SHOWN_PER_PERSON
        {
            return page(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", "<p>Too many confirmations are open.</p>");
        }
        // "They don't match" needs no passkey: it refuses the enrolment and removes the key.
        if let Some(k) = &key {
            p.matching.insert(
                ticket.clone(),
                Matching {
                    person: person.clone(),
                    tenant: tenant.to_string(),
                    approval: approval.to_string(),
                    fleet: fleet.clone(),
                    key_id: k.id.clone(),
                    sign_key: k.sign_key.clone(),
                    only_refuses: true,
                    expires: now_ms() + CEREMONY_MS,
                },
            );
        }
        p.shown.insert(
            shown_id.clone(),
            Shown {
                person,
                tenant: tenant.to_string(),
                approval: approval.to_string(),
                sha: wl::sha256_hex(&html),
                fleet,
                key: key.clone(),
                expires: now_ms() + CEREMONY_MS,
            },
        );
    }
    let shown = shown_id;
    let extra = json!({"tenant": tenant, "approval": approval, "return": ret, "shown": shown});
    if key.is_some() {
        let refuse = json!({"tenant": tenant, "approval": approval, "return": ret, "ticket": ticket});
        return page_with(
            StatusCode::OK,
            Some(Mark::Key),
            "Is this your device?",
            &format!(
                "<p>Check both fingerprints are the same as the ones your device shows, character for character.</p>{}\
                 <button id=\"go\" class=\"btn btn-primary btn-block\" data-return=\"{}\">{KEY_ICON}They match: confirm with passkey</button>\
                 <button id=\"no\" class=\"btn btn-block\">They don't match</button>\
                 <p id=\"msg\" role=\"alert\"></p>\
                 <p class=\"hint\">If they don't match, something else asked to act as you: say they don't, and tell \
                 whoever looks after your fleet.</p>\
                 <script>{PASSKEY_JS}\nsignIn('/stepup/start', '/stepup/finish', {});\
                 document.getElementById('no').addEventListener('click', async () => {{\
                   const r = await fetch('/stepup/match', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                     body: JSON.stringify({{...{}, matches: false}})}});\
                   const j = await r.json().catch(() => ({{}}));\
                   if (r.ok && j.redirect) {{ location.href = j.redirect; }}\
                   else {{ document.getElementById('msg').textContent = j.error || 'That didn\\'t work: reload and try again.'; }}\
                 }});</script>",
                html,
                esc(&ret),
                serde_json::to_string(&extra).unwrap_or_default().replace('<', "\\u003c"),
                serde_json::to_string(&refuse).unwrap_or_default().replace('<', "\\u003c")
            ),
        );
    }
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Confirm this request",
        &format!(
            "<p>This request needs your passkey, even though you're signed in.</p>{}\
             <button id=\"go\" class=\"btn btn-primary btn-block\" data-return=\"{}\">{KEY_ICON}Confirm with your passkey</button>\
             <p id=\"msg\" role=\"alert\"></p>\
             <p class=\"hint\">Not something you expected? Close this page: nothing happens without your passkey.</p>\
             <script>{PASSKEY_JS}\nsignIn('/stepup/start', '/stepup/finish', {});</script>",
            html,
            esc(&ret),
            serde_json::to_string(&extra).unwrap_or_default().replace('<', "\\u003c")
        ),
    )
}

#[derive(Deserialize)]
pub struct StartBody {
    tenant: String,
    approval: String,
    /// The page's record of what it showed (`Shown`).
    #[serde(default)]
    shown: String,
    #[serde(rename = "return")]
    ret: Option<String>,
}

pub async fn start(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<StartBody>) -> Response {
    let Some(person) = app.signed_in(&headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in first");
    };
    match app.webauthn.start_discoverable_authentication() {
        Ok((mut options, state)) => {
            options.mediation = None;
            let id = random(16);
            let mut p = app.pending.lock().await;
            p.sweep();
            // Used once: a second try reloads the page.
            let Some(sh) = p
                .shown
                .remove(&b.shown)
                .filter(|s| s.person == person && s.tenant == b.tenant && s.approval == b.approval)
            else {
                return bad(StatusCode::BAD_REQUEST, "this page is too old: reload it and try again");
            };
            if p.stepping.values().filter(|s| s.person == person).count() >= SHOWN_PER_PERSON {
                return bad(StatusCode::TOO_MANY_REQUESTS, "too many confirmations are open: wait a few minutes");
            }
            let (shown_sha, fleet, key) = (sh.sha, sh.fleet, sh.key);
            p.stepping.insert(
                id.clone(),
                Stepping {
                    state,
                    person,
                    tenant: b.tenant,
                    approval: b.approval,
                    fleet,
                    shown_sha,
                    key,
                    ret: b.ret.filter(|r| !r.is_empty()),
                    expires: now_ms() + CEREMONY_MS,
                },
            );
            Json(json!({"id": id, "options": options})).into_response()
        }
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct FinishBody {
    id: String,
    credential: PublicKeyCredential,
}

pub async fn finish(State(app): State<Arc<App>>, headers: HeaderMap, Json(f): Json<FinishBody>) -> Response {
    let Some(st) = app.pending.lock().await.stepping.remove(&f.id) else {
        return bad(StatusCode::BAD_REQUEST, "that took too long; reload the page and try again");
    };
    // The same browser session that started it.
    if app.signed_in(&headers).await.as_deref() != Some(st.person.as_str()) {
        return bad(StatusCode::UNAUTHORIZED, "you're no longer signed in as the person who started this");
    }
    let Ok((user_id, cred_id)) = app.webauthn.identify_discoverable_authentication(&f.credential) else {
        return bad(StatusCode::BAD_REQUEST, "that passkey didn't say whose it is");
    };
    let used;
    {
        let mut people = app.store.people.lock().await;
        // One an invite added waits for the operator's approval before it approves anything: the same rule as every
        // other gate (`People::vouches`, a duplicate credential ID included), sc-9080.
        let id = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(cred_id));
        if !people.vouches(&app.store.dir, &st.person, Some(&id)) {
            return bad(
                StatusCode::FORBIDDEN,
                format!(
                    "this passkey can't approve requests: if it was added through an invite, it waits for the \
                     operator's approval (`fleetlayer-signin passkeys approve --dir <folder> --person {}` on the \
                     sign-in service's machine); or use a passkey you had before",
                    st.person
                ),
            );
        }
        let Some(creds) = people.people.get_mut(&st.person) else {
            return bad(StatusCode::UNAUTHORIZED, "this passkey isn't yours");
        };
        let Some(stored) = creds
            .passkeys
            .iter_mut()
            .find(|k| k.user_id == user_id && AsRef::<[u8]>::as_ref(k.passkey.cred_id()) == cred_id)
        else {
            return bad(StatusCode::UNAUTHORIZED, "this passkey isn't yours: use your own");
        };
        match app.webauthn.finish_discoverable_authentication_v2(&f.credential, st.state, &stored.passkey) {
            Ok(result) => {
                stored.passkey.update_credential(&result);
                stored.last_used_at = Some(now_ms());
            }
            Err(e) => return bad(StatusCode::UNAUTHORIZED, format!("the passkey didn't check out: {e}")),
        }
        used = crate::passkeys::id_of(&stored.passkey);
        if let Err(e) = app.store.save_people(&people) {
            tracing::error!("saving people.json: {e}");
        }
    }
    // This browser's session was just verified by that passkey: an older link's match page needs it fresh.
    if let Some((_, value)) = app.session(&headers).await {
        app.verified_by(&crate::store::sha256_hex(&value), &used).await;
    }
    // The passkey confirms what the page showed: if the request reads differently now, nothing is confirmed.
    match app.control.approval_view(&st.tenant, &st.approval).await {
        Ok(Some(v))
            if coherent(&v)
                && view_sha(&v, &st.fleet) == st.shown_sha
                && st.key.as_ref().is_none_or(|k| {
                    v["approverKey"]["id"].as_str() == Some(k.id.as_str())
                        && v["approverKey"]["signKey"].as_str() == Some(k.sign_key.as_str())
                }) => {}
        Ok(_) => {
            return bad(
                StatusCode::CONFLICT,
                "this request changed since the page showed it, so nothing was confirmed: reload the page to see it now",
            );
        }
        Err(_) => return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now"),
    }
    // A key ID this service pinned already stays pinned to its key: refused before anything is confirmed.
    if let (Some(k), Some(w)) = (&st.key, &app.workload)
        && let Err(why) = w.can_pin_approver(&k.id, &st.fleet.id, &k.sign_key).await
    {
        return bad(StatusCode::CONFLICT, why);
    }
    match app.control.stepup(&st.tenant, &st.person, &st.approval).await {
        Ok(v) => {
            app.control.event(&st.tenant, &st.person, "stepup", None, &format!("approval {}", st.approval)).await;
            // Kept here, with what the page showed: workload tokens for OpenBao's ask-each-time items check it.
            if let Some(w) = &app.workload {
                w.record_stepup(&st.approval, &st.fleet.id, &st.person, &st.shown_sha).await;
            }
            // Enrolling one of their approver keys from a page that showed its fingerprints: this passkey was the
            // person's "they match".
            if v["confirm"] == "enrol"
                && let Some(k) = &st.key
            {
                return enrol(&app, &st.tenant, &st.person, &st.approval, &st.fleet, k, st.ret.as_deref()).await;
            }
            // From a page that didn't (an older link): one more page, to say whether the fingerprints match.
            if v["confirm"] == "enrol" {
                let mut to = format!("/stepup/match?tenant={}&approval={}", enc(&st.tenant), enc(&st.approval));
                if let Some(r) = allowed_return(&app, st.ret.as_deref()) {
                    to.push_str(&format!("&return={}", enc(&r)));
                }
                return Json(json!({"redirect": to})).into_response();
            }
            let to = allowed_return(&app, st.ret.as_deref()).unwrap_or_else(|| "/stepup/done".into());
            Json(json!({"redirect": to})).into_response()
        }
        Err(why) => bad(StatusCode::FORBIDDEN, why),
    }
}

pub async fn done() -> Response {
    page_with(
        StatusCode::OK,
        Some(Mark::Ok),
        "Confirmed",
        "<p>Confirmed with your passkey. You can close this tab.</p>",
    )
}

/// `/stepup/match`: after their passkey on an enrolment, the person compares the fingerprints here with the ones their
/// device shows, and says whether they match. Only "These match" activates the key.
pub async fn match_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<StepupQuery>) -> Response {
    let (Some(tenant), Some(approval)) = (q.tenant.as_deref(), q.approval.as_deref()) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Incomplete link",
            "<p>This link doesn't say which request it's for.</p>",
        );
    };
    let Some(person) = app.signed_in(&headers).await else {
        return Redirect::to("/login").into_response();
    };
    let view = match app.control.approval_view(tenant, approval).await {
        Ok(Some(v)) if v["approverKey"].is_object() && enrols(&v) && v["status"] == "pending" => v,
        Ok(_) => return page(StatusCode::NOT_FOUND, "Nothing to confirm", "<p>There's no enrolment waiting here.</p>"),
        Err(e) => {
            tracing::error!("reading approval {approval} in {tenant}: {e:#}");
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach Fleetlayer now.</p>",
            );
        }
    };
    let key = &view["approverKey"];
    let (Some(key_id), Some(sign_key), Some(_), Some(_)) =
        (key["id"].as_str(), key["signKey"].as_str(), key_print(key, "signKey"), key_print(key, "readKey"))
    else {
        return page(
            StatusCode::BAD_GATEWAY,
            "Can't check this device",
            "<p>The request doesn't name the device's keys, so there's nothing to compare. Don't enrol it.</p>",
        );
    };
    let fleet = match fleet(&app, &person, tenant).await {
        Ok(Some(f)) => f,
        Ok(None) => return page(StatusCode::FORBIDDEN, "Not your fleet", "<p>You're not in that fleet.</p>"),
        Err(()) => {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach Fleetlayer now.</p>",
            );
        }
    };
    let html = shown(&view, &fleet);
    // "These match" pins an approver device, so it needs this person's passkey, used in the last ten minutes and not
    // held; without one the page can only refuse (sc-9080).
    let only_refuses = crate::workload::vouching(&app, &headers, 0).await.is_none_or(|(s, _)| s.person != person);
    // The key whose fingerprints this page shows is the one "These match" pins: kept here, never asked for again.
    let ticket = random(16);
    {
        let mut p = app.pending.lock().await;
        p.sweep();
        if p.matching.len() >= SHOWN_MAX
            || p.matching.values().filter(|m| m.person == person).count() >= SHOWN_PER_PERSON
        {
            return page(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", "<p>Too many confirmations are open.</p>");
        }
        p.matching.insert(
            ticket.clone(),
            Matching {
                person,
                tenant: tenant.to_string(),
                approval: approval.to_string(),
                fleet,
                key_id: key_id.to_string(),
                sign_key: sign_key.to_string(),
                only_refuses,
                expires: now_ms() + CEREMONY_MS,
            },
        );
    }
    let ret = q.ret.as_deref().and_then(|r| allowed_return(&app, Some(r))).unwrap_or_default();
    let body = json!({"tenant": tenant, "approval": approval, "return": ret, "ticket": ticket});
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Do these match your device?",
        &format!(
            "<p>Your device shows two fingerprints. Check both are the same as these, character for character.</p>{}\
             <button class=\"btn btn-primary btn-block\" data-matches=\"true\">These match</button>\
             <button class=\"btn btn-block\" data-matches=\"false\">They don't match</button>\
             <p id=\"msg\" role=\"alert\"></p>\
             <p class=\"hint\">If they don't match, something else asked to act as you: say they don't, and tell \
             whoever looks after your fleet.</p>\
             <script>const body = {};\
             document.querySelectorAll('[data-matches]').forEach(b => b.addEventListener('click', async () => {{\
               const r = await fetch('/stepup/match', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: JSON.stringify({{...body, matches: b.dataset.matches === 'true'}})}});\
               const j = await r.json().catch(() => ({{}}));\
               if (r.ok && j.redirect) {{ location.href = j.redirect; }}\
               else {{ document.getElementById('msg').textContent = j.error || 'That didn\\'t work: reload and try again.'; }}\
             }}));</script>",
            html,
            serde_json::to_string(&body).unwrap_or_default().replace('<', "\\u003c")
        ),
    )
}

#[derive(Deserialize)]
pub struct MatchBody {
    tenant: String,
    approval: String,
    matches: bool,
    /// The page's record of which key it showed (`Matching`).
    #[serde(default)]
    ticket: String,
    #[serde(rename = "return")]
    ret: Option<String>,
}

/// `POST /stepup/match` (JSON, from the page above): tell the control plane whether the fingerprints matched.
pub async fn match_post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<MatchBody>) -> Response {
    let Some(person) = app.signed_in(&headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in first");
    };
    let shown = app.pending.lock().await.matching.remove(&b.ticket);
    let Some(m) = shown.filter(|m| m.person == person && m.tenant == b.tenant && m.approval == b.approval) else {
        return bad(StatusCode::BAD_REQUEST, "this page is too old: reload it and compare the fingerprints again");
    };
    if b.matches && m.only_refuses {
        return bad(StatusCode::BAD_REQUEST, "they match only with your passkey: use the button that asks for it");
    }
    if b.matches && crate::workload::vouching(&app, &headers, 0).await.is_none_or(|(s, _)| s.person != person) {
        return bad(StatusCode::UNAUTHORIZED, "they match only with your passkey, used in the last ten minutes");
    }
    let tenant = m.fleet.id.clone();
    // A key ID this service pinned already stays pinned to its key: the control plane can't swap it.
    if b.matches
        && let Some(w) = &app.workload
        && let Err(why) = w.can_pin_approver(&m.key_id, &tenant, &m.sign_key).await
    {
        return bad(StatusCode::CONFLICT, why);
    }
    if b.matches {
        let k = ShownKey { id: m.key_id, sign_key: m.sign_key };
        return enrol(&app, &b.tenant, &person, &b.approval, &m.fleet, &k, b.ret.as_deref()).await;
    }
    match app.control.enrol_confirm(&b.tenant, &person, &b.approval, false).await {
        Ok(_) => Json(json!({"redirect": "/stepup/refused"})).into_response(),
        Err(why) => bad(StatusCode::FORBIDDEN, why),
    }
}

/// The person said the fingerprints of key `k` match their device (with the passkey on the step-up page, or "These
/// match" on an older link's match page): the control plane activates it, and the key is pinned here, as what this
/// device's signatures are checked with later.
async fn enrol(
    app: &App,
    tenant: &str,
    person: &str,
    approval: &str,
    fleet: &Fleet,
    k: &ShownKey,
    ret: Option<&str>,
) -> Response {
    match activate(app, tenant, person, approval, &fleet.id, k).await {
        Ok(_) => {
            let to = allowed_return(app, ret).unwrap_or_else(|| "/stepup/enrolled".into());
            Json(json!({"redirect": to})).into_response()
        }
        Err(why) if why.starts_with("the device is enrolled") => bad(StatusCode::INTERNAL_SERVER_ERROR, why),
        Err(why) => bad(StatusCode::FORBIDDEN, why),
    }
}

/// The control plane activates key `k` (its person's step-up for request `approval` is in) and it's pinned here: the
/// control plane's answer.
async fn activate(
    app: &App,
    tenant: &str,
    person: &str,
    approval: &str,
    fleet_id: &str,
    k: &ShownKey,
) -> Result<Value, String> {
    if let Some(w) = &app.workload {
        w.can_pin_approver(&k.id, fleet_id, &k.sign_key).await?;
    }
    let answer = app.control.enrol_confirm(tenant, person, approval, true).await?;
    app.control.event(tenant, person, "approver_enrolled", None, &format!("approval {approval}, key {}", k.id)).await;
    if let Some(w) = &app.workload
        && let Err(why) = w.pin_approver(&k.id, fleet_id, person, &k.sign_key).await
    {
        tracing::error!(key = %k.id, "pinning an approver key: {why}");
        return Err(format!(
            "the device is enrolled, but sign-in couldn't trust it for approving secrets ({why}): approve those with \
             your passkey, or remove the device and enrol it again"
        ));
    }
    Ok(answer)
}

pub async fn enrolled() -> Response {
    page_with(
        StatusCode::OK,
        Some(Mark::Ok),
        "Device enrolled",
        "<p>That device now approves requests as you, with your fingerprint or face. You can close this tab.</p>",
    )
}

pub async fn refused() -> Response {
    page(
        StatusCode::OK,
        "Not enrolled",
        "<p>The device wasn't enrolled, and its key is gone. If you didn't start this, tell whoever looks after your \
         fleet.</p>",
    )
}
