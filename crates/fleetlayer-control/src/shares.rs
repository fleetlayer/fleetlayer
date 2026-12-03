//! Shares: one thing opened to one named person by someone who may share it, like sharing a document. For now only
//! pages (`page:<space>/<folder>`), and only `read`.
//!
//! - **Decided as `share`** on the page, for whoever shares it: a person (from their device, or a service acting for
//!   them with `Fleetlayer-Person`), or an agent (`fleetlayer pages share`), under the policy like any other verb.
//!   Fleetlayer's default `ask:` rules put an agent's share to its person; people are never asked.
//! - **A share fills only the gap no rule decides**: a person's `read` of that page that the policy refuses because
//!   nothing allows it (`Decided::unmatched`). A `deny`, an `only` list or a membership refusal still refuses.
//! - **It lasts while its sharer may still share the page**, checked at every decision, and until it ends or expires.
//! - **Kept by person ID**, never by handle, so a handle someone gets later never inherits a share. Each share and each
//!   end is in the audit log.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{new_id, now_ms};
use crate::directory::Tenant;
use crate::policy::Scope;

/// What a share gives: reading the page.
pub const VERB: &str = "read";
/// And, when the sharer ticks it, asking the page's agent through the page's chat (`chat_opens`).
pub const CHAT: &str = "chat";
/// And, when the sharer ticks it, changing the page from the browser (the pages service's editor and Restore), checked
/// as `write` on it ([`opens`]).
pub const EDIT: &str = "write";

/// The longest a share may be given for: a year.
pub const MAX_MS: i64 = 366 * 24 * 3600 * 1000;

/// One share, as kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub id: String,
    /// `read`, or `chat` or `write` beside it.
    pub verb: String,
    /// A `chat` share's session: the only one it lets the person ask.
    pub session: Option<String>,
    pub person: String,
    pub target: String,
    /// A person's ID, or an agent (`<tab>@<node>`).
    pub by: String,
    pub at: i64,
    pub until: Option<i64>,
}

/// What a target a share may open looks like: `page:<space>/<folder>`, each a lower-case name.
pub fn shareable(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("page:") else { return false };
    let Some((space, folder)) = rest.split_once('/') else { return false };
    crate::pages::valid_name(space) && valid_folder(folder)
}

/// A page folder's name as the pages service takes it (`space::valid_folder`): not hidden or private, one path part,
/// plain text.
fn valid_folder(f: &str) -> bool {
    !f.is_empty()
        && f.len() <= 200
        && !f.starts_with('.')
        && !f.starts_with('_')
        && !f.contains(['/', '\\', '*'])
        && !f.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
}

/// The name a sharer goes by in decisions: `person:<handle>` for a person still in the tenant, an agent as it is.
/// None for a person who's left: their shares stop.
fn sharer_name(tenant: &Tenant, by: &str) -> Option<String> {
    if crate::directory::is_agent_side(by) {
        return Some(by.to_string());
    }
    tenant.handles.get(by).map(|h| format!("person:{h}"))
}

fn row(r: &sqlx::sqlite::SqliteRow) -> Share {
    Share {
        id: r.get("id"),
        verb: r.get("verb"),
        session: r.get("session"),
        person: r.get("person"),
        target: r.get("target"),
        by: r.get("by"),
        at: r.get("created_at"),
        until: r.get("until"),
    }
}

/// A share that hasn't ended or expired (binds the time now).
macro_rules! live {
    () => {
        "ended_at IS NULL AND (until IS NULL OR until > ?)"
    };
}

/// The live shares of `target` in `tenant`.
pub async fn of_target(app: &App, tenant: &str, target: &str) -> anyhow::Result<Vec<Share>> {
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND target = ? AND ",
        live!(),
        " ORDER BY created_at"
    ))
    .bind(tenant)
    .bind(target)
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    Ok(rows.iter().map(row).collect())
}

/// The live shares to a person (their ID).
pub async fn to_person(app: &App, tenant: &str, person: &str) -> anyhow::Result<Vec<Share>> {
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND person = ? AND ",
        live!(),
        " ORDER BY created_at DESC"
    ))
    .bind(tenant)
    .bind(person)
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    Ok(rows.iter().map(row).collect())
}

/// Every live share in a tenant (`ended`: the ended ones too), newest first (`fleetlayer-control shares list`).
pub async fn all(db: &crate::db::Db, tenant: &str, ended: bool) -> anyhow::Result<Vec<(Share, Option<i64>)>> {
    let rows = if ended {
        sqlx::query("SELECT * FROM shares WHERE tenant = ? ORDER BY created_at DESC").bind(tenant).fetch_all(db).await?
    } else {
        sqlx::query(concat!("SELECT * FROM shares WHERE tenant = ? AND ", live!(), " ORDER BY created_at DESC"))
            .bind(tenant)
            .bind(now_ms())
            .fetch_all(db)
            .await?
    };
    Ok(rows.iter().map(|r| (row(r), r.get::<Option<i64>, _>("ended_at"))).collect())
}

async fn by_id(app: &App, tenant: &str, id: &str) -> anyhow::Result<Option<Share>> {
    let r = sqlx::query(concat!("SELECT * FROM shares WHERE tenant = ? AND id = ? AND ", live!(), ""))
        .bind(tenant)
        .bind(id)
        .bind(now_ms())
        .fetch_optional(&app.db)
        .await?;
    Ok(r.as_ref().map(row))
}

/// Whether a share opens `who`'s `verb` of `target`, which the policy refused only because no rule allows it: the
/// reason to record when it does. Only a person's `read` of a page; the sharer must still be allowed to `share` it,
/// decided the way their own request would be (every tenant, a role window that's closed, membership), only looking.
pub async fn opens(
    app: &App,
    scope: Scope<'_>,
    (who, verb, target): (&str, &str, &str),
) -> anyhow::Result<Option<String>> {
    if !(verb == VERB || verb == EDIT) || !shareable(target) {
        return Ok(None);
    }
    let Some(handle) = who.strip_prefix("person:") else { return Ok(None) };
    let Some(person) = scope.tenant.people.get(handle) else { return Ok(None) };
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND person = ? AND target = ? AND verb = ? AND ",
        live!(),
        ""
    ))
    .bind(&scope.tenant.id)
    .bind(&person.id)
    .bind(target)
    .bind(verb)
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    for s in rows.iter().map(row) {
        let Some(sharer) = sharer_name(scope.tenant, &s.by) else { continue };
        if !still_shares(app, &scope.tenant.id, &sharer, target).await {
            continue;
        }
        if verb == VERB {
            return Ok(Some(format!("shared with them by {sharer} (share {})", s.id)));
        }
        // Changing it: only while the sharer may change it themselves, so nobody gives what they don't have.
        if still_writes(app, &scope.tenant.id, &sharer, target).await {
            return Ok(Some(format!("shared with them to change by {sharer} (share {})", s.id)));
        }
    }
    Ok(None)
}

/// Whether `sharer` may still share `target`: allowed by the rules, or allowed once its person approves (its approval
/// was given when it shared). Boxed: it decides through `authz::say_in`, which asks [`opens`] (never for `share`).
fn still_shares<'a>(
    app: &'a App,
    tenant: &'a str,
    sharer: &'a str,
    target: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
    Box::pin(async move {
        matches!(
            crate::authz::dry(app, tenant, sharer, "share", target).await,
            crate::authz::Dry::Allowed { .. } | crate::authz::Dry::Ask { .. }
        )
    })
}

/// Whether `sharer` may still change `target` themselves (allowed, or allowed once its person approves). Boxed for
/// the same reason as [`still_shares`].
fn still_writes<'a>(
    app: &'a App,
    tenant: &'a str,
    sharer: &'a str,
    target: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
    Box::pin(async move {
        matches!(
            crate::authz::dry(app, tenant, sharer, EDIT, target).await,
            crate::authz::Dry::Allowed { .. } | crate::authz::Dry::Ask { .. }
        )
    })
}

