//! Shares: one thing opened to one named person (or a team) by someone who may share it, like sharing a document. A
//! page (`page:<space>/<folder>`) to a person, or a session (`session:<session id>@<node>`, sc-9038) to a person or a
//! team.
//!
//! - **A session share** is `read` (it shows in their fleet; its transcript, summaries, status events and handoff notes
//!   open) or `chat` (`read`, plus `attach`: saying things in it, and `answer`: its prompts, permission prompts
//!   included). Kept by session ID, never by tab: a renamed session keeps its shares, a new session in the same tab
//!   starts private. A team share reaches its members as they change (sub-teams included). With `agents`, a `read`
//!   share also reaches the agents on nodes the grantee owns; a `chat` share never reaches agents. It never opens
//!   start, close, interrupt, resume, command or `share` (no re-sharing). A `chat` share is made only by a person,
//!   and opens `attach` and `answer` only while its sharer may still do both outright.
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
    /// A page's: `read`, or `chat` or `write` beside it. A session's: `read` or `chat` (which includes reading).
    pub verb: String,
    /// A page's `chat` share's session: the only one it lets the person ask.
    pub session: Option<String>,
    /// The person's ID; empty for a team share.
    pub person: String,
    /// A session share to a team: its name.
    pub team: Option<String>,
    /// A session's `read` share reaches the agents on nodes the grantee owns too.
    pub agents: bool,
    pub target: String,
    /// A person's ID, or an agent (`<tab>@<node>`).
    pub by: String,
    pub at: i64,
    pub until: Option<i64>,
}

/// What a target a share may open looks like: a page ([`is_page`]) or a session ([`session_target`]).
pub fn shareable(target: &str) -> bool {
    is_page(target) || session_target(target).is_some()
}

/// A page as a share names it: `page:<space>/<folder>`, each a lower-case name.
pub fn is_page(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("page:") else { return false };
    let Some((space, folder)) = rest.split_once('/') else { return false };
    crate::pages::valid_name(space) && valid_folder(folder)
}

/// A session as a share names it, `session:<session id>@<node>`: its ID and node.
pub fn session_target(target: &str) -> Option<(&str, &str)> {
    let (id, node) = target.strip_prefix("session:")?.rsplit_once('@')?;
    let plain = |p: &str| {
        !p.is_empty()
            && p.len() <= 200
            && !p.contains([':', '@', '/', '\\', '*'])
            && !p.chars().any(|c| c.is_whitespace() || c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
    };
    (plain(id) && plain(node)).then_some((id, node))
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
        person: r.get::<Option<String>, _>("person").unwrap_or_default(),
        team: r.get("team"),
        agents: r.get::<i64, _>("agents") != 0,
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

/// Who shared the session `<id>@<node>` with `who` (`person:<handle>`), as people know them: the sharer's handle, or
/// for an agent's share its node's owner (a handle, or `team:<name>`). None when no live share reaches them (sc-9065:
/// the fleet says it beside a session whose node they can't see).
pub async fn shared_by(app: &App, tenant: &str, who: &str, node: &str, id: &str) -> Option<String> {
    let shares = of_target(app, tenant, &format!("session:{id}@{node}")).await.ok()?;
    let fleet = app.authz.fleet(&app.db).await.ok()?;
    let t = fleet.tenant(tenant)?;
    let scope = Scope::new(&fleet, t);
    let s = shares.iter().find(|s| reaches(scope, s, who, VERB))?;
    let name =
        if crate::directory::is_agent_side(&s.by) { t.node_owner(&fleet, &s.by) } else { sharer_name(t, &s.by)? };
    let name = name.strip_prefix("person:").unwrap_or(&name).to_string();
    (!name.is_empty()).then_some(name)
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

/// Every live share in a tenant (`ended`: the ended ones too), newest first (`fleetlayer admin shares list`).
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
    if !is_page(target) {
        return session_opens(app, scope, (who, verb, target), None).await;
    }
    if !(verb == VERB || verb == EDIT) {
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
        // Changing it: only beside a live read share from the same sharer (sc-10890), and only while the sharer may
        // change it themselves, so nobody gives what they don't have.
        if reading(&app.db, &scope.tenant.id, &s).await? && still_writes(app, &scope.tenant.id, &sharer, target).await {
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

/// Whether the page share `s` (a `chat` or `write` one) stands beside a live `read` share of the same page, to the same
/// person, from the same sharer: either opens only alongside it, so a row left behind when the read share ended opens
/// nothing (sc-10890).
async fn reading(db: &crate::db::Db, tenant: &str, s: &Share) -> sqlx::Result<bool> {
    sqlx::query_scalar::<_, i64>(concat!(
        "SELECT COUNT(*) FROM shares WHERE tenant = ? AND person = ? AND target = ? AND by = ? AND verb = 'read' AND ",
        live!(),
        ""
    ))
    .bind(tenant)
    .bind(&s.person)
    .bind(&s.target)
    .bind(&s.by)
    .bind(now_ms())
    .fetch_one(db)
    .await
    .map(|n| n > 0)
}

/// End what a page's `read` share brings with it (its `chat` and `write` shares from the same sharer to the same
/// person), as `who`: every way a read share ends goes through here (sc-10890). Nothing for any other share.
async fn end_implied(db: &crate::db::Db, tenant: &str, s: &Share, who: &str) -> sqlx::Result<u64> {
    if s.verb != VERB || !is_page(&s.target) {
        return Ok(0);
    }
    sqlx::query(concat!(
        "UPDATE shares SET ended_at = ?, ended_by = ? WHERE tenant = ? AND person = ? AND target = ? AND by = ? ",
        "AND verb IN ('chat', 'write') AND ended_at IS NULL"
    ))
    .bind(now_ms())
    .bind(who)
    .bind(tenant)
    .bind(&s.person)
    .bind(&s.target)
    .bind(&s.by)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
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
    if !is_page(page) {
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
        // Only beside a live read share from the same sharer (sc-10890).
        if !reading(&app.db, &t.id, &s).await? {
            continue;
        }
        if still_shares(app, &t.id, &sharer, page).await
            && !matches!(crate::authz::dry(app, &t.id, &sharer, "attach", session).await, crate::authz::Dry::Denied)
        {
            return Ok(Some(format!("through the chat of {page}, shared by {sharer} (share {})", s.id)));
        }
    }
    Ok(None)
}

// ------------------------------------------------------------ sessions (sc-9038)

tokio::task_local! {
    /// Set while a session share's sharer is checked: what the sharer may do comes from the rules alone, never from a
    /// share someone gave them (and a check can't go round in circles through shares).
    static SHARER_CHECK: ();
    /// The session a request addresses, as it named it (`<tab or ID>@<node>`), while it's decided: a decision is made
    /// under the session's canonical name (its tab), and a share is matched to the one session the request reaches.
    static ADDRESSED: String;
}

/// `f` decided with session shares left out: what a share never opens (a person's Esc and send-now) decides on the
/// person's own access alone.
pub async fn without<F: std::future::Future>(f: F) -> F::Output {
    SHARER_CHECK.scope((), f).await
}

/// `f` decided for a request that addresses the session `target` as named ([`ADDRESSED`]).
pub async fn addressing<F: std::future::Future>(target: &str, f: F) -> F::Output {
    ADDRESSED.scope(target.to_string(), f).await
}

/// Whether a decision's reason is a session share's ([`session_opens`]): it names the share's ID.
pub fn is_share_reason(because: &str) -> bool {
    because.starts_with("shared with them") && because.contains("(share sh_")
}

/// The session ID of the session share a decision's reasons name ([`is_share_reason`]), if one opened it.
pub async fn shared_session(app: &App, tenant: &str, because: &[String]) -> Option<String> {
    let reason = because.iter().find(|b| is_share_reason(b))?;
    let id = reason.split("(share ").nth(1)?.split(')').next()?;
    let s = by_id(app, tenant, id).await.ok()??;
    session_target(&s.target).map(|(sid, _)| sid.to_string())
}

/// Whether `name` is the ID of a session on `node`: listed now, or recorded under it (one that ended).
async fn is_session_id(app: &App, tenant: &str, node: &str, sessions: &[Value], name: &str) -> bool {
    sessions.iter().any(|s| s["sessionId"].as_str() == Some(name))
        || !crate::db::recorded_tabs(&app.db, tenant, node, name).await.unwrap_or_default().is_empty()
}

/// A listed session the node acts on: not ended, and not stopped.
fn live(s: &Value) -> bool {
    s["ended"].is_null() && s["meta"]["running"] != json!(false)
}

/// The one session a request naming `name` on `node` reaches: the session with that ID, or the one live session in
/// that tab (none when the tab has no live session, or more than one). A session that stopped but is still listed,
/// or ran in the tab before, is never what a tab name reaches, so a share of it never carries to a new session there.
async fn one_session(app: &App, tenant: &str, node: &str, sessions: &[Value], name: &str) -> Option<String> {
    if is_session_id(app, tenant, node, sessions, name).await {
        return Some(name.to_string());
    }
    let mut in_tab = sessions.iter().filter(|s| s["meta"]["tab"].as_str() == Some(name) && live(s));
    let first = in_tab.next()?["sessionId"].as_str().filter(|i| !i.is_empty())?.to_string();
    in_tab.next().is_none().then_some(first)
}

/// The share levels that open `verb` on a session: `read` by either, `attach` and `answer` by `chat` only. Nothing
/// else (start, close, interrupt, resume, command, share) is ever opened by a share.
fn levels_for(verb: &str) -> &'static [&'static str] {
    match verb {
        "read" => &[VERB, CHAT],
        "attach" | "answer" => &[CHAT],
        _ => &[],
    }
}

/// Whether share `s` reaches `who` doing `verb`: the person it names, a member of the team it names (sub-teams
/// included, as they are now), or, for a `read` share with `agents`, an agent on a node the grantee owns.
fn reaches(scope: Scope<'_>, s: &Share, who: &str, verb: &str) -> bool {
    if let Some(h) = who.strip_prefix("person:") {
        let Some(p) = scope.tenant.people.get(h).filter(|p| p.role != crate::people::AUTOMATION) else {
            return false;
        };
        return match &s.team {
            Some(t) => scope.tenant.teams_of(h).contains(t),
            None => s.person == p.id,
        };
    }
    if !(s.agents && s.verb == VERB && verb == "read" && crate::directory::is_agent_side(who)) {
        return false;
    }
    let owner = scope.tenant.node_owner(scope.fleet, who);
    match &s.team {
        Some(t) => owner == format!("team:{t}"),
        None => scope.tenant.handles.get(&s.person).is_some_and(|h| owner == format!("person:{h}")),
    }
}

/// Whether a session share opens `who`'s `verb` of the session `target` (`<tab or ID>@<node>`), which the policy refused
/// only because no rule allows it: the reason to record when it does. `names` are every name the session goes by when
/// the caller knows them (a listed session's, by its ID); else they're worked out from `target`. The sharer must still
/// be allowed to share the session, and for `attach` or `answer` to do both themselves.
pub async fn session_opens(
    app: &App,
    scope: Scope<'_>,
    (who, verb, target): (&str, &str, &str),
    names: Option<&[String]>,
) -> anyhow::Result<Option<String>> {
    if SHARER_CHECK.try_with(|_| ()).is_ok() {
        return Ok(None);
    }
    let levels = levels_for(verb);
    if levels.is_empty() || !(who.starts_with("person:") || (verb == "read" && crate::directory::is_agent_side(who))) {
        return Ok(None);
    }
    let Some((name, node)) = target.rsplit_once('@') else { return Ok(None) };
    if name.is_empty() || name == "-" || name.contains(':') || crate::directory::node_of(target).is_none() {
        return Ok(None);
    }
    // The node's live session shares first: most decisions end here, with no names to work out.
    let rows = sqlx::query(concat!(
        "SELECT * FROM shares WHERE tenant = ? AND target LIKE 'session:%' AND target LIKE ? AND ",
        live!(),
        " ORDER BY created_at"
    ))
    .bind(&scope.tenant.id)
    .bind(format!("%@{node}"))
    .bind(now_ms())
    .fetch_all(&app.db)
    .await?;
    let shares: Vec<Share> = rows
        .iter()
        .map(row)
        .filter(|s| session_target(&s.target).is_some_and(|(_, n)| n == node))
        .filter(|s| levels.contains(&s.verb.as_str()) && reaches(scope, s, who, verb))
        .collect();
    if shares.is_empty() {
        return Ok(None);
    }
    // The one session the request reaches.
    let tenant = &scope.tenant.id;
    let sessions = crate::db::node_sessions(&app.db, tenant, node).await?;
    let name_of = |n: &str| n.rsplit_once('@').filter(|(_, d)| *d == node).map(|(n, _)| n.to_string());
    let id = match names {
        // A listed session's names (from its ID): the IDs among them. Exactly one, or the tab's one live session.
        Some(names) => {
            let mut ids = vec![];
            for n in names.iter().filter_map(|n| name_of(n)) {
                if !ids.contains(&n) && is_session_id(app, tenant, node, &sessions, &n).await {
                    ids.push(n);
                }
            }
            match ids.len() {
                1 => ids.pop(),
                _ => one_session(app, tenant, node, &sessions, name).await,
            }
        }
        None => {
            // Decided under its canonical name: the name the request used, when it's one of this session's.
            let asked = ADDRESSED.try_with(|a| a.clone()).ok().and_then(|a| name_of(&a));
            let asked = match asked {
                Some(a)
                    if crate::authz::session_names(app, tenant, &format!("{a}@{node}"))
                        .await
                        .iter()
                        .any(|n| n == target) =>
                {
                    a
                }
                _ => name.to_string(),
            };
            one_session(app, tenant, node, &sessions, &asked).await
        }
    };
    let Some(id) = id else { return Ok(None) };
    let reached = format!("session:{id}@{node}");
    for s in shares {
        if s.target != reached {
            continue;
        }
        // A chat share an agent made (before only people could) opens nothing more than reading.
        if verb != "read" && crate::directory::is_agent_side(&s.by) {
            continue;
        }
        let Some(sharer) = sharer_name(scope.tenant, &s.by) else { continue };
        if !sharer_may(app, &scope.tenant.id, &sharer, &s.target, &["share"]).await {
            continue;
        }
        if verb != "read" && !sharer_may(app, &scope.tenant.id, &sharer, &s.target, &["attach!", "answer!"]).await {
            continue;
        }
        let level = if s.verb == CHAT { " to chat" } else { "" };
        return Ok(Some(format!("shared with them{level} by {sharer} (share {})", s.id)));
    }
    Ok(None)
}

/// The name a session share's session goes by now (`<tab>@<node>`, else `<id>@<node>`), for decisions and for people.
async fn session_name(app: &App, tenant: &str, target: &str) -> String {
    match session_target(target) {
        Some((id, node)) => {
            let names = crate::authz::session_names(app, tenant, &format!("{id}@{node}")).await;
            names.into_iter().next().unwrap_or_else(|| format!("{id}@{node}"))
        }
        None => target.to_string(),
    }
}

/// Every name a share's target goes by, for deciding `share` on it: a session's names ([`crate::authz::session_names`]),
/// or the page.
async fn decision_names(app: &App, tenant: &str, target: &str) -> Vec<String> {
    match session_target(target) {
        Some((id, node)) => crate::authz::session_names(app, tenant, &format!("{id}@{node}")).await,
        None => vec![target.to_string()],
    }
}

/// Whether `sharer` may still do each of `verbs` to the session share's session (allowed, or allowed once its person
/// approves; a verb ending in `!` only when allowed outright), from the rules alone. Boxed: it decides through `authz::say_in`, which asks [`session_opens`].
fn sharer_may<'a>(
    app: &'a App,
    tenant: &'a str,
    sharer: &'a str,
    target: &'a str,
    verbs: &'a [&'a str],
) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send + 'a>> {
    Box::pin(SHARER_CHECK.scope((), async move {
        let name = session_name(app, tenant, target).await;
        for verb in verbs {
            // `attach!`: allowed outright. A sharer who must be approved each time hands over no unheld power.
            let (verb, held_ok) = match verb.strip_suffix('!') {
                Some(v) => (v, false),
                None => (*verb, true),
            };
            match crate::authz::dry(app, tenant, sharer, verb, &name).await {
                crate::authz::Dry::Allowed { .. } => {}
                crate::authz::Dry::Ask { .. } if held_ok => {}
                _ => return false,
            }
        }
        true
    }))
}

/// Refuse `who` before a session named `input` (`<tab or ID>@<node>` or `session:<id>@<node>`) is even looked up,
/// unless they may share it: the same refusal whether or not it exists, so share requests don't tell anyone which
/// sessions run on other people's nodes.
async fn screen(app: &App, tenant: &str, who: &str, input: &str) -> Result<(), RpcError> {
    let input = input.trim();
    let name = input.strip_prefix("session:").unwrap_or(input);
    if matches!(crate::authz::dry(app, tenant, who, "share", name).await, crate::authz::Dry::Denied) {
        return Err(not_yours(who, input));
    }
    Ok(())
}

/// The one refusal for a session someone may not share, existing or not.
fn not_yours(who: &str, input: &str) -> RpcError {
    RpcError::refused(format!("{who} may not share {input}"))
}

/// The session `input` names, as a share keeps it: `session:<id>@<node>` as it is (one the node has reported), or
/// `<tab or ID>@<node>` resolved to the running session in that tab, or the session with that ID.
async fn resolve_session(app: &App, tenant: &str, input: &str) -> Result<String, RpcError> {
    let input = input.trim();
    let (name, node) = match session_target(input) {
        Some((id, node)) => (id.to_string(), node.to_string()),
        None => {
            let (name, node) = input
                .rsplit_once('@')
                .filter(|(n, d)| !n.is_empty() && !d.is_empty() && !n.contains(':'))
                .ok_or_else(|| RpcError::invalid_params(format!("{input}: say the session as <tab>@<node>")))?;
            (name.to_string(), node.to_string())
        }
    };
    if session_target(&format!("session:{name}@{node}")).is_none() {
        return Err(RpcError::invalid_params(format!("{input}: say the session as <tab>@<node>")));
    }
    let sessions = crate::db::node_sessions(&app.db, tenant, &node).await.map_err(RpcError::internal)?;
    // The one session the name reaches, as decisions match it ([`one_session`]): a session ID, or a tab's one live
    // session (a new session in a tab starts private).
    let Some(found) = one_session(app, tenant, &node, &sessions, &name).await else {
        return Err(RpcError::no_such(
            &format!(
                "no session {name} on {node}: name a running session by its tab (one only), or any session by its ID"
            ),
            vec![],
        ));
    };
    Ok(format!("session:{found}@{node}"))
}

/// Who a session share goes to.
enum Grantee<'a> {
    Person { id: String, handle: &'a str },
    Team(String),
}

impl Grantee<'_> {
    fn name(&self) -> String {
        match self {
            Grantee::Person { handle, .. } => format!("person:{handle}"),
            Grantee::Team(t) => format!("team:{t}"),
        }
    }
}

