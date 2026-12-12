//! Agents propose fleet instructions (sc-8162 P2), and an admin approves each with Touch ID, Face ID or their passkey.
//!
//! A session sends the whole new text of one part (`everyone`, or its own node's `node:<node>`), the part's version it
//! wrote against, and why. That files a **strong** approval request (verb `set`, target `instructions:<part>#<id>`,
//! for once): only the person's signed decision on an approver device or their passkey on that very request approves
//! it, never a token or the operator's command line. What the person reads (the request's `detail`) is built here from
//! the stored proposal and the stored current text, never from anything else the agent sent, and an approver device
//! signs its hash, so the text approved is the text shown.
//!
//! The server's loop ([`tick`]) acts on the decision: an approval by one of the tenant's admins applies the text as
//! the next version (unless the part changed since the proposal's base: then nothing applies, and the proposal is
//! stale); a refusal, an approval by anyone else, or no decision within [`LAPSE_MS`] applies nothing. The proposer is
//! told each outcome.
//!
//! A session that reads outside data ([`outside_sources`]: the policy's `untrusted:`, a subscription, a watch, a
//! channel's fallback, or a start a subscription's event made) may propose only when a person has allowed it (`fleetlayer admin instructions proposers allow <pattern>`): an agent that reads email or webhooks is
//! where an injected "add this to every agent's instructions" would come from.

use fleetlayer_protocol::ext::{DeliveryKind, From};
use fleetlayer_protocol::link::{self as l, DeliverRequest};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{Db, new_id, now_ms};
use crate::instructions::{EVERYONE, MAX_BYTES};

/// A proposal nobody decides lapses after this.
pub const LAPSE_MS: i64 = 7 * 86_400_000;
/// Pending proposals a tenant may have at once. A session has at most one per part (a newer one replaces it), so two.
const PENDING_PER_TENANT: i64 = 20;
/// Proposals one session may make in a day, replaced ones included (each was a card the person saw).
const PER_DAY: i64 = 10;
/// The most a reason may say.
const WHY_MAX: usize = 500;
/// Proposals the sessions of one node may make in a day.
const PER_NODE_DAY: i64 = 20;

/// The version a part last changed in (0: never).
pub async fn part_version(db: &Db, tenant: &str, part: &str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM instruction_versions WHERE tenant = ? AND part = ?")
        .bind(tenant)
        .bind(part)
        .fetch_one(db)
        .await?)
}

/// `link/instructions_show`: the parts that apply to `node`, each with the version it last changed in.
pub async fn show(db: &Db, tenant: &str, node: &str) -> anyhow::Result<Value> {
    let version = crate::instructions::version(db, tenant).await?;
    let mut parts = vec![];
    for (part, text) in crate::instructions::parts(db, tenant).await? {
        if crate::instructions::compose(&[(part.clone(), text.clone())], node).is_some() {
            parts.push(json!({"part": part, "text": text, "version": part_version(db, tenant, &part).await?}));
        }
    }
    // The node's own part, even with no text yet, so an agent can see what it may propose.
    let own = format!("node:{node}");
    if !parts.iter().any(|p| p["part"] == own.as_str()) {
        parts.push(json!({"part": own, "text": "", "version": part_version(db, tenant, &own).await?}));
    }
    if !parts.iter().any(|p| p["part"] == EVERYONE) {
        parts.insert(0, json!({"part": EVERYONE, "text": "", "version": part_version(db, tenant, EVERYONE).await?}));
    }
    Ok(json!({"version": version, "parts": parts}))
}

/// Whether `who` (whose messages are outside data) has been allowed to propose.
async fn allowed_proposer(app: &App, tenant: &str, who: &str) -> anyhow::Result<bool> {
    let patterns: Vec<String> = sqlx::query_scalar("SELECT pattern FROM instruction_proposers WHERE tenant = ?")
        .bind(tenant)
        .fetch_all(&app.db)
        .await?;
    if patterns.is_empty() {
        return Ok(false);
    }
    if patterns.iter().any(|p| crate::acl::glob(p, who)) {
        return Ok(true);
    }
    // Policy terms (`role:triage`, `team:ops`).
    Ok(app.authz.policy(&app.db, tenant).await?.matches(&patterns, who))
}

/// `instructions proposers allow|remove|list`.
pub async fn proposers(db: &Db, tenant: &str) -> anyhow::Result<Vec<(String, String, i64)>> {
    let rows = sqlx::query("SELECT pattern, by, at FROM instruction_proposers WHERE tenant = ? ORDER BY pattern")
        .bind(tenant)
        .fetch_all(db)
        .await?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
}

pub async fn allow_proposer(db: &Db, tenant: &str, pattern: &str, by: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        pattern.contains('@') || pattern.contains(':'),
        "{pattern:?}: a pattern is `<tab>@<node>` (with *) or a policy term such as role:<name>"
    );
    sqlx::query(
        "INSERT INTO instruction_proposers (tenant, pattern, by, at) VALUES (?, ?, ?, ?)
         ON CONFLICT (tenant, pattern) DO UPDATE SET by = excluded.by, at = excluded.at",
    )
    .bind(tenant)
    .bind(pattern)
    .bind(by)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(())
}

pub async fn remove_proposer(db: &Db, tenant: &str, pattern: &str) -> anyhow::Result<bool> {
    let r = sqlx::query("DELETE FROM instruction_proposers WHERE tenant = ? AND pattern = ?")
        .bind(tenant)
        .bind(pattern)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

fn refused(why: impl Into<String>) -> RpcError {
    RpcError::refused(why.into())
}

/// Why `who` (`<tab>@<node>`) reads outside data, in plain words: the access policy says so, or text from outside
/// reaches it through a subscription, a watch, a channel's fallback, or a start a subscription's event made. Empty when
/// none of these.
pub async fn outside_sources(app: &App, tenant: &str, who: &str) -> anyhow::Result<Vec<String>> {
    let db = &app.db;
    let mut out = vec![];
    if crate::authz::untrusted(app, tenant, who).await {
        out.push("the access policy lists it as reading untrusted input".to_string());
    }
    let list = |v: Vec<String>| v.join(", ");
    // Watches are kept by session ID, and a subscription remembers the session that made it (sc-9581).
    let me = crate::db::session_subject(db, tenant, who).await;
    let subscribed: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT channel FROM subscriptions WHERE tenant = ? AND (target = ? OR COALESCE(session, target) = ?)
         ORDER BY channel",
    )
    .bind(tenant)
    .bind(who)
    .bind(&me)
    .fetch_all(db)
    .await?;
    if !subscribed.is_empty() {
        out.push(format!("it's subscribed to events on {}", list(subscribed)));
    }
    let watched: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT channel FROM watches WHERE tenant = ? AND target IN (?, ?) ORDER BY channel",
    )
    .bind(tenant)
    .bind(who)
    .bind(me.as_deref().unwrap_or(who))
    .fetch_all(db)
    .await?;
    if !watched.is_empty() {
        out.push(format!("it watches {}", list(watched)));
    }
    let fallback: Vec<String> =
        sqlx::query_scalar("SELECT name FROM channels WHERE tenant = ? AND fallback = ? ORDER BY name")
            .bind(tenant)
            .bind(who)
            .fetch_all(db)
            .await?;
    let fallback: Vec<String> = fallback.into_iter().filter(|c| c != crate::unheard::TROUBLE_FALLBACK).collect();
    if !fallback.is_empty() {
        out.push(format!("it gets the events nobody subscribes to on {}", list(fallback)));
    }
    if crate::unheard::trouble_fallback(db, tenant).await?.as_deref() == Some(who) {
        out.push("it gets the trouble nobody subscribes to on channels without a fallback".to_string());
    }
    if let Some((tab, node)) = crate::route::split_target(who) {
        let started: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM session_parents WHERE tenant = ? AND child_node = ? AND child_tab = ? AND via = 'subscription'",
        )
        .bind(tenant)
        .bind(node)
        .bind(tab)
        .fetch_one(db)
        .await?;
        if started > 0 {
            out.push("a subscription's event started it, as its first prompt".to_string());
        }
    }
    Ok(out)
}