/// Whether a `chat` share lets `who` (`person:<handle>`) say something to `session` (`<tab>@<node>`) through the chat
/// of `page` (`page:<space>/<folder>`, which the pages service says names that session): the reason to record when it
/// does. The sharer must still be allowed to share the page and to attach to the session themselves, so nobody gives
/// what they don't have.
pub async fn chat_opens(
    app: &App,
    tenant: &str,
    who: &str,
    page: &str,
    session: &str,
) -> anyhow::Result<Option<String>> {
    if !shareable(page) {
        return Ok(None);
    }
    let fleet = app.authz.fleet(&app.db).await?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(None) };
    let Some(handle) = who.strip_prefix("person:") else { return Ok(None) };
    let Some(person) = t.people.get(handle) else { return Ok(None) };
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND person = ? AND target = ? AND verb = 'chat' AND ",
        live!(),
        ""
    ))
    .bind(&t.id)
    .bind(&person.id)
    .bind(page)
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    for r in &rows {
        // Only for the session it was made for.
        if r.get::<Option<String>, _>("session").as_deref() != Some(session) {
            continue;
        }
        let s = row(r);
        let Some(sharer) = sharer_name(t, &s.by) else { continue };
        if still_shares(app, &t.id, &sharer, page).await
            && !matches!(crate::authz::dry(app, &t.id, &sharer, "attach", session).await, crate::authz::Dry::Denied)
        {
            return Ok(Some(format!("through the chat of {page}, shared by {sharer} (share {})", s.id)));
        }
    }
    Ok(None)
}

/// Whether `who` doing `verb` to `target` is refused only because no rule allows it, with no reason asked for: the one
/// gap a share may fill. A `deny`, an `only`, a closed window, membership, or a `justify:` rule leaves it refused.
pub async fn only_by_default(app: &App, tenant: &str, who: &str, verb: &str, target: &str) -> Result<bool, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(false) };
    let Some(p) = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)? else { return Ok(false) };
    if !crate::windows::closed_roles(&app.db, tenant, &p, who).await.map_err(RpcError::internal)?.is_empty() {
        return Ok(false);
    }
    let scope = Scope::from_home(&fleet, t, Some(tenant));
    let d = p.decide_in(Some(scope), who, verb, target, false).map_err(RpcError::internal)?;
    Ok(!d.allowed && d.unmatched && !p.needs_justification_in(Some(scope), who, verb, target))
}

/// What sharing came to.
pub enum Shared {
    Done(Share),
    /// Waiting for the sharer's person to approve it: the request's ID and the reason.
    Pending(String, String),
}

/// `by` (a person's ID, or an agent) opens `target` to the person with `handle`, until `until` (ms) or for good.
/// Decided and audited as `by`'s `share`; a live share of the same page to the same person is extended instead.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub async fn create(
    app: &App,
    tenant: &str,
    by: &str,
    handle: &str,
    target: &str,
    until: Option<i64>,
    why: Option<&str>,
    chat: Option<&str>,
) -> Result<Shared, RpcError> {
    create_titled(app, tenant, by, handle, target, until, why, chat, false, None).await
}

/// [`create`], with the page's title for what the person is told (the Share pane knows it; an agent's share doesn't).
/// A new share tells the person: `person.shared` on the `people` channel, for notifiers such as the Slack plugin.
#[allow(clippy::too_many_arguments)]
pub async fn create_titled(
    app: &App,
    tenant: &str,
    by: &str,
    handle: &str,
    target: &str,
    until: Option<i64>,
    why: Option<&str>,
    chat: Option<&str>,
    edit: bool,
    title: Option<&str>,
) -> Result<Shared, RpcError> {
    if !shareable(target) {
        return Err(RpcError::invalid_params(format!(
            "{target} can't be shared: only a page, page:<space>/<folder>, can be opened to a person"
        )));
    }
    if let Some(session) = chat
        && !crate::directory::is_agent_side(session)
    {
        return Err(RpcError::invalid_params(format!(
            "{session}: a chat share names the page's session, <tab>@<node>"
        )));
    }
    let now = now_ms();
    if let Some(u) = until {
        if u <= now {
            return Err(RpcError::invalid_params("that time has already passed"));
        }
        if u - now > MAX_MS {
            return Err(RpcError::invalid_params("a share lasts a year at most"));
        }
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::no_such("no such tenant", vec![]))?;
    let handle = handle.trim().trim_start_matches("person:").trim_start_matches('@');
    let Some(person) = t.people.get(handle).filter(|p| p.role != crate::people::AUTOMATION) else {
        return Err(RpcError::refused(format!("nobody here is called {handle}")));
    };
    let sharer = sharer_name(t, by).ok_or_else(|| RpcError::refused("only a member of the tenant shares"))?;
    if person.id == by {
        return Err(RpcError::refused("that's you: a page is yours to read already"));
    }
    let what = format!("open {target} to person:{handle}");
    let why = match why.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) => format!("{what}: {w}"),
        None => what.clone(),
    };
    let out = crate::authz::check_names(app, tenant, &sharer, "share", &[target.to_string()], None, Some(&why)).await?;
    if let Some(id) = out.pending {
        let reason = out.refusal.map(|e| e.message).unwrap_or_default();
        return Ok(Shared::Pending(id, reason));
    }
    if let Some(e) = out.refusal {
        return Err(e);
    }
    if edit && matches!(crate::authz::dry(app, tenant, &sharer, EDIT, target).await, crate::authz::Dry::Denied) {
        return Err(RpcError::refused(format!("you may not change {target} yourself, so you can't let them")));
    }
    // One share per sharer: sharing again extends your own, never someone else's.
    let (id, new) = upsert(app, &t.id, &person.id, VERB, target, by, &why, until, None).await?;
    let mut chat_new = false;
    if let Some(session) = chat {
        chat_new = upsert(app, &t.id, &person.id, CHAT, target, by, &why, until, Some(session)).await?.1;
    } else {
        // Shared again without it: they can no longer ask its agent, through this sharer.
        sqlx::query(concat!(
            "UPDATE shares SET ended_at = ?, ended_by = ? WHERE tenant = ? AND person = ? AND target = ? AND verb = ? ",
            "AND by = ? AND ended_at IS NULL"
        ))
        .bind(now)
        .bind(&sharer)
        .bind(&t.id)
        .bind(&person.id)
        .bind(target)
        .bind(CHAT)
        .bind(by)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    }
    let mut edit_new = false;
    if edit {
        edit_new = upsert(app, &t.id, &person.id, EDIT, target, by, &why, until, None).await?.1;
    } else {
        // Shared again without it: they can no longer change it, through this sharer.
        sqlx::query(concat!(
            "UPDATE shares SET ended_at = ?, ended_by = ? WHERE tenant = ? AND person = ? AND target = ? AND verb = ? ",
            "AND by = ? AND ended_at IS NULL"
        ))
        .bind(now)
        .bind(&sharer)
        .bind(&t.id)
        .bind(&person.id)
        .bind(target)
        .bind(EDIT)
        .bind(by)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    }
    let s = by_id(app, &t.id, &id).await.map_err(RpcError::internal)?.ok_or_else(|| RpcError::internal("lost"))?;
    let shared = crate::audit::Entry {
        decision: "allowed".into(),
        subject: sharer.clone(),
        verb: "share".into(),
        target: target.into(),
        reason: format!(
            "share {id}: opened to person:{handle}{}{}{}",
            if chat.is_some() { ", who may ask its agent through its chat" } else { "" },
            if edit { ", who may change it" } else { "" },
            until_text(until)
        ),
    };
    app.audit.record(&app.db, &t.id, shared).await.map_err(RpcError::internal)?;
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "share.created".into(),
        subject: Some(format!("{sharer} -> person:{handle}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("{sharer} opened {target} to person:{handle}"),
        body: json!({"id": id, "to": target, "with": format!("person:{handle}"), "by": sharer, "until": until, "chat": chat, "edit": edit}),
    };
    let _ = crate::route::publish(app, &t.id, e, "fleetlayer shares").await;
    // Told once: when the page is first opened to them, or when they may now also ask its agent. Extending a share
    // they already have tells nobody.
    if new || chat_new || edit_new {
        let told =
            Told { sharer: &sharer, person: &person.id, handle, target, title, chat: chat.is_some(), edit, until };
        tell(app, &fleet, t, told).await;
    }
    Ok(Shared::Done(s))
}

