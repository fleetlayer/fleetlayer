//! Rules for single sessions while names are sealed (sc-10590, `docs/envelopes.md`, "Rules for single sessions"): the
//! control plane's half.
//!
//! A message rule that names single sessions (`only: [{who: worker@build, can: message, to: [review@home]}]`) can't
//! be checked by a plane that never reads tabs. So where such a rule names a tab on a node whose names are sealed, the
//! plane reads the pattern by its node part, whichever way lets more through ([`Polarity`]), refusing only what the
//! rule refuses whatever the tabs are; the node a message goes to checks the rest, against the rules an admin signed,
//! which the plane passes on with the message. Which rules qualify, and how the node decides, is shared with it and the
//! command line (`fleetlayer_protocol::session_rules`).
//!
//! The plane also decides again without these `allow` rules ([`Scope::strict`]): if that refuses, only one of them
//! lets the message through, and the node is told it must find one (`needsAllow`).

use fleetlayer_protocol::session_rules::{Carried, Rule, Rules, TenantRules, names_some_sessions};

/// Where a pattern sits, which decides how it's read for a session whose tab the plane can't read. Two context flags
/// choose the reading: normally whichever way lets more through, so the plane refuses only what the rule refuses
/// whatever the tabs are and leaves the rest to the receiving node; `strict` reads `allow` rules the other way
/// (whether one is needed: `needsAllow`), and `hard` reads `deny` and `only` rules the other way too, where no node of
/// this fleet will check the message (a connected fleet's session, a node that doesn't check signed rules).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Polarity {
    /// Where matching lets more through: an `allow` rule's `who` and `to`.
    Permit,
    /// Where matching lets less through: an `allow` rule's `except`.
    PermitExcept,
    /// Where matching refuses: a `deny` rule's `who` and `to`, an `only` rule's `who`.
    Forbid,
    /// Where matching spares: a `deny` or `only` rule's `except`, an `only` rule's `to`.
    ForbidExcept,
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The Cedar condition for one term of a rule for single sessions against `var` (`principal` or `resource`).
fn term(var: &str, t: &str, p: Polarity) -> String {
    let subject = var == "principal";
    if t == "*" {
        return if subject { "!principal.person".into() } else { "true".into() };
    }
    let plain = if subject {
        format!("(!principal.person && principal.name like {})", quote(t))
    } else {
        format!("{var}.name like {}", quote(t))
    };
    if !names_some_sessions(t, None, !subject) {
        // `*@node`, `-@node`: the same for every session of a node, whether the plane reads its tabs or not.
        return plain;
    }
    let node = t.rsplit_once('@').map(|(_, n)| n).unwrap_or_default();
    let up = format!("(if {var}.sealed then {var}.node like {} else {plain})", quote(node));
    let down = format!("(!{var}.sealed && {plain})");
    let (flag, (first, then)) = match p {
        Polarity::Permit => ("strict", (&down, &up)),
        Polarity::PermitExcept => ("strict", (&up, &down)),
        Polarity::Forbid => ("hard", (&up, &down)),
        Polarity::ForbidExcept => ("hard", (&down, &up)),
    };
    format!("(if context.{flag} then {first} else {then})")
}

fn any(var: &str, terms: &[String], p: Polarity) -> String {
    if terms.is_empty() {
        return "false".into();
    }
    let parts: Vec<String> = terms.iter().map(|t| term(var, t, p)).collect();
    format!("({})", parts.join(" || "))
}

fn until(r: &Rule) -> String {
    r.until.map(|u| format!(" && context.now < {u}")).unwrap_or_default()
}

fn subject(r: &Rule, who: Polarity, except: Polarity) -> String {
    let w = any("principal", &r.who, who);
    if r.except.is_empty() { w } else { format!("({w} && !{})", any("principal", &r.except, except)) }
}

const MESSAGE: &str = "action in [Action::\"message\"]";

/// A `deny` rule for single sessions as a Cedar `forbid`.
pub fn deny_src(r: &Rule) -> String {
    let who = subject(r, Polarity::Forbid, Polarity::ForbidExcept);
    let to = r.to.as_ref().map_or_else(|| "true".into(), |t| any("resource", t, Polarity::Forbid));
    format!("forbid(principal, {MESSAGE}, resource) when {{ {who} && {to}{} }};", until(r))
}

