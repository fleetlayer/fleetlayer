//! A person's own accounts at the upstream providers (`/account/links`, sc-10092): see them, link one, unlink one.
//!
//! Before this, an upstream identity linked to a person only through an admin's invite opened with "Join with …", or
//! the upstream's own join (`upstream`). Someone who already signs in with a passkey links their account here instead:
//!
//! - **Linking** needs a passkey assertion made for linking at that provider, by this browser's session
//!   (`passkeys::confirmed`), from a passkey that vouches for the person (not one held for the operator's approval):
//!   linking adds a way in. It then starts the provider's sign-in with a one-use token, kept here and bound to this
//!   session, for ten minutes. The callback checks what any sign-in through that provider checks (`upstream::accepted`),
//!   then that the same session, still signed in with a passkey, comes back with it, and adds the link. It's refused
//!   when that identity is linked to anyone already (someone else isn't named), when the person has an account at that
//!   provider linked already, or when they aren't a member of the tenant the provider signs in for.
//! - **Unlinking** needs a passkey assertion made for unlinking that account, from a passkey that vouches, and is
//!   refused when it would leave the person no way in. It takes away the teams that provider's groups gave them, and
//!   ends the person's sessions that came through that provider's tenant.
//!
//! Each sends the person's security email and goes in each of their tenants' audit logs (`upstream_linked`,
//! `upstream_unlinked`). A session that came through a provider sees the list and can't change it.

use fleetlayer_web::MESSAGE_SLOT;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use webauthn_rs::prelude::PublicKeyCredential;

use crate::passkeys::{Action, HELD_WORDS, confirmed, events, same_origin, signed_in, when};
use crate::store::{Link, now_ms, sha256_hex};
use crate::upstream::Upstream;
use crate::web::{App, PASSKEY_JS, bad, esc, page, random};

/// How long linking may take at the provider, from the passkey to the callback.
const LINKING_MS: i64 = 10 * 60_000;

/// A link under way: the provider's sign-in started for this session and person.
pub(crate) struct Linking {
    session: String,
    person: String,
    upstream: String,
    pub(crate) expires: i64,
}

/// A link's ID on the page: a hash of its issuer and subject, never the subject itself.
pub fn link_id(l: &Link) -> String {
    sha256_hex(&format!("{}\n{}", l.iss, l.sub))[..32].to_string()
}

fn upstream<'a>(app: &'a App, name: &str) -> Option<&'a Upstream> {
    app.upstreams.iter().find(|u| u.name == name)
}

fn label(app: &App, name: &str) -> String {
    upstream(app, name).map_or_else(|| name.to_string(), |u| u.label.clone())
}

/// The tenant `u` signs in for, as an ID, when `person` is a member of it.
async fn tenant_of(app: &App, person: &str, u: &Upstream) -> Option<String> {
    match app.control.person(person).await {
        Ok(Some(v)) => v.tenants.iter().find(|m| m.slug == u.tenant || m.tenant == u.tenant).map(|m| m.tenant.clone()),
        _ => None,
    }
}

pub async fn page_get(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some((person, _, may_change, _)) = signed_in(&app, &headers).await else {
        return axum::response::Redirect::to("/login?return=%2Faccount%2Flinks").into_response();
    };
    if app.upstreams.is_empty() {
        return page(StatusCode::NOT_FOUND, "Linked accounts", "<p>No other way to sign in is set up here.</p>");
    }
    let links: Vec<Link> =
        app.store.people.lock().await.people.get(&person).map(|c| c.links.clone()).unwrap_or_default();
    let rows: String = links
        .iter()
        .map(|l| {
            let who = l.email.as_deref().map_or_else(|| "no verified email".to_string(), esc);
            let name = esc(&label(&app, &l.upstream));
            // Unlink asks in the row first, as Remove does for a passkey; the passkey then confirms it (sc-12723).
            let (unlink, ask) = if may_change {
                (
                    "<button class=\"btn btn-sm\" data-unlink>Unlink</button>".to_string(),
                    format!(
                        "<div class=\"pk-confirm\" hidden><p>Unlink {name}? It won't sign you in any more, and the \
                         browsers it signed in are signed out.</p><div class=\"pk-confirm-tools\"><button \
                         class=\"btn btn-sm btn-danger\" data-unlink-go=\"{}\">Unlink account</button><button \
                         type=\"button\" class=\"btn btn-sm btn-ghost\" data-cancel>Keep it</button></div></div>",
                        link_id(l)
                    ),
                )
            } else {
                (String::new(), String::new())
            };
            format!(
                "<li class=\"passkey\"><div><strong>{name}</strong><div class=\"muted\">{who}, linked {}</div></div>\
                 <div class=\"actions\">{unlink}</div>{ask}</li>",
                when(l.added_at)
            )
        })
        .collect();
    let none = if links.is_empty() { "<p class=\"muted\">None yet.</p>" } else { "" };
    let actions: String = if may_change {
        app.upstreams
            .iter()
            .filter(|u| !links.iter().any(|l| l.upstream == u.name))
            .map(|u| {
                format!(
                    "<button class=\"btn btn-block\" data-link=\"{}\">Link {} account</button>",
                    esc(&u.name),
                    esc(&u.label)
                )
            })
            .collect()
    } else {
        "<p class=\"muted\">You signed in through another provider. Sign in with a passkey to change these.</p>".into()
    };
    let body = format!(
        "<p>Accounts at other providers that sign you in here, as well as your passkeys. Linking or unlinking one asks \
         for a passkey you have now.</p><ul class=\"passkeys\">{rows}</ul>{none}{actions}{MESSAGE_SLOT}\
         <div class=\"actions\"><a class=\"btn\" href=\"/account/passkeys\">Your passkeys</a>\
         <a class=\"btn btn-ghost\" href=\"/\">Back to your account</a></div>\
         <script>{PASSKEY_JS}\n{}\n{LINKS_JS}</script>",
        crate::passkeys::ASSERT_JS
    );
    page(StatusCode::OK, "Linked accounts", &body)
}