/// What a person is told about a new share.
struct Told<'a> {
    sharer: &'a str,
    person: &'a str,
    handle: &'a str,
    target: &'a str,
    title: Option<&'a str>,
    chat: bool,
    /// They may change the page too.
    edit: bool,
    until: Option<i64>,
}

/// Publish `person.shared` on the `people` channel (only the control plane publishes there, and only a notifier a
/// rule names hears it): who shared what with whom, with the page's link when the pages service has said its address.
/// An agent's share names its person, with the agent in `via`.
async fn tell(app: &App, fleet: &crate::directory::Fleet, t: &Tenant, told: Told<'_>) {
    let people = match crate::people::people(&app.db).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("telling {} of a share: {e:#}", told.handle);
            return;
        }
    };
    let name_of = |id: &str, handle: &str| {
        let n = people.iter().find(|p| p.id == id).map(|p| crate::mentions::plain(&p.display_name, 60));
        n.filter(|n| !n.is_empty()).unwrap_or_else(|| handle.to_string())
    };
    let person_named = |who: &str| {
        let h = who.strip_prefix("person:")?;
        let p = t.people.get(h)?;
        Some((who.to_string(), name_of(&p.id, h)))
    };
    let (from, from_name, via) = if crate::directory::is_agent_side(told.sharer) {
        match person_named(&t.node_owner(fleet, told.sharer)) {
            Some((who, name)) => (who, name, Some(told.sharer.to_string())),
            None => (told.sharer.to_string(), told.sharer.to_string(), None),
        }
    } else {
        person_named(told.sharer)
            .map(|(w, n)| (w, n, None))
            .unwrap_or_else(|| (told.sharer.to_string(), told.sharer.to_string(), None))
    };
    let page = told.target.trim_start_matches("page:");
    let link = pages_base(app, &t.id).await.map(|b| format!("{b}/{page}/"));
    let title = told.title.map(|s| crate::mentions::plain(s, 120)).filter(|s| !s.is_empty());
    let to_name = name_of(told.person, told.handle);
    let email = people.iter().find(|p| p.id == told.person).and_then(|p| p.email.clone());
    let e = fleetlayer_protocol::ext::Event {
        channel: crate::mentions::CHANNEL.into(),
        kind: "person.shared".into(),
        subject: Some(format!("person:{}", told.handle)),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("{from_name} shared {} with {to_name}", title.as_deref().unwrap_or(page)),
        body: json!({
            "to": format!("person:{}", told.handle),
            "toId": told.person,
            "toName": to_name,
            "email": email,
            "from": from,
            "fromName": from_name,
            "via": via,
            "what": told.target,
            "title": title,
            "link": link,
            "chat": told.chat,
            "edit": told.edit,
            "until": told.until,
        }),
    };
    let _ = crate::route::publish(app, &t.id, e, crate::mentions::SOURCE).await;
}

/// A pages service's public address as it says it (`base` on [`get_hosted`]), checked: `https://<host>[:port][/path]`,
/// or `http://` only on a loopback or LAN host, with no credentials, query or fragment. It is only ever put into links
/// people are told, never fetched. Without a trailing slash; `None` when it isn't one.
pub fn checked_base(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('/');
    if s.len() > 300 || s.chars().any(|c| c.is_whitespace() || c.is_control() || "<>|\"'`{}?#@\\".contains(c)) {
        return None;
    }
    let (https, rest) = match (s.strip_prefix("https://"), s.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (None, Some(r)) => (false, r),
        _ => return None,
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split_once(']').map(|(h, _)| h)?,
        None => authority
            .rsplit_once(':')
            .map_or(authority, |(h, port)| if port.chars().all(|c| c.is_ascii_digit()) { h } else { authority }),
    };
    if host.is_empty() || host.contains(':') && !authority.starts_with('[') {
        return None;
    }
    if !https && !lan_host(host) {
        return None;
    }
    Some(s.to_string())
}

/// A host only this network reaches: loopback, a private or link-local address, or a local name.
fn lan_host(host: &str) -> bool {
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_loopback() || a.is_private() || a.is_link_local(),
        Ok(std::net::IpAddr::V6(a)) => a.is_loopback() || (a.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => {
            let h = host.to_ascii_lowercase();
            h == "localhost"
                || [".localhost", ".local", ".lan", ".internal", ".home.arpa"].iter().any(|s| h.ends_with(s))
        }
    }
}

/// The newest address the tenant's pages service has said.
pub async fn pages_base(app: &App, tenant: &str) -> Option<String> {
    sqlx::query_scalar("SELECT url FROM pages_bases WHERE tenant = ?")
        .bind(tenant)
        .fetch_optional(&app.db)
        .await
        .ok()
        .flatten()
}

