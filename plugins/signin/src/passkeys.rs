//! A person's own passkeys (`/account/passkeys`): see them (name, when added, when last used), add one, rename one,
//! remove one (sc-9006).
//!
//! Adding and removing each need a passkey assertion made for that action, never only a signed-in browser: a WebAuthn
//! get() with user verification, whose challenge is bound to this browser's session, the action and (for a removal)
//! the passkey being removed, used once and good for two minutes. A cookie stolen just after a sign-in can't add a
//! passkey (which would make the access permanent) or remove the person's own. Adding then also needs the new
//! passkey's registration, bound to the same session. The last passkey can't be removed. Removing one ends every
//! session last verified by it. Renaming needs only the signed-in session. A session that came through an upstream
//! provider sees the list and can't change it. Every POST checks the browser's Origin is this service.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use webauthn_rs::prelude::*;

use crate::store::{StoredPasskey, now_ms, sha256_hex};
use crate::web::{App, PASSKEY_JS, bad, esc, page, random};

/// How long an add or remove confirmation, and an add's registration, stay good.
pub const CONFIRM_MS: i64 = 2 * 60_000;
/// The longest name a passkey may have.
const NAME_MAX: usize = 60;

/// What a confirmation is for.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Add,
    /// The passkey to remove (`id_of`).
    Remove(String),
    /// Linking an account at the upstream provider of that name (`links`, sc-10092).
    Link(String),
    /// Unlinking the account of that link ID (`links::link_id`).
    Unlink(String),
}

pub(crate) struct Confirming {
    state: DiscoverableAuthentication,
    session: String,
    person: String,
    action: Action,
    pub(crate) expires: i64,
}

pub(crate) struct Adding {
    state: PasskeyRegistration,
    session: String,
    person: String,
    name: String,
    /// Confirmed with a held passkey: the new one is held too (`StoredPasskey::held`).
    held: bool,
    pub(crate) expires: i64,
}

/// A passkey's ID on the page and in sessions: the SHA-256 of its credential ID, never the credential ID itself.
pub fn id_of(p: &Passkey) -> String {
    hex::encode(Sha256::digest(AsRef::<[u8]>::as_ref(p.cred_id())))
}

