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

use fleetlayer_web::MESSAGE_SLOT;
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

/// A day as people say it in `tz`, from `now`: "today", "yesterday", "28 Nov", or "28 Nov 2025" in another year.
fn day(ms: i64, now: i64, tz: &jiff::tz::TimeZone) -> String {
    let (Ok(t), Ok(n)) = (jiff::Timestamp::from_millisecond(ms), jiff::Timestamp::from_millisecond(now)) else {
        return String::new();
    };
    let (d, today) = (tz.to_datetime(t).date(), tz.to_datetime(n).date());
    if d == today {
        "today".into()
    } else if today.yesterday().is_ok_and(|y| y == d) {
        "yesterday".into()
    } else if d.year() == today.year() {
        d.strftime("%-d %b").to_string()
    } else {
        d.strftime("%-d %b %Y").to_string()
    }
}

/// A passkey as the page shows it.
pub(crate) struct Shown {
    pub id: String,
    pub name: String,
    pub added_at: i64,
    pub last_used_at: Option<i64>,
}

impl Shown {
    /// Its name, or "Passkey" for one made before passkeys were named.
    fn of(k: &StoredPasskey) -> Shown {
        Shown {
            id: id_of(&k.passkey),
            name: k.name.clone().unwrap_or_else(|| "Passkey".to_string()),
            added_at: k.added_at,
            last_used_at: k.last_used_at,
        }
    }
}

/// The list of passkeys: one row each, with its name, a badge on the one that signed this browser in, when it was
/// added and last used, and Rename and Remove (Remove off for the last one, saying why). Rename and Remove's
/// confirmation open in the row itself.
fn rows(keys: &[Shown], this: Option<&str>, may_change: bool, now: i64, tz: &jiff::tz::TimeZone) -> String {
    let only = keys.len() <= 1;
    keys.iter()
        .map(|k| {
            let id = &k.id;
            let name = esc(&k.name);
            let badge =
                if this == Some(id.as_str()) { "<span class=\"tag is-accent\">This device</span>" } else { "" };
            let used = k.last_used_at.map_or("Not used yet".to_string(), |t| format!("Last used {}", day(t, now, tz)));
            let meta = format!("Added {} · {used}", day(k.added_at, now, tz));
            let (tools, edit) = if may_change {
                let remove = if only {
                    format!(
                        "<button class=\"btn btn-sm\" disabled aria-describedby=\"only-{id}\">Remove</button>"
                    )
                } else {
                    "<button class=\"btn btn-sm\" data-remove>Remove</button>".to_string()
                };
                let hint = if only {
                    format!("<p class=\"pk-hint\" id=\"only-{id}\">You need at least one passkey.</p>")
                } else {
                    String::new()
                };
                (
                    format!("<div class=\"pk-tools\"><button class=\"btn btn-sm\" data-rename>Rename</button>{remove}</div>"),
                    format!(
                        "{hint}<form class=\"pk-rename\" hidden><input class=\"input\" name=\"name\" maxlength=\"{NAME_MAX}\" \
                         value=\"{name}\" aria-label=\"Passkey name\" autocomplete=\"off\"><button class=\"btn btn-sm btn-primary\">Save</button>\
                         <button type=\"button\" class=\"btn btn-sm btn-ghost\" data-cancel>Cancel</button></form>\
                         <div class=\"pk-confirm\" hidden><p>Remove {name}? It won't sign you in any more, and the browsers \
                         it last signed in are signed out.</p><div class=\"pk-confirm-tools\"><button class=\"btn btn-sm btn-danger\" \
                         data-remove-go>Remove passkey</button><button type=\"button\" class=\"btn btn-sm btn-ghost\" data-cancel>Keep it</button>\
                         </div></div>"
                    ),
                )
            } else {
                (String::new(), String::new())
            };
            format!(
                "<li class=\"pk\" data-id=\"{id}\"><div class=\"pk-main\"><div class=\"pk-title\"><span class=\"pk-name\">{name}</span>\
                 {badge}</div><div class=\"pk-meta\">{meta}</div></div>{tools}{edit}</li>"
            )
        })
        .collect()
}