/// The live share of `verb` on `target` to `person` by `by`, extended to `until`, or a new one: its ID, and whether
/// it's new.
#[allow(clippy::too_many_arguments)]
async fn upsert(
    app: &App,
    tenant: &str,
    person: &str,
    verb: &str,
    target: &str,
    by: &str,
    why: &str,
    until: Option<i64>,
    session: Option<&str>,
) -> Result<(String, bool), RpcError> {
    let now = now_ms();
    let existing = sqlx::query(concat!(
        "SELECT id FROM shares WHERE tenant = ? AND person = ? AND target = ? AND verb = ? AND by = ? AND ",
        live!(),
        ""
    ))
    .bind(tenant)
    .bind(person)
    .bind(target)
    .bind(verb)
    .bind(by)
    .bind(now)
    .fetch_optional(&app.db)
    .await
    .map_err(RpcError::internal)?;
    if let Some(r) = existing {
        let id: String = r.get(0);
        sqlx::query("UPDATE shares SET until = ?, why = ?, session = ? WHERE id = ?")
            .bind(until)
            .bind(why)
            .bind(session)
            .bind(&id)
            .execute(&app.db)
            .await
            .map_err(RpcError::internal)?;
        return Ok((id, false));
    }
    let id = format!("sh_{}", new_id());
    sqlx::query(
        "INSERT INTO shares (id, tenant, person, verb, target, by, why, created_at, until, session)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(tenant)
    .bind(person)
    .bind(verb)
    .bind(target)
    .bind(by)
    .bind(why)
    .bind(now)
    .bind(until)
    .bind(session)
    .execute(&app.db)
    .await
    .map_err(RpcError::internal)?;
    Ok((id, true))
}

fn until_text(until: Option<i64>) -> String {
    match until.and_then(|u| jiff::Timestamp::from_millisecond(u).ok()) {
        Some(t) => format!(" until {t}"),
        None => String::new(),
    }
}

/// Who ends a share.
pub enum Ender<'a> {
    /// A member (a person's ID, or an agent): its sharer, the person it opened the page to, or anyone who may share
    /// the page now.
    Member(&'a str),
    /// The pages service (its speak token's name), when the page's folder is gone: a folder made again under the same
    /// name never inherits a share.
    Service(&'a str),
}

/// End a share, recorded in the audit log and published as `share.ended`.
pub async fn end(app: &App, tenant: &str, actor: Ender<'_>, id: &str) -> Result<Share, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::no_such("no such tenant", vec![]))?;
    let Some(s) = by_id(app, &t.id, id).await.map_err(RpcError::internal)? else {
        return Err(RpcError::no_such(&format!("no share {id}, or it has ended"), vec![]));
    };
    let who = match actor {
        Ender::Service(name) => format!("service:{name} (the page's folder is gone)"),
        Ender::Member(a) => {
            let name =
                sharer_name(t, a).ok_or_else(|| RpcError::refused("only a member of the tenant ends a share"))?;
            let own = a == s.by || a == s.person;
            if !own {
                let out =
                    crate::authz::check_names(app, &t.id, &name, "share", std::slice::from_ref(&s.target), None, None)
                        .await?;
                if let Some(e) = out.refusal {
                    return Err(e);
                }
            }
            name
        }
    };
    sqlx::query("UPDATE shares SET ended_at = ?, ended_by = ? WHERE id = ? AND ended_at IS NULL")
        .bind(now_ms())
        .bind(&who)
        .bind(id)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    // Without the page, no asking its agent or changing it either.
    if s.verb == VERB {
        sqlx::query(concat!(
            "UPDATE shares SET ended_at = ?, ended_by = ? WHERE tenant = ? AND person = ? AND target = ? AND by = ? ",
            "AND verb IN ('chat', 'write') AND ended_at IS NULL"
        ))
        .bind(now_ms())
        .bind(&who)
        .bind(&t.id)
        .bind(&s.person)
        .bind(&s.target)
        .bind(&s.by)
        .execute(&app.db)
        .await
        .map_err(RpcError::internal)?;
    }
    let handle = t.handles.get(&s.person).map_or_else(|| s.person.clone(), |h| format!("person:{h}"));
    let entry = crate::audit::Entry {
        decision: "allowed".into(),
        subject: who,
        verb: "share".into(),
        target: s.target.clone(),
        reason: format!("share {id} ended: {} no longer opened to {handle}", s.target),
    };
    let ended_by = entry.subject.clone();
    app.audit.record(&app.db, &t.id, entry).await.map_err(RpcError::internal)?;
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "share.ended".into(),
        subject: Some(format!("{ended_by} -> {handle}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("{} is no longer opened to {handle}", s.target),
        body: json!({"id": id, "to": s.target, "with": handle, "by": ended_by}),
    };
    let _ = crate::route::publish(app, &t.id, e, "fleetlayer shares").await;
    Ok(s)
}

/// An admin ends a share from the command line (`fleetlayer-control shares remove`), recorded through the audit outbox.
pub async fn remove(db: &crate::db::Db, tenant: &str, id: &str, actor: &str) -> anyhow::Result<bool> {
    let r =
        sqlx::query("UPDATE shares SET ended_at = ?, ended_by = ? WHERE tenant = ? AND id = ? AND ended_at IS NULL")
            .bind(now_ms())
            .bind(actor)
            .bind(tenant)
            .bind(id)
            .execute(db)
            .await?;
    if r.rows_affected() == 0 {
        return Ok(false);
    }
    let target: String = sqlx::query_scalar("SELECT target FROM shares WHERE id = ?").bind(id).fetch_one(db).await?;
    crate::people::log(db, tenant, actor, "share", &target, &format!("share {id} ended by an admin")).await?;
    Ok(true)
}

/// A share for people and agents to read: who it's with by handle and name, who shared it, when, until when.
pub async fn json_of(app: &App, tenant: &Tenant, s: &Share) -> Value {
    let names = crate::people::people(&app.db).await.unwrap_or_default();
    let name = |id: &str| names.iter().find(|p| p.id == id).map(|p| p.display_name.clone()).unwrap_or_default();
    let ts = |ms: i64| jiff::Timestamp::from_millisecond(ms).ok().map(|t| t.to_string());
    json!({
        "id": s.id,
        "to": s.target,
        "with": {"id": s.person, "handle": tenant.handles.get(&s.person), "name": name(&s.person)},
        "by": sharer_name(tenant, &s.by).unwrap_or_else(|| s.by.clone()),
        "at": ts(s.at),
        "until": s.until.and_then(ts),
    })
}

/// The shares to show, one per person and sharer: each `read` share, with `chat` when the same sharer also let them
/// ask the page's agent.
async fn list_json(app: &App, tenant: &Tenant, shares: &[Share]) -> Vec<Value> {
    let mut out = vec![];
    for s in shares.iter().filter(|s| s.verb == VERB) {
        let mut v = json_of(app, tenant, s).await;
        let chat =
            shares.iter().find(|c| c.verb == CHAT && c.person == s.person && c.target == s.target && c.by == s.by);
        v["chat"] = json!(chat.is_some());
        v["chatSession"] = json!(chat.and_then(|c| c.session.clone()));
        v["edit"] = json!(
            shares.iter().any(|e| e.verb == EDIT && e.person == s.person && e.target == s.target && e.by == s.by)
        );
        out.push(v);
    }
    out
}

/// Whether `who` may share `target` now, only looking (no approval filed, nothing recorded).
async fn may_share(app: &App, tenant: &str, who: &str, target: &str) -> bool {
    !matches!(crate::authz::dry(app, tenant, who, "share", target).await, crate::authz::Dry::Denied)
}

// ------------------------------------------------------------ from a session (`fleetlayer pages share`)

/// `link/pages_share` from `node`: the calling session (`<caller>@<node>`) shares, stops sharing or lists.
pub async fn from_session(
    app: &App,
    tenant: &str,
    node: &str,
    req: fleetlayer_protocol::link::PagesShare,
) -> Result<Value, RpcError> {
    let caller = req.caller.trim();
    if caller.is_empty() || caller.contains('@') {
        return Err(RpcError::invalid_params("caller: the session's tab name, or - for a shell"));
    }
    let who = format!("{caller}@{node}");
    if !shareable(&req.to) {
        return Err(RpcError::invalid_params(format!("{}: say the page as <space>/<folder>", req.to)));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::no_such("no such tenant", vec![]))?;
    let with = || req.with.as_deref().ok_or_else(|| RpcError::invalid_params("say whom: --with <handle>"));
    match req.action.as_str() {
        "add" => {
            let until = parse_until(req.until.as_deref())?;
            // An agent's chat share is for its own session, the page's agent.
            let chat = req.chat.then_some(who.as_str());
            // Changing it too: only while the agent may change it itself (checked in `create_titled`), and only when
            // its person asked (the pages skill says so).
            let why = req.justification.as_deref();
            match create_titled(app, tenant, &who, with()?, &req.to, until, why, chat, req.edit, None).await? {
                Shared::Done(s) => Ok(json!({"share": json_of(app, t, &s).await})),
                Shared::Pending(id, reason) => Ok(json!({"pending": id, "reason": reason})),
            }
        }
        "remove" => {
            let handle = with()?.trim().trim_start_matches("person:").trim_start_matches('@').to_string();
            let person =
                t.people.get(&handle).ok_or_else(|| RpcError::refused(format!("nobody here is called {handle}")))?;
            let live = of_target(app, tenant, &req.to).await.map_err(RpcError::internal)?;
            let s = live
                .into_iter()
                .find(|s| s.person == person.id)
                .ok_or_else(|| RpcError::no_such(&format!("{} isn't shared with person:{handle}", req.to), vec![]))?;
            end(app, tenant, Ender::Member(&who), &s.id).await?;
            Ok(json!({"ended": true}))
        }
        "list" => {
            if !may_share(app, tenant, &who, &req.to).await {
                return Err(RpcError::refused(format!("{who} may not share {}, so it can't list its shares", req.to)));
            }
            let live = of_target(app, tenant, &req.to).await.map_err(RpcError::internal)?;
            Ok(json!({"shares": list_json(app, t, &live).await}))
        }
        other => Err(RpcError::invalid_params(format!("action {other}: add, remove or list"))),
    }
}

// ------------------------------------------------------------ the HTTP API, as a person

/// The person a request acts for: their own device, or a speak token (the pages service) naming them in
/// `Fleetlayer-Person`. Never a delegate token: the dashboard acts for whoever is signed in to it, and sharing someone's
/// pages isn't one of the things it does for them.
async fn acting(
    app: &App,
    headers: &HeaderMap,
    what: &str,
    to: &str,
) -> Result<(String, String, String), (StatusCode, String)> {
    if crate::devices::of(app, headers).await?.is_none() && speak_token(app, headers).await?.is_none() {
        return Err((
            StatusCode::FORBIDDEN,
            "sharing is done by a person: from their device, or the pages service acting for them".into(),
        ));
    }
    crate::api::acting_person(app, headers, what, to).await
}

/// The name of the request's speak token, if it has one.
pub(crate) async fn speak_token(app: &App, headers: &HeaderMap) -> Result<Option<String>, (StatusCode, String)> {
    let Some(token) =
        headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
    else {
        return Ok(None);
    };
    Ok(match crate::db::token_info(&app.db, token).await.map_err(internal)? {
        Some((tenant, scope, name)) if scope == "speak" && tenant == crate::db::DEFAULT_TENANT => Some(name),
        _ => None,
    })
}

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

fn status(e: RpcError) -> (StatusCode, String) {
    crate::api::rpc_status(e)
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

async fn tenant_of(app: &App, tenant: &str) -> Result<Arc<crate::directory::Fleet>, (StatusCode, String)> {
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    if fleet.tenant(tenant).is_none() {
        return Err((StatusCode::NOT_FOUND, "no tenant".into()));
    }
    Ok(fleet)
}

#[derive(Debug, serde::Deserialize)]
pub struct SharesQuery {
    /// `page:<space>/<folder>`: that page's shares.
    to: Option<String>,
    /// `me`: the shares to the person asking.
    with: Option<String>,
}

/// `GET /v1/shares?to=page:<space>/<folder>` (that page's shares, all of them for someone who may share it, else only
/// their own) or `?with=me` (the pages shared with the person asking). As a person: their device, or a delegate or
/// speak token naming them in `Fleetlayer-Person`.
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<SharesQuery>) -> ApiResult {
    let target = q.to.as_deref().unwrap_or_default();
    let (tenant, who, person) = acting(&app, &headers, "reads shares", target).await?;
    let fleet = tenant_of(&app, &tenant).await?;
    let t = fleet.tenant(&tenant).expect("checked");
    if q.with.as_deref() == Some("me") {
        let mine = to_person(&app, &tenant, &person).await.map_err(internal)?;
        return Ok(Json(json!({"shares": list_json(&app, t, &mine).await})));
    }
    if !shareable(target) {
        return Err((StatusCode::BAD_REQUEST, "ask with ?to=page:<space>/<folder> or ?with=me".into()));
    }
    let all = of_target(&app, &tenant, target).await.map_err(internal)?;
    let may = may_share(&app, &tenant, &who, target).await;
    let shown: Vec<Share> = all.into_iter().filter(|s| may || s.person == person).collect();
    Ok(Json(json!({"shares": list_json(&app, t, &shown).await, "may_share": may})))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostShare {
    to: String,
    /// The person's handle.
    with: String,
    /// RFC 3339; none: until it's ended.
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    why: Option<String>,
    /// They may also ask the page's agent for changes, through its chat ([`chat_opens`]).
    #[serde(default)]
    chat: bool,
    /// With `chat`: the page's session (`<tab>@<node>`), the only one the share lets them ask.
    #[serde(default)]
    session: Option<String>,
    /// They may also change the page from the browser (`write` on it), while the sharer may.
    #[serde(default)]
    edit: bool,
    /// The page's title, for what the person is told.
    #[serde(default)]
    title: Option<String>,
}

fn parse_until(u: Option<&str>) -> Result<Option<i64>, RpcError> {
    match u.map(str::trim).filter(|u| !u.is_empty()) {
        None => Ok(None),
        Some(u) => u
            .parse::<jiff::Timestamp>()
            .map(|t| Some(t.as_millisecond()))
            .map_err(|e| RpcError::invalid_params(format!("until {u:?}: {e}"))),
    }
}

/// `POST /v1/shares {to, with, until?, why?}`: the person opens a page to another, decided as their `share`. Answers
/// `{share}`, or `{pending, reason}` while it waits for an approval.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<PostShare>) -> ApiResult {
    let (tenant, _who, person) = acting(&app, &headers, "shares a page", &b.to).await?;
    let until = parse_until(b.until.as_deref()).map_err(status)?;
    if b.chat && b.session.is_none() {
        return Err((StatusCode::BAD_REQUEST, "a chat share names the page's session: session: <tab>@<node>".into()));
    }
    let chat = if b.chat { b.session.as_deref() } else { None };
    let created = create_titled(
        &app,
        &tenant,
        &person,
        &b.with,
        &b.to,
        until,
        b.why.as_deref(),
        chat,
        b.edit,
        b.title.as_deref(),
    );
    match created.await.map_err(status)? {
        Shared::Done(s) => {
            let fleet = tenant_of(&app, &tenant).await?;
            Ok(Json(json!({"share": json_of(&app, fleet.tenant(&tenant).expect("checked"), &s).await})))
        }
        Shared::Pending(id, reason) => Ok(Json(json!({"pending": id, "reason": reason}))),
    }
}

/// `POST /v1/shares/<id>/end`: the sharer, the person it's shared with, or someone who may share the page ends it.
/// With the pages service's speak token and no `Fleetlayer-Person`: the service ends a share whose page's folder is gone.
pub async fn post_end(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    if headers.get(crate::api::PERSON_HEADER).is_none()
        && let Some(name) = speak_token(&app, &headers).await?
    {
        end(&app, crate::db::DEFAULT_TENANT, Ender::Service(&name), &id).await.map_err(status)?;
        return Ok(Json(json!({"ended": true})));
    }
    let (tenant, _who, person) = acting(&app, &headers, "ends a share", &id).await?;
    end(&app, &tenant, Ender::Member(&person), &id).await.map_err(status)?;
    Ok(Json(json!({"ended": true})))
}

#[derive(Debug, serde::Deserialize)]
pub struct HostedQuery {
    /// The spaces the service hosts, separated by commas.
    spaces: String,
    /// The service's public address (`https://pages.example.com`), for the links people are told ([`checked_base`]).
    #[serde(default)]
    base: Option<String>,
}

/// `GET /v1/shares/hosted?spaces=a,b[&base=<its address>]`, with the pages service's speak token: the live shares of
/// pages in its spaces (`{id, to}` only), so it can end those whose folder is gone. `base` records its public address
/// for the links people are told ([`checked_base`]).
pub async fn get_hosted(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HostedQuery>) -> ApiResult {
    if speak_token(&app, &headers).await?.is_none() {
        return Err((StatusCode::FORBIDDEN, "only the pages service's speak token lists the shares it hosts".into()));
    }
    if let Some(base) = q.base.as_deref().and_then(checked_base) {
        sqlx::query(concat!(
            "INSERT INTO pages_bases (tenant, url, at) VALUES (?, ?, ?) ",
            "ON CONFLICT(tenant) DO UPDATE SET url = excluded.url, at = excluded.at"
        ))
        .bind(crate::db::DEFAULT_TENANT)
        .bind(&base)
        .bind(now_ms())
        .execute(&app.db)
        .await
        .map_err(internal)?;
    }
    let spaces: Vec<&str> = q.spaces.split(',').map(str::trim).filter(|s| crate::pages::valid_name(s)).collect();
    let mut out = vec![];
    for (s, _) in all(&app.db, crate::db::DEFAULT_TENANT, false).await.map_err(internal)? {
        let space = s.target.strip_prefix("page:").and_then(|t| t.split_once('/')).map(|(sp, _)| sp);
        if space.is_some_and(|sp| spaces.contains(&sp)) {
            out.push(json!({"id": s.id, "to": s.target}));
        }
    }
    Ok(Json(json!({"shares": out})))
}

#[derive(Debug, serde::Deserialize)]
pub struct PeopleQuery {
    to: String,
}

/// `GET /v1/shares/people?to=page:<space>/<folder>`: whom the person may open that page to (the tenant's people who
/// sign in, but them), for the Share pane's suggestions. Empty unless they may share it.
pub async fn get_people(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<PeopleQuery>) -> ApiResult {
    let (tenant, who, person) = acting(&app, &headers, "lists people to share with", &q.to).await?;
    if !shareable(&q.to) || !may_share(&app, &tenant, &who, &q.to).await {
        return Ok(Json(json!({"people": []})));
    }
    let fleet = tenant_of(&app, &tenant).await?;
    let t = fleet.tenant(&tenant).expect("checked");
    let names = crate::people::people(&app.db).await.map_err(internal)?;
    let people: Vec<Value> = t
        .people
        .iter()
        .filter(|(_, p)| p.id != person && p.role != crate::people::AUTOMATION)
        .filter(|(_, p)| names.iter().any(|n| n.id == p.id && n.sign_in))
        .map(|(h, p)| {
            let name = names.iter().find(|n| n.id == p.id).map(|n| n.display_name.clone()).unwrap_or_default();
            json!({"handle": h, "name": name})
        })
        .collect();
    Ok(Json(json!({"people": people})))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::people::{self, NewInvite, Redeemer};

    async fn app() -> App {
        App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        }
    }

    async fn join(app: &App, handle: &str, role: &str) -> String {
        let i = NewInvite { handle, role, teams: &[], person: None };
        let code = people::invite(&app.db, "default", i, "admin").await.unwrap();
        people::invite_redeem(&app.db, &code, Redeemer::New { display_name: handle }).await.unwrap().person
    }

    const PAGE: &str = "page:nathan/2026-12-01-qa";

    const POLICY: &str = "version: 2\ndefault: deny\nask: []\nowners:\n  \"page:nathan/*\": person:nathan\n";

    async fn reads(app: &App, who: &str, target: &str) -> bool {
        crate::authz::check(app, "default", who, "read", target).await.is_ok()
    }

    /// Nathan and David; Nathan owns the space `nathan`.
    async fn example() -> (App, String, String) {
        let app = app().await;
        let nathan = join(&app, "nathan", "admin").await;
        let david = join(&app, "david", "member").await;
        crate::authz::store(&app.db, "default", POLICY).await.unwrap();
        (app, nathan, david)
    }

    fn done(s: Shared) -> Share {
        match s {
            Shared::Done(s) => s,
            Shared::Pending(id, r) => panic!("waiting on {id}: {r}"),
        }
    }

    /// A share opens one page to one person, for reading, and nothing else: not the space, not another page, not
    /// writing. Each share is in the audit log.
    #[tokio::test]
    async fn a_share_opens_one_page_to_one_person_for_reading() {
        let (app, nathan, _) = example().await;
        assert!(!reads(&app, "person:david", PAGE).await);
        let s =
            done(create(&app, "default", &nathan, "david", PAGE, None, Some("the QA results"), None).await.unwrap());
        assert!(reads(&app, "person:david", PAGE).await);
        assert!(!reads(&app, "person:david", "page:nathan/*").await, "the space list stays closed");
        assert!(!reads(&app, "person:david", "page:nathan/2026-12-02-other").await);
        assert!(crate::authz::check(&app, "default", "person:david", "write", PAGE).await.is_err());
        // Sharing again extends the same share.
        let again = done(create(&app, "default", &nathan, "@david", PAGE, None, None, None).await.unwrap());
        assert_eq!(again.id, s.id);
        let log: Vec<String> = sqlx::query_scalar("SELECT reason FROM audit_log WHERE verb = 'share' ORDER BY seq")
            .fetch_all(&app.db)
            .await
            .unwrap();
        assert!(log.iter().any(|r| r.contains(&format!("share {}: opened to person:david", s.id))), "{log:?}");
        // Ended: closed again.
        end(&app, "default", Ender::Member(&nathan), &s.id).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await);
    }

    /// A share with `edit` also lets the person change that one page (`write`), only while it lasts, only while it's
    /// shared that way, and never a page beside it.
    #[tokio::test]
    async fn an_edit_share_lets_them_change_the_page_until_it_ends() {
        let (app, nathan, _) = example().await;
        let writes = |t: &'static str| {
            let app = &app;
            async move { crate::authz::check(app, "default", "person:david", "write", t).await.is_ok() }
        };
        let share = |edit: bool| create_titled(&app, "default", &nathan, "david", PAGE, None, None, None, edit, None);
        let s = done(share(true).await.unwrap());
        assert!(writes(PAGE).await && reads(&app, "person:david", PAGE).await);
        assert!(!writes("page:nathan/2026-12-02-other").await);
        let listed =
            list_json(&app, example_tenant(&app).await.tenant("default").unwrap(), &all_live(&app).await).await;
        assert_eq!(listed[0]["edit"], true, "{listed:?}");
        // Shared again without it: reading only.
        done(share(false).await.unwrap());
        assert!(!writes(PAGE).await && reads(&app, "person:david", PAGE).await);
        done(share(true).await.unwrap());
        assert!(writes(PAGE).await);
        // Ended: neither.
        end(&app, "default", Ender::Member(&nathan), &s.id).await.unwrap();
        assert!(!writes(PAGE).await && !reads(&app, "person:david", PAGE).await);
    }

    async fn example_tenant(app: &App) -> std::sync::Arc<crate::directory::Fleet> {
        app.authz.fleet(&app.db).await.unwrap()
    }

    async fn all_live(app: &App) -> Vec<Share> {
        all(&app.db, "default", false).await.unwrap().into_iter().map(|(s, _)| s).collect()
    }

    /// A share fills only the gap no rule decides: a deny rule still refuses.
    #[tokio::test]
    async fn a_deny_rule_beats_a_share() {
        let (app, nathan, _) = example().await;
        done(create(&app, "default", &nathan, "david", PAGE, None, None, None).await.unwrap());
        let denied = format!("{POLICY}deny:\n  - {{ who: person:david, can: read, to: \"page:nathan/*\" }}\n");
        crate::authz::store(&app.db, "default", &denied).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await);
    }

    /// A share lasts only while its sharer may still share the page, and until it expires.
    #[tokio::test]
    async fn a_share_ends_with_its_sharers_right_and_its_expiry() {
        let (app, nathan, _) = example().await;
        let s = done(create(&app, "default", &nathan, "david", PAGE, None, None, None).await.unwrap());
        // The space named after Nathan is his unless `owners:` says otherwise (sc-9040 review): give it to a team.
        let moved = "version: 2\ndefault: deny\nask: []\nowners:\n  \"page:nathan/*\": team:archive\n";
        crate::authz::store(&app.db, "default", moved).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "Nathan no longer owns the space");
        crate::authz::store(&app.db, "default", POLICY).await.unwrap();
        assert!(reads(&app, "person:david", PAGE).await);
        sqlx::query("UPDATE shares SET until = ? WHERE id = ?")
            .bind(now_ms() - 1)
            .bind(&s.id)
            .execute(&app.db)
            .await
            .unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "expired");
    }

    /// An agent lets a person change a page only while it may change the page itself (`--edit`).
    #[tokio::test]
    async fn an_agent_shares_a_page_to_change_only_while_it_may_change_it() {
        let (app, _, _) = example().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let share = |edit: bool| fleetlayer_protocol::link::PagesShare {
            to: PAGE.into(),
            action: "add".into(),
            with: Some("david".into()),
            until: None,
            caller: "qa".into(),
            justification: Some("for David's edits".into()),
            chat: false,
            edit,
        };
        let writes = || crate::authz::check(&app, "default", "person:david", "write", PAGE);
        // It may share the page but not change it: the share is refused, and nothing opens.
        let rule = "allow:\n  - { who: qa@laptop, can: [share], to: \"page:nathan/*\" }\n";
        crate::authz::store(&app.db, "default", &format!("{POLICY}{rule}")).await.unwrap();
        assert!(from_session(&app, "default", "laptop", share(true)).await.is_err());
        assert!(!reads(&app, "person:david", PAGE).await);
        // It may change it too: David may now, and only that page.
        let rule = "allow:\n  - { who: qa@laptop, can: [write, share], to: \"page:nathan/*\" }\n";
        crate::authz::store(&app.db, "default", &format!("{POLICY}{rule}")).await.unwrap();
        from_session(&app, "default", "laptop", share(true)).await.unwrap();
        assert!(writes().await.is_ok());
        assert!(
            crate::authz::check(&app, "default", "person:david", "write", "page:nathan/2026-12-02-other")
                .await
                .is_err()
        );
        // Without --edit, reading only.
        from_session(&app, "default", "laptop", share(false)).await.unwrap();
        assert!(writes().await.is_err() && reads(&app, "person:david", PAGE).await);
    }

    /// Only pages, only people of the tenant, never yourself; someone who may not share the page can't.
    #[tokio::test]
    async fn what_can_and_cant_be_shared() {
        let (app, nathan, david) = example().await;
        assert!(create(&app, "default", &nathan, "david", "service:hub", None, None, None).await.is_err());
        assert!(create(&app, "default", &nathan, "nobody", PAGE, None, None, None).await.is_err());
        assert!(create(&app, "default", &nathan, "nathan", PAGE, None, None, None).await.is_err());
        assert!(
            create(&app, "default", &david, "nathan", PAGE, None, None, None).await.is_err(),
            "David doesn't own it"
        );
        let past = now_ms() - 1000;
        assert!(create(&app, "default", &nathan, "david", PAGE, Some(past), None, None).await.is_err());
    }

    /// An agent shares under its policy: Fleetlayer's default `ask:` rules put it to its person first, and a policy
    /// that asks nothing lets it share at once. Its share lasts while it may still share the page.
    #[tokio::test]
    async fn an_agent_shares_under_its_rules() {
        let (app, _, _) = example().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let rule = "allow:\n  - { who: qa@laptop, can: [write, share], to: \"page:nathan/*\" }\n";
        let asking = format!("version: 2\ndefault: deny\nowners:\n  \"page:nathan/*\": person:nathan\n{rule}");
        crate::authz::store(&app.db, "default", &asking).await.unwrap();
        match create(&app, "default", "qa@laptop", "david", PAGE, None, Some("for David's review"), None).await.unwrap()
        {
            Shared::Pending(_, _) => {}
            Shared::Done(_) => panic!("the default asks the person first"),
        }
        crate::authz::store(&app.db, "default", &format!("{POLICY}{rule}")).await.unwrap();
        let s = done(create(&app, "default", "qa@laptop", "david", PAGE, None, None, None).await.unwrap());
        assert_eq!(s.by, "qa@laptop");
        assert!(reads(&app, "person:david", PAGE).await);
        let v = from_session(
            &app,
            "default",
            "laptop",
            fleetlayer_protocol::link::PagesShare {
                to: PAGE.into(),
                action: "list".into(),
                with: None,
                until: None,
                caller: "qa".into(),
                justification: None,
                chat: false,
                edit: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(v["shares"][0]["with"]["handle"], "david");
        crate::authz::store(&app.db, "default", POLICY).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "the agent may no longer share it");
    }

    /// An `only` list beats a share as a deny does; a removed sharer's shares stop.
    #[tokio::test]
    async fn only_lists_and_removal_beat_a_share() {
        let (app, nathan, _) = example().await;
        done(create(&app, "default", &nathan, "david", PAGE, None, None, None).await.unwrap());
        let only = format!("{POLICY}only:\n  - {{ who: person:david, can: read, to: \"page:david/*\" }}\n");
        crate::authz::store(&app.db, "default", &only).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await);
        crate::authz::store(&app.db, "default", POLICY).await.unwrap();
        assert!(reads(&app, "person:david", PAGE).await);
        join(&app, "root", "admin").await; // so Nathan isn't the last admin, who can't be removed
        people::member_remove(&app.db, "default", "nathan", "admin").await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "the sharer left the tenant");
    }

    /// Someone a page was shared with can't share it on or end someone else's share of it, and a third person can't
    /// end it either; the person it was shared with may leave it.
    #[tokio::test]
    async fn no_resharing_and_only_the_right_people_end_a_share() {
        let (app, nathan, david) = example().await;
        let carol = join(&app, "carol", "member").await;
        let s = done(create(&app, "default", &nathan, "david", PAGE, None, None, None).await.unwrap());
        assert!(create(&app, "default", &david, "carol", PAGE, None, None, None).await.is_err());
        assert!(!reads(&app, "person:carol", PAGE).await);
        assert!(end(&app, "default", Ender::Member(&carol), &s.id).await.is_err());
        assert!(reads(&app, "person:david", PAGE).await);
        end(&app, "default", Ender::Member(&david), &s.id).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await);
    }

    /// Sharing again extends only your own share: an agent's short share never cuts its person's open-ended one.
    #[tokio::test]
    async fn each_sharer_keeps_their_own_share() {
        let (app, nathan, _) = example().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let rule = "allow:\n  - { who: qa@laptop, can: share, to: \"page:nathan/*\" }\n";
        crate::authz::store(&app.db, "default", &format!("{POLICY}{rule}")).await.unwrap();
        let mine = done(create(&app, "default", &nathan, "david", PAGE, None, None, None).await.unwrap());
        let soon = now_ms() + 60_000;
        let its = done(create(&app, "default", "qa@laptop", "david", PAGE, Some(soon), None, None).await.unwrap());
        assert_ne!(mine.id, its.id);
        assert_eq!(by_id(&app, "default", &mine.id).await.unwrap().unwrap().until, None);
        sqlx::query("UPDATE shares SET until = ? WHERE id = ?")
            .bind(now_ms() - 1)
            .bind(&its.id)
            .execute(&app.db)
            .await
            .unwrap();
        assert!(reads(&app, "person:david", PAGE).await, "Nathan's own share still holds");
    }

    /// An agent of a role with a window shares only while its window is open, and its shares close with it.
    #[tokio::test]
    async fn a_windowed_agents_shares_close_with_its_window() {
        let (app, _, _) = example().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let policy = format!(
            "{POLICY}roles:\n  ops: {{ who: qa@laptop, activation: window, longest: 1h }}\nallow:\n  - {{ who: qa@laptop, can: share, to: \"page:nathan/*\" }}\n"
        );
        crate::authz::store(&app.db, "default", &policy).await.unwrap();
        assert!(
            create(&app, "default", "qa@laptop", "david", PAGE, None, None, None).await.is_err(),
            "its window is shut"
        );
        let p = app.authz.policy(&app.db, "default").await.unwrap().unwrap();
        crate::windows::open_now(&app.db, "default", &p, "ops", "1h", "person:nathan").await.unwrap();
        done(create(&app, "default", "qa@laptop", "david", PAGE, None, None, None).await.unwrap());
        assert!(reads(&app, "person:david", PAGE).await);
        crate::windows::deactivate_db(&app.db, "default", "ops", "person:nathan").await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await, "the window closed");
    }

    /// Folder names as pages takes them; nothing hidden, private or with a path in it.
    #[test]
    fn shareable_pages() {
        assert!(shareable("page:nathan/2026-12-01-QA results.v2"));
        for bad in [
            "page:nathan/.hidden",
            "page:nathan/_draft",
            "page:nathan/a/b",
            "page:nathan/*",
            "page:nathan/",
            "app:nathan/x",
        ] {
            assert!(!shareable(bad), "{bad}");
        }
    }

    /// The HTTP API acts for a person from their device or the pages service's speak token, never the dashboard's
    /// delegate token; suggestions only for someone who may share the page; the service sees and ends the shares of
    /// its spaces.
    #[tokio::test]
    async fn the_http_api_acts_only_through_a_device_or_the_speak_token() {
        let (app, nathan, _) = example().await;
        let app = Arc::new(app);
        let speak = crate::db::add_token(&app.db, "default", "pages", "speak").await.unwrap();
        let delegate = crate::db::add_token(&app.db, "default", "dashboard", "delegate").await.unwrap();
        let headers = |token: &str, person: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert("authorization", format!("Bearer {token}").parse().unwrap());
            if let Some(p) = person {
                h.insert(crate::api::PERSON_HEADER, p.parse().unwrap());
            }
            h
        };
        let body = || PostShare {
            to: PAGE.into(),
            with: "david".into(),
            until: None,
            why: None,
            chat: false,
            session: None,
            edit: false,
            title: None,
        };
        let e = post(State(app.clone()), headers(&delegate, Some(&nathan)), Json(body())).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        let made = post(State(app.clone()), headers(&speak, Some(&nathan)), Json(body())).await.unwrap();
        let id = made.0["share"]["id"].as_str().unwrap().to_string();
        let ppl =
            get_people(State(app.clone()), headers(&speak, Some(&nathan)), Query(PeopleQuery { to: PAGE.into() }))
                .await
                .unwrap();
        assert_eq!(ppl.0["people"][0]["handle"], "david");
        let david = app.authz.fleet(&app.db).await.unwrap().tenant("default").unwrap().people["david"].id.clone();
        let none =
            get_people(State(app.clone()), headers(&speak, Some(&david)), Query(PeopleQuery { to: PAGE.into() }))
                .await
                .unwrap();
        assert_eq!(none.0["people"], json!([]), "David may not share it");
        let hosted = get_hosted(
            State(app.clone()),
            headers(&speak, None),
            Query(HostedQuery { spaces: "nathan".into(), base: None }),
        )
        .await
        .unwrap();
        assert_eq!(hosted.0["shares"][0]["id"], id.as_str());
        assert!(
            get_hosted(
                State(app.clone()),
                headers(&delegate, None),
                Query(HostedQuery { spaces: "nathan".into(), base: None })
            )
            .await
            .is_err()
        );
        let _ = post_end(State(app.clone()), headers(&speak, None), Path(id)).await.unwrap();
        assert!(!reads(&app, "person:david", PAGE).await);
    }

    /// What the person was told of shares, oldest first: each `person.shared` event's body.
    async fn told(app: &App) -> Vec<Value> {
        let bodies: Vec<String> = sqlx::query_scalar(
            "SELECT body FROM events WHERE kind = 'person.shared' AND channel = 'people' ORDER BY id",
        )
        .fetch_all(&app.db)
        .await
        .unwrap();
        bodies.iter().map(|b| serde_json::from_str(b).unwrap()).collect()
    }

    /// The pages service's address is only ever a link people are told: https, or http on a loopback or LAN host,
    /// with no credentials, query or fragment.
    #[test]
    fn a_pages_address_is_checked_before_its_kept() {
        for (good, kept) in [
            ("https://pages.example.com/", "https://pages.example.com"),
            ("https://pages.example.com:8443/team", "https://pages.example.com:8443/team"),
            ("http://localhost:7670", "http://localhost:7670"),
            ("http://10.5.7.37:7671/", "http://10.5.7.37:7671"),
            ("http://192.168.1.4", "http://192.168.1.4"),
            ("http://[::1]:7670", "http://[::1]:7670"),
            ("http://pages.home.arpa", "http://pages.home.arpa"),
        ] {
            assert_eq!(checked_base(good).as_deref(), Some(kept), "{good}");
        }
        for bad in [
            "http://pages.example.com",
            "http://8.8.8.8",
            "https://user:pw@pages.example.com",
            "https://pages.example.com/?next=x",
            "https://pages.example.com/#x",
            "https://",
            "ftp://pages.example.com",
            "javascript:alert(1)",
            "https://pages example.com",
            "https://pages.example.com/<x>",
            "https://pages.example.com/a|b",
        ] {
            assert_eq!(checked_base(bad), None, "{bad}");
        }
    }

    /// A new share tells the person once (`person.shared` on `people`, which only the control plane publishes), with
    /// the page's link from the address the pages service said, and its title. Extending it tells nobody; adding the
    /// chat tells them again.
    #[tokio::test]
    async fn a_new_share_tells_the_person_once_with_the_pages_link() {
        let (app, nathan, _) = example().await;
        let app = Arc::new(app);
        let speak = crate::db::add_token(&app.db, "default", "pages", "speak").await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {speak}").parse().unwrap());
        let q = HostedQuery { spaces: "nathan".into(), base: Some("https://pages.example.com/".into()) };
        let _ = get_hosted(State(app.clone()), h.clone(), Query(q)).await.unwrap();
        // A later address that isn't one is ignored, never kept.
        let q = HostedQuery { spaces: "nathan".into(), base: Some("http://evil.example.net".into()) };
        let _ = get_hosted(State(app.clone()), h, Query(q)).await.unwrap();

        done(
            create_titled(&app, "default", &nathan, "david", PAGE, None, None, None, false, Some("QA results"))
                .await
                .unwrap(),
        );
        let t = told(&app).await;
        assert_eq!(t.len(), 1);
        assert_eq!(t[0]["to"], "person:david");
        assert_eq!(t[0]["from"], "person:nathan");
        assert_eq!(t[0]["fromName"], "nathan");
        assert_eq!(t[0]["what"], PAGE);
        assert_eq!(t[0]["title"], "QA results");
        assert_eq!(t[0]["link"], "https://pages.example.com/nathan/2026-12-01-qa/");
        assert_eq!(t[0]["chat"], false);
        assert!(t[0]["via"].is_null());
        let source: String = sqlx::query_scalar("SELECT source FROM events WHERE kind = 'person.shared'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(source, crate::mentions::SOURCE);

        done(create(&app, "default", &nathan, "david", PAGE, None, None, None).await.unwrap());
        assert_eq!(told(&app).await.len(), 1, "extending it tells nobody");
        done(create(&app, "default", &nathan, "david", PAGE, None, None, Some("review@laptop")).await.unwrap());
        let t = told(&app).await;
        assert_eq!(t.len(), 2, "now they may ask its agent: told again");
        assert_eq!(t[1]["chat"], true);
    }

    /// An agent's share names its person, with the agent in `via`; it's told only once made (after its approval), and
    /// with no pages service heard from there's no link.
    #[tokio::test]
    async fn an_agents_share_names_its_person() {
        let (app, nathan, _) = example().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        let owner = people::Owner::Person(nathan.clone());
        people::node_owner(&app.db, "default", "laptop", Some(&owner), "admin", "default").await.unwrap();
        people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let rule = "allow:\n  - { who: qa@laptop, can: [write, share], to: \"page:nathan/*\" }\n";
        let asking = format!("version: 2\ndefault: deny\nowners:\n  \"page:nathan/*\": person:nathan\n{rule}");
        crate::authz::store(&app.db, "default", &asking).await.unwrap();
        assert!(matches!(
            create(&app, "default", "qa@laptop", "david", PAGE, None, None, None).await.unwrap(),
            Shared::Pending(_, _)
        ));
        assert!(told(&app).await.is_empty(), "waiting for approval: nobody is told");
        crate::authz::store(&app.db, "default", &format!("{POLICY}{rule}")).await.unwrap();
        done(create(&app, "default", "qa@laptop", "david", PAGE, None, None, None).await.unwrap());
        let t = told(&app).await;
        assert_eq!(t.len(), 1);
        assert_eq!(t[0]["from"], "person:nathan");
        assert_eq!(t[0]["via"], "qa@laptop");
        assert!(t[0]["link"].is_null(), "no pages service has said its address");
        assert!(t[0]["title"].is_null());
    }
}