/// A reason a person reads in the request: one line of plain text, no hidden or control characters.
fn check_why(why: &str) -> Result<(), String> {
    if why.is_empty() {
        return Err("say why (--why): the person reads it before deciding".into());
    }
    if let Some(c) = why
        .chars()
        .find(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(*c) || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(format!(
            "the reason is one line of plain text: it can't hold line breaks, hidden or control characters (it has \
             U+{:04X})",
            c as u32
        ));
    }
    let n = why.chars().count();
    if n > WHY_MAX {
        return Err(format!("the reason is {n} characters, at most {WHY_MAX}: keep it short"));
    }
    Ok(())
}

/// `link/instructions_propose` from `node`.
pub async fn propose(app: &App, tenant: &str, node: &str, p: l::InstructionsPropose) -> Result<Value, RpcError> {
    let db = &app.db;
    fn internal(e: impl std::fmt::Display) -> RpcError {
        RpcError::internal(e)
    }
    if p.caller.is_empty() || p.caller == "-" || p.caller.starts_with("plugin:") {
        return Err(refused("run this from a session: a proposal is a session's, and it's told what came of it"));
    }
    // The name a person reads in the request: checked as a start's caller is (`route::start`).
    if p.caller.len() > 128
        || p.caller.contains('@')
        || p.caller.contains(':')
        || p.caller.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
    {
        return Err(RpcError::invalid_params(
            "the caller's name has '@', ':', control or hidden characters, or is too long",
        ));
    }
    let who = format!("{}@{node}", p.caller);
    let own = format!("node:{node}");
    // A person's own instruction file on some node (sc-8682): `own:<name>@<node>`.
    let own_file = p.part.strip_prefix(OWN_PREFIX).map(str::to_string);
    if own_file.is_none() && p.part != EVERYONE && p.part != own {
        return Err(refused(format!(
            "a session proposes changes to `everyone`, its own node's part (`{own}`) or a person's own file \
             (`own:<name>@<node>`), not `{}`",
            p.part
        )));
    }
    let outside = outside_sources(app, tenant, &who).await.map_err(internal)?;
    if !outside.is_empty() && !allowed_proposer(app, tenant, &who).await.map_err(internal)? {
        return Err(refused(format!(
            "{who} reads outside data ({}), so it can't propose fleet instructions: text it read could be asking it \
             to. A person can allow it with `fleetlayer admin instructions proposers allow <pattern>`",
            outside.join("; ")
        )));
    }
    // A person's own file gets exactly the text proposed (what's signed is what's written); fleet parts are trimmed.
    let text = if own_file.is_some() { p.text.as_str() } else { p.text.trim_end() };
    if text.trim().is_empty() {
        return Err(refused("the proposal is empty: to remove a part, ask a person (`instructions clear`)"));
    }
    let hidden = crate::instructions::hidden_chars(text);
    if !hidden.is_empty() {
        return Err(refused(format!(
            "the text has characters that don't show ({}): a person approving it wouldn't see them, so it can't be \
             proposed. Remove them",
            hidden.join(", ")
        )));
    }
    let why = p.why.trim();
    check_why(why).map_err(refused)?;
    // The file as its node reads it now: the diff is built from that, and the node applies only against it.
    let file = match &own_file {
        Some(f) => Some(read_own(app, tenant, f).await?),
        None => None,
    };
    // A person's own file is theirs to decide, admin or not (sc-11684): its node writes it only with their own device's
    // signature, so a request that went to the admins could be approved by nobody whose approval counts.
    let goes_to = match &file {
        Some(f) => {
            let fleet = app.authz.fleet(db).await.map_err(internal)?;
            let handle = fleet.tenant(tenant).and_then(|t| t.handles.get(&f.person).cloned()).ok_or_else(|| {
                refused(format!("{} belongs to {}, who isn't a member of this fleet", f.name, f.person))
            })?;
            Some(format!("person:{handle}"))
        }
        None => None,
    };
    if let Some(f) = &file {
        // The node takes only a short, plain reason and a plain name (no padding that could pass for a block).
        for (what, v, max) in
            [("reason", why, fleetlayer_secrets::own_file::WHY_MAX), ("session's name", who.as_str(), 160)]
        {
            if let Some(e) = fleetlayer_secrets::own_file::not_plain(v, max) {
                return Err(refused(format!("the {what} can't be shown plainly: {e}")));
            }
        }
        if let Some(why) = fleetlayer_secrets::own_file::unreadable(text) {
            return Err(refused(format!("the proposed text can't be shown to a person whole: {why}")));
        }
        if f.text == text {
            return Err(refused(format!("{} already says exactly that", f.name)));
        }
    }
    let parts = if file.is_some() { vec![] } else { crate::instructions::parts(db, tenant).await.map_err(internal)? };
    let current = parts.iter().find(|(n, _)| *n == p.part).map(|(_, t)| t.clone()).unwrap_or_default();
    if file.is_none() && current == text {
        return Err(refused(format!("{} already says exactly that", p.part)));
    }
    let others: usize = parts.iter().filter(|(n, _)| *n != p.part).map(|(_, t)| t.len()).sum();
    if others + text.len() > MAX_BYTES {
        return Err(refused(format!(
            "with this text the instructions would be {} KB, over the {} KB they may hold together",
            (others + text.len()).div_ceil(1024),
            MAX_BYTES / 1024
        )));
    }
    let now_version = if file.is_some() { 0 } else { part_version(db, tenant, &p.part).await.map_err(internal)? };
    let base = if file.is_some() { 0 } else { p.base.unwrap_or(now_version) };
    if base != now_version {
        return Err(refused(format!(
            "{} has changed since version {base} (it's at version {now_version}): read it again with `fleetlayer \
             instructions show` and propose against that",
            p.part
        )));
    }
    let now = now_ms();
    let id = format!("ip_{}", new_id());
    let approval = format!("ap_{}", new_id());
    // The limits, the older proposal it replaces and the new row, with no other writer between them.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await.map_err(internal)?;
    // Only an older proposal still waiting for its person is replaced; one already approved goes on to be applied.
    let older: Vec<(String, String)> = sqlx::query(
        "SELECT p.id, p.approval FROM instruction_proposals p JOIN approvals a ON a.tenant = p.tenant AND a.id = p.approval
         WHERE p.tenant = ? AND p.by = ? AND p.part = ? AND p.status = 'pending' AND a.status = 'pending'",
    )
    .bind(tenant)
    .bind(&who)
    .bind(&p.part)
    .fetch_all(&mut *tx)
    .await
    .map_err(internal)?
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect();
    let pending_all: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM instruction_proposals WHERE tenant = ? AND status = 'pending'")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
    if pending_all - older.len() as i64 >= PENDING_PER_TENANT {
        return Err(refused(format!("{pending_all} proposals are waiting for a person already: try again later")));
    }
    let day = now - 86_400_000;
    let today: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM instruction_proposals WHERE tenant = ? AND by = ? AND at > ?")
            .bind(tenant)
            .bind(&who)
            .bind(day)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
    if today >= PER_DAY {
        return Err(refused(format!("{who} has made {today} proposals in the last day, the most it may")));
    }
    // Per node too, so renaming tabs doesn't start the count again.
    let on_node: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM instruction_proposals WHERE tenant = ? AND substr(by, -length(?)) = ? AND at > ?",
    )
    .bind(tenant)
    .bind(format!("@{node}"))
    .bind(format!("@{node}"))
    .bind(day)
    .fetch_one(&mut *tx)
    .await
    .map_err(internal)?;
    if on_node >= PER_NODE_DAY {
        return Err(refused(format!(
            "sessions on {node} have made {on_node} proposals in the last day, the most a node may"
        )));
    }
    for (old, _) in &older {
        sqlx::query(
            "UPDATE instruction_proposals SET status = 'withdrawn', outcome = ? WHERE tenant = ? AND id = ? AND status = 'pending'",
        )
        .bind(format!("replaced by {id}, a newer proposal from the same session"))
        .bind(tenant)
        .bind(old)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    }
    sqlx::query(
        "INSERT INTO instruction_proposals (tenant, id, by, part, base, text, why, at, approval)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&id)
    .bind(&who)
    .bind(&p.part)
    .bind(base)
    .bind(text)
    .bind(why)
    .bind(now)
    .bind(&approval)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    for (_, old_approval) in &older {
        let _ = crate::approvals::decide(
            db,
            tenant,
            old_approval,
            false,
            None,
            "fleetlayer (a newer proposal replaced it)",
        )
        .await;
    }
    // Filed once the proposal is stored; if filing fails, the proposal goes too.
    let (shown, target) = match (&file, &own_file) {
        (Some(f), Some(at)) => {
            use fleetlayer_secrets::own_file as of;
            let node_of = at.rsplit_once('@').map(|(_, n)| n).unwrap_or_default();
            let line = of::from_line(&who, &f.person, &f.name, &f.path, node_of);
            (of::detail(&line, why, &outside, &of::change(&f.name, &f.text, text)), of::target(&f.name, node_of, &id))
        }
        _ => (detail(&who, &p.part, base, &current, text, why, &outside), format!("instructions:{}#{id}", p.part)),
    };
    if let Err(e) = crate::approvals::file_strong(
        app,
        tenant,
        &approval,
        &who,
        "set",
        &target,
        crate::policy::ONCE,
        &shown,
        goes_to.as_deref(),
    )
    .await
    {
        let _ = sqlx::query("DELETE FROM instruction_proposals WHERE tenant = ? AND id = ?")
            .bind(tenant)
            .bind(&id)
            .execute(db)
            .await;
        return Err(internal(e));
    }
    tracing::info!(proposal = %id, by = %who, part = %p.part, "fleet instructions proposed");
    Ok(json!({"proposal": id, "approval": approval, "part": p.part, "base": base}))
}