/// Characters that change how text reads without showing: bidi overrides and isolates, zero-width ones, the soft
/// hyphen, the byte-order mark (Unicode's Cf, the ones that matter in a name).
fn invisible(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

/// A name as given: one plain line of at most 60 characters.
pub fn clean_name(s: &str) -> Option<String> {
    let s: String = s.chars().filter(|c| !c.is_control() && !invisible(*c)).take(NAME_MAX).collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The browser's Origin is this service's own (the issuer's).
pub(crate) fn same_origin(app: &App, headers: &HeaderMap) -> bool {
    let issuer = app.settings.issuer.trim_end_matches('/');
    let origin = url::Url::parse(issuer).ok().map(|u| u.origin().ascii_serialization());
    headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).is_some_and(|o| Some(o) == origin.as_deref())
}

/// Why a held passkey's session can't do something here.
pub(crate) const HELD_WORDS: &str = "you signed in with a passkey added through an invite, which waits for the operator's approval: \
                          sign in with a passkey you had before to do this";

/// The signed-in browser: its person, its session's key, whether it may change passkeys (signed in with one, not
/// through an upstream provider), and the passkey that last verified it.
/// The signed-in person, their session's ID (the cookie's SHA-256), whether it may change their ways in (a passkey
/// sign-in, not an upstream provider's) and the passkey that last verified it.
pub(crate) async fn signed_in(app: &App, headers: &HeaderMap) -> Option<(String, String, bool, Option<String>)> {
    let (s, value) = app.session(headers).await?;
    Some((s.person, sha256_hex(&value), s.via_tenant.is_none(), s.passkey))
}

pub(crate) fn when(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.strftime("%-d %b %Y").to_string()).unwrap_or_default()
}

pub async fn page_get(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some((person, _, may_change, this)) = signed_in(&app, &headers).await else {
        return axum::response::Redirect::to("/login?return=%2Faccount%2Fpasskeys").into_response();
    };
    let keys: Vec<StoredPasskey> =
        app.store.people.lock().await.people.get(&person).map(|c| c.passkeys.clone()).unwrap_or_default();
    let only = keys.len() <= 1;
    // Sessions from before each one kept its passkey: a removal can't tell which passkey started them.
    let untold = app.store.sessions.lock().await.sessions.values().any(|s| s.person == person && s.passkey.is_none());
    let untold = if untold {
        "<p class=\"muted\">Some of your browsers signed in before Fleetlayer noted which passkey each used, so removing \
         a passkey can't always tell which of them it signed in. Sign out everywhere ends them all.</p>"
    } else {
        ""
    };
    let rows: String = keys
        .iter()
        .map(|k| {
            let id = id_of(&k.passkey);
            let name = k.name.clone().unwrap_or_else(|| format!("Passkey added {}", when(k.added_at)));
            let used = k.last_used_at.map_or("never used".to_string(), |t| format!("last used {}", when(t)));
            let here =
                if this.as_deref() == Some(id.as_str()) { " <span class=\"tag\">this browser</span>" } else { "" };
            let actions = if may_change {
                let remove = if only {
                    "<span class=\"muted\">your only passkey</span>".to_string()
                } else {
                    format!("<button class=\"btn btn-sm\" data-remove=\"{id}\">Remove</button>")
                };
                format!("<button class=\"btn btn-sm btn-quiet\" data-rename=\"{id}\">Rename</button> {remove}")
            } else {
                String::new()
            };
            format!(
                "<li class=\"passkey\"><div><strong>{}</strong>{here}<div class=\"muted\">added {}, {used}</div></div>\
                 <div class=\"actions\">{actions}</div></li>",
                esc(&name),
                when(k.added_at)
            )
        })
        .collect();
    let add = if may_change {
        "<button id=\"add\" class=\"btn btn-block\">Add a passkey</button>"
    } else {
        "<p class=\"muted\">You signed in through another provider. Sign in with a passkey to change these.</p>"
    };
    let body = format!(
        "<p>The passkeys that sign you in. Adding or removing one asks for a passkey you have now.</p>\
         <ul class=\"passkeys\">{rows}</ul>{add}<p id=\"msg\" role=\"alert\"></p>\
         <form method=\"post\" action=\"/logout/everywhere\"><button class=\"btn btn-block btn-quiet\">Sign out everywhere</button></form>\
         <p class=\"muted\">Removing a passkey signs out the browsers it last signed in. Sign out everywhere to end every \
         other browser too.</p>{untold}\
         <script>{PASSKEY_JS}\n{ASSERT_JS}\n{MANAGE_JS}</script>"
    );
    page(StatusCode::OK, "Your passkeys", &body)
}

/// A passkey for a confirmation's options, and what a failed one says (this page's and `links`').
pub(crate) const ASSERT_JS: &str = r#"
async function assertion(options) {
  const pk = options.publicKey; pk.challenge = u2b(pk.challenge);
  (pk.allowCredentials||[]).forEach(c => c.id = u2b(c.id));
  const c = await navigator.credentials.get({publicKey: pk});
  return {id: c.id, rawId: b2u(c.rawId), type: c.type, extensions: {}, response: {
    authenticatorData: b2u(c.response.authenticatorData), clientDataJSON: b2u(c.response.clientDataJSON),
    signature: b2u(c.response.signature), userHandle: c.response.userHandle ? b2u(c.response.userHandle) : null}};
}
const oops = e => msg(e.name === 'NotAllowedError' ? 'The passkey was cancelled or timed out. Try again.' : e.message);
"#;

/// The page's half: a passkey for the action, then the action (and for an add, the new passkey).
const MANAGE_JS: &str = r#"
const add = document.getElementById('add');
if (add) add.onclick = async () => {
  const name = prompt('A name for the new passkey (where it lives, say "work laptop")') || '';
  msg('First, confirm with a passkey you have now.'); busy(add, true);
  try {
    const c = await post('/account/passkeys/confirm', {action: 'add'});
    const credential = await assertion(c.options);
    const {id, options} = await post('/account/passkeys/add/start', {id: c.id, credential, name});
    msg('Now make the new passkey.');
    const pk = options.publicKey; pk.challenge = u2b(pk.challenge); pk.user.id = u2b(pk.user.id);
    (pk.excludeCredentials||[]).forEach(x => x.id = u2b(x.id));
    const n = await navigator.credentials.create({publicKey: pk});
    const made = {id: n.id, rawId: b2u(n.rawId), type: n.type, extensions: {}, response: {
      attestationObject: b2u(n.response.attestationObject), clientDataJSON: b2u(n.response.clientDataJSON),
      transports: n.response.getTransports ? n.response.getTransports() : []}};
    await post('/account/passkeys/add/finish', {id, credential: made});
    location.reload();
  } catch (e) { busy(add, false); oops(e); }
};
document.querySelectorAll('[data-remove]').forEach(b => b.onclick = async () => {
  if (!confirm('Remove this passkey? It won\'t sign you in any more, and the browsers it last signed in are signed out.')) return;
  busy(b, true);
  try {
    const c = await post('/account/passkeys/confirm', {action: 'remove', passkey: b.dataset.remove});
    const credential = await assertion(c.options);
    const done = await post('/account/passkeys/remove', {id: c.id, credential});
    location.href = done.redirect;
  } catch (e) { busy(b, false); oops(e); }
});
document.querySelectorAll('[data-rename]').forEach(b => b.onclick = async () => {
  const name = prompt('A new name for this passkey');
  if (!name) return;
  try { await post('/account/passkeys/rename', {passkey: b.dataset.rename, name}); location.reload(); }
  catch (e) { oops(e); }
});
"#;

#[derive(Deserialize)]
pub struct ConfirmBody {
    action: String,
    #[serde(default)]
    passkey: Option<String>,
}

/// `POST /account/passkeys/confirm {action: add|remove, passkey?}`: a passkey challenge for that one action.
pub async fn confirm(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<ConfirmBody>) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let Some((person, session, true, _)) = signed_in(&app, &headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in with a passkey first");
    };
    let action = match (b.action.as_str(), b.passkey) {
        ("add", None) => Action::Add,
        ("remove", Some(id)) => {
            let people = app.store.people.lock().await;
            let keys = people.people.get(&person).map(|c| c.passkeys.as_slice()).unwrap_or_default();
            if !keys.iter().any(|k| id_of(&k.passkey) == id) {
                return bad(StatusCode::NOT_FOUND, "no such passkey of yours");
            }
            if keys.len() <= 1 {
                return bad(StatusCode::CONFLICT, "that's your only passkey: add another before removing it");
            }
            Action::Remove(id)
        }
        _ => return bad(StatusCode::BAD_REQUEST, "action is add, or remove with a passkey"),
    };
    challenge(&app, person, session, action).await
}