/// The page's body, from the person's passkeys.
/// `now` and `tz`: the moment and the time zone the page's days are said from.
pub(crate) fn body(
    keys: &[Shown],
    this: Option<&str>,
    may_change: bool,
    untold: bool,
    now: i64,
    tz: &jiff::tz::TimeZone,
) -> String {
    let untold = if untold {
        "<p class=\"hint\">Some of your browsers signed in before Fleetlayer noted which passkey each used, so removing \
         a passkey can't always sign them out. Sign out everywhere ends them all.</p>"
    } else {
        ""
    };
    let add = if may_change {
        "<button id=\"add\" class=\"btn btn-primary btn-block\">Add a passkey</button>"
    } else {
        "<p class=\"hint\">You signed in through another provider. Sign in with a passkey to change these.</p>"
    };
    format!(
        "<p>Passkeys sign you in to Fleetlayer. Adding or removing one asks you to confirm with a passkey you have now.</p>\
         <ul class=\"pk-list\">{}</ul>{add}{MESSAGE_SLOT}\
         <div class=\"pk-everywhere\"><form method=\"post\" action=\"/logout/everywhere\">\
         <button class=\"btn btn-block btn-quiet-danger\">Sign out everywhere</button></form>\
         <p class=\"hint\">Ends every browser's session, this one too. Removing a passkey signs out only the browsers it \
         last signed in.</p>{untold}</div>\
         <a class=\"btn btn-block btn-ghost pk-back\" href=\"/\">Back to your account</a>\
         <script>{PASSKEY_JS}\n{ASSERT_JS}\n{MANAGE_JS}</script>",
        rows(keys, this, may_change, now, tz)
    )
}