/// An `only` rule for single sessions as a Cedar `forbid`: outside the list, and not a reply.
pub fn only_src(r: &Rule) -> String {
    let who = subject(r, Polarity::Forbid, Polarity::ForbidExcept);
    let to = r.to.as_ref().map_or_else(|| "true".into(), |t| any("resource", t, Polarity::ForbidExcept));
    format!("forbid(principal, {MESSAGE}, resource) when {{ {who} && !{to} && !context.reply{} }};", until(r))
}

/// An `allow` rule for single sessions as a Cedar `permit`.
pub fn allow_src(r: &Rule) -> String {
    let who = subject(r, Polarity::Permit, Polarity::PermitExcept);
    let to = r.to.as_ref().map_or_else(|| "true".into(), |t| any("resource", t, Polarity::Permit));
    format!("permit(principal, {MESSAGE}, resource) when {{ {who} && {to}{} }};", until(r))
}

/// The rule for single sessions at `at` (`deny[2]`) in `rules`, if that rule is one.
pub fn at<'a>(rules: &'a Rules, at: &str) -> Option<&'a Rule> {
    rules.deny.iter().chain(&rules.only).chain(&rules.allow).find(|r| r.at == at)
}

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, RwLock};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use fleetlayer_plane::session_rules::SignedRules;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::Db;
use crate::policy::{Compiled, Scope};

/// Whose names are sealed, for a decision ([`Scope::sealed`]).
#[derive(Clone, Copy, Default)]
pub enum Sealed<'a> {
    /// As this control plane has it: every node's while `sealed_names` is on, else those that seal their own.
    #[default]
    Live,
    /// These nodes' (tests).
    Nodes(&'a [&'a str]),
}

type NodeSet = LazyLock<RwLock<HashSet<(String, String)>>>;

/// The nodes that seal their own names (`names: {sealed: true}`), by tenant: kept with their record in the database.
static SEALING: NodeSet = LazyLock::new(Default::default);
/// The nodes that check rules for single sessions, as they said when they last linked.
static CHECKING: NodeSet = LazyLock::new(Default::default);

fn note(set: &NodeSet, tenant: &str, node: &str, on: bool) {
    let mut s = set.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = (tenant.to_string(), node.to_string());
    if on {
        s.insert(key);
    } else {
        s.remove(&key);
    }
}

fn has(set: &NodeSet, tenant: &str, node: &str) -> bool {
    set.read().unwrap_or_else(std::sync::PoisonError::into_inner).contains(&(tenant.to_string(), node.to_string()))
}

/// Record whether `node` seals its own names (`authz::record_node_sealing`, and the database's records at start).
pub fn note_sealing(tenant: &str, node: &str, on: bool) {
    note(&SEALING, tenant, node, on);
}

/// Record whether `node` checks rules for single sessions, as its hello says (`checksSessionRules`).
pub fn note_checking(tenant: &str, node: &str, on: bool) {
    note(&CHECKING, tenant, node, on);
}

/// Whether `node` checks rules for single sessions against signed rules before it delivers a message.
pub fn checks(tenant: &str, node: &str) -> bool {
    has(&CHECKING, tenant, node)
}

/// Every node that seals its own names, from the database, at start.
pub async fn load_sealing(db: &Db) -> anyhow::Result<()> {
    let rows = sqlx::query("SELECT name FROM plane_flags WHERE value = 1 AND name LIKE 'sealed_names_node%'")
        .fetch_all(db)
        .await?;
    for r in rows {
        let name: String = r.get(0);
        let mut parts = name.split('\u{1f}').skip(1);
        if let (Some(tenant), Some(node)) = (parts.next(), parts.next()) {
            note_sealing(tenant, node, true);
        }
    }
    Ok(())
}

/// Whether `name` is a session the plane knows only by its ID, its node sealing names: a rule for single sessions
/// reads its tab as unknown.
pub fn sealed(scope: Option<Scope>, name: &str) -> bool {
    let Some(s) = scope else { return false };
    let Some((tab, node)) = name.rsplit_once('@') else { return false };
    let session = !tab.is_empty()
        && !matches!(tab, "-" | "*")
        && !tab.contains([':', '@'])
        && !fleetlayer_protocol::ext::reserved_tab(tab);
    session
        && match s.sealed {
            // A node's name is its tenant's, the tenant the request is routed in (its credentials').
            Sealed::Live => crate::route::names_sealed() || has(&SEALING, s.home.unwrap_or(&s.tenant.id), node),
            Sealed::Nodes(n) => n.contains(&node),
        }
}