/// The page's half: a passkey for the action, then off to the provider (linking) or the unlink.
const LINKS_JS: &str = r#"
document.querySelectorAll('[data-link]').forEach(b => b.onclick = async () => {
  msg('info', 'First, confirm with a passkey you have now.'); busy(b, true);
  try {
    const c = await post('/account/links/confirm', {action: 'link', upstream: b.dataset.link});
    const credential = await assertion(c.options);
    const go = await post('/account/links/start', {id: c.id, credential});
    location.href = go.redirect;
  } catch (e) { busy(b, false); oops(e); }
});
// Unlink opens a question in its row; the passkey prompt comes after "Unlink account".
document.querySelectorAll('.passkey').forEach(row => {
  const unlink = row.querySelector('[data-unlink]'), ask = row.querySelector('.pk-confirm');
  if (!unlink || !ask) return;
  const shut = () => { row.classList.remove('is-confirming'); ask.hidden = true; };
  unlink.onclick = () => {
    document.querySelectorAll('.passkey .pk-confirm').forEach(x => { x.hidden = true; x.closest('.passkey').classList.remove('is-confirming'); });
    msg('info', ''); row.classList.add('is-confirming'); ask.hidden = false;
    ask.querySelector('[data-unlink-go]').focus();
  };
  ask.querySelector('[data-cancel]').onclick = () => { shut(); unlink.focus(); };
  ask.onkeydown = e => { if (e.key === 'Escape') { shut(); unlink.focus(); } };
  const go = ask.querySelector('[data-unlink-go]');
  go.onclick = async () => {
    busy(go, true);
    try {
      const c = await post('/account/links/confirm', {action: 'unlink', link: go.dataset.unlinkGo});
      const credential = await assertion(c.options);
      const done = await post('/account/links/unlink', {id: c.id, credential});
      showMessageAfter('success', 'Unlinked: that account no longer signs you in.', done.redirect);
    } catch (e) { busy(go, false); oops(e); }
  };
});
"#;

#[derive(Deserialize)]
pub struct ConfirmBody {
    action: String,
    #[serde(default)]
    upstream: Option<String>,
    #[serde(default)]
    link: Option<String>,
}

/// `POST /account/links/confirm {action: link, upstream} | {action: unlink, link}`: a passkey challenge for that one
/// action.
pub async fn confirm(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<ConfirmBody>) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let Some((person, session, true, _)) = signed_in(&app, &headers).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in with a passkey first");
    };
    let action = match (b.action.as_str(), b.upstream, b.link) {
        ("link", Some(name), None) => {
            if upstream(&app, &name).is_none() {
                return bad(StatusCode::NOT_FOUND, "no such provider here");
            }
            if let Err(r) = may_link(&app, &person, &name).await {
                return *r;
            }
            Action::Link(name)
        }
        ("unlink", None, Some(id)) => {
            let people = app.store.people.lock().await;
            let Some(c) = people.people.get(&person) else { return bad(StatusCode::NOT_FOUND, "no such account") };
            if !c.links.iter().any(|l| link_id(l) == id) {
                return bad(StatusCode::NOT_FOUND, "no such linked account of yours");
            }
            if c.passkeys.is_empty() && c.links.len() <= 1 {
                return bad(StatusCode::CONFLICT, NO_WAY_IN);
            }
            Action::Unlink(id)
        }
        _ => return bad(StatusCode::BAD_REQUEST, "action is link with an upstream, or unlink with a link"),
    };
    crate::passkeys::challenge(&app, person, session, action).await
}