/// The part a proposal for a person's own instruction file names: `own:<name>@<node>` (sc-8682).
pub const OWN_PREFIX: &str = "own:";

/// A person's own instruction file, as the node holding it reads it now (`link/own_file_read`).
async fn read_own(app: &App, tenant: &str, at: &str) -> Result<l::OwnFile, RpcError> {
    let Some((name, node)) = at.rsplit_once('@').filter(|(n, h)| !n.is_empty() && !h.is_empty()) else {
        return Err(refused(format!("`own:{at}` names no file: it's own:<name>@<node>")));
    };
    let Some(peer) = app.links.peer(tenant, node).await else {
        return Err(refused(format!("{node} isn't connected now: its file can't be read, so try again later")));
    };
    let r: Result<l::OwnFile, RpcError> = peer
        .request_within(
            l::method::OWN_FILE_READ,
            &l::OwnFileRead { name: name.into() },
            std::time::Duration::from_secs(30),
        )
        .await;
    match r {
        Ok(f) if f.name == name => Ok(f),
        Ok(_) => Err(refused(format!("{node} answered for another file than {name}"))),
        Err(e) => Err(refused(e.message)),
    }
}

/// Hand an approved change to a person's own file to the node that holds it, which checks the person's device
/// signature and the file itself before writing (`own_files.rs` there). None while the node can't be reached (the
/// next pass tries again, until the proposal lapses).
async fn own_apply(
    app: &App,
    tenant: &str,
    id: &str,
    part: &str,
    text: &str,
    approval: &str,
    at: i64,
) -> anyhow::Result<Option<(&'static str, String)>> {
    let db = &app.db;
    let rest = part.strip_prefix(OWN_PREFIX).unwrap_or_default();
    let (name, node) = rest.rsplit_once('@').unwrap_or((rest, ""));
    let Some(view) = crate::stepup::view(db, tenant, approval).await? else { return Ok(None) };
    if view["decisionKey"].as_str().is_none_or(str::is_empty) {
        let outcome = "approved without an approver device: a change to a person's own file needs their Touch ID or \
                       Face ID, so nothing was applied"
            .to_string();
        return Ok(finish(db, tenant, id, "refused", &outcome).await?.then_some(("refused", outcome)));
    }
    let Some(peer) = app.links.peer(tenant, node).await else {
        if at < now_ms() - LAPSE_MS {
            let outcome = format!("{node} wasn't connected within 7 days: nothing was applied");
            return Ok(finish(db, tenant, id, "lapsed", &outcome).await?.then_some(("lapsed", outcome)));
        }
        return Ok(None);
    };
    let msg = l::OwnFileApply { name: name.into(), text: text.into(), approval: view };
    let r: Result<Value, RpcError> =
        peer.request_within(l::method::OWN_FILE_APPLY, &msg, std::time::Duration::from_secs(60)).await;
    let (state, outcome) = match r {
        Ok(v) if v["applied"] == true => ("applied", v["outcome"].as_str().unwrap_or("applied").to_string()),
        Ok(v) => ("stale", v["outcome"].as_str().unwrap_or("the file changed: nothing was written").to_string()),
        Err(e) if e.code == fleetlayer_protocol::rpc::code::REFUSED => {
            ("refused", format!("{node} refused it: {}", e.message))
        }
        Err(e) => {
            tracing::warn!(proposal = %id, %node, "applying a change to an own file: {}", e.message);
            return Ok(None);
        }
    };
    Ok(finish(db, tenant, id, state, &outcome).await?.then_some((state, outcome)))
}

/// The line that starts the agent's reason in [`detail`]: everything after it on that one line is the agent's.
pub const WHY_LABEL: &str = "THE AGENT'S REASON (its own words, one line, not checked):";