type Refusal = (StatusCode, String);

fn internal(e: impl std::fmt::Display) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Take a tenant's signed rules: for this plane's root, signed by one of its admins now, for a tenant there is, rules
/// that read as rules, and newer than the signature kept for the same rules.
pub async fn accept(db: &Db, r: &SignedRules, now: i64) -> Result<(), Refusal> {
    let s = crate::plane_root::state(db)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::CONFLICT, "this plane has no root yet".to_string()))?;
    if !s.admins.contains(&r.signer) {
        return Err((StatusCode::FORBIDDEN, format!("{} isn't one of the root's admins", r.signer.kid)));
    }
    r.check(&s, now).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let rules: Rules = serde_json::from_str(&r.rules)
        .map_err(|e| (StatusCode::BAD_REQUEST, format!("not rules for single sessions: {e}")))?;
    if rules.canonical() != r.rules {
        return Err((StatusCode::BAD_REQUEST, "the rules aren't written the way the policy writes them".into()));
    }
    let fleet = crate::directory::Fleet::load(db).await.map_err(internal)?;
    if fleet.tenant(&r.tenant).is_none_or(|t| t.id != r.tenant) {
        return Err((StatusCode::BAD_REQUEST, format!("no tenant {:?} here (give its ID)", r.tenant)));
    }
    let done = sqlx::query(
        "INSERT INTO session_rules (tenant, hash, body, at) VALUES (?, ?, ?, ?)
         ON CONFLICT (tenant, hash) DO UPDATE SET body = excluded.body, at = excluded.at WHERE excluded.at > session_rules.at",
    )
    .bind(&r.tenant)
    .bind(r.hash())
    .bind(serde_json::to_string(r).map_err(internal)?)
    .bind(r.at)
    .execute(db)
    .await
    .map_err(internal)?;
    if done.rows_affected() != 1 {
        return Err((StatusCode::CONFLICT, "these rules are kept with a newer signature already".into()));
    }
    Ok(())
}

/// `POST /v1/session-rules`: a tenant's rules for single sessions, signed. Needs no token: only an admin's signature
/// counts.
pub async fn post(State(app): State<Arc<App>>, body: axum::body::Bytes) -> Result<Json<Value>, Refusal> {
    if body.len() > fleetlayer_plane::session_rules::MAX_RULES + 4096 {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "signed rules are 256 KiB at most".into()));
    }
    let r: SignedRules =
        serde_json::from_slice(&body).map_err(|e| (StatusCode::BAD_REQUEST, format!("not signed rules: {e}")))?;
    accept(&app.db, &r, jiff::Timestamp::now().as_second()).await?;
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: format!("device:{}", r.signer.kid),
        verb: "acl.session_rules".into(),
        target: format!("session-rules:{}", r.hash()),
        reason: "rules for single sessions signed".into(),
    };
    if let Err(e) = app.audit.record(&app.db, &r.tenant, entry).await {
        tracing::warn!("session rules: stored, but the audit entry wasn't written: {e}");
    }
    Ok(Json(json!({"ok": true, "hash": r.hash()})))
}

/// The newest signature of exactly `rules` for `tenant`, if an admin signed them.
pub async fn signed_for(db: &Db, tenant: &str, rules: &Rules) -> anyhow::Result<Option<SignedRules>> {
    let hash = fleetlayer_plane::session_rules::rules_hash(&rules.canonical());
    let body: Option<String> = sqlx::query_scalar("SELECT body FROM session_rules WHERE tenant = ? AND hash = ?")
        .bind(tenant)
        .bind(hash)
        .fetch_optional(db)
        .await?;
    Ok(match body {
        Some(b) => Some(serde_json::from_str(&b)?),
        None => None,
    })
}

fn in_force_flag(tenant: &str) -> String {
    format!("session_rules_in_force\u{1f}{tenant}")
}

async fn in_force_at(db: &Db, tenant: &str) -> anyhow::Result<Option<i64>> {
    Ok(sqlx::query_scalar("SELECT value FROM plane_flags WHERE name = ?")
        .bind(in_force_flag(tenant))
        .fetch_optional(db)
        .await?)
}