const NO_WAY_IN: &str = "that's your only way to sign in: add a passkey before unlinking it";

/// Whether `person` may link an account at the provider `name`: they have none linked there yet.
async fn may_link(app: &App, person: &str, name: &str) -> Result<(), Box<Response>> {
    let people = app.store.people.lock().await;
    if people.people.get(person).is_some_and(|c| c.links.iter().any(|l| l.upstream == name)) {
        return Err(Box::new(bad(
            StatusCode::CONFLICT,
            format!("you've linked a {} account already: unlink it first", label(app, name)),
        )));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct Confirmed {
    id: String,
    credential: PublicKeyCredential,
}

/// The confirmation for `action`, from a passkey that vouches for the person (not a held one).
async fn vouched(
    app: &App,
    headers: &HeaderMap,
    b: &Confirmed,
    action: impl Fn(&Action) -> bool,
) -> Result<(String, String, Action), Box<Response>> {
    let (person, action, used) = confirmed(app, headers, &b.id, &b.credential, action).await?;
    let Some((_, session, _, _)) = signed_in(app, headers).await else {
        return Err(Box::new(bad(StatusCode::UNAUTHORIZED, "sign in again")));
    };
    // The passkey that made this confirmation, not the session's last: another may have been confirmed since.
    if !app.store.people.lock().await.vouches(&app.store.dir, &person, Some(&used)) {
        return Err(Box::new(bad(StatusCode::FORBIDDEN, HELD_WORDS)));
    }
    Ok((person, session, action))
}

/// `POST /account/links/start {id, credential}`: with a confirmation made for linking, the provider's sign-in, bound
/// to this session: `{redirect}`, with the provider's state cookie.
pub async fn start(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<Confirmed>) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let (person, session, action) = match vouched(&app, &headers, &b, |a| matches!(a, Action::Link(_))).await {
        Ok(ok) => ok,
        Err(r) => return *r,
    };
    let Action::Link(name) = action else { return bad(StatusCode::BAD_REQUEST, "not a link") };
    let Some(u) = upstream(&app, &name) else { return bad(StatusCode::NOT_FOUND, "no such provider here") };
    if let Err(r) = may_link(&app, &person, &name).await {
        return *r;
    }
    let token = random(16);
    {
        let mut p = app.pending.lock().await;
        p.sweep();
        p.linking.retain(|_, l| l.person != person);
        p.linking.insert(token.clone(), Linking { session, person, upstream: name, expires: now_ms() + LINKING_MS });
    }
    let next = json!({"return": "/account/links", "link": token}).to_string();
    match u.oidc.start(&next).await {
        Ok((url, state)) => {
            let mut r = Json(json!({"redirect": crate::upstream::chooser_hint(u, url)})).into_response();
            r.headers_mut().append(header::SET_COOKIE, crate::upstream::state_cookie(&app, &state, 600));
            r
        }
        Err(e) => {
            tracing::warn!("starting a link with {}: {e:#}", u.name);
            bad(StatusCode::BAD_GATEWAY, format!("{} can't be reached right now: try again soon", u.label))
        }
    }
}

/// The callback's half for a link under way (`token`), once the provider vouched for `iss` and `sub`: the page to show,
/// or why not.
pub(crate) async fn finish(
    app: &App,
    u: &Upstream,
    headers: &HeaderMap,
    peer: crate::workload::Peer,
    token: &str,
    (iss, sub, email): (&str, &str, Option<String>),
) -> Result<String, (StatusCode, String)> {
    let refused = |status, msg: String| Err((status, msg));
    let linking = app.pending.lock().await.linking.remove(token).filter(|l| l.expires > now_ms());
    let Some(l) = linking else {
        return refused(StatusCode::BAD_REQUEST, "That took too long. Start again from your linked accounts.".into());
    };
    let here = signed_in(app, headers).await;
    if l.upstream != u.name || here.as_ref().map(|h| (&h.0, &h.1, h.2)) != Some((&l.person, &l.session, true)) {
        return refused(
            StatusCode::UNAUTHORIZED,
            "Linking has to finish in the browser that started it, still signed in with your passkey.".into(),
        );
    }
    if tenant_of(app, &l.person, u).await.is_none() {
        return refused(
            StatusCode::FORBIDDEN,
            format!("You aren't a member of {}, which {} signs in for.", u.tenant, u.label),
        );
    }
    {
        let mut people = app.store.people.lock().await;
        let holder = people.people.iter().find(|(_, c)| c.links.iter().any(|l| l.iss == iss && l.sub == sub));
        match holder {
            Some((p, _)) if *p == l.person => {
                return refused(StatusCode::CONFLICT, format!("This {} account is linked to you already.", u.label));
            }
            Some(_) => {
                // Never who: only that it's taken.
                return refused(
                    StatusCode::CONFLICT,
                    format!(
                        "This {} account is linked to someone else here. Ask an admin if it should be yours.",
                        u.label
                    ),
                );
            }
            None => {}
        }
        let Some(c) = people.people.get_mut(&l.person) else {
            return refused(StatusCode::UNAUTHORIZED, "Your account is gone.".into());
        };
        if c.links.iter().any(|x| x.upstream == u.name) {
            return refused(StatusCode::CONFLICT, format!("You've linked a {} account already.", u.label));
        }
        c.links.push(Link {
            upstream: u.name.clone(),
            iss: iss.into(),
            sub: sub.into(),
            added_at: now_ms(),
            teams_read_at: None,
            email,
        });
        if let Err(e) = app.store.save_people(&people) {
            tracing::error!("saving people.json: {e}");
            return refused(StatusCode::INTERNAL_SERVER_ERROR, "The link couldn't be saved. Try again.".into());
        }
    }
    events(app, headers, peer, &l.person, "upstream_linked", &u.label).await;
    Ok(format!(
        "<p>Your {0} account is linked. \"Continue with {0}\" signs you in from now on, as well as your passkeys.</p>\
         <p><a class=\"btn\" href=\"/account/links\">Your linked accounts</a></p>",
        esc(&u.label)
    ))
}

/// `POST /account/links/unlink {id, credential}`: with a confirmation made for unlinking that account, unlink it (never
/// the last way in), and end the sessions that came through its provider.
pub async fn unlink(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    peer: crate::workload::Peer,
    Json(b): Json<Confirmed>,
) -> Response {
    if !same_origin(&app, &headers) {
        return bad(StatusCode::FORBIDDEN, "not from this service's own page");
    }
    let (person, _, action) = match vouched(&app, &headers, &b, |a| matches!(a, Action::Unlink(_))).await {
        Ok(ok) => ok,
        Err(r) => return *r,
    };
    let Action::Unlink(id) = action else { return bad(StatusCode::BAD_REQUEST, "not an unlink") };
    let gone = {
        let mut people = app.store.people.lock().await;
        let Some(c) = people.people.get_mut(&person) else { return bad(StatusCode::UNAUTHORIZED, "no account") };
        let Some(i) = c.links.iter().position(|l| link_id(l) == id) else {
            return bad(StatusCode::NOT_FOUND, "no such linked account of yours");
        };
        if c.passkeys.is_empty() && c.links.len() <= 1 {
            return bad(StatusCode::CONFLICT, NO_WAY_IN);
        }
        let gone = c.links.remove(i);
        if let Err(e) = app.store.save_people(&people) {
            tracing::error!("saving people.json: {e}");
            return bad(StatusCode::INTERNAL_SERVER_ERROR, "the account couldn't be unlinked");
        }
        gone
    };
    let name = label(&app, &gone.upstream);
    // Its provider's sessions: an unlinked account mustn't keep a browser it signed in. When its tenant can't be told
    // (the control plane doesn't answer, the provider is gone from the settings), every provider's session goes.
    let tenant = match upstream(&app, &gone.upstream) {
        Some(u) => tenant_of(&app, &person, u).await,
        None => None,
    };
    // And the teams it mapped: nothing reads that account for this person any more, so they'd never lapse.
    if let (Some(u), Some(tenant)) = (upstream(&app, &gone.upstream), tenant.as_deref())
        && u.teams.is_some()
        && let Err(e) = app.drop_teams(u, &person, tenant).await
    {
        tracing::error!("dropping the teams of an unlinked account: {e:#}");
        events(&app, &headers, peer, &person, "upstream_unlinked", &name).await;
        return bad(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the account is unlinked, but the teams it gave you couldn't be taken away: ask an admin to check them",
        );
    }
    if let Err(e) = app.end_sessions_via(&person, tenant.as_deref()).await {
        tracing::error!("ending the sessions of an unlinked account: {e:#}");
        events(&app, &headers, peer, &person, "upstream_unlinked", &name).await;
        return bad(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the account is unlinked, but its browsers couldn't all be signed out: use Sign out everywhere",
        );
    }
    events(&app, &headers, peer, &person, "upstream_unlinked", &name).await;
    Json(json!({"unlinked": true, "redirect": "/account/links"})).into_response()
}