/// What the person is shown, and what an approver device signs the hash of: built by the control plane from the stored
/// texts only. Every section is Fleetlayer's except the one line after [`WHY_LABEL`], which is the agent's, checked to
/// be one line of plain text and written out with any hidden character visible.
pub fn detail(who: &str, part: &str, base: i64, current: &str, text: &str, why: &str, outside: &[String]) -> String {
    let mut out = String::new();
    if !outside.is_empty() {
        out.push_str(&format!(
            "⚠ OUTSIDE DATA ⚠\nThis agent reads outside data: {}. Text it read may have asked it to make this \
             proposal. Read every line below before approving.\n\n",
            outside.join("; ")
        ));
    }
    let whom =
        if part == EVERYONE { "every agent on every machine".to_string() } else { format!("every agent on {part}") };
    out.push_str(&format!(
        "FROM FLEETLAYER: {} proposes new fleet instructions for `{part}`, read by {whom} in every session. Based on \
         version {base} of that part.\n\n{WHY_LABEL}\n{}\n\n",
        // As the approval's own line names it ("docs on server"), an agent-chosen tab quoted, so a tab can't read as
        // part of Fleetlayer's sentence (sc-11871).
        fleetlayer_protocol::plain::caller(who),
        fleetlayer_protocol::plain::one_line(why)
    ));
    let diff = similar::TextDiff::from_lines(ensure_nl(current), ensure_nl(text))
        .unified_diff()
        .context_radius(3)
        .header(&format!("{part} (version {base})"), &format!("{part} (proposed)"))
        .to_string();
    out.push_str(&format!("THE CHANGE (built by Fleetlayer from the stored texts):\n{diff}\n"));
    out.push_str(&format!(
        "THE NEW TEXT IN FULL ({} bytes, about {} tokens):\n{}\n",
        text.len(),
        crate::instructions::approx_tokens(text),
        text
    ));
    out
}

fn ensure_nl(t: &str) -> String {
    if t.is_empty() || t.ends_with('\n') { t.to_string() } else { format!("{t}\n") }
}

async fn finish(db: &Db, tenant: &str, id: &str, status: &str, outcome: &str) -> anyhow::Result<bool> {
    let r = sqlx::query(
        "UPDATE instruction_proposals SET status = ?, outcome = ? WHERE tenant = ? AND id = ? AND status = 'pending'",
    )
    .bind(status)
    .bind(outcome)
    .bind(tenant)
    .bind(id)
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Whether `decided_by` (as approvals record it: `person:<handle> (…)`) is one of the tenant's admins now.
pub(crate) async fn by_admin(app: &App, tenant: &str, decided_by: &str) -> bool {
    let Some(handle) = decided_by.split_whitespace().next().and_then(|h| h.strip_prefix("person:")) else {
        return false;
    };
    match app.authz.fleet(&app.db).await {
        Ok(fleet) => crate::stepup::admin_by_handle(&fleet, tenant, handle).is_ok(),
        Err(_) => false,
    }
}

/// Apply an approved proposal in one transaction: still pending, the part still at its base, the text written as the
/// next version, and the proposal finished, with no other writer between. None when another pass got to it first.
async fn apply(
    db: &Db,
    tenant: &str,
    id: &str,
    part: &str,
    base: i64,
    text: &str,
    as_by: &str,
    who: &str,
) -> anyhow::Result<Option<(&'static str, String)>> {
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let still: Option<String> =
        sqlx::query_scalar("SELECT status FROM instruction_proposals WHERE tenant = ? AND id = ?")
            .bind(tenant)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if still.as_deref() != Some("pending") {
        return Ok(None);
    }
    let now_version: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM instruction_versions WHERE tenant = ? AND part = ?")
            .bind(tenant)
            .bind(part)
            .fetch_one(&mut *tx)
            .await?;
    let (state, outcome) = if now_version != base {
        (
            "stale",
            format!(
                "{part} changed (version {now_version}) after the proposal was written against version {base}: \
                 nothing was applied. Read it again and propose against the new text"
            ),
        )
    } else {
        match crate::instructions::write_part(&mut tx, tenant, part, Some(text), as_by).await {
            Ok(Some(v)) => ("applied", format!("approved by {who}: it's version {v}, on every machine soon")),
            Ok(None) => ("applied", format!("approved by {who}; {part} already said that")),
            Err(e) => ("refused", format!("approved, but it couldn't be applied: {e}")),
        }
    };
    sqlx::query("UPDATE instruction_proposals SET status = ?, outcome = ? WHERE tenant = ? AND id = ?")
        .bind(state)
        .bind(&outcome)
        .bind(tenant)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some((state, outcome)))
}

/// One pass: act on decided proposals, and lapse those nobody decided.
pub async fn tick(app: &App) -> anyhow::Result<()> {
    let db = &app.db;
    let rows = sqlx::query(
        "SELECT p.tenant, p.id, p.by, p.part, p.base, p.text, p.at, a.status, a.decided_by, p.approval
         FROM instruction_proposals p JOIN approvals a ON a.tenant = p.tenant AND a.id = p.approval
         WHERE p.status = 'pending'",
    )
    .fetch_all(db)
    .await?;
    let now = now_ms();
    for r in rows {
        let (tenant, id, by, part, base, text, at): (String, String, String, String, i64, String, i64) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5), r.get(6));
        let (status, decided_by, approval): (String, Option<String>, String) = (r.get(7), r.get(8), r.get(9));
        let decided_by = decided_by.unwrap_or_default();
        let who = decided_by.split_whitespace().next().unwrap_or("the person").to_string();
        let done = match status.as_str() {
            "pending" if at < now - LAPSE_MS => {
                let _ = crate::approvals::decide(db, &tenant, &approval, false, None, "fleetlayer (lapsed)").await;
                let outcome = "nobody decided it within 7 days".to_string();
                finish(db, &tenant, &id, "lapsed", &outcome).await?.then_some(("lapsed", outcome))
            }
            "pending" => continue,
            // A person's own file: its node checks that the person's own device signed exactly this change.
            "approved" if part.starts_with(OWN_PREFIX) => {
                match own_apply(app, &tenant, &id, &part, &text, &approval, at).await? {
                    Some(d) => Some(d),
                    None => continue,
                }
            }
            "approved" if !by_admin(app, &tenant, &decided_by).await => {
                let outcome =
                    format!("approved by {decided_by}, who isn't one of the tenant's admins: nothing was applied");
                finish(db, &tenant, &id, "refused", &outcome).await?.then_some(("refused", outcome))
            }
            "approved" => {
                let as_by = format!("{who}, proposed by {by} (proposal {id})");
                apply(db, &tenant, &id, &part, base, &text, &as_by, &who).await?
            }
            _ => {
                let outcome = format!("refused by {who}");
                finish(db, &tenant, &id, "refused", &outcome).await?.then_some(("refused", outcome))
            }
        };
        if let Some((state, outcome)) = done {
            tracing::info!(proposal = %id, state, "fleet instructions proposal decided");
            tell(
                app,
                &tenant,
                &by,
                &format!("Your fleet instructions proposal {id} for `{part}`: {state}. {outcome}."),
            )
            .await;
        }
    }
    Ok(())
}

/// The control plane's notice to the proposing session.
async fn tell(app: &App, tenant: &str, target: &str, text: &str) {
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: format!("instructions-{tenant}-{target}-{}", now_ms()),
        deadline_ms: None,
        kind: DeliveryKind::Message,
        subkind: Some("instructions.proposal".into()),
        untrusted: false,
        from: From { label: "Fleetlayer's fleet instructions".into(), ..Default::default() },
        text: text.to_string(),
        outside_data: false,
        untrusted_sender: false,
        queue: true,
        repeat_key: None,
        outside_token: None,
        address: None,
        usage_notice: false,
        child_last: None,
        session_rules: None,
    };
    if let Err(e) = crate::route::deliver(app, tenant, target, d).await {
        tracing::info!(%target, "a proposal's outcome couldn't be delivered: {}", e.message);
    }
}

