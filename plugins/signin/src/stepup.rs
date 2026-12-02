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

use crate::store::now_ms;
use crate::web::{App, KEY_ICON, Mark, PASSKEY_JS, bad, esc, page, page_with, random};

const CEREMONY_MS: i64 = 5 * 60_000;
/// Where the Fleetlayer phone app's sign-in sheet comes back to after a step-up (enrolling its approver key).
pub(crate) const APP_RETURN: &str = "ai.fleetlayer.mobile:/stepup";

/// A step-up under way: whose, for which approval, and where to go after.
pub(crate) struct Stepping {
    state: DiscoverableAuthentication,
    person: String,
    tenant: String,
    approval: String,
    ret: Option<String>,
    pub(crate) expires: i64,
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
    // An enrolment: the device's key, to compare with what the device itself shows.
    let key = &v["approverKey"];
    let detail = if key.is_object() {
        let k = |f: &str| key[f].as_str().map(esc).unwrap_or_default();
        format!(
            "<table class=\"kv\"><tr><th>Device</th><td>{}</td></tr><tr><th>From</th><td>{}</td></tr>\
             <tr><th>Approves</th><td><code>{}</code></td></tr><tr><th>Reads</th><td><code>{}</code></td></tr></table>",
            k("name"),
            k("node"),
            k("signFingerprint"),
            k("readFingerprint")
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
    if app.signed_in(&headers).await.is_none() {
        let mut here = format!("/stepup?tenant={}&approval={}", enc(tenant), enc(approval));
        if let Some(r) = &q.ret {
            here.push_str(&format!("&return={}", enc(r)));
        }
        return Redirect::to(&format!("/login?return={}", enc(&here))).into_response();
    }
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
    if view["status"].as_str() != Some("pending") {
        let status = view["status"].as_str().unwrap_or("closed");
        return page(
            StatusCode::CONFLICT,
            "Already decided",
            &format!("<p>This request was already {}.</p>{}", esc(status), describe(&view)),
        );
    }
    let ret = q.ret.as_deref().and_then(|r| allowed_return(&app, Some(r))).unwrap_or_default();
    let extra = json!({"tenant": tenant, "approval": approval, "return": ret});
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
            describe(&view),
            esc(&ret),
            serde_json::to_string(&extra).unwrap_or_default().replace('<', "\\u003c")
        ),
    )
}

#[derive(Deserialize)]
pub struct StartBody {
    tenant: String,
    approval: String,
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
            p.stepping.insert(
                id.clone(),
                Stepping {
                    state,
                    person,
                    tenant: b.tenant,
                    approval: b.approval,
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
    {
        let mut people = app.store.people.lock().await;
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
        if let Err(e) = app.store.save_people(&people) {
            tracing::error!("saving people.json: {e}");
        }
    }
    match app.control.stepup(&st.tenant, &st.person, &st.approval).await {
        Ok(v) => {
            app.control.event(&st.tenant, &st.person, "stepup", None, &format!("approval {}", st.approval)).await;
            // Kept here, with what was approved: workload tokens for OpenBao's ask-each-time items check it.
            if let Some(w) = &app.workload
                && let Ok(Some(view)) = app.control.approval_view(&st.tenant, &st.approval).await
            {
                w.record_stepup(
                    &st.approval,
                    &tenant_id(&app, &st.person, &st.tenant).await,
                    &st.person,
                    view["detail"].as_str(),
                )
                .await;
            }
            // Enrolling one of their approver keys: one more page, to say whether the fingerprints match.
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
    if app.signed_in(&headers).await.is_none() {
        return Redirect::to("/login").into_response();
    }
    let view = match app.control.approval_view(tenant, approval).await {
        Ok(Some(v)) if v["approverKey"].is_object() && v["status"] == "pending" => v,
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
    let ret = q.ret.as_deref().and_then(|r| allowed_return(&app, Some(r))).unwrap_or_default();
    let body = json!({"tenant": tenant, "approval": approval, "return": ret});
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
            describe(&view),
            serde_json::to_string(&body).unwrap_or_default().replace('<', "\\u003c")
        ),
    )
}

#[derive(Deserialize)]
pub struct MatchBody {
    tenant: String,
    approval: String,
    matches: bool,
    #[serde(rename = "return")]
    ret: Option<String>,
}

/// `POST /stepup/match` (JSON, from the page above): tell the control plane whether the fingerprints matched.
pub async fn match_post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<MatchBody>) -> Response {
    let Some(person) = app.signed_in(&headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in first");
    };
    match app.control.enrol_confirm(&b.tenant, &person, &b.approval, b.matches).await {
        Ok(_) if b.matches => {
            app.control.event(&b.tenant, &person, "approver_enrolled", None, &format!("approval {}", b.approval)).await;
            // The key the person just confirmed, pinned here: what this device's signatures are checked with later.
            if let Some(w) = &app.workload
                && let Ok(Some(view)) = app.control.approval_view(&b.tenant, &b.approval).await
                && let (Some(id), Some(key)) =
                    (view["approverKey"]["id"].as_str(), view["approverKey"]["signKey"].as_str())
            {
                w.pin_approver(id, &tenant_id(&app, &person, &b.tenant).await, &person, key).await;
            }
            let to = allowed_return(&app, b.ret.as_deref()).unwrap_or_else(|| "/stepup/enrolled".into());
            Json(json!({"redirect": to})).into_response()
        }
        Ok(_) => Json(json!({"redirect": "/stepup/refused"})).into_response(),
        Err(why) => bad(StatusCode::FORBIDDEN, why),
    }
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

/// A tenant's ID as the person's membership names it (the step-up pages carry a slug or an ID).
async fn tenant_id(app: &App, person: &str, tenant: &str) -> String {
    match app.control.person(person).await {
        Ok(Some(p)) => p
            .tenants
            .iter()
            .find(|m| m.tenant == tenant || m.slug == tenant)
            .map(|m| m.tenant.clone())
            .unwrap_or_else(|| tenant.to_string()),
        _ => tenant.to_string(),
    }
}