/// `with` as a share takes it: `team:<name>` for a team of the tenant, else a person's handle (`@dana`, `person:dana`).
fn grantee<'a>(t: &Tenant, with: &'a str) -> Result<Grantee<'a>, RpcError> {
    let with = with.trim();
    if let Some(team) = with.strip_prefix("team:") {
        if !t.teams.contains_key(team) {
            return Err(RpcError::refused(format!("there's no team called {team} here")));
        }
        return Ok(Grantee::Team(team.to_string()));
    }
    let handle = with.trim_start_matches("person:").trim_start_matches('@');
    match t.people.get(handle).filter(|p| p.role != crate::people::AUTOMATION) {
        Some(p) => Ok(Grantee::Person { id: p.id.clone(), handle }),
        None => Err(RpcError::refused(format!("nobody here is called {handle}"))),
    }
}

/// The refusal for a `chat` share with `agents`.
pub const CHAT_AGENTS: &str = "chat shares are for people only: a chat share lets them say things in your session and \
                               approve its prompts, so it never reaches agents. Share with agents at the read level, \
                               or chat without agents";

/// A chat share without the person's passkey in the last ten minutes (`people::passkey_fresh`, the same proof the
/// people and team changes need): the refusal, and what to do about it.
pub const CHAT_PASSKEY: &str = "A chat share lets them approve prompts as you, so it needs your passkey first: sign in \
                                again with your passkey (the dashboard asks for it when you choose Chat), then share \
                                within ten minutes";

/// A chat share whose sharer last signed in with a held passkey (`people::PasskeyUse::Held`): the refusal.
pub fn chat_passkey_held() -> String {
    format!(
        "A chat share lets them approve prompts as you, so it needs your passkey first: {}",
        crate::people::PASSKEY_HELD
    )
}

/// A chat share whose sharer used no passkey in the sign-in session that acts (perhaps in another browser): the
/// refusal.
pub fn chat_passkey_not_in_session() -> String {
    format!(
        "A chat share lets them approve prompts as you, so it needs your passkey first: {}, then share within ten \
         minutes",
        crate::people::PASSKEY_NOT_IN_SESSION
    )
}