pub async fn page_get(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some((person, _, may_change, this)) = signed_in(&app, &headers).await else {
        return axum::response::Redirect::to("/login?return=%2Faccount%2Fpasskeys").into_response();
    };
    let keys: Vec<Shown> = app
        .store
        .people
        .lock()
        .await
        .people
        .get(&person)
        .map(|c| c.passkeys.iter().map(Shown::of).collect())
        .unwrap_or_default();
    // Sessions from before each one kept its passkey: a removal can't tell which passkey started them.
    let untold = app.store.sessions.lock().await.sessions.values().any(|s| s.person == person && s.passkey.is_none());
    page(
        StatusCode::OK,
        "Your passkeys",
        &body(&keys, this.as_deref(), may_change, untold, now_ms(), &crate::store::zone()),
    )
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
const oops = e => msg('error', e.name === 'NotAllowedError' ? 'The passkey was cancelled or timed out. Try again.' : e.message);
"#;

/// The page's half: a passkey for the action, then the action (and for an add, the new passkey). Rename and Remove's
/// confirmation happen in the row: no browser dialogs.
const MANAGE_JS: &str = r#"
const add = document.getElementById('add');
if (add) add.onclick = async () => {
  msg('info', ''); busy(add, true);
  try {
    const c = await post('/account/passkeys/confirm', {action: 'add'});
    const credential = await assertion(c.options);
    const {id, options} = await post('/account/passkeys/add/start', {id: c.id, credential, name: ''});
    const pk = options.publicKey; pk.challenge = u2b(pk.challenge); pk.user.id = u2b(pk.user.id);
    (pk.excludeCredentials||[]).forEach(x => x.id = u2b(x.id));
    const n = await navigator.credentials.create({publicKey: pk});
    const made = {id: n.id, rawId: b2u(n.rawId), type: n.type, extensions: {}, response: {
      attestationObject: b2u(n.response.attestationObject), clientDataJSON: b2u(n.response.clientDataJSON),
      transports: n.response.getTransports ? n.response.getTransports() : []}};
    await post('/account/passkeys/add/finish', {id, credential: made});
    showMessageAfter('success', 'Passkey added: it signs you in from now on.');
  } catch (e) { busy(add, false); oops(e); }
};
// One row open at a time: Rename shows the name as a field, Remove shows a confirmation, Cancel puts it back.
function shut(row) {
  row.classList.remove('is-editing', 'is-confirming');
  row.querySelectorAll('.pk-rename, .pk-confirm').forEach(x => x.hidden = true);
}
function open(row, what) {
  document.querySelectorAll('.pk').forEach(shut); msg('info', '');
  row.classList.add(what === 'rename' ? 'is-editing' : 'is-confirming');
  const part = row.querySelector(what === 'rename' ? '.pk-rename' : '.pk-confirm');
  part.hidden = false;
  const focus = part.querySelector(what === 'rename' ? 'input' : '[data-remove-go]');
  focus.focus(); if (what === 'rename') focus.select();
}
document.querySelectorAll('.pk').forEach(row => {
  const passkey = row.dataset.id;
  const rename = row.querySelector('[data-rename]'), remove = row.querySelector('[data-remove]');
  if (rename) rename.onclick = () => open(row, 'rename');
  if (remove) remove.onclick = () => open(row, 'remove');
  row.querySelectorAll('[data-cancel]').forEach(b => b.onclick = () => shut(row));
  const form = row.querySelector('.pk-rename');
  if (form) {
    form.onkeydown = e => { if (e.key === 'Escape') { e.preventDefault(); shut(row); rename.focus(); } };
    form.onsubmit = async e => {
      e.preventDefault();
      const save = form.querySelector('.btn-primary'), name = form.elements.name.value.trim();
      if (!name) { form.elements.name.setAttribute('aria-invalid', 'true'); return; }
      busy(save, true);
      try { await post('/account/passkeys/rename', {passkey, name}); showMessageAfter('success', `Renamed it ${name}.`); }
      catch (err) { busy(save, false); oops(err); }
    };
  }
  const go = row.querySelector('[data-remove-go]');
  if (go) go.onclick = async () => {
    busy(go, true);
    try {
      const c = await post('/account/passkeys/confirm', {action: 'remove', passkey});
      const credential = await assertion(c.options);
      const done = await post('/account/passkeys/remove', {id: c.id, credential});
      showMessageAfter('success', 'Passkey removed: it no longer signs you in, and the browsers it signed in are signed out.', done.redirect);
    } catch (e) { busy(go, false); oops(e); }
  };
  const confirm = row.querySelector('.pk-confirm');
  if (confirm) confirm.onkeydown = e => { if (e.key === 'Escape') { shut(row); remove.focus(); } };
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
    let name = clean_name(&b.name).unwrap_or_else(|| {
        crate::control::device_of(headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default())
            .unwrap_or_else(|| "Passkey".to_string())
    });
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
pub async fn add_finish(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Json(b): Json<AddFinish>,
) -> Response {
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
    events(&app, &headers, peer, &a.person, "passkey_added", &a.name).await;
    Json(json!({"added": true})).into_response()
}

#[derive(Deserialize)]
pub struct RemoveBody {
    id: String,
    credential: PublicKeyCredential,
}

/// `POST /account/passkeys/remove {id, credential}`: with a confirmation made for removing that passkey, remove it
/// (never the last), and end the sessions it last verified.
pub async fn remove(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Json(b): Json<RemoveBody>,
) -> Response {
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
            events(&app, &headers, peer, &person, "passkey_removed", &name).await;
            return bad(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the passkey is removed, but its browsers couldn't all be signed out: use Sign out everywhere",
            );
        }
    };
    events(&app, &headers, peer, &person, "passkey_removed", &name).await;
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
pub async fn rename(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Json(b): Json<RenameBody>,
) -> Response {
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
    events(&app, &headers, peer, &person, "passkey_renamed", &format!("{before} → {name}")).await;
    Json(json!({"renamed": true})).into_response()
}

/// Tell each of the person's tenants (the audit log, and the security channel for their email).
/// The event in each of the person's tenants' audit logs (and their security email).
pub(crate) async fn events(
    app: &App,
    headers: &HeaderMap,
    peer: crate::workload::Peer,
    person: &str,
    kind: &str,
    name: &str,
) {
    let seen = app.seen(headers, peer);
    if let Ok(Some(view)) = app.control.person(person).await {
        for m in &view.tenants {
            app.control.event_from(&m.tenant, person, kind, None, name, &seen).await;
        }
    }
}

#[cfg(test)]
mod page_tests {
    use super::*;

    const NOW: i64 = 1_796_299_200_000; // 3 Dec 2026, midday UTC

    /// Days are said in the zone the page is given, never the machine's: midday UTC is already the next day in
    /// Auckland, so the same moments read differently there (sc-12092).
    #[test]
    fn days_follow_the_zone_given_not_the_machines() {
        let utc = jiff::tz::TimeZone::UTC;
        // Auckland in summer, as a fixed offset: no tzdata needed on the machine running the test.
        let auckland = jiff::tz::TimeZone::fixed(jiff::tz::offset(13));
        // 3 Dec 10:00 UTC, two hours before NOW: the same day in UTC; in Auckland it's 3 Dec 23:00, and NOW is 4 Dec.
        let morning = NOW - 2 * 3_600_000;
        assert_eq!(day(morning, NOW, &utc), "today");
        assert_eq!(day(morning, NOW, &auckland), "yesterday");
        assert_eq!(day(NOW - 400 * 86_400_000, NOW, &utc), "29 Oct 2025");
    }

    fn shown(id: &str, name: &str, added_days_ago: i64, used_days_ago: Option<i64>) -> Shown {
        Shown {
            id: id.into(),
            name: name.into(),
            added_at: NOW - added_days_ago * 86_400_000,
            last_used_at: used_days_ago.map(|d| NOW - d * 86_400_000),
        }
    }

    /// The list: the name as the title (never the date), the badge on this browser's passkey, one line of when, and
    /// the last passkey's Remove switched off with the reason, and a way back to the account page. No browser dialogs
    /// anywhere on the page.
    #[test]
    fn the_list_shows_names_a_badge_and_one_line_of_when() {
        let one = [shown("a1", "Chrome on Mac", 5, Some(0))];
        let html = body(&one, Some("a1"), true, false, NOW, &jiff::tz::TimeZone::UTC);
        assert!(
            html.contains(
                "<span class=\"pk-name\">Chrome on Mac</span><span class=\"tag is-accent\">This device</span>"
            )
        );
        assert!(html.contains("Added 28 Nov · Last used today"), "{html}");
        assert!(html.contains("disabled aria-describedby=\"only-a1\">Remove</button>"));
        assert!(html.contains("You need at least one passkey."));
        assert!(html.contains("href=\"/\">Back to your account</a>"), "a way back to the account page");
        for dialog in ["prompt(", "confirm(", "alert("] {
            assert!(!html.contains(dialog), "{dialog} on the page");
        }
        let two = [shown("a1", "Chrome on Mac", 5, Some(1)), shown("b2", "Safari on iPhone", 400, None)];
        let html = body(&two, Some("b2"), true, false, NOW, &jiff::tz::TimeZone::UTC);
        assert!(html.contains("Last used yesterday") && html.contains("Not used yet"));
        assert!(html.contains("Added 29 Oct 2025"), "{html}");
        assert!(!html.contains("disabled aria-describedby"), "two passkeys: either can go");
        assert_eq!(html.matches("This device").count(), 1);
        // Names are escaped, in the title and the rename field.
        let odd = [shown("c3", "<b>me</b> \"x\"", 1, None)];
        let html = body(&odd, None, true, false, NOW, &jiff::tz::TimeZone::UTC);
        assert!(!html.contains("<b>me</b>") && html.contains("&lt;b&gt;me&lt;/b&gt;"));
        // Signed in through another provider: the list only.
        let html = body(&two, None, false, false, NOW, &jiff::tz::TimeZone::UTC);
        assert!(!html.contains("data-rename>") && !html.contains("id=\"add\""));
    }

    /// With FLEETLAYER_SIGNIN_PAGES set to a folder, write the page in each state there, as a browser gets it, for
    /// screenshots.
    #[tokio::test]
    async fn write_the_page_for_screenshots() {
        let Some(dir) = std::env::var_os("FLEETLAYER_SIGNIN_PAGES") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let states: [(&str, Vec<Shown>, Option<&str>); 2] = [
            ("one", vec![shown("a1", "Chrome on Mac", 5, Some(0))], Some("a1")),
            (
                "several",
                vec![
                    shown("a1", "Chrome on Mac", 5, Some(0)),
                    shown("b2", "iCloud Keychain", 40, Some(1)),
                    shown("c3", "YubiKey 5C", 400, None),
                ],
                Some("a1"),
            ),
        ];
        for (name, keys, this) in states {
            let r =
                page(StatusCode::OK, "Your passkeys", &body(&keys, this, true, false, NOW, &jiff::tz::TimeZone::UTC));
            let bytes = axum::body::to_bytes(r.into_body(), usize::MAX).await.unwrap();
            std::fs::write(dir.join(format!("{name}.html")), bytes).unwrap();
        }
    }
}