/// A passkey challenge for `action` by this session, good for two minutes (at most five open per person).
pub(crate) async fn challenge(app: &App, person: String, session: String, action: Action) -> Response {
    match app.webauthn.start_discoverable_authentication() {
        Ok((mut options, state)) => {
            options.mediation = None;
            let id = random(16);
            let mut p = app.pending.lock().await;
            p.sweep();
            if p.confirming.values().filter(|c| c.person == person).count() >= 5 {
                return bad(StatusCode::TOO_MANY_REQUESTS, "too many confirmations are open: wait two minutes");
            }
            p.confirming
                .insert(id.clone(), Confirming { state, session, person, action, expires: now_ms() + CONFIRM_MS });
            Json(json!({"id": id, "options": options})).into_response()
        }
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// Check a confirmation: made for `action`, by this browser's session, within two minutes, once, with one of the
/// person's own passkeys and user verification. The session is then marked as verified by that passkey, now. Answers
/// the person, the action and that passkey's ID: decide with it, never the session's (another confirmation may have
/// marked the session since).
pub(crate) async fn confirmed(
    app: &App,
    headers: &HeaderMap,
    id: &str,
    credential: &PublicKeyCredential,
    action: impl Fn(&Action) -> bool,
) -> Result<(String, Action, String), Box<Response>> {
    let c = app.pending.lock().await.confirming.remove(id);
    let Some(c) = c.filter(|c| c.expires > now_ms()) else {
        return Err(Box::new(bad(StatusCode::BAD_REQUEST, "that took too long: try again")));
    };
    let here = signed_in(app, headers).await;
    if here.as_ref().map(|h| (&h.0, &h.1)) != Some((&c.person, &c.session)) {
        return Err(Box::new(bad(StatusCode::UNAUTHORIZED, "this confirmation was made in another browser session")));
    }
    if !action(&c.action) {
        return Err(Box::new(bad(StatusCode::BAD_REQUEST, "this confirmation was made for something else")));
    }
    let Ok((user_id, cred_id)) = app.webauthn.identify_discoverable_authentication(credential) else {
        return Err(Box::new(bad(StatusCode::BAD_REQUEST, "that passkey didn't say whose it is")));
    };
    let used = {
        let mut people = app.store.people.lock().await;
        let Some(creds) = people.people.get_mut(&c.person) else {
            return Err(Box::new(bad(StatusCode::UNAUTHORIZED, "this passkey isn't yours")));
        };
        let Some(stored) = creds
            .passkeys
            .iter_mut()
            .find(|k| k.user_id == user_id && AsRef::<[u8]>::as_ref(k.passkey.cred_id()) == cred_id)
        else {
            return Err(Box::new(bad(StatusCode::UNAUTHORIZED, "this passkey isn't yours: use your own")));
        };
        match app.webauthn.finish_discoverable_authentication_v2(credential, c.state, &stored.passkey) {
            Ok(result) if result.user_verified() => {
                stored.passkey.update_credential(&result);
                stored.last_used_at = Some(now_ms());
            }
            Ok(_) => {
                return Err(Box::new(bad(
                    StatusCode::UNAUTHORIZED,
                    "the passkey has to check it's you (a PIN, a fingerprint)",
                )));
            }
            Err(e) => {
                return Err(Box::new(bad(StatusCode::UNAUTHORIZED, format!("the passkey didn't check out: {e}"))));
            }
        }
        let used = id_of(&stored.passkey);
        // The passkey's counter must be kept, or the same assertion could be replayed against a restored file.
        if let Err(e) = app.store.save_people(&people) {
            tracing::error!("saving people.json: {e}");
            return Err(Box::new(bad(StatusCode::INTERNAL_SERVER_ERROR, "sign-in couldn't save that: try again")));
        }
        used
    };
    app.verified_by(&c.session, &used).await;
    Ok((c.person, c.action, used))
}

#[derive(Deserialize)]
pub struct AddStart {
    id: String,
    credential: PublicKeyCredential,
    #[serde(default)]
    name: String,
}

/// `POST /account/passkeys/add/start {id, credential, name}`: with a confirmation made for adding, a registration for
/// the new passkey.
pub async fn add_start(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<AddStart>) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let (person, _, used) = match confirmed(&app, &headers, &b.id, &b.credential, |a| *a == Action::Add).await {
        Ok(ok) => ok,
        Err(r) => return *r,
    };
    let used = Some(used);
    let Some((_, session, _, _)) = signed_in(&app, &headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in first");
    };
    let (user_id, existing, held) = {
        let people = app.store.people.lock().await;
        let Some(c) = people.people.get(&person) else { return bad(StatusCode::UNAUTHORIZED, "no account") };
        // A held passkey can't add one that isn't: the passkey that confirmed this (the session's last) decides.
        let held = !people.vouches(&app.store.dir, &person, used.as_deref());
        (c.user_id, c.passkeys.iter().map(|k| k.passkey.cred_id().clone()).collect::<Vec<_>>(), held)
    };
    let name = clean_name(&b.name)
        .unwrap_or_else(|| app.seen(&headers).device.unwrap_or_else(|| format!("Passkey added {}", when(now_ms()))));
    let label = match app.control.person(&person).await {
        Ok(Some(v)) => v.display_name,
        _ => person.clone(),
    };
    match app.webauthn.start_passkey_registration(user_id, &label, &label, Some(existing)) {
        Ok((options, state)) => {
            let id = random(16);
            let mut p = app.pending.lock().await;
            p.sweep();
            p.adding.insert(id.clone(), Adding { state, session, person, name, held, expires: now_ms() + CONFIRM_MS });
            Json(json!({"id": id, "options": options})).into_response()
        }
        Err(e) => bad(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct AddFinish {
    id: String,
    credential: RegisterPublicKeyCredential,
}

/// `POST /account/passkeys/add/finish {id, credential}`: the new passkey, kept.
pub async fn add_finish(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<AddFinish>) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let a = app.pending.lock().await.adding.remove(&b.id);
    let Some(a) = a.filter(|a| a.expires > now_ms()) else {
        return bad(StatusCode::BAD_REQUEST, "that took too long: start again");
    };
    if signed_in(&app, &headers).await.map(|h| (h.0, h.1)) != Some((a.person.clone(), a.session.clone())) {
        return bad(StatusCode::UNAUTHORIZED, "this was started in another browser session");
    }
    let passkey = match app.webauthn.finish_passkey_registration(&b.credential, &a.state) {
        Ok(p) => p,
        Err(e) => return bad(StatusCode::BAD_REQUEST, format!("the new passkey didn't check out: {e}")),
    };
    {
        let mut people = app.store.people.lock().await;
        // A credential already registered here, to anyone, isn't taken again (the browser's exclude list is only a
        // hint to it).
        let new_id = AsRef::<[u8]>::as_ref(passkey.cred_id()).to_vec();
        if people
            .people
            .values()
            .flat_map(|c| &c.passkeys)
            .any(|k| AsRef::<[u8]>::as_ref(k.passkey.cred_id()) == new_id)
        {
            return bad(StatusCode::CONFLICT, "that passkey is registered here already");
        }
        let Some(c) = people.people.get_mut(&a.person) else { return bad(StatusCode::UNAUTHORIZED, "no account") };
        let user_id = c.user_id;
        c.passkeys.push(StoredPasskey {
            passkey,
            user_id,
            added_at: now_ms(),
            last_used_at: None,
            name: Some(a.name.clone()),
            held: a.held,
            how: Some(if a.held { "the passkeys page, with a held passkey" } else { "the passkeys page" }.into()),
        });
        if let Err(e) = app.store.save_people(&people) {
            tracing::error!("saving people.json: {e}");
            return bad(StatusCode::INTERNAL_SERVER_ERROR, "the passkey couldn't be saved");
        }
    }
    events(&app, &headers, &a.person, "passkey_added", &a.name).await;
    Json(json!({"added": true})).into_response()
}

#[derive(Deserialize)]
pub struct RemoveBody {
    id: String,
    credential: PublicKeyCredential,
}

/// `POST /account/passkeys/remove {id, credential}`: with a confirmation made for removing that passkey, remove it
/// (never the last), and end the sessions it last verified.
pub async fn remove(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<RemoveBody>) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let (person, action, used) =
        match confirmed(&app, &headers, &b.id, &b.credential, |a| matches!(a, Action::Remove(_))).await {
            Ok(ok) => ok,
            Err(r) => return *r,
        };
    let Action::Remove(target) = action else { return bad(StatusCode::BAD_REQUEST, "not a removal") };
    // The passkey that just confirmed this.
    let used = Some(used);
    let (name, added_at) = {
        let mut people = app.store.people.lock().await;
        // A held passkey can remove only held ones: never lock the person's own passkeys out (sc-9080).
        if people.vouches(&app.store.dir, &person, Some(&target))
            && !people.vouches(&app.store.dir, &person, used.as_deref())
        {
            return bad(StatusCode::FORBIDDEN, HELD_WORDS);
        }
        let Some(c) = people.people.get_mut(&person) else { return bad(StatusCode::UNAUTHORIZED, "no account") };
        if c.passkeys.len() <= 1 {
            return bad(StatusCode::CONFLICT, "that's your only passkey: add another before removing it");
        }
        let Some(i) = c.passkeys.iter().position(|k| id_of(&k.passkey) == target) else {
            return bad(StatusCode::NOT_FOUND, "no such passkey of yours");
        };
        let gone = c.passkeys.remove(i);
        if let Err(e) = app.store.save_people(&people) {
            tracing::error!("saving people.json: {e}");
            return bad(StatusCode::INTERNAL_SERVER_ERROR, "the passkey couldn't be removed");
        }
        (gone.name.unwrap_or_else(|| format!("the passkey added {}", when(gone.added_at))), gone.added_at)
    };
    let here = app.session(&headers).await.map(|(_, v)| sha256_hex(&v));
    let ended = match app.end_sessions_verified_by(&person, &target, added_at).await {
        Ok(e) => e,
        Err(e) => {
            tracing::error!("ending the sessions of a removed passkey: {e:#}");
            events(&app, &headers, &person, "passkey_removed", &name).await;
            return bad(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the passkey is removed, but its browsers couldn't all be signed out: use Sign out everywhere",
            );
        }
    };
    events(&app, &headers, &person, "passkey_removed", &name).await;
    if here.is_some_and(|h| ended.contains(&h)) {
        let mut resp = Json(json!({"removed": true, "redirect": "/login"})).into_response();
        resp.headers_mut().append(header::SET_COOKIE, app.session_cookie("", 0));
        return resp;
    }
    Json(json!({"removed": true, "redirect": "/account/passkeys"})).into_response()
}

#[derive(Deserialize)]
pub struct RenameBody {
    passkey: String,
    name: String,
}

/// `POST /account/passkeys/rename {passkey, name}`: only the signed-in session; a name is only a label.
pub async fn rename(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<RenameBody>) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let Some((person, _, true, used)) = signed_in(&app, &headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in with a passkey first");
    };
    let Some(name) = clean_name(&b.name) else { return bad(StatusCode::BAD_REQUEST, "a name of 1 to 60 characters") };
    let mut people = app.store.people.lock().await;
    // A held passkey's session renames nothing: a held passkey named like the person's laptop is how it would pass
    // the operator's look (sc-9080).
    if !people.vouches(&app.store.dir, &person, used.as_deref()) {
        return bad(StatusCode::FORBIDDEN, HELD_WORDS);
    }
    let Some(k) =
        people.people.get_mut(&person).and_then(|c| c.passkeys.iter_mut().find(|k| id_of(&k.passkey) == b.passkey))
    else {
        return bad(StatusCode::NOT_FOUND, "no such passkey of yours");
    };
    let before = k.name.clone().unwrap_or_else(|| format!("the passkey added {}", when(k.added_at)));
    k.name = Some(name.clone());
    if let Err(e) = app.store.save_people(&people) {
        tracing::error!("saving people.json: {e}");
        return bad(StatusCode::INTERNAL_SERVER_ERROR, "the name couldn't be saved");
    }
    drop(people);
    // Told like an add: a rename is how a passkey someone slipped in would be made to look like the person's own.
    events(&app, &headers, &person, "passkey_renamed", &format!("{before} → {name}")).await;
    Json(json!({"renamed": true})).into_response()
}

/// Tell each of the person's tenants (the audit log, and the security channel for their email).
/// The event in each of the person's tenants' audit logs (and their security email).
pub(crate) async fn events(app: &App, headers: &HeaderMap, person: &str, kind: &str, name: &str) {
    let seen = app.seen(headers);
    if let Ok(Some(view)) = app.control.person(person).await {
        for m in &view.tenants {
            app.control.event_from(&m.tenant, person, kind, None, name, &seen).await;
        }
    }
}