/// `by` (a person's ID, or an agent) shares the session `target` (`session:<id>@<node>`, or `<tab or ID>@<node>`) with
/// a person or a team (`with`: a handle or `team:<name>`), to read or, with `chat`, also to say things in it and answer
/// its prompts; `agents` (read only) reaches the grantee's agents too. Decided and audited as `by`'s `share` on the
/// session; sharing again with the same grantee changes the sharer's own share. The grantee is told (`person.shared`).
pub async fn create_session(
    app: &App,
    tenant: &str,
    by: &str,
    with: &str,
    target: &str,
    chat: bool,
    agents: bool,
    until: Option<i64>,
    why: Option<&str>,
) -> Result<Shared, RpcError> {
    if chat && agents {
        return Err(RpcError::refused(CHAT_AGENTS));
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
    let sharer = sharer_name(t, by).ok_or_else(|| RpcError::refused("only a member of the tenant shares"))?;
    // Before anything says whether the session exists: someone who may not share it learns nothing.
    screen(app, &t.id, &sharer, target).await?;
    // Chat lets them approve the session's prompts: only a person makes that, never an agent (or whatever claims to be
    // one), however the policy lets it share.
    if chat && crate::directory::is_agent_side(&sharer) {
        let owner = t.node_owner(&fleet, &sharer);
        let who = owner.strip_prefix("person:").map_or_else(|| "your person".to_string(), str::to_string);
        return Err(RpcError::refused(format!(
            "a chat share lets them approve prompts in this session, so only {who} can make it, from the dashboard or \
             the Fleetlayer app. An agent can share a session to read"
        )));
    }
    let target = resolve_session(app, &t.id, target).await?;
    let to = grantee(t, with)?;
    if matches!(&to, Grantee::Person { id, .. } if id == by) {
        return Err(RpcError::refused("that's you: you can't share a session with yourself"));
    }
    let names = decision_names(app, &t.id, &target).await;
    let shown = names.first().cloned().unwrap_or_else(|| target.clone());
    let level = if chat { CHAT } else { VERB };
    let what = format!(
        "open {shown} ({target}) to {} to {level}{}",
        to.name(),
        if agents { ", their agents too" } else { "" }
    );
    let why = match why.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) => format!("{what}: {w}"),
        None => what.clone(),
    };
    let out = crate::authz::check_names(app, &t.id, &sharer, "share", &names, None, Some(&why)).await?;
    if let Some(id) = out.pending {
        let reason = out.refusal.map(|e| e.message).unwrap_or_default();
        return Ok(Shared::Pending(id, reason));
    }
    if let Some(e) = out.refusal {
        return Err(e);
    }
    // Nobody gives what they don't have: chat only from someone who may say things in it and answer its prompts.
    if chat && !sharer_may(app, &t.id, &sharer, &target, &["attach!", "answer!"]).await {
        return Err(RpcError::refused(format!(
            "you may not say things in {shown} and answer its prompts yourself, so you can't let them"
        )));
    }
    let (person, team) = match &to {
        Grantee::Person { id, .. } => (Some(id.as_str()), None),
        Grantee::Team(team) => (None, Some(team.as_str())),
    };
    let existing = sqlx::query(concat!(
        "SELECT id, verb FROM shares WHERE tenant = ? AND target = ? AND person IS ? AND team IS ? AND by = ? AND ",
        live!(),
        ""
    ))
    .bind(&t.id)
    .bind(&target)
    .bind(person)
    .bind(team)
    .bind(by)
    .bind(now)
    .fetch_optional(&app.db)
    .await
    .map_err(RpcError::internal)?;
    let (id, tell_them) = match existing {
        Some(r) => {
            let (id, was): (String, String) = (r.get(0), r.get(1));
            sqlx::query("UPDATE shares SET verb = ?, agents = ?, until = ?, why = ? WHERE id = ?")
                .bind(level)
                .bind(agents)
                .bind(until)
                .bind(&why)
                .bind(&id)
                .execute(&app.db)
                .await
                .map_err(RpcError::internal)?;
            // Told again only when they may now chat too.
            (id, chat && was != CHAT)
        }
        None => {
            let id = format!("sh_{}", new_id());
            sqlx::query(
                "INSERT INTO shares (id, tenant, person, team, verb, target, by, why, created_at, until, agents)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&t.id)
            .bind(person)
            .bind(team)
            .bind(level)
            .bind(&target)
            .bind(by)
            .bind(&why)
            .bind(now)
            .bind(until)
            .bind(agents)
            .execute(&app.db)
            .await
            .map_err(RpcError::internal)?;
            (id, true)
        }
    };
    let s = by_id(app, &t.id, &id).await.map_err(RpcError::internal)?.ok_or_else(|| RpcError::internal("lost"))?;
    let reason = format!(
        "share {id}: opened {shown} ({target}) to {} {}{}{}",
        to.name(),
        if chat { "to read, say things in it and answer its prompts" } else { "to read" },
        if agents { ", and to their agents" } else { "" },
        until_text(until)
    );
    let shared = crate::audit::Entry {
        decision: "allowed".into(),
        subject: sharer.clone(),
        verb: "share".into(),
        target: target.clone(),
        reason,
    };
    app.audit.record(&app.db, &t.id, shared).await.map_err(RpcError::internal)?;
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "share.created".into(),
        subject: Some(format!("{sharer} -> {}", to.name())),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("{sharer} opened {shown} to {}", to.name()),
        body: json!({"id": id, "to": target, "session": shown, "with": to.name(), "by": sharer, "until": until,
            "level": level, "agents": agents}),
    };
    let _ = crate::route::publish(app, &t.id, e, "fleetlayer shares").await;
    if tell_them {
        // A team share tells each member it reaches now (never the sharer's own person).
        let people: Vec<(String, String)> = match &to {
            Grantee::Person { id, handle } => vec![(id.clone(), handle.to_string())],
            Grantee::Team(team) => t
                .people
                .iter()
                .filter(|(h, p)| p.role != crate::people::AUTOMATION && p.id != by && t.teams_of(h).contains(team))
                .filter(|(h, _)| format!("person:{h}") != sharer)
                .map(|(h, p)| (p.id.clone(), h.clone()))
                .collect(),
        };
        for (pid, handle) in &people {
            let told = Told {
                sharer: &sharer,
                person: pid,
                handle,
                target: &target,
                title: Some(&shown),
                chat,
                edit: false,
                until,
            };
            tell(app, &fleet, t, told).await;
        }
    }
    Ok(Shared::Done(s))
}