/// Why `tenant`'s policy `c` can't be held while names are sealed, for want of signed rules: it has rules for single
/// sessions, or the tenant had signed ones before (nodes keep the newest they've seen, so going without needs signed
/// empty rules), and no admin signed exactly these, or only before the ones last in force.
pub async fn unsigned(db: &Db, tenant: &str, c: &Compiled) -> anyhow::Result<Option<String>> {
    let before = in_force_at(db, tenant).await?;
    if c.sessions.is_empty() && before.is_none() {
        return Ok(None);
    }
    let sign = "an admin signs them first, on an admin device of the plane root: fleetlayer plane root sign-rules \
                --url <this plane> --policy <the policy file>";
    let what = if c.sessions.is_empty() {
        "no rules for single sessions, where nodes have some"
    } else {
        "rules for single sessions"
    };
    Ok(match signed_for(db, tenant, &c.sessions).await? {
        None => Some(format!("this policy has {what} ({}) that no admin signed: {sign}", places(c))),
        Some(s) if before.is_some_and(|b| s.at < b) => Some(format!(
            "the rules for single sessions in this policy were signed before the ones in force: {sign}, again"
        )),
        Some(_) => None,
    })
}

fn places(c: &Compiled) -> String {
    let p: Vec<&str> = c.sessions.places().collect();
    if p.is_empty() { "none".into() } else { p.join(", ") }
}

/// Note the signed rules of `tenant`'s newly stored policy as in force, so older ones aren't put back unsigned again.
pub async fn now_in_force(db: &Db, tenant: &str, c: &Compiled) -> anyhow::Result<()> {
    if let Some(s) = signed_for(db, tenant, &c.sessions).await? {
        sqlx::query(
            "INSERT INTO plane_flags (name, value) VALUES (?, ?)
             ON CONFLICT (name) DO UPDATE SET value = MAX(value, excluded.value)",
        )
        .bind(in_force_flag(tenant))
        .bind(s.at)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Decide `who` messaging `target` in a tenant with `scope`'s flags.
async fn allowed_as(
    app: &App,
    tenant: &crate::directory::Tenant,
    scope: Scope<'_>,
    (who, target): (&str, &str),
    reply: bool,
) -> bool {
    match app.authz.policy(&app.db, &tenant.id).await {
        Ok(p) => p.decide_in(Some(scope), who, "message", target, reply).is_ok_and(|d| d.allowed),
        Err(_) => false,
    }
}

/// What a message from `who` to the session `target` (`<name>@<node>`, already allowed by the plane's own reading)
/// takes to its node: every deciding tenant's signed rules for single sessions, with whether an `allow` among them is
/// needed, and whether it's a reply. None when no deciding tenant has any.
///
/// Refused when the plane can't leave the rest to the node: rules nobody signed, or a node that doesn't check them
/// (an older one, or one whose user pinned no plane root); then the plane decides it as strictly as it can, and
/// refuses unless every tab the sessions could have is allowed.
pub async fn for_message(app: &App, home: &str, who: &str, target: &str) -> Result<Option<Carried>, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let names = crate::authz::session_names(app, home, target).await;
    let canonical = names.first().map(String::as_str).unwrap_or(target);
    let deciders = crate::authz::name_deciders(&fleet, home, who, &names);
    let node = canonical.rsplit_once('@').map_or("", |(_, n)| n);
    let reply = crate::acl::replying(&app.db, home, who, canonical).await.map_err(RpcError::internal)?;
    let child = crate::authz::child_if_used(app, &deciders, Some(home), who, &names).await;
    let mut tenants = vec![];
    for id in &deciders {
        let Some(tenant) = fleet.tenant(id) else { continue };
        let p = app.authz.policy(&app.db, id).await.map_err(RpcError::internal)?;
        let scope = Scope { child, ..Scope::from_home(&fleet, tenant, Some(home)) };
        let involved = !p.sessions.is_empty() && (sealed(Some(scope), who) || sealed(Some(scope), canonical));
        let signed = signed_for(&app.db, id, &p.sessions).await.map_err(RpcError::internal)?;
        if involved && (signed.is_none() || !checks(home, node)) {
            // No node of ours will check the tabs: allowed only if every tab it could have is.
            if !allowed_as(app, tenant, Scope { hard: true, ..scope }, (who, canonical), reply).await {
                let why = match signed {
                    None => "its rules for single sessions aren't signed by an admin",
                    Some(_) => {
                        "the target's node doesn't check rules for single sessions (an older node, or no plane root pinned there)"
                    }
                };
                let e = format!(
                    "{who} may not message {canonical}: {why}, and the control plane can't read the tabs they name"
                );
                record_refusal(app, home, (who, canonical), why).await;
                return Err(RpcError::refused(e));
            }
            continue;
        }
        let Some(signed) = signed else { continue };
        let needs_allow =
            involved && !allowed_as(app, tenant, Scope { strict: true, ..scope }, (who, canonical), reply).await;
        let rules = serde_json::to_value(&signed).map_err(RpcError::internal)?;
        tenants.push(TenantRules { rules, needs_allow });
    }
    Ok((!tenants.is_empty()).then_some(Carried { tenants, reply }))
}

/// Where no node of this fleet will check a message from `who` to `target` (a connected fleet's session, a plugin):
/// refused unless every tenant that decides it allows it whatever tabs the plane can't read turn out to be.
pub async fn decided_here(app: &App, home: &str, who: &str, target: &str) -> Result<(), RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let names = crate::authz::session_names(app, home, target).await;
    let canonical = names.first().map(String::as_str).unwrap_or(target);
    let reply = crate::acl::replying(&app.db, home, who, canonical).await.map_err(RpcError::internal)?;
    let deciders = crate::authz::name_deciders(&fleet, home, who, &names);
    let child = crate::authz::child_if_used(app, &deciders, Some(home), who, &names).await;
    for id in &deciders {
        let Some(tenant) = fleet.tenant(id) else { continue };
        let p = app.authz.policy(&app.db, id).await.map_err(RpcError::internal)?;
        if p.sessions.is_empty() {
            continue;
        }
        let scope = Scope { child, hard: true, ..Scope::from_home(&fleet, tenant, Some(home)) };
        if !allowed_as(app, tenant, scope, (who, canonical), reply).await {
            record_refusal(app, home, (who, canonical), "a rule for single sessions might refuse it, decided here")
                .await;
            return Err(RpcError::refused(format!(
                "{who} may not message {canonical}: a rule for single sessions might refuse it, and nothing past the \
                 control plane can check the tabs it names"
            )));
        }
    }
    Ok(())
}