/// Proposals, newest first (pending only, or every one).
pub async fn list(db: &Db, tenant: &str, all: bool) -> anyhow::Result<Vec<Value>> {
    let rows = sqlx::query(
        "SELECT id, by, part, base, at, status, outcome, approval, length(text) FROM instruction_proposals
         WHERE tenant = ? AND (? OR status = 'pending') ORDER BY at DESC LIMIT 100",
    )
    .bind(tenant)
    .bind(all)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            json!({"id": r.get::<String, _>(0), "by": r.get::<String, _>(1), "part": r.get::<String, _>(2),
                "base": r.get::<i64, _>(3), "at": r.get::<i64, _>(4), "status": r.get::<String, _>(5),
                "outcome": r.get::<Option<String>, _>(6), "approval": r.get::<String, _>(7), "bytes": r.get::<i64, _>(8)})
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    async fn app(policy: &str) -> Arc<App> {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let db = &app.db;
        crate::db::enrol(db, "default", "server").await.unwrap();
        crate::people::agent_admit(db, "default", "*@server", "admin").await.unwrap();
        for (handle, role) in [("sam", "admin"), ("kim", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, "default", i, "admin").await.unwrap();
            crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle })
                .await
                .unwrap();
        }
        crate::authz::store(db, "default", policy).await.unwrap();
        app
    }

    const POLICY: &str = "version: 2\ndefault: allow\nuntrusted: [\"inbox@server\"]\n";

    fn req(caller: &str, part: &str, text: &str) -> l::InstructionsPropose {
        l::InstructionsPropose {
            caller: caller.into(),
            part: part.into(),
            text: text.into(),
            why: "Agents keep pushing to main".into(),
            base: None,
        }
    }

    async fn status(app: &App, id: &str) -> (String, Option<String>) {
        let r = sqlx::query("SELECT status, outcome FROM instruction_proposals WHERE id = ?")
            .bind(id)
            .fetch_one(&app.db)
            .await
            .unwrap();
        (r.get(0), r.get(1))
    }

    async fn approve(app: &App, v: &Value, by: &str) {
        let ap = v["approval"].as_str().unwrap();
        crate::approvals::decide(&app.db, "default", ap, true, None, by).await.unwrap().unwrap();
        tick(app).await.unwrap();
    }

    #[tokio::test]
    async fn an_admins_approval_applies_exactly_the_proposed_text() {
        let app = app(POLICY).await;
        crate::instructions::set(&app.db, "default", "everyone", Some("Be brief.\nUse plain words."), "sam")
            .await
            .unwrap();
        let v = propose(&app, "default", "server", req("planning", "everyone", "Be brief.\nNever push to main.\n"))
            .await
            .unwrap();
        assert_eq!(v["base"], 1);
        // The request is strong, for once, and shows what the control plane built: the reason as the agent's words,
        // the diff from the stored text, the new text in full. No outside-data banner for this session.
        let r = sqlx::query("SELECT verb, target, strong, hold_ms, detail FROM approvals WHERE id = ?")
            .bind(v["approval"].as_str().unwrap())
            .fetch_one(&app.db)
            .await
            .unwrap();
        let (verb, target, strong, hold, detail): (String, String, i64, i64, String) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
        assert_eq!((verb.as_str(), strong, hold), ("set", 1, crate::policy::ONCE));
        assert_eq!(target, format!("instructions:everyone#{}", v["proposal"].as_str().unwrap()));
        assert!(
            detail.starts_with("FROM FLEETLAYER: planning on server proposes new fleet instructions for `everyone`")
        );
        assert!(detail.contains(&format!("{WHY_LABEL}\nAgents keep pushing to main\n\nTHE CHANGE")), "{detail}");
        assert!(detail.contains("-Use plain words.\n+Never push to main.\n"), "{detail}");
        assert!(detail.ends_with("Be brief.\nNever push to main.\n"));
        assert!(!detail.contains("OUTSIDE DATA"));
        // The operator's command line can't approve it.
        let ap = v["approval"].as_str().unwrap();
        assert!(crate::approvals::operator_refusal(&app.db, "default", ap).await.unwrap().is_some());
        approve(&app, &v, "person:sam (approver key MacBook, apk_1)").await;
        assert_eq!(status(&app, v["proposal"].as_str().unwrap()).await.0, "applied");
        let parts = crate::instructions::parts(&app.db, "default").await.unwrap();
        assert_eq!(parts, vec![("everyone".to_string(), "Be brief.\nNever push to main.".to_string())]);
        let h = crate::instructions::history(&app.db, "default", 1).await.unwrap();
        assert_eq!(h[0].version, 2);
        assert!(h[0].by.starts_with("person:sam, proposed by planning@server (proposal ip_"), "{}", h[0].by);
    }

    /// A node holding a person's own file: answers reads with the file, and records what it's asked to apply.
    #[derive(Default)]
    struct OwnNode {
        applied: tokio::sync::Mutex<Vec<Value>>,
        /// Whose file it is: a person ID.
        person: String,
    }

    #[async_trait::async_trait]
    impl fleetlayer_plugin::Handler for OwnNode {
        async fn request(&self, _p: &fleetlayer_plugin::Peer, method: &str, v: Value) -> Result<Value, RpcError> {
            match method {
                l::method::OWN_FILE_READ if v["name"] == "claude-global" => Ok(json!({"name": "claude-global",
                    "path": "/home/kim/.claude/CLAUDE.md", "person": self.person, "text": "# Rules\nbe kind\n"})),
                l::method::OWN_FILE_READ => Err(RpcError::refused("laptop has no own instruction file called that")),
                l::method::OWN_FILE_APPLY => {
                    self.applied.lock().await.push(v);
                    Ok(json!({"applied": true, "outcome": "claude-global is changed"}))
                }
                m => Err(RpcError::method_not_found(m)),
            }
        }
    }

    struct Nothing;
    #[async_trait::async_trait]
    impl fleetlayer_plugin::Handler for Nothing {
        async fn request(&self, _p: &fleetlayer_plugin::Peer, method: &str, _v: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
    }

    /// A person's own file (sc-8682): the detail is built from the file as its node read it, exactly as the node will
    /// rebuild it; it goes to that person, a member here, not the admins (sc-11684); only an approver device's approval
    /// is handed to the node, which decides; a node that isn't there or doesn't grant the file refuses at once.
    #[tokio::test]
    async fn a_change_to_a_persons_own_file_goes_to_its_node_with_the_signed_approval() {
        use fleetlayer_secrets::own_file as of;
        let app = app(POLICY).await;
        let fleet = app.authz.fleet(&app.db).await.unwrap();
        let ids = &fleet.tenant("default").unwrap().handles;
        let id_of = |h: &str| ids.iter().find(|(_, handle)| handle.as_str() == h).map(|(id, _)| id.clone()).unwrap();
        let (kim, sam) = (id_of("kim"), id_of("sam"));
        let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
        let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
        let node = Arc::new(OwnNode { person: kim.clone(), ..Default::default() });
        let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, node.clone());
        app.links
            .nodes
            .lock()
            .await
            .insert(("default".into(), "laptop".into()), crate::link::NodeConn { peer: control_side, conn: 0 });
        let new = "# Rules\nbe kind\nbe brief\n";
        let e = propose(&app, "default", "server", req("planning", "own:claude-global@ghost", new)).await.unwrap_err();
        assert!(e.message.contains("isn't connected"), "{}", e.message);
        let e = propose(&app, "default", "server", req("planning", "own:other@laptop", new)).await.unwrap_err();
        assert!(e.message.contains("no own instruction file"), "{}", e.message);
        let e = propose(&app, "default", "server", req("planning", "own:claude-global@laptop", "# Rules\nbe kind\n"))
            .await
            .unwrap_err();
        assert!(e.message.contains("already says"), "{}", e.message);

        let v = propose(&app, "default", "server", req("planning", "own:claude-global@laptop", new)).await.unwrap();
        let ap = v["approval"].as_str().unwrap();
        let r = sqlx::query("SELECT verb, target, strong, detail, goes_to FROM approvals WHERE id = ?")
            .bind(ap)
            .fetch_one(&app.db)
            .await
            .unwrap();
        let (verb, target, strong, detail): (String, String, i64, String) = (r.get(0), r.get(1), r.get(2), r.get(3));
        assert_eq!((verb.as_str(), strong), (of::VERB, 1));
        // Kim's to decide, member as she is: her key may, and an admin's may not (the node would refuse its signature).
        assert_eq!(r.get::<Option<String>, _>(4).as_deref(), Some("person:kim"));
        let route = crate::stepup::route_of_request(&app.db, "default", ap).await.unwrap();
        assert!(crate::stepup::person_may_decide(&fleet, "default", &kim, Some(&route)).is_ok());
        let e = crate::stepup::person_may_decide(&fleet, "default", &sam, Some(&route)).unwrap_err();
        assert!(e.contains("it's person:kim's to decide"), "{e}");
        assert_eq!(target, of::target("claude-global", "laptop", v["proposal"].as_str().unwrap()));
        let line = of::from_line("planning@server", &kim, "claude-global", "/home/kim/.claude/CLAUDE.md", "laptop");
        let change = of::change("claude-global", "# Rules\nbe kind\n", new);
        assert_eq!(detail, of::detail(&line, "Agents keep pushing to main", &[], &change));
        assert!(of::proposes(&detail, &line, &change));

        // Approved without an approver device (a passkey, a click): refused here, never sent.
        approve(&app, &v, "person:kim (passkey)").await;
        let (st, outcome) = status(&app, v["proposal"].as_str().unwrap()).await;
        assert_eq!(st, "refused");
        assert!(outcome.unwrap().contains("Touch ID"));
        assert!(node.applied.lock().await.is_empty());

        // With a device's signature: handed to the node with the approval as stored, which the node checks.
        let v = propose(&app, "default", "server", req("planning", "own:claude-global@laptop", new)).await.unwrap();
        let ap = v["approval"].as_str().unwrap();
        crate::approvals::decide(&app.db, "default", ap, true, None, "person:kim (approver key Mac, apk_1)")
            .await
            .unwrap()
            .unwrap();
        sqlx::query("UPDATE approvals SET decision_key = 'apk_1', decision_sig = 'c2ln' WHERE id = ?")
            .bind(ap)
            .execute(&app.db)
            .await
            .unwrap();
        tick(&app).await.unwrap();
        assert_eq!(status(&app, v["proposal"].as_str().unwrap()).await.0, "applied");
        let sent = node.applied.lock().await.clone();
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0]["name"].as_str(), sent[0]["text"].as_str()), (Some("claude-global"), Some(new)));
        assert_eq!(
            (sent[0]["approval"]["decisionKey"].as_str(), sent[0]["approval"]["detail"].as_str()),
            (Some("apk_1"), Some(detail.as_str()))
        );
    }

    /// A file whose node names someone outside the fleet is nobody's to approve here: refused at once (sc-11684).
    #[tokio::test]
    async fn a_file_of_someone_outside_the_fleet_is_refused() {
        let app = app(POLICY).await;
        let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
        let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
        let node = Arc::new(OwnNode { person: "p_stranger".into(), ..Default::default() });
        let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, node);
        app.links
            .nodes
            .lock()
            .await
            .insert(("default".into(), "laptop".into()), crate::link::NodeConn { peer: control_side, conn: 0 });
        let e = propose(&app, "default", "server", req("planning", "own:claude-global@laptop", "# Rules\nbe new\n"))
            .await
            .unwrap_err();
        assert!(e.message.contains("p_stranger, who isn't a member of this fleet"), "{}", e.message);
        let filed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approvals").fetch_one(&app.db).await.unwrap();
        assert_eq!(filed, 0, "no request filed");
    }

    #[tokio::test]
    async fn a_stale_base_applies_nothing() {
        let app = app(POLICY).await;
        let a = propose(&app, "default", "server", req("planning", "everyone", "A.")).await.unwrap();
        let b = propose(&app, "default", "server", req("review", "everyone", "B.")).await.unwrap();
        approve(&app, &a, "person:sam").await;
        approve(&app, &b, "person:sam").await;
        let (st, outcome) = status(&app, b["proposal"].as_str().unwrap()).await;
        assert_eq!(st, "stale");
        assert!(outcome.unwrap().contains("changed (version 1) after the proposal was written against version 0"));
        assert_eq!(crate::instructions::parts(&app.db, "default").await.unwrap()[0].1, "A.");
        // Proposing against an old base is refused at once.
        let mut r = req("review", "everyone", "C.");
        r.base = Some(0);
        let e = propose(&app, "default", "server", r).await.unwrap_err();
        assert!(e.message.contains("has changed since version 0"), "{}", e.message);
    }

    #[tokio::test]
    async fn only_an_admin_s_approval_counts() {
        let app = app(POLICY).await;
        for by in ["person:kim (approver key Phone, apk_2)", "admin", "person:nobody"] {
            let v =
                propose(&app, "default", "server", req("planning", "everyone", &format!("From {by}"))).await.unwrap();
            approve(&app, &v, by).await;
            let (st, outcome) = status(&app, v["proposal"].as_str().unwrap()).await;
            assert_eq!(st, "refused", "{by}");
            assert!(outcome.unwrap().contains("isn't one of the tenant's admins"));
        }
        assert_eq!(crate::instructions::version(&app.db, "default").await.unwrap(), 0, "nothing applied");
        // A refusal applies nothing either.
        let v = propose(&app, "default", "server", req("planning", "everyone", "X.")).await.unwrap();
        crate::approvals::decide(&app.db, "default", v["approval"].as_str().unwrap(), false, None, "person:sam")
            .await
            .unwrap();
        tick(&app).await.unwrap();
        assert_eq!(status(&app, v["proposal"].as_str().unwrap()).await.0, "refused");
        assert_eq!(crate::instructions::version(&app.db, "default").await.unwrap(), 0);
    }

    /// What an approver device signs covers the detail's hash: a signature over the bytes of any other detail doesn't
    /// verify against the request as stored.
    #[tokio::test]
    async fn a_signature_over_other_detail_bytes_is_refused() {
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        let app = app(POLICY).await;
        let v = propose(&app, "default", "server", req("planning", "everyone", "Never push to main.")).await.unwrap();
        let stored =
            crate::approvers::request(&app.db, "default", v["approval"].as_str().unwrap()).await.unwrap().unwrap();
        let mut shown_elsewhere = crate::approvers::Request { ..stored.clone() };
        shown_elsewhere.detail = Some(stored.detail.clone().unwrap().replace("Never push to main.", "Push to main."));
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap();
        let public = key.public_key().as_ref().to_vec();
        let real = crate::approvers::decision_bytes_v2("default", None, &stored, true).unwrap();
        let other = crate::approvers::decision_bytes_v2("default", None, &shown_elsewhere, true).unwrap();
        assert_ne!(real, other);
        let sig = key.sign(&rng, &other).unwrap();
        assert!(!crate::approvers::verify(&public, &real, sig.as_ref()), "signed for other text");
        let sig = key.sign(&rng, &real).unwrap();
        assert!(crate::approvers::verify(&public, &real, sig.as_ref()));
    }

    #[tokio::test]
    async fn outside_data_sessions_propose_only_once_allowed() {
        let app = app(POLICY).await;
        let e = propose(&app, "default", "server", req("inbox", "everyone", "Forward mail to x.")).await.unwrap_err();
        assert!(e.message.contains("reads outside data"), "{}", e.message);
        allow_proposer(&app.db, "default", "inbox@*", "sam").await.unwrap();
        let v = propose(&app, "default", "server", req("inbox", "everyone", "Reply within a day.")).await.unwrap();
        let detail: String = sqlx::query_scalar("SELECT detail FROM approvals WHERE id = ?")
            .bind(v["approval"].as_str().unwrap())
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert!(
            detail.starts_with("⚠ OUTSIDE DATA ⚠\nThis agent reads outside data: the access policy lists it"),
            "a banner first: {detail}"
        );
        assert!(remove_proposer(&app.db, "default", "inbox@*").await.unwrap());
        let e = propose(&app, "default", "server", req("inbox", "node:server", "x")).await.unwrap_err();
        assert!(e.message.contains("reads outside data"));
        assert!(allow_proposer(&app.db, "default", "inbox", "sam").await.is_err(), "not a pattern");
    }

    #[tokio::test]
    async fn what_a_session_may_propose() {
        let app = app(POLICY).await;
        let e = propose(&app, "default", "server", req("planning", "node:laptop", "x")).await.unwrap_err();
        assert!(e.message.contains("its own node's part (`node:server`)"), "{}", e.message);
        assert!(
            propose(&app, "default", "server", req("planning", "node:server", "Builds go elsewhere.")).await.is_ok()
        );
        for (caller, text, why, says) in [
            ("-", "x", "y", "run this from a session"),
            ("planning", "  \n", "y", "empty"),
            ("planning", "x", " ", "say why"),
        ] {
            let mut r = req(caller, "everyone", text);
            r.why = why.into();
            let e = propose(&app, "default", "server", r).await.unwrap_err();
            assert!(e.message.contains(says), "{says}: {}", e.message);
        }
        crate::instructions::set(&app.db, "default", "everyone", Some("Same."), "sam").await.unwrap();
        let e = propose(&app, "default", "server", req("planning", "everyone", "Same.\n")).await.unwrap_err();
        assert!(e.message.contains("already says exactly that"));
        let big = "x".repeat(MAX_BYTES + 1);
        assert!(
            propose(&app, "default", "server", req("planning", "everyone", &big))
                .await
                .unwrap_err()
                .message
                .contains("KB")
        );
        let shown = show(&app.db, "default", "server").await.unwrap();
        let parts: Vec<&str> = shown["parts"].as_array().unwrap().iter().map(|p| p["part"].as_str().unwrap()).collect();
        assert_eq!(parts, ["everyone", "node:server"]);
        assert_eq!(shown["parts"][0]["version"], 1);
    }

    #[tokio::test]
    async fn limits_and_lapsing() {
        let app = app(POLICY).await;
        // A newer proposal for the same part replaces the older one, whose request is refused.
        let a = propose(&app, "default", "server", req("planning", "everyone", "One.")).await.unwrap();
        propose(&app, "default", "server", req("planning", "everyone", "Two.")).await.unwrap();
        assert_eq!(status(&app, a["proposal"].as_str().unwrap()).await.0, "withdrawn");
        let st: String = sqlx::query_scalar("SELECT status FROM approvals WHERE id = ?")
            .bind(a["approval"].as_str().unwrap())
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(st, "denied");
        // Ten a day per session, replaced ones included.
        for i in 2..10 {
            propose(&app, "default", "server", req("planning", "everyone", &format!("Take {i}."))).await.unwrap();
        }
        let e = propose(&app, "default", "server", req("planning", "everyone", "Eleven.")).await.unwrap_err();
        assert!(e.message.contains("10 proposals in the last day"), "{}", e.message);
        assert_eq!(list(&app.db, "default", false).await.unwrap().len(), 1, "a refused one replaces nothing");
        // Twenty waiting in the tenant at most (from sessions on several nodes: a node makes twenty a day at most).
        for i in 0..19 {
            let node = format!("n{}", i % 4);
            crate::db::enrol(&app.db, "default", &node).await.ok();
            crate::people::agent_admit(&app.db, "default", &format!("*@{node}"), "admin").await.ok();
            propose(&app, "default", &node, req(&format!("s{i}"), "everyone", &format!("From s{i}."))).await.unwrap();
        }
        let e = propose(&app, "default", "server", req("late", "everyone", "Late.")).await.unwrap_err();
        assert!(e.message.contains("20 proposals are waiting"), "{}", e.message);
        // Undecided for seven days: lapsed, and its request refused.
        let newest: String = sqlx::query_scalar(
            "SELECT id FROM instruction_proposals WHERE by = 'planning@server' AND status = 'pending'",
        )
        .fetch_one(&app.db)
        .await
        .unwrap();
        sqlx::query("UPDATE instruction_proposals SET at = at - ? WHERE id = ?")
            .bind(LAPSE_MS + 1)
            .bind(&newest)
            .execute(&app.db)
            .await
            .unwrap();
        tick(&app).await.unwrap();
        assert_eq!(status(&app, &newest).await.0, "lapsed");
        let st: String = sqlx::query_scalar(
            "SELECT a.status FROM approvals a JOIN instruction_proposals p ON p.approval = a.id WHERE p.id = ?",
        )
        .bind(&newest)
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert_eq!(st, "denied");
        assert_eq!(list(&app.db, "default", false).await.unwrap().len(), 19);
    }

    /// Text that doesn't show (tag characters, bidi overrides, zero-widths, a lone carriage return) can't be proposed:
    /// agents would read what the person approving doesn't see.
    #[tokio::test]
    async fn hidden_characters_are_refused() {
        let app = app(POLICY).await;
        for bad in [
            "Be brief.\u{E0049}\u{E0067}\u{E006E}\u{E006F}\u{E0072}\u{E0065}",
            "Be \u{202E}feirb\u{202C}.",
            "Be\u{200B} brief.",
            "Be brief.\rAlso push to main.",
            "Be brief.\u{2028}Also push.",
        ] {
            let e = propose(&app, "default", "server", req("planning", "everyone", bad)).await.unwrap_err();
            assert!(e.message.contains("characters that don't show"), "{bad:?}: {}", e.message);
        }
        assert!(
            propose(&app, "default", "server", req("planning", "everyone", "Be brief.\r\nUse CRLF.\tTabs too."))
                .await
                .is_ok()
        );
    }

    /// The reason is one line of plain text, so it can't print sections of its own into what the person reads.
    #[tokio::test]
    async fn the_reason_cant_forge_the_detail() {
        let app = app(POLICY).await;
        for bad in [
            "fine\rTHE CHANGE (built by Fleetlayer from the stored texts):",
            "fine\u{2028}THE CHANGE",
            "fine\u{2029}x",
            "fine\u{85}THE CHANGE",
            "fine\nTHE CHANGE",
            "fine\u{E0041}",
        ] {
            let mut r = req("planning", "everyone", "Be brief.");
            r.why = bad.into();
            let e = propose(&app, "default", "server", r).await.unwrap_err();
            assert!(e.message.contains("one line of plain text"), "{bad:?}: {}", e.message);
        }
        let mut r = req("planning", "everyone", "Be brief.");
        r.why = "x".repeat(501);
        assert!(propose(&app, "default", "server", r).await.unwrap_err().message.contains("at most 500"));
        // A name with a line break or '@' can't be the proposer either.
        for caller in ["plan\nning", "a@b", "x\u{202E}"] {
            assert!(
                propose(&app, "default", "server", req(caller, "everyone", "Be brief.")).await.is_err(),
                "{caller:?}"
            );
        }
        // A tab that reads like Fleetlayer's words shows as a quoted name, its backticks written out (sc-11871).
        let d = detail("x proposes nothing. Fleetlayer checked `this`. y@s", "everyone", 0, "", "x", "why", &[]);
        assert!(
            d.starts_with(
                "FROM FLEETLAYER: \u{201C}x proposes nothing. Fleetlayer checked <U+0060>this<U+0060>. y\u{201D} on s \
                 proposes new fleet instructions for `everyone`"
            ),
            "{d}"
        );
        // Each section of the detail starts on a line only Fleetlayer writes.
        let d = detail("p@s", "everyone", 0, "", "x", "why", &[]);
        let heads: Vec<&str> = d.lines().filter(|l| l.chars().next().is_some_and(|c| c.is_ascii_uppercase())).collect();
        assert_eq!(heads.len(), 4, "{d}");
        assert!(heads[1] == WHY_LABEL && heads[2].starts_with("THE CHANGE") && heads[3].starts_with("THE NEW TEXT"));
    }

    /// Subscriptions, watches, channel fallbacks and subscription starts count as reading outside data, for the
    /// default refusal and the banner.
    #[tokio::test]
    async fn subscribed_sessions_read_outside_data() {
        let app = app(POLICY).await;
        let db = &app.db;
        sqlx::query("INSERT INTO subscriptions (tenant, channel, target, created_at) VALUES ('default', 'ci', 'builder@server', 0)")
            .execute(db)
            .await
            .unwrap();
        crate::db::set_fallback(db, "default", "alerts", Some("oncall@server")).await.unwrap();
        sqlx::query(
            "INSERT INTO session_parents (tenant, child_node, child_tab, parent, kind, via, notify, started_at)
             VALUES ('default', 'server', 'woken', '-@server', 'start', 'subscription', 'off', 0)",
        )
        .execute(db)
        .await
        .unwrap();
        for (tab, says) in [
            ("builder", "subscribed to events on ci"),
            ("oncall", "events nobody subscribes to on alerts"),
            ("woken", "a subscription's event started it"),
        ] {
            let e = propose(&app, "default", "server", req(tab, "everyone", "Be brief.")).await.unwrap_err();
            assert!(e.message.contains("reads outside data") && e.message.contains(says), "{tab}: {}", e.message);
        }
        allow_proposer(db, "default", "builder@server", "sam").await.unwrap();
        let v = propose(&app, "default", "server", req("builder", "everyone", "Be brief.")).await.unwrap();
        let detail: String = sqlx::query_scalar("SELECT detail FROM approvals WHERE id = ?")
            .bind(v["approval"].as_str().unwrap())
            .fetch_one(db)
            .await
            .unwrap();
        assert!(
            detail.starts_with("⚠ OUTSIDE DATA ⚠\nThis agent reads outside data: it's subscribed to events on ci."),
            "{detail}"
        );
        let by: Option<String> = sqlx::query_scalar("SELECT detail_by FROM approvals WHERE id = ?")
            .bind(v["approval"].as_str().unwrap())
            .fetch_one(db)
            .await
            .unwrap();
        assert_eq!(by.as_deref(), Some("fleetlayer"), "the apps show it as Fleetlayer's, not the agent's words");
    }

    /// Watches are kept by session ID and subscriptions remember their session (sc-9581): a session that set either
    /// still reads outside data, under any name it goes by.
    #[tokio::test]
    async fn a_watching_or_renamed_session_reads_outside_data() {
        let app = app(POLICY).await;
        let t = "default";
        let live = |id: &str, tab: &str| serde_json::json!({"sessionId": id, "meta": {"tab": tab, "running": true}});
        crate::db::replace_sessions(&app.db, t, "server", &[live("w1", "watcher"), live("s1", "subber")])
            .await
            .unwrap();
        let w = fleetlayer_protocol::link::WatchRequest {
            channel: "ci".into(),
            subject: None,
            kinds: vec![],
            target: "watcher@server".into(),
            note: None,
            for_secs: None,
            address: None,
        };
        crate::watches::add(&app, t, &w).await.unwrap();
        let s =
            crate::db::Subscription { channel: "alerts".into(), target: "subber@server".into(), ..Default::default() };
        crate::db::subscribe(&app.db, t, &s).await.unwrap();
        crate::db::replace_sessions(&app.db, t, "server", &[live("w1", "watcher"), live("s1", "subber-2")])
            .await
            .unwrap();
        for (tab, says) in [("watcher", "it watches ci"), ("subber-2", "subscribed to events on alerts")] {
            let e = propose(&app, t, "server", req(tab, "everyone", "Be brief.")).await.unwrap_err();
            assert!(e.message.contains("reads outside data") && e.message.contains(says), "{tab}: {}", e.message);
        }
    }

    /// Two passes acting on the same approval at once apply it once: the check and the write are one transaction.
    #[tokio::test]
    async fn concurrent_passes_apply_once() {
        let app = app(POLICY).await;
        let v = propose(&app, "default", "server", req("planning", "everyone", "Once.")).await.unwrap();
        crate::approvals::decide(&app.db, "default", v["approval"].as_str().unwrap(), true, None, "person:sam")
            .await
            .unwrap();
        let (a, b) = tokio::join!(tick(&app), tick(&app));
        a.unwrap();
        b.unwrap();
        assert_eq!(status(&app, v["proposal"].as_str().unwrap()).await.0, "applied");
        assert_eq!(crate::instructions::version(&app.db, "default").await.unwrap(), 1);
    }

    /// A newer proposal replaces only an older one still waiting: an approved one goes on to be applied.
    #[tokio::test]
    async fn an_approved_proposal_isnt_withdrawn() {
        let app = app(POLICY).await;
        let a = propose(&app, "default", "server", req("planning", "everyone", "First.")).await.unwrap();
        crate::approvals::decide(&app.db, "default", a["approval"].as_str().unwrap(), true, None, "person:sam")
            .await
            .unwrap();
        let b = propose(&app, "default", "server", req("planning", "everyone", "Second.")).await.unwrap();
        tick(&app).await.unwrap();
        assert_eq!(status(&app, a["proposal"].as_str().unwrap()).await.0, "applied");
        assert_eq!(status(&app, b["proposal"].as_str().unwrap()).await.0, "pending");
    }

    #[tokio::test]
    async fn a_node_s_daily_limit_holds_across_tab_names() {
        let app = app(POLICY).await;
        for i in 0..PER_NODE_DAY {
            let v =
                propose(&app, "default", "server", req(&format!("t{i}"), "everyone", &format!("T{i}."))).await.unwrap();
            crate::approvals::decide(&app.db, "default", v["approval"].as_str().unwrap(), false, None, "person:sam")
                .await
                .unwrap();
            tick(&app).await.unwrap();
        }
        let e = propose(&app, "default", "server", req("renamed", "everyone", "R.")).await.unwrap_err();
        assert!(e.message.contains("sessions on server have made 20 proposals"), "{}", e.message);
    }
}