/// Whether `who` doing `verb` to `target` is refused only because no rule allows it, with no reason asked for: the one
/// gap a share may fill. A `deny`, an `only`, a closed window, membership, or a `justify:` rule leaves it refused.
pub async fn only_by_default(app: &App, tenant: &str, who: &str, verb: &str, target: &str) -> Result<bool, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(false) };
    let p = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)?;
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
    if !is_page(target) {
        return Err(RpcError::invalid_params(format!(
            "{target} can't be shared here: a page is page:<space>/<folder>, and a session is shared with \
             fleetlayer session share"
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
    // A session: named by its tab and node (the title), with no page link.
    let session = session_target(told.target).is_some();
    let page = told.target.trim_start_matches("page:");
    let link = match session {
        true => None,
        false => pages_base(app, &t.id).await.map(|b| format!("{b}/{page}/")),
    };
    let title = told.title.map(|s| crate::mentions::plain(s, 120)).filter(|s| !s.is_empty());
    let to_name = name_of(told.person, told.handle);
    let email = people.iter().find(|p| p.id == told.person).and_then(|p| p.email.clone());
    let routes = crate::notifications::routes_for(&app.db, &t.id, told.person, "person.shared").await;
    let e = fleetlayer_protocol::ext::Event {
        channel: crate::mentions::CHANNEL.into(),
        kind: "person.shared".into(),
        subject: Some(format!("person:{}", told.handle)),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: match session {
            true => format!("{from_name} shared the session {} with {to_name}", title.as_deref().unwrap_or(page)),
            false => format!("{from_name} shared {} with {to_name}", title.as_deref().unwrap_or(page)),
        },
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
            "session": if session { title.clone() } else { None },
            "routes": routes,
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
        Ender::Service(_) if !is_page(&s.target) => {
            return Err(RpcError::refused("the pages service ends only the shares of pages"));
        }
        Ender::Service(name) => format!("service:{name} (the page's folder is gone)"),
        Ender::Member(a) => {
            let name =
                sharer_name(t, a).ok_or_else(|| RpcError::refused("only a member of the tenant ends a share"))?;
            let own = a == s.by || a == s.person;
            if !own {
                let names = decision_names(app, &t.id, &s.target).await;
                let out = crate::authz::check_names(app, &t.id, &name, "share", &names, None, None).await?;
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
    end_implied(&app.db, &t.id, &s, &who).await.map_err(RpcError::internal)?;
    let handle = grantee_name(t, &s);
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

/// An admin ends a share from the command line (`fleetlayer admin shares remove`), recorded through the audit outbox.
/// A page's `read` share takes its `chat` and `write` shares with it, as [`end`] does (sc-10890).
pub async fn remove(db: &crate::db::Db, tenant: &str, id: &str, actor: &str) -> anyhow::Result<bool> {
    let Some(s) = sqlx::query("SELECT * FROM shares WHERE tenant = ? AND id = ? AND ended_at IS NULL")
        .bind(tenant)
        .bind(id)
        .fetch_optional(db)
        .await?
        .as_ref()
        .map(row)
    else {
        return Ok(false);
    };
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
    let implied = end_implied(db, tenant, &s, actor).await?;
    let also = if implied > 0 { format!(", with {implied} chat or edit share(s) beside it") } else { String::new() };
    crate::people::log(db, tenant, actor, "share", &s.target, &format!("share {id} ended by an admin{also}")).await?;
    Ok(true)
}

/// A person removed from a tenant: every share to them and every share they made there ends, so inviting them again
/// (which keeps their ID) brings none back (sc-10890). How many ended.
pub async fn end_person(db: &crate::db::Db, tenant: &str, person: &str) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE shares SET ended_at = ?, ended_by = 'member removed' WHERE tenant = ? AND (person = ? OR by = ?)
         AND ended_at IS NULL",
    )
    .bind(now_ms())
    .bind(tenant)
    .bind(person)
    .bind(person)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}

/// A share for people and agents to read: who it's with by handle and name, who shared it, when, until when.
pub async fn json_of(app: &App, tenant: &Tenant, s: &Share) -> Value {
    let names = crate::people::people(&app.db).await.unwrap_or_default();
    let name = |id: &str| names.iter().find(|p| p.id == id).map(|p| p.display_name.clone()).unwrap_or_default();
    let ts = |ms: i64| jiff::Timestamp::from_millisecond(ms).ok().map(|t| t.to_string());
    let mut v = json!({
        "id": s.id,
        "to": s.target,
        "with": match &s.team {
            Some(t) => json!({"team": t}),
            None => json!({"id": s.person, "handle": tenant.handles.get(&s.person), "name": name(&s.person)}),
        },
        "by": sharer_name(tenant, &s.by).unwrap_or_else(|| s.by.clone()),
        "at": ts(s.at),
        "until": s.until.and_then(ts),
    });
    if session_target(&s.target).is_some() {
        v["session"] = json!(session_name(app, &tenant.id, &s.target).await);
        v["level"] = json!(s.verb);
        v["agents"] = json!(s.agents);
    }
    v
}

/// Whom a share is with, as decisions name them: `person:<handle>` (or the ID of someone who's left), or `team:<name>`.
fn grantee_name(tenant: &Tenant, s: &Share) -> String {
    match &s.team {
        Some(t) => format!("team:{t}"),
        None => tenant.handles.get(&s.person).map_or_else(|| s.person.clone(), |h| format!("person:{h}")),
    }
}

/// The shares to show, one per person and sharer: each `read` share, with `chat` when the same sharer also let them
/// ask the page's agent.
async fn list_json(app: &App, tenant: &Tenant, shares: &[Share]) -> Vec<Value> {
    let mut out = vec![];
    // A session's: one each, with its level.
    for s in shares.iter().filter(|s| session_target(&s.target).is_some()) {
        out.push(json_of(app, tenant, s).await);
    }
    for s in shares.iter().filter(|s| s.verb == VERB && is_page(&s.target)) {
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

/// Whether `who` may share `target` now, only looking (no approval filed, nothing recorded). A session is decided
/// under the name it goes by now.
async fn may_share(app: &App, tenant: &str, who: &str, target: &str) -> bool {
    let name = session_name(app, tenant, target).await;
    !matches!(crate::authz::dry(app, tenant, who, "share", &name).await, crate::authz::Dry::Denied)
}

// ------------------------------------------------------------ from a session (`fleetlayer pages share`)

/// `link/share` from `node`: the calling session (`<caller>@<node>`) shares, stops sharing or lists, a page or a
/// session.
pub async fn from_session(
    app: &App,
    tenant: &str,
    node: &str,
    req: fleetlayer_protocol::link::ShareRequest,
) -> Result<Value, RpcError> {
    let caller = req.caller.trim();
    if caller.is_empty() || caller.contains('@') {
        return Err(RpcError::invalid_params("caller: the session's tab name, or - for a shell"));
    }
    let who = format!("{caller}@{node}");
    if !req.to.starts_with("page:") {
        return session_from_session(app, tenant, node, &who, req).await;
    }
    if !is_page(&req.to) {
        return Err(RpcError::invalid_params(format!("{}: say the page as <space>/<folder>", req.to)));
    }
    if req.agents {
        return Err(RpcError::invalid_params("--agents is for sessions: a page is shared with people"));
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

/// [`from_session`] for a session (`fleetlayer session share|unshare|shares`): `to` is `<tab or ID>@<node>` or
/// `session:<id>@<node>`; empty with `list`, every session share on the calling node that it may share.
async fn session_from_session(
    app: &App,
    tenant: &str,
    node: &str,
    who: &str,
    req: fleetlayer_protocol::link::ShareRequest,
) -> Result<Value, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(|| RpcError::no_such("no such tenant", vec![]))?;
    if req.edit {
        return Err(RpcError::invalid_params("--edit is for pages: a session is shared to read or to chat"));
    }
    let with =
        || req.with.as_deref().ok_or_else(|| RpcError::invalid_params("say whom: --with <handle> or team:<name>"));
    match req.action.as_str() {
        "add" => {
            let until = parse_until(req.until.as_deref())?;
            let why = req.justification.as_deref();
            match create_session(app, tenant, who, with()?, &req.to, req.chat, req.agents, until, why).await? {
                Shared::Done(s) => Ok(json!({"share": json_of(app, t, &s).await})),
                Shared::Pending(id, reason) => Ok(json!({"pending": id, "reason": reason})),
            }
        }
        "remove" => {
            screen(app, tenant, who, &req.to).await?;
            let target = resolve_session(app, tenant, &req.to).await?;
            let g = grantee(t, with()?)?;
            let live = of_target(app, tenant, &target).await.map_err(RpcError::internal)?;
            let theirs: Vec<Share> = live
                .into_iter()
                .filter(|s| match &g {
                    Grantee::Person { id, .. } => s.team.is_none() && s.person == *id,
                    Grantee::Team(team) => s.team.as_deref() == Some(team),
                })
                .collect();
            if theirs.is_empty() {
                return Err(RpcError::no_such(&format!("{} isn't shared with {}", req.to, g.name()), vec![]));
            }
            for s in &theirs {
                end(app, tenant, Ender::Member(who), &s.id).await?;
            }
            Ok(json!({"ended": true}))
        }
        "list" => {
            let live = if req.to.trim().is_empty() {
                let mut mine = vec![];
                for s in all(&app.db, tenant, false).await.map_err(RpcError::internal)? {
                    let s = s.0;
                    if session_target(&s.target).is_some_and(|(_, n)| n == node)
                        && may_share(app, tenant, who, &s.target).await
                    {
                        mine.push(s);
                    }
                }
                // Oldest first, as one session's list is.
                mine.sort_by_key(|s| s.at);
                mine
            } else {
                screen(app, tenant, who, &req.to).await?;
                let target = resolve_session(app, tenant, &req.to).await?;
                if !may_share(app, tenant, who, &target).await {
                    return Err(not_yours(who, &req.to));
                }
                of_target(app, tenant, &target).await.map_err(RpcError::internal)?
            };
            Ok(json!({"shares": list_json(app, t, &live).await}))
        }
        other => Err(RpcError::invalid_params(format!("action {other}: add, remove or list"))),
    }
}

// ------------------------------------------------------------ the HTTP API, as a person

/// The person a request acts for: their own device, or a speak token (the pages service) naming them in
/// `Fleetlayer-Person`. Never a delegate token: the dashboard acts for whoever is signed in to it, and sharing someone's
/// pages isn't one of the things it does for them.
///
/// A session (`session`): their device, or a delegate token naming them (the dashboard), never the pages service's
/// speak token, which acts for people only on pages: a pages service that's been taken over can't open anyone's session.
async fn acting(
    app: &App,
    headers: &HeaderMap,
    what: &str,
    to: &str,
    session: bool,
) -> Result<(String, String, String), (StatusCode, String)> {
    let device = crate::devices::of(app, headers).await?.is_some();
    let speak = speak_token(app, headers).await?.is_some();
    if session && speak && !device {
        return Err((
            StatusCode::FORBIDDEN,
            "the pages service shares only pages: a session is shared by a person, from their device or the dashboard"
                .into(),
        ));
    }
    if !session && !device && !speak {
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
    /// `session:<id>@<node>` or `<tab>@<node>` (or a page, as `to`): that session's shares.
    target: Option<String>,
    /// `me`: the shares to the person asking.
    with: Option<String>,
}

/// `GET /v1/shares?to=page:<space>/<folder>` or `?target=<session:<id>@<node> | <tab>@<node>>` (that page's or
/// session's shares, all of them for someone who may share it, else only their own) or `?with=me` (the pages and
/// sessions shared with the person asking, their teams' included). As a person: their device, or a delegate or speak
/// token naming them in `Fleetlayer-Person`.
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<SharesQuery>) -> ApiResult {
    let asked = q.target.as_deref().or(q.to.as_deref()).unwrap_or_default();
    let session = q.with.is_none() && !asked.starts_with("page:");
    let (tenant, who, person) = acting(&app, &headers, "reads shares", asked, session).await?;
    let fleet = tenant_of(&app, &tenant).await?;
    let t = fleet.tenant(&tenant).expect("checked");
    if q.with.as_deref() == Some("me") {
        let mut mine = to_person(&app, &tenant, &person).await.map_err(internal)?;
        // And the session shares to their teams.
        let teams = t.handles.get(&person).map(|h| t.teams_of(h)).unwrap_or_default();
        for (s, _) in all(&app.db, &tenant, false).await.map_err(internal)? {
            if s.team.as_ref().is_some_and(|team| teams.contains(team)) {
                mine.push(s);
            }
        }
        return Ok(Json(json!({"shares": list_json(&app, t, &mine).await})));
    }
    let target = if is_page(asked) || asked.starts_with("page:") {
        asked.to_string()
    } else if asked.contains('@') {
        // Only someone who may share it or read it hears anything about it, the same whether or not it exists.
        let name = asked.strip_prefix("session:").unwrap_or(asked);
        let shares = !matches!(crate::authz::dry(&app, &tenant, &who, "share", name).await, crate::authz::Dry::Denied);
        if !shares && !crate::authz::may_read(&app, &tenant, &who, name).await {
            return Err(status(not_yours(&who, asked)));
        }
        resolve_session(&app, &tenant, asked).await.map_err(status)?
    } else {
        String::new()
    };
    let target = target.as_str();
    if !shareable(target) {
        return Err((
            StatusCode::BAD_REQUEST,
            "ask with ?to=page:<space>/<folder>, ?target=<tab>@<node> or ?with=me".into(),
        ));
    }
    let all = of_target(&app, &tenant, target).await.map_err(internal)?;
    let may = may_share(&app, &tenant, &who, target).await;
    let teams = t.handles.get(&person).map(|h| t.teams_of(h)).unwrap_or_default();
    let theirs = |s: &Share| s.person == person || s.team.as_ref().is_some_and(|team| teams.contains(team));
    let shown: Vec<Share> = all.into_iter().filter(|s| may || theirs(s)).collect();
    Ok(Json(json!({"shares": list_json(&app, t, &shown).await, "may_share": may})))
}

#[derive(Debug, serde::Deserialize)]
pub struct PostShare {
    /// What's shared, `session:<id>@<node>` or `<tab>@<node>` (or a page); `to` is then whom it's shared with.
    #[serde(default)]
    target: Option<String>,
    /// Without `target`: the page (`page:<space>/<folder>`), and `with` names the person. With it: whom it's shared
    /// with, a handle or `team:<name>`.
    to: String,
    /// The person's handle (a page, without `target`).
    #[serde(default)]
    with: Option<String>,
    /// A session's level: `read` (the default) or `chat` (also saying things in it and answering its prompts,
    /// permission prompts included).
    #[serde(default)]
    verb: Option<String>,
    /// A session's `read` share also reaches the agents on nodes the grantee owns.
    #[serde(default)]
    agents: bool,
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

/// `POST /v1/shares {to, with, until?, why?}`: the person opens a page to another, decided as their `share`; or
/// `{target, to, verb?, agents?, until?, why?}`: they share a session with a person or a team (`to`: a handle or
/// `team:<name>`), to read, or with `verb: chat` also to say things in it and approve its prompts. Answers `{share}`,
/// or `{pending, reason}` while it waits for an approval.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<PostShare>) -> ApiResult {
    let (page, with) = match &b.target {
        Some(target) => (target.as_str(), b.to.as_str()),
        None => (b.to.as_str(), b.with.as_deref().unwrap_or_default()),
    };
    let (tenant, who, person) = acting(&app, &headers, "shares", page, !page.starts_with("page:")).await?;
    let until = parse_until(b.until.as_deref()).map_err(status)?;
    if !page.starts_with("page:") {
        let chat = match b.verb.as_deref().unwrap_or(VERB) {
            VERB => false,
            CHAT => true,
            other => return Err((StatusCode::BAD_REQUEST, format!("verb {other}: read or chat"))),
        };
        // Chat lets them approve prompts as this person: their passkey first, from a device or the dashboard alike,
        // exactly as a change to people needs it (the sign-in service reports each passkey use).
        // In the same sign-in session that acts (the dashboard's viewer's, or the one a device was issued from): a
        // passkey used in another browser doesn't count.
        let refusal = match chat {
            false => None,
            true => {
                use crate::people::PasskeyUse;
                let sid = crate::api::acting_sid(&app, &headers).await?;
                match crate::people::passkey_fresh(&app.db, &person, sid.as_deref()).await.map_err(internal)? {
                    PasskeyUse::Fresh => None,
                    PasskeyUse::Held => Some(("a chat share with a held passkey", chat_passkey_held())),
                    PasskeyUse::Stale => Some(("a chat share without a recent passkey", CHAT_PASSKEY.into())),
                    PasskeyUse::NotInSession => {
                        Some(("a chat share without a passkey in this session", chat_passkey_not_in_session()))
                    }
                }
            }
        };
        if let Some((reason, why)) = refusal {
            let entry = crate::audit::Entry {
                decision: "denied".into(),
                subject: who.clone(),
                verb: "share".into(),
                target: page.to_string(),
                reason: reason.into(),
            };
            if let Err(e) = app.audit.record(&app.db, &tenant, entry).await {
                tracing::error!("a refused chat share's audit entry couldn't be written: {e}");
            }
            return Err((StatusCode::FORBIDDEN, why));
        }
        let created = create_session(&app, &tenant, &person, with, page, chat, b.agents, until, b.why.as_deref());
        return match created.await.map_err(status)? {
            Shared::Done(s) => {
                let fleet = tenant_of(&app, &tenant).await?;
                Ok(Json(json!({"share": json_of(&app, fleet.tenant(&tenant).expect("checked"), &s).await})))
            }
            Shared::Pending(id, reason) => Ok(Json(json!({"pending": id, "reason": reason}))),
        };
    }
    if with.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "say whom: with: <handle>".into()));
    }
    if b.chat && b.session.is_none() {
        return Err((StatusCode::BAD_REQUEST, "a chat share names the page's session: session: <tab>@<node>".into()));
    }
    let chat = if b.chat { b.session.as_deref() } else { None };
    let created =
        create_titled(&app, &tenant, &person, with, page, until, b.why.as_deref(), chat, b.edit, b.title.as_deref());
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
    // A session share's end: a person's device or the dashboard, never the pages service.
    let session = by_id(&app, crate::db::DEFAULT_TENANT, &id)
        .await
        .map_err(internal)?
        .is_some_and(|s| session_target(&s.target).is_some());
    let (tenant, _who, person) = acting(&app, &headers, "ends a share", &id, session).await?;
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
///
/// `?to=session:<id>@<node>` (or `<tab>@<node>`): whom they may share that session with, for the dashboard's Share
/// pane: the same people, and the tenant's `teams` by name. Empty, the same whether or not it exists, unless they may
/// share it.
pub async fn get_people(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<PeopleQuery>) -> ApiResult {
    let session = !q.to.starts_with("page:");
    let (tenant, who, person) = acting(&app, &headers, "lists people to share with", &q.to, session).await?;
    let nobody = if session { json!({"people": [], "teams": []}) } else { json!({"people": []}) };
    let target = if !session {
        q.to.clone()
    } else {
        if screen(&app, &tenant, &who, &q.to).await.is_err() {
            return Ok(Json(nobody));
        }
        match resolve_session(&app, &tenant, &q.to).await {
            Ok(t) => t,
            Err(_) => return Ok(Json(nobody)),
        }
    };
    if !shareable(&target) || !may_share(&app, &tenant, &who, &target).await {
        return Ok(Json(nobody));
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
    if session {
        let teams: Vec<&String> = t.teams.keys().collect();
        return Ok(Json(json!({"people": people, "teams": teams})));
    }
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
            admin_token_hash: Default::default(),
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

    /// Nathan shares PAGE with David to change and to ask `review@laptop` (a session on Nathan's own laptop) about
    /// (sc-10890).
    async fn shared_to_edit_and_ask(app: &App, nathan: &str) -> Share {
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        let owner = people::Owner::Person(nathan.to_string());
        people::node_owner(&app.db, "default", "laptop", Some(&owner), "admin", "default").await.unwrap();
        let s = create_titled(app, "default", nathan, "david", PAGE, None, None, Some("review@laptop"), true, None);
        let s = done(s.await.unwrap());
        assert!(crate::authz::check(app, "default", "person:david", "write", PAGE).await.is_ok());
        assert!(asks(app).await, "the chat share opens the page's agent");
        s
    }

    async fn asks(app: &App) -> bool {
        chat_opens(app, "default", "person:david", PAGE, "review@laptop").await.unwrap().is_some()
    }

    async fn live_verbs(app: &App) -> Vec<String> {
        let mut v: Vec<String> = all_live(app).await.into_iter().map(|s| s.verb).collect();
        v.sort();
        v
    }

    /// An admin removing a read share from the command line (`fleetlayer admin shares remove`) ends the edit and
    /// chat shares beside it, as ending it any other way does (sc-10890): before, David could still change the page.
    #[tokio::test]
    async fn removing_a_read_share_as_an_admin_ends_its_edit_and_chat_shares() {
        let (app, nathan, _) = example().await;
        let s = shared_to_edit_and_ask(&app, &nathan).await;
        assert!(remove(&app.db, "default", &s.id, "admin").await.unwrap());
        assert!(crate::authz::check(&app, "default", "person:david", "write", PAGE).await.is_err(), "no changing it");
        assert!(!asks(&app).await && !reads(&app, "person:david", PAGE).await);
        assert!(live_verbs(&app).await.is_empty(), "{:?}", live_verbs(&app).await);
        assert!(!remove(&app.db, "default", &s.id, "admin").await.unwrap(), "already ended");
    }

    /// A chat or edit share left without its read share (as `shares remove` used to leave them, sc-10890) opens
    /// nothing, and the migration that ends such rows leaves every other share alone.
    #[tokio::test]
    async fn an_edit_or_chat_share_without_its_read_share_opens_nothing() {
        let (app, nathan, _) = example().await;
        let s = shared_to_edit_and_ask(&app, &nathan).await;
        done(
            create(&app, "default", &nathan, "david", "page:nathan/2026-12-02-other", None, None, None).await.unwrap(),
        );
        sqlx::query("UPDATE shares SET ended_at = ? WHERE id = ?")
            .bind(now_ms())
            .bind(&s.id)
            .execute(&app.db)
            .await
            .unwrap();
        assert!(crate::authz::check(&app, "default", "person:david", "write", PAGE).await.is_err());
        assert!(!asks(&app).await);
        assert_eq!(live_verbs(&app).await, ["chat", "read", "write"], "the rows are still there");
        sqlx::raw_sql(include_str!("../migrations/0122_end_orphan_shares.sql")).execute(&app.db).await.unwrap();
        let live = all_live(&app).await;
        assert_eq!(live.len(), 1, "{live:?}");
        assert_eq!((live[0].verb.as_str(), live[0].target.as_str()), ("read", "page:nathan/2026-12-02-other"));
    }

    /// Removing a person ends every share to them and every share they made, so inviting them back (which keeps
    /// their ID) brings none back (sc-10890).
    #[tokio::test]
    async fn a_removed_persons_shares_end_for_good() {
        let (app, nathan, david_id) = example().await;
        join(&app, "carol", "member").await;
        shared_to_edit_and_ask(&app, &nathan).await;
        let davids = "version: 2\ndefault: deny\nask: []\nowners:\n  \"page:nathan/*\": person:nathan\n  \"page:david/*\": person:david\n";
        crate::authz::store(&app.db, "default", davids).await.unwrap();
        done(create(&app, "default", &david_id, "carol", "page:david/notes", None, None, None).await.unwrap());
        assert_eq!(live_verbs(&app).await, ["chat", "read", "read", "write"]);
        people::member_remove(&app.db, "default", "david", "admin").await.unwrap();
        assert!(live_verbs(&app).await.is_empty(), "{:?}", live_verbs(&app).await);
        assert!(!reads(&app, "person:carol", "page:david/notes").await);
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
        let share = |edit: bool| fleetlayer_protocol::link::ShareRequest {
            to: PAGE.into(),
            action: "add".into(),
            with: Some("david".into()),
            until: None,
            caller: "qa".into(),
            justification: Some("for David's edits".into()),
            chat: false,
            edit,
            agents: false,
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
            fleetlayer_protocol::link::ShareRequest {
                to: PAGE.into(),
                action: "list".into(),
                with: None,
                until: None,
                caller: "qa".into(),
                justification: None,
                chat: false,
                edit: false,
                agents: false,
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
        let p = app.authz.policy(&app.db, "default").await.unwrap();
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
            target: None,
            verb: None,
            agents: false,
            to: PAGE.into(),
            with: Some("david".into()),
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
        assert_eq!(t[0]["routes"], json!(["default"]), "David never chose: one route, Slack else email");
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
        // Once David chooses his routes for shares, the next share carries them.
        let david = told(&app).await[0]["toId"].as_str().unwrap().to_string();
        sqlx::query(
            "INSERT INTO notification_routes (tenant, person, kind, routes, updated_at)
             VALUES ('default', ?, 'shared', '[\"slack\",\"email\"]', 0)",
        )
        .bind(&david)
        .execute(&app.db)
        .await
        .unwrap();
        done(
            create(&app, "default", &nathan, "david", "page:nathan/2026-12-02-other", None, None, None).await.unwrap(),
        );
        assert_eq!(told(&app).await[2]["routes"], json!(["slack", "email"]));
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

    // ------------------------------------------------------------ session shares (sc-9038)

    /// Sam's laptop runs `review` (s1) and `other` (s2); Dana and Lee have nodes of their own (`dmac`, `lmac`), and the
    /// team `qa` has `qa-box`. Nobody's policy lets one read another's sessions.
    const SESSIONS: &str = "version: 2\ndefault: deny\nask: []\n";

    const SID_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SID_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// `person` used their passkey in the sign-in session `sid`.
    async fn used(app: &App, person: &str, sid: &str, held: bool) {
        let r = people::PasskeyReport { person, sid, held, passkey: None };
        people::passkey_used(&app.db, &r).await.unwrap();
    }

    struct Plane {
        app: App,
        sam: String,
    }

    fn listed(id: &str, tab: &str) -> Value {
        json!({"sessionId": id, "meta": {"tab": tab, "running": true}})
    }

    async fn set_sessions(app: &App, node: &str, list: Vec<Value>) {
        crate::db::replace_sessions(&app.db, "default", node, &list).await.unwrap();
    }

    async fn plane() -> Plane {
        let app = app().await;
        let sam = join(&app, "sam", "admin").await;
        let dana = join(&app, "dana", "member").await;
        let lee = join(&app, "lee", "member").await;
        people::team_add(&app.db, "default", "qa", None, "admin").await.unwrap();
        for (node, owner) in [
            ("laptop", people::Owner::Person(sam.clone())),
            ("dmac", people::Owner::Person(dana)),
            ("lmac", people::Owner::Person(lee)),
            ("qa-box", people::Owner::Team { tenant: "default".into(), team: "qa".into() }),
        ] {
            crate::db::enrol(&app.db, "default", node).await.unwrap();
            people::node_owner(&app.db, "default", node, Some(&owner), "admin", "default").await.unwrap();
            people::agent_admit(&app.db, "default", &format!("*@{node}"), "admin").await.unwrap();
        }
        crate::authz::store(&app.db, "default", SESSIONS).await.unwrap();
        set_sessions(&app, "laptop", vec![listed("s1", "review"), listed("s2", "other")]).await;
        Plane { app, sam }
    }

    async fn may(app: &App, who: &str, verb: &str, target: &str) -> bool {
        crate::authz::check(app, "default", who, verb, target).await.is_ok()
    }

    async fn share_session(p: &Plane, with: &str, chat: bool, agents: bool) -> Result<Shared, RpcError> {
        create_session(&p.app, "default", &p.sam, with, "review@laptop", chat, agents, None, Some("pairing")).await
    }

    /// A read share opens one session to one person: to read, under every name it goes by, and nothing else of the
    /// owner's; never saying things in it, answering, closing, starting, interrupting, typing commands or sharing it
    /// on. They're told, it's audited, and it ends when they leave the tenant.
    #[tokio::test]
    async fn a_read_share_opens_one_session_to_one_person() {
        let p = plane().await;
        let app = &p.app;
        assert!(!may(app, "person:dana", "read", "review@laptop").await);
        let s = done(share_session(&p, "dana", false, false).await.unwrap());
        assert_eq!((s.target.as_str(), s.verb.as_str(), s.agents), ("session:s1@laptop", "read", false));
        assert!(may(app, "person:dana", "read", "review@laptop").await);
        assert!(may(app, "person:dana", "read", "s1@laptop").await, "by its ID too");
        assert!(crate::authz::may_read(app, "default", "person:dana", "review@laptop").await);
        for verb in ["attach", "answer", "close", "start", "interrupt", "command", "message"] {
            assert!(!may(app, "person:dana", verb, "review@laptop").await, "{verb}");
        }
        assert!(!may(app, "person:dana", "read", "other@laptop").await, "the owner's other session");
        assert!(!may(app, "person:lee", "read", "review@laptop").await, "someone else");
        assert!(!may(app, "person:dana", "read", "-@laptop").await, "not the node");
        // No re-sharing: Dana may read it, never pass it on.
        let again = create_session(app, "default", &p.sam, "dana", "review@laptop", false, false, None, None).await;
        assert_eq!(done(again.unwrap()).id, s.id, "sharing again keeps one share");
        let dana_id = example_tenant(app).await.tenant("default").unwrap().people["dana"].id.clone();
        let on = create_session(app, "default", &dana_id, "lee", "review@laptop", false, false, None, None).await;
        assert!(on.is_err(), "no re-sharing");
        assert!(!may(app, "person:lee", "read", "review@laptop").await);
        // Told, with the session by its tab and node.
        let t = told(app).await;
        assert_eq!(t.len(), 1);
        assert_eq!((t[0]["to"].as_str(), t[0]["what"].as_str()), (Some("person:dana"), Some("session:s1@laptop")));
        assert_eq!(t[0]["session"], "review@laptop");
        assert!(t[0]["link"].is_null());
        let log: Vec<String> = sqlx::query_scalar("SELECT reason FROM audit_log WHERE verb = 'share' ORDER BY seq")
            .fetch_all(&app.db)
            .await
            .unwrap();
        assert!(log.iter().any(|r| r.contains(&format!("share {}: opened review@laptop", s.id))), "{log:?}");
        // Dana leaves: the share no longer reaches her.
        people::member_remove(&app.db, "default", "dana", "admin").await.unwrap();
        assert!(!crate::authz::may_read(app, "default", "person:dana", "review@laptop").await);
    }

    /// A chat share also lets them say things and answer its prompts (permission prompts included), each answer
    /// audited with the share that allowed it; never a press of Esc or send-now, never close or a command. A chat
    /// share never reaches agents, and asking for one with agents is refused.
    #[tokio::test]
    async fn a_chat_share_lets_them_say_and_answer_and_each_answer_names_the_share() {
        let p = plane().await;
        let app = &p.app;
        let e = share_session(&p, "dana", true, true).await.err().unwrap();
        assert!(e.message.contains("chat shares are for people only"), "{}", e.message);
        let s = done(share_session(&p, "dana", true, false).await.unwrap());
        assert_eq!(s.verb, CHAT);
        for verb in ["read", "attach", "answer"] {
            assert!(may(app, "person:dana", verb, "review@laptop").await, "{verb}");
        }
        for verb in ["close", "start", "command", "interrupt"] {
            assert!(!may(app, "person:dana", verb, "review@laptop").await, "{verb}");
        }
        assert!(
            !may(app, "x@dmac", "attach", "review@laptop").await && !may(app, "x@dmac", "read", "review@laptop").await
        );
        // An answer: allowed (the node is offline here, so it fails there), and audited with the share.
        let pick = fleetlayer_protocol::ext::PromptAnswer { pick: Some(1), ..Default::default() };
        let r = crate::route::answer_as_person(
            app,
            "default",
            "person:dana",
            "review@laptop",
            "toolu_1".into(),
            vec![pick],
        )
        .await;
        let err = r.err().unwrap();
        assert!(!err.message.contains("may not"), "allowed, then the node is offline: {}", err.message);
        let typed: Vec<String> = sqlx::query_scalar(
            "SELECT reason FROM audit_log WHERE verb = 'answer' AND subject = 'person:dana' ORDER BY seq",
        )
        .fetch_all(&app.db)
        .await
        .unwrap();
        assert!(
            typed
                .iter()
                .any(|r| r.contains("typing: answer prompt toolu_1") && r.contains(&format!("(share {})", s.id))),
            "{typed:?}"
        );
        // Esc and send-now stay with the owner.
        presses_refused(app).await;
        // Shared again at the read level: no more saying or answering.
        done(share_session(&p, "dana", false, false).await.unwrap());
        assert!(may(app, "person:dana", "read", "review@laptop").await);
        assert!(!may(app, "person:dana", "attach", "review@laptop").await);
        assert!(!may(app, "person:dana", "answer", "review@laptop").await);
    }

    /// A team share reaches the team's members as they are at each decision: someone added later is reached, someone
    /// taken out isn't.
    #[tokio::test]
    async fn a_team_share_reaches_its_members_as_they_change() {
        let p = plane().await;
        let app = &p.app;
        people::team_member(&app.db, "default", "qa", "dana", true, false, "admin").await.unwrap();
        let s = done(share_session(&p, "team:qa", false, false).await.unwrap());
        assert_eq!(s.team.as_deref(), Some("qa"));
        assert!(s.person.is_empty());
        assert!(may(app, "person:dana", "read", "review@laptop").await);
        assert!(!may(app, "person:lee", "read", "review@laptop").await);
        people::team_member(&app.db, "default", "qa", "lee", true, false, "admin").await.unwrap();
        assert!(may(app, "person:lee", "read", "review@laptop").await, "a member added later");
        people::team_member(&app.db, "default", "qa", "dana", false, false, "admin").await.unwrap();
        assert!(!may(app, "person:dana", "read", "review@laptop").await, "a member taken out");
        assert!(share_session(&p, "team:nope", false, false).await.is_err(), "no such team");
        // Told: the members it reached when it was made.
        assert_eq!(told(app).await.len(), 1);
    }

    /// Agents: only with `agents`, only to read, and only those on nodes the grantee owns (a team share: the team's).
    #[tokio::test]
    async fn agents_are_reached_only_with_agents_and_only_to_read() {
        let p = plane().await;
        let app = &p.app;
        done(share_session(&p, "dana", false, false).await.unwrap());
        assert!(!may(app, "x@dmac", "read", "review@laptop").await, "agents off");
        done(share_session(&p, "dana", false, true).await.unwrap());
        assert!(may(app, "x@dmac", "read", "review@laptop").await, "agents on");
        assert!(!may(app, "x@dmac", "attach", "review@laptop").await);
        assert!(!may(app, "x@dmac", "message", "review@laptop").await);
        assert!(!may(app, "x@lmac", "read", "review@laptop").await, "someone else's agents");
        assert!(!may(app, "x@qa-box", "read", "review@laptop").await);
        done(share_session(&p, "team:qa", false, true).await.unwrap());
        assert!(may(app, "x@qa-box", "read", "review@laptop").await, "the team's node, for a team share");
        assert!(!may(app, "x@lmac", "read", "review@laptop").await);
    }

    /// A deny rule beats a share, under any of the session's names.
    #[tokio::test]
    async fn a_deny_rule_beats_a_session_share() {
        let p = plane().await;
        let app = &p.app;
        done(share_session(&p, "dana", true, false).await.unwrap());
        let denied = format!("{SESSIONS}deny:\n  - {{ who: person:dana, can: [read, attach], to: \"s1@laptop\" }}\n");
        crate::authz::store(&app.db, "default", &denied).await.unwrap();
        assert!(!may(app, "person:dana", "read", "review@laptop").await);
        assert!(!may(app, "person:dana", "attach", "review@laptop").await);
        assert!(
            !crate::route::may_read_session(app, "default", "person:dana", "review@laptop", Some("s1"), "laptop").await
        );
    }

    /// What a share opens lasts only while its sharer could do it: losing `answer` or `attach` closes chatting, losing
    /// `share` closes it all; they come back with the right.
    #[tokio::test]
    async fn the_sharer_losing_a_right_closes_what_the_share_opens() {
        let p = plane().await;
        let app = &p.app;
        done(share_session(&p, "dana", true, false).await.unwrap());
        let without =
            |verb: &str| format!("{SESSIONS}deny:\n  - {{ who: person:sam, can: [{verb}], to: \"*@laptop\" }}\n");
        for verb in ["answer", "attach"] {
            crate::authz::store(&app.db, "default", &without(verb)).await.unwrap();
            assert!(may(app, "person:dana", "read", "review@laptop").await, "without {verb}");
            assert!(!may(app, "person:dana", "attach", "review@laptop").await, "without {verb}");
            assert!(!may(app, "person:dana", "answer", "review@laptop").await, "without {verb}");
        }
        crate::authz::store(&app.db, "default", &without("share")).await.unwrap();
        assert!(!may(app, "person:dana", "read", "review@laptop").await, "without share");
        assert!(!crate::authz::may_read(app, "default", "person:dana", "review@laptop").await);
        crate::authz::store(&app.db, "default", SESSIONS).await.unwrap();
        assert!(may(app, "person:dana", "answer", "review@laptop").await, "back with the right");
    }

    /// A share made by the tab's name is kept by the session's ID: it follows a rename, and a new session in the old
    /// tab stays private.
    #[tokio::test]
    async fn a_share_follows_the_session_not_the_tab() {
        let p = plane().await;
        let app = &p.app;
        done(share_session(&p, "dana", false, false).await.unwrap());
        set_sessions(app, "laptop", vec![listed("s1", "renamed"), listed("s2", "other")]).await;
        assert!(may(app, "person:dana", "read", "renamed@laptop").await, "renamed");
        set_sessions(app, "laptop", vec![listed("s3", "review"), listed("s2", "other")]).await;
        assert!(!may(app, "person:dana", "read", "review@laptop").await, "a new session in the tab");
        assert!(
            !crate::route::may_read_session(app, "default", "person:dana", "review@laptop", Some("s3"), "laptop").await
        );
        assert!(may(app, "person:dana", "read", "s1@laptop").await, "the shared one, ended, by its ID");
        // Still running under its new name while a new session holds its old tab: by its ID and its new name, it's
        // shared; the old tab's name is the new session's, private.
        set_sessions(app, "laptop", vec![listed("s1", "renamed"), listed("s3", "review")]).await;
        assert!(may(app, "person:dana", "read", "s1@laptop").await, "running, renamed, by its ID");
        assert!(may(app, "person:dana", "read", "renamed@laptop").await, "running, by its new name");
        assert!(!may(app, "person:dana", "read", "review@laptop").await, "the new session in its old tab");
    }

    /// The quiet list filters: the shared session shows in the grantee's fleet (the phone's and an agent's), its
    /// summaries and its status events, and nothing else of the owner's does.
    #[tokio::test]
    async fn a_shared_session_shows_in_lists_and_events_and_nothing_else() {
        let p = plane().await;
        let app = &p.app;
        let ids = |f: &Value| -> Vec<String> {
            f["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s["sessionId"].as_str().map(str::to_string))
                .collect()
        };
        let before = crate::devices::fleet_as(app, "person:dana", None).await.unwrap();
        assert!(ids(&before).is_empty(), "{before}");
        done(share_session(&p, "dana", false, true).await.unwrap());
        let after = crate::devices::fleet_as(app, "person:dana", None).await.unwrap();
        assert_eq!(ids(&after), vec!["s1".to_string()], "{after}");
        assert!(ids(&crate::devices::fleet_as(app, "person:lee", None).await.unwrap()).is_empty());
        // Summaries and status events decide per session, by its ID.
        let event = |id: &str, tab: &str| json!({"node": "laptop", "sessionId": id, "tab": tab});
        let status = crate::status::CHANNEL;
        for who in ["person:dana", "-@dmac"] {
            assert!(
                crate::route::may_have_event(
                    app,
                    "default",
                    status,
                    "session.status",
                    Some("review@laptop"),
                    &event("s1", "review"),
                    who
                )
                .await,
                "{who}"
            );
            assert!(
                !crate::route::may_have_event(
                    app,
                    "default",
                    status,
                    "session.status",
                    Some("other@laptop"),
                    &event("s2", "other"),
                    who
                )
                .await,
                "{who}"
            );
        }
        // An agent's fleet view (link/fleet decides each listed session as its node).
        assert!(crate::authz::may_see_session(app, "default", "-@dmac", "review@laptop", "s1").await);
        assert!(!crate::authz::may_see_session(app, "default", "-@dmac", "other@laptop", "s2").await);
        assert!(!crate::authz::may_see_session(app, "default", "-@lmac", "review@laptop", "s1").await);
    }

    /// A shared session on a node the person can't see (sc-9065): listed with its node and who shared it, and the node
    /// by its name alone, marked shared. Nothing else about the node is told; the owner's own fleet is as before, and
    /// someone it isn't shared with gets neither.
    #[tokio::test]
    async fn a_shared_session_s_hidden_node_shows_by_its_name_only() {
        let p = plane().await;
        let app = &p.app;
        done(share_session(&p, "dana", false, false).await.unwrap());
        assert!(!crate::authz::may_read(app, "default", "person:dana", "-@laptop").await, "the node stays private");
        let f = crate::devices::fleet_as(app, "person:dana", None).await.unwrap();
        let sessions = f["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "{f}");
        assert_eq!((sessions[0]["node"].as_str(), sessions[0]["sharedBy"].as_str()), (Some("laptop"), Some("sam")));
        let laptop: Vec<&Value> = f["nodes"].as_array().unwrap().iter().filter(|n| n["name"] == "laptop").collect();
        assert_eq!(laptop, [&json!({"name": "laptop", "shared": true})], "its name and nothing else: {f}");
        assert!(f["nodes"].as_array().unwrap().iter().all(|n| n["name"] == "laptop" || n["shared"].is_null()), "{f}");
        // The owner sees the node as ever, and the session with no sharer.
        let sam = crate::devices::fleet_as(app, "person:sam", None).await.unwrap();
        let node = sam["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "laptop").cloned().unwrap();
        assert!(node["shared"].is_null() && node["createdAt"].is_number(), "{node}");
        assert!(sam["sessions"].as_array().unwrap().iter().all(|s| s["sharedBy"].is_null()), "{sam}");
        // Someone it isn't shared with: neither the session nor the node.
        let lee = crate::devices::fleet_as(app, "person:lee", None).await.unwrap();
        assert!(lee["nodes"].as_array().unwrap().iter().all(|n| n["name"] != "laptop"), "{lee}");
        // A team share names its sharer too.
        people::team_member(&app.db, "default", "qa", "lee", true, false, "admin").await.unwrap();
        done(share_session(&p, "team:qa", false, false).await.unwrap());
        let lee = crate::devices::fleet_as(app, "person:lee", None).await.unwrap();
        assert_eq!(lee["sessions"][0]["sharedBy"], "sam", "{lee}");
    }

    /// From a session (`fleetlayer session share|shares|unshare`): an agent shares its person's session, lists and
    /// ends the share; chat with agents is refused.
    #[tokio::test]
    async fn an_agent_shares_lists_and_unshares_a_session() {
        let p = plane().await;
        let app = &p.app;
        // Agents act within their owner's reach: `-@laptop` may share Sam's sessions.
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let req = |action: &str, to: &str, with: Option<&str>, chat: bool, agents: bool| {
            fleetlayer_protocol::link::ShareRequest {
                to: to.into(),
                action: action.into(),
                with: with.map(str::to_string),
                until: None,
                caller: "-".into(),
                justification: Some("pairing".into()),
                chat,
                edit: false,
                agents,
            }
        };
        let e = from_session(app, "default", "laptop", req("add", "review@laptop", Some("dana"), true, true)).await;
        assert!(e.err().unwrap().message.contains("chat shares are for people only"));
        let v = from_session(app, "default", "laptop", req("add", "review@laptop", Some("dana"), false, false))
            .await
            .unwrap();
        assert_eq!(v["share"]["session"], "review@laptop", "{v}");
        assert_eq!(v["share"]["level"], "read");
        assert!(may(app, "person:dana", "read", "review@laptop").await);
        let v = from_session(app, "default", "laptop", req("list", "", None, false, false)).await.unwrap();
        assert_eq!(v["shares"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["shares"][0]["with"]["handle"], "dana");
        from_session(app, "default", "laptop", req("remove", "review@laptop", Some("dana"), false, false))
            .await
            .unwrap();
        assert!(!may(app, "person:dana", "read", "review@laptop").await);
        assert!(
            from_session(app, "default", "laptop", req("add", "nope@laptop", Some("dana"), false, false))
                .await
                .is_err()
        );
    }

    /// Dana's Esc and send-now in review@laptop are refused, decided with shares left out.
    async fn presses_refused(app: &App) {
        let e = crate::route::interrupt_as_person(app, "default", "person:dana", "review@laptop").await.err().unwrap();
        assert!(e.message.contains("You can't"), "{}", e.message);
        let e = crate::route::send_now_as_person(app, "default", "person:dana", "review@laptop").await.err().unwrap();
        assert!(e.message.contains("You can't"), "{}", e.message);
    }

    /// The audit entries of Dana's answers to review@laptop.
    async fn answered(app: &App) -> Vec<String> {
        let pick = fleetlayer_protocol::ext::PromptAnswer { pick: Some(1), ..Default::default() };
        let r = crate::route::answer_as_person(
            app,
            "default",
            "person:dana",
            "review@laptop",
            "toolu_9".into(),
            vec![pick],
        )
        .await;
        assert!(!r.err().unwrap().message.contains("may not"), "allowed, then the node is offline");
        sqlx::query_scalar(
            "SELECT reason FROM audit_log WHERE verb = 'answer' AND subject = 'person:dana' ORDER BY seq",
        )
        .fetch_all(&app.db)
        .await
        .unwrap()
    }

    /// A chat share never lets a press through, whatever decides the person: in a tenant with no policy applied (the
    /// built-in default), and beside a role whose window is closed (her own node's agents,
    /// nothing to do with this session). Answers are audited with the share's ID from the decision itself.
    #[tokio::test]
    async fn presses_never_get_through_a_chat_share() {
        let p = plane().await;
        let app = &p.app;
        let s = done(share_session(&p, "dana", true, false).await.unwrap());
        // No policy applied: the built-in default decides.
        crate::authz::remove(&app.db, "default").await.unwrap();
        assert!(crate::authz::effective(&app.db, "default").await.unwrap().1, "the built-in default decides");
        presses_refused(app).await;
        // A closed window of a role (her own node's agents), about nothing here.
        let windowed = format!("{SESSIONS}roles:\n  oncall: {{ who: \"*@dmac\", activation: window }}\n");
        crate::authz::store(&app.db, "default", &windowed).await.unwrap();
        presses_refused(app).await;
        crate::authz::store(&app.db, "default", SESSIONS).await.unwrap();
        presses_refused(app).await;
        let log = answered(app).await;
        let typed: Vec<&String> = log.iter().filter(|r| r.contains("typing: answer prompt toolu_9")).collect();
        assert!(!typed.is_empty() && typed.iter().all(|r| r.contains(&format!("(share {})", s.id))), "{log:?}");
    }

    /// A chat share of a session that stopped but is still listed never reaches a new session in the same tab;
    /// the shared one stays readable by its ID.
    #[tokio::test]
    async fn a_stopped_sessions_share_never_reaches_the_next_one_in_its_tab() {
        let p = plane().await;
        let app = &p.app;
        done(share_session(&p, "dana", true, false).await.unwrap());
        let stopped = json!({"sessionId": "s1", "meta": {"tab": "review", "running": false}});
        let ended = json!({"sessionId": "s1", "meta": {"tab": "review"}, "ended": "2026-12-03T00:00:00Z"});
        for old in [stopped, ended] {
            set_sessions(app, "laptop", vec![old, listed("s9", "review")]).await;
            for verb in ["read", "attach", "answer"] {
                assert!(!may(app, "person:dana", verb, "review@laptop").await, "{verb}");
            }
            assert!(!crate::authz::may_read(app, "default", "person:dana", "review@laptop").await);
            assert!(may(app, "person:dana", "read", "s1@laptop").await, "the shared one, by its ID");
            assert!(!may(app, "person:dana", "attach", "s9@laptop").await);
        }
    }

    /// Only someone who may share a session hears whether it exists: an outsider's GET, POST and link/share get the
    /// same refusal for a session that runs and one that doesn't.
    #[tokio::test]
    async fn share_requests_say_nothing_about_other_peoples_sessions() {
        let p = plane().await;
        let app = Arc::new(p.app);
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let lee = app.authz.fleet(&app.db).await.unwrap().tenant("default").unwrap().people["lee"].id.clone();
        let delegate = crate::db::add_token(&app.db, "default", "dashboard", "delegate").await.unwrap();
        let headers = || {
            let mut h = HeaderMap::new();
            h.insert("authorization", format!("Bearer {delegate}").parse().unwrap());
            h.insert(crate::api::PERSON_HEADER, lee.parse().unwrap());
            h
        };
        let body = |target: &str| PostShare {
            target: Some(target.into()),
            verb: None,
            agents: false,
            to: "dana".into(),
            with: None,
            until: None,
            why: None,
            chat: false,
            session: None,
            edit: false,
            title: None,
        };
        let mut answers = vec![];
        for (target, shown) in [("review@laptop", "review@laptop"), ("nope@laptop", "nope@laptop")] {
            let q = SharesQuery { to: None, target: Some(target.into()), with: None };
            let g = get(State(app.clone()), headers(), Query(q)).await.unwrap_err();
            let po = post(State(app.clone()), headers(), Json(body(target))).await.unwrap_err();
            let req = fleetlayer_protocol::link::ShareRequest {
                to: target.into(),
                action: "list".into(),
                with: None,
                until: None,
                caller: "-".into(),
                justification: None,
                chat: false,
                edit: false,
                agents: false,
            };
            let l = from_session(&app, "default", "lmac", req).await.unwrap_err();
            let norm = |m: &str| m.replace(shown, "<s>");
            answers.push((g.0, norm(&g.1), po.0, norm(&po.1), l.code, norm(&l.message)));
        }
        assert_eq!(answers[0], answers[1], "the same refusal whether or not it exists");
        assert_eq!(answers[0].0, StatusCode::FORBIDDEN);
    }

    /// The dashboard's Share pane asks whom a session may be shared with, as the person (a delegate token): its owner
    /// hears the tenant's other people and its teams; anyone else hears nobody, whether or not the session exists.
    #[tokio::test]
    async fn whom_a_session_may_be_shared_with() {
        let p = plane().await;
        let app = Arc::new(p.app);
        let lee = app.authz.fleet(&app.db).await.unwrap().tenant("default").unwrap().people["lee"].id.clone();
        let delegate = crate::db::add_token(&app.db, "default", "dashboard", "delegate").await.unwrap();
        let ask = |person: String, to: &str| {
            let mut h = HeaderMap::new();
            h.insert("authorization", format!("Bearer {delegate}").parse().unwrap());
            h.insert(crate::api::PERSON_HEADER, person.parse().unwrap());
            get_people(State(app.clone()), h, Query(PeopleQuery { to: to.into() }))
        };
        let got = ask(p.sam.clone(), "session:s1@laptop").await.unwrap().0;
        let handles: Vec<&str> =
            got["people"].as_array().unwrap().iter().filter_map(|x| x["handle"].as_str()).collect();
        assert_eq!(handles, ["dana", "lee"], "{got}");
        assert_eq!(got["teams"], json!(["everyone", "qa"]), "the built-in team too");
        for to in ["session:s1@laptop", "review@laptop", "nope@laptop"] {
            let none = ask(lee.clone(), to).await.unwrap().0;
            assert_eq!(none, json!({"people": [], "teams": []}), "{to}");
        }
    }

    /// Chat shares come from people only: an agent's (or anything claiming its tab) is refused with a line naming the
    /// person, never put to them; the person makes it from the dashboard (a delegate token naming them), never the
    /// pages service's speak token. A sharer who must be approved for each answer can't give chat.
    #[tokio::test]
    async fn chat_shares_come_from_people_only() {
        let p = plane().await;
        let app = Arc::new(p.app);
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let e = create_session(&app, "default", "-@laptop", "dana", "review@laptop", true, false, None, None).await;
        let e = e.err().unwrap();
        assert!(
            e.message.contains("a chat share lets them approve prompts in this session, so only sam can make it"),
            "{}",
            e.message
        );
        let speak = crate::db::add_token(&app.db, "default", "pages", "speak").await.unwrap();
        let delegate = crate::db::add_token(&app.db, "default", "dashboard", "delegate").await.unwrap();
        let headers = |token: &str| {
            let mut h = HeaderMap::new();
            h.insert("authorization", format!("Bearer {token}").parse().unwrap());
            h.insert(crate::api::PERSON_HEADER, p.sam.parse().unwrap());
            h.insert(crate::api::SID_HEADER, SID_A.parse().unwrap());
            h
        };
        let body = || PostShare {
            target: Some("review@laptop".into()),
            verb: Some("chat".into()),
            agents: false,
            to: "dana".into(),
            with: None,
            until: None,
            why: None,
            chat: false,
            session: None,
            edit: false,
            title: None,
        };
        let e = post(State(app.clone()), headers(&speak), Json(body())).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);
        assert!(!may(&app, "person:dana", "attach", "review@laptop").await);
        used(&app, &p.sam, SID_A, false).await;
        let made = post(State(app.clone()), headers(&delegate), Json(body())).await.unwrap();
        assert_eq!(made.0["share"]["level"], "chat", "{}", made.0);
        assert!(may(&app, "person:dana", "answer", "review@laptop").await);
        // Sam's answers now need approval each time: the share opens no answering.
        let held = "version: 2\ndefault: allow\nask:\n  - { who: \"person:sam\", can: answer, for: once }\n";
        crate::authz::store(&app.db, "default", held).await.unwrap();
        assert!(!may(&app, "person:dana", "answer", "review@laptop").await);
        assert!(may(&app, "person:dana", "read", "review@laptop").await);
    }

    /// A chat share lets them approve prompts as the sharer, so it needs the sharer's passkey from the last ten
    /// minutes (as a change to people does), from a device or the dashboard; a read share never does.
    #[tokio::test]
    async fn a_chat_share_needs_a_recent_passkey() {
        let p = plane().await;
        let app = Arc::new(p.app);
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let delegate = crate::db::add_token(&app.db, "default", "dashboard", "delegate").await.unwrap();
        let headers = || {
            let mut h = HeaderMap::new();
            h.insert("authorization", format!("Bearer {delegate}").parse().unwrap());
            h.insert(crate::api::PERSON_HEADER, p.sam.parse().unwrap());
            h.insert(crate::api::SID_HEADER, SID_A.parse().unwrap());
            h
        };
        let body = |verb: &str, to: &str| PostShare {
            target: Some("review@laptop".into()),
            verb: Some(verb.into()),
            agents: false,
            to: to.into(),
            with: None,
            until: None,
            why: None,
            chat: false,
            session: None,
            edit: false,
            title: None,
        };
        // Never used in this session: refused, saying to sign in again here.
        let e = post(State(app.clone()), headers(), Json(body("chat", "dana"))).await.unwrap_err();
        assert_eq!((e.0, e.1.clone()), (StatusCode::FORBIDDEN, chat_passkey_not_in_session()));
        assert!(e.1.starts_with("A chat share lets them approve prompts as you, so it needs your passkey first"));
        assert!(!may(&app, "person:dana", "attach", "review@laptop").await);
        // A read share never needs it.
        let made = post(State(app.clone()), headers(), Json(body("read", "lee"))).await.unwrap();
        assert_eq!(made.0["share"]["level"], "read");
        // A fresh passkey in another sign-in session (another browser) doesn't count in this one (sc-9087).
        used(&app, &p.sam, SID_B, false).await;
        let e = post(State(app.clone()), headers(), Json(body("chat", "dana"))).await.unwrap_err();
        assert_eq!((e.0, e.1.clone()), (StatusCode::FORBIDDEN, chat_passkey_not_in_session()), "another session");
        assert!(e.1.contains("sign in again with your passkey in this browser"), "{}", e.1);
        // A stale passkey is refused; a fresh one lets it through.
        used(&app, &p.sam, SID_A, false).await;
        sqlx::query("UPDATE passkey_uses SET at = ? WHERE person = ?")
            .bind(now_ms() - people::PASSKEY_FRESH_MS - 60_000)
            .bind(&p.sam)
            .execute(&app.db)
            .await
            .unwrap();
        let e = post(State(app.clone()), headers(), Json(body("chat", "dana"))).await.unwrap_err();
        assert_eq!(e.1, CHAT_PASSKEY, "stale");
        // A held passkey never counts, however recent, and the refusal names the operator's approval.
        used(&app, &p.sam, SID_A, true).await;
        let e = post(State(app.clone()), headers(), Json(body("chat", "dana"))).await.unwrap_err();
        assert_eq!((e.0, e.1.clone()), (StatusCode::FORBIDDEN, chat_passkey_held()), "held");
        assert!(e.1.contains("fleetlayer-signin passkeys approve"), "{}", e.1);
        assert!(!may(&app, "person:dana", "attach", "review@laptop").await);
        used(&app, &p.sam, SID_A, false).await;
        let made = post(State(app.clone()), headers(), Json(body("chat", "dana"))).await.unwrap();
        assert_eq!(made.0["share"]["level"], "chat", "{}", made.0);
        assert!(may(&app, "person:dana", "attach", "review@laptop").await);
    }

    /// A device token counts only the passkey uses of the sign-in session it was issued from, stored with it: a
    /// Fleetlayer-Sid it sends is ignored, so a stolen token can't borrow another session's fresh passkey (sc-9087).
    #[tokio::test]
    async fn a_device_token_counts_only_its_own_sign_in_session() {
        let p = plane().await;
        let app = Arc::new(p.app);
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let (_, phone) =
            crate::devices::add(&app.db, "default", &p.sam, "Sam's phone", Some(SID_A), "test").await.unwrap();
        let (_, cli) = crate::devices::add(&app.db, "default", &p.sam, "Sam's rig", None, "test").await.unwrap();
        let headers = |token: &str, sid: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert("authorization", format!("Bearer {token}").parse().unwrap());
            if let Some(sid) = sid {
                h.insert(crate::api::SID_HEADER, sid.parse().unwrap());
            }
            h
        };
        let body = || PostShare {
            target: Some("review@laptop".into()),
            verb: Some("chat".into()),
            agents: false,
            to: "dana".into(),
            with: None,
            until: None,
            why: None,
            chat: false,
            session: None,
            edit: false,
            title: None,
        };
        // Sam signs in again in a browser (session B): the phone, issued from session A, gains nothing, even when its
        // token is used with B's sid.
        used(&app, &p.sam, SID_B, false).await;
        for sid in [None, Some(SID_B)] {
            let e = post(State(app.clone()), headers(&phone, sid), Json(body())).await.unwrap_err();
            assert_eq!(e.1, chat_passkey_not_in_session(), "{sid:?}");
        }
        // A device added from the command line has no session at all.
        let e = post(State(app.clone()), headers(&cli, Some(SID_B)), Json(body())).await.unwrap_err();
        assert_eq!(e.1, chat_passkey_not_in_session());
        // A fresh passkey in session A counts for the phone.
        used(&app, &p.sam, SID_A, false).await;
        let made = post(State(app.clone()), headers(&phone, None), Json(body())).await.unwrap();
        assert_eq!(made.0["share"]["level"], "chat", "{}", made.0);
    }

    /// A team's shares end when the team is removed: one made again under the same name inherits none.
    #[tokio::test]
    async fn a_removed_teams_shares_end() {
        let p = plane().await;
        let app = &p.app;
        people::team_member(&app.db, "default", "qa", "dana", true, false, "admin").await.unwrap();
        let s = done(share_session(&p, "team:qa", false, false).await.unwrap());
        people::team_member(&app.db, "default", "qa", "dana", false, false, "admin").await.unwrap();
        people::team_remove(&app.db, "default", "qa", "admin").await.unwrap();
        let ended: Option<String> = sqlx::query_scalar("SELECT ended_by FROM shares WHERE id = ?")
            .bind(&s.id)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(ended.as_deref(), Some("team removed"));
        people::team_add(&app.db, "default", "qa", None, "admin").await.unwrap();
        people::team_member(&app.db, "default", "qa", "lee", true, false, "admin").await.unwrap();
        assert!(!may(app, "person:lee", "read", "review@laptop").await, "the new team inherits nothing");
    }
}