/// Whether a node's refusal is one of its rules for single sessions (`data.sessionRule`): the rule, as `deny[0]`.
pub fn refused_by(e: &RpcError) -> Option<String> {
    e.data.as_ref()?.get("sessionRule")?.as_str().map(str::to_string)
}

/// Record a refusal by a rule for single sessions, as `check_why` records the plane's own: in the audit log and as an
/// `access.denied` event.
pub async fn record_refusal(app: &App, home: &str, (who, target): (&str, &str), why: &str) {
    let entry = crate::audit::Entry {
        decision: "denied".into(),
        subject: who.into(),
        verb: "message".into(),
        target: target.into(),
        reason: why.into(),
    };
    if let Err(e) = app.audit.record(&app.db, home, entry).await {
        tracing::error!("a refusal by a rule for single sessions wasn't written to the audit log: {e}");
    }
    crate::route::denied(app, home, who, target, "message").await;
}

/// Deliver a message `who` sends to `target`, with the rules that decide it. Logged for the reply window only once its
/// node took it when it carries rules: a message a node refuses mustn't let its target reply past an `only` list.
pub async fn deliver(
    app: &App,
    home: &str,
    who: &str,
    target: &str,
    mut d: fleetlayer_protocol::link::DeliverRequest,
    rules: Option<Carried>,
) -> Result<fleetlayer_protocol::ext::Delivered, RpcError> {
    let checked = rules.is_some();
    if !checked {
        let _ = crate::acl::log_message(&app.db, home, who, target).await;
    }
    d.session_rules = rules;
    let out = crate::route::deliver(app, home, target, d).await;
    match &out {
        Ok(_) if checked => {
            let _ = crate::acl::log_message(&app.db, home, who, target).await;
        }
        Err(e) => {
            if let Some(rule) = refused_by(e) {
                let node = target.rsplit_once('@').map_or("", |(_, n)| n);
                record_refusal(app, home, (who, target), &format!("{rule}, by {node}'s rules for single sessions"))
                    .await;
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
#[path = "session_rules_tests.rs"]
mod tests;
