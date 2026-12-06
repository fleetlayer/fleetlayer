//! Handoffs: one session's work moved to a new session, usually on another node. The node that asks writes the new
//! session's first prompt (where its note and the old transcript are); the control plane checks the policy (`start` on
//! the new session, `read` on the old one when someone else hands it off), keeps the note, starts the session through
//! the ordinary start path and links old and new in the fleet (`/v1/fleet`: `handoffFrom`, `handoffTo`).

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{self, Db};

/// The longest note kept.
pub const NOTE_MAX: usize = 64 * 1024;

/// How long a handoff (and its note) is kept, in days, unless `control.yaml` says otherwise (`handoff_days`).
pub const DEFAULT_DAYS: u32 = 30;
static DAYS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// Set how long handoffs are kept (from `control.yaml`), once at start.
pub fn keep_for(days: u32) {
    let _ = DAYS.set(days.max(1));
}

/// The oldest a handoff may be: reads leave out anything older whether or not it's been pruned yet.
fn cutoff() -> i64 {
    let days = i64::from(*DAYS.get().unwrap_or(&DEFAULT_DAYS));
    db::now_ms() - days * 24 * 3600 * 1000
}

/// When handoffs were last pruned (milliseconds), so reads don't each write.
static PRUNED_AT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Forget the handoffs older than the retention, at most once every ten minutes: it's called on every read, and a
/// write for every read queued up behind the others on a slow disk.
pub async fn prune(db: &Db) -> anyhow::Result<()> {
    let now = db::now_ms();
    let last = PRUNED_AT.load(std::sync::atomic::Ordering::Relaxed);
    if now - last < 600_000
        || PRUNED_AT
            .compare_exchange(last, now, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed)
            .is_err()
    {
        return Ok(());
    }
    sqlx::query("DELETE FROM handoffs WHERE created_at < ?").bind(cutoff()).execute(db).await?;
    Ok(())
}

/// Well-known secret formats, redacted from a note before it's kept: the node has already redacted the secrets
/// delivered to it, and these catch the ones it never knew (pasted from a vendor's page, an environment variable).
fn known_secrets() -> &'static [(regex::Regex, &'static str)] {
    static R: std::sync::OnceLock<Vec<(regex::Regex, &'static str)>> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        [
            (
                r"-----BEGIN [A-Z ]*PRIVATE KEY( BLOCK)?-----[\s\S]*?(-----END [A-Z ]*PRIVATE KEY( BLOCK)?-----|$)",
                "a private key",
            ),
            (r"\b(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,}\b", "a GitHub token"),
            (r"\bgithub_pat_[A-Za-z0-9_]{60,}\b", "a GitHub token"),
            (r"\b(AKIA|ASIA)[A-Z0-9]{16}\b", "an AWS access key"),
            (r"\bxox[abposr]-[A-Za-z0-9-]{10,}\b", "a Slack token"),
            (r"\b(sk|rk)_(live|test)_[A-Za-z0-9]{20,}\b", "a Stripe key"),
            (r"\bsk-ant-[A-Za-z0-9_-]{20,}", "an Anthropic key"),
            (r"\bsk-(proj-)?[A-Za-z0-9_-]{32,}", "an OpenAI key"),
            (r"\bAIza[0-9A-Za-z_-]{35}\b", "a Google API key"),
            (r"\bglpat-[A-Za-z0-9_-]{20,}\b", "a GitLab token"),
            (r"\bnpm_[A-Za-z0-9]{36}\b", "an npm token"),
            (r"\bops_[A-Za-z0-9_-]{40,}", "a 1Password service account token"),
            (r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}", "a JSON web token"),
        ]
        .into_iter()
        .map(|(p, what)| (regex::Regex::new(p).expect("a secret pattern compiles"), what))
        .collect()
    })
}

/// The kind of the first well-known secret format in `text`, if there is one.
pub fn secret_kind(text: &str) -> Option<&'static str> {
    known_secrets().iter().find(|(re, _)| re.is_match(text)).map(|(_, what)| *what)
}

/// `note` with every well-known secret format redacted, and how many were.
pub fn redact_note(note: &str) -> (String, usize) {
    let mut out = note.to_string();
    let mut n = 0;
    for (re, what) in known_secrets() {
        let found = re.find_iter(&out).count();
        if found > 0 {
            n += found;
            out = re.replace_all(&out, format!("[REDACTED {what}]").as_str()).into_owned();
        }
    }
    (out, n)
}

/// Start `h`'s new session for a caller on `from_node`, keeping the handoff.
pub async fn start(
    app: &App,
    tenant: &str,
    from_node: &str,
    mut h: l::SessionHandoff,
) -> Result<l::HandoffStarted, RpcError> {
    let caller = format!("{}@{from_node}", h.start.caller);
    // A session on another node named by sealed address: handed off by the ID its node answers, as `read`, with a
    // refusal that names nothing to a caller that may not read it (sc-9581).
    let sealed_from = match h.from_address.take() {
        Some(address) => {
            let node = h.from.strip_prefix('@').filter(|n| !n.is_empty() && !n.contains('@')).ok_or_else(|| {
                RpcError::invalid_params("a sealed handoff names its session's node as from: @<node>")
            })?;
            let node = node.to_string();
            let mut id = String::new();
            crate::route::unseal_target(app, tenant, &caller, &node, &mut id, Some(&address)).await?;
            h.from = format!("{id}@{node}");
            Some((node, id))
        }
        None => None,
    };
    match start_checked(app, tenant, from_node, h, &caller).await {
        Err(e) => match &sealed_from {
            Some((node, id)) => Err(crate::route::masked(app, tenant, &caller, node, id, e).await),
            None => Err(e),
        },
        r => r,
    }
}

async fn start_checked(
    app: &App,
    tenant: &str,
    from_node: &str,
    h: l::SessionHandoff,
    caller: &str,
) -> Result<l::HandoffStarted, RpcError> {
    let caller = caller.to_string();
    let valid_id = h.id.len() == 17 && h.id.starts_with('h') && h.id[1..].bytes().all(|b| b.is_ascii_hexdigit());
    if !valid_id {
        return Err(RpcError::invalid_params("a handoff ID is h and 16 hex digits"));
    }
    let Some((from_name, from_node_name)) = h.from.rsplit_once('@') else {
        return Err(RpcError::invalid_params("say which session hands off, as <tab>@<node>"));
    };
    if h.note.as_ref().is_some_and(|n| n.len() > NOTE_MAX) {
        return Err(RpcError::invalid_params(format!("a handoff note is at most {} KB", NOTE_MAX / 1024)));
    }
    // A tab sealed to the new session's node isn't read here: the handoff names it by its ID once it starts.
    let to_tab = match (&h.start.spec.tab, &h.start.address) {
        (Some(tab), _) => tab.clone(),
        (None, Some(_)) => String::new(),
        (None, None) => return Err(RpcError::invalid_params("name the new session's tab")),
    };
    // The old session's own work is its to hand off; anyone else needs to be able to read it.
    // A name two sessions share means the caller's own session when it's one of them.
    let own = crate::authz::caller_session(&h.start.caller, h.start.caller_session_id.as_deref())
        .filter(|_| from_node == from_node_name);
    let from_session_id =
        session_id(&app.db, tenant, from_node_name, from_name, own).await.map_err(RpcError::internal)?;
    let from_tab = tab_of(&app.db, tenant, from_node_name, from_name).await.unwrap_or_else(|| from_name.to_string());
    let from = format!("{from_tab}@{from_node_name}");
    // Only a session on the old session's own node can be it, known by its session ID: a tab elsewhere named like its
    // ID isn't, and nor is another session sharing its tab name (sc-9859).
    let by_itself = from_node == from_node_name && own.is_some() && own == from_session_id.as_deref();
    if !by_itself {
        crate::authz::check_why(app, tenant, &caller, "read", &from, h.start.justification.as_deref()).await?;
    }
    let to = format!("{to_tab}@{}", h.start.node);
    prune(&app.db).await.map_err(RpcError::internal)?;
    let note = h.note.as_deref().map(|n| {
        let (clean, found) = redact_note(n);
        if found > 0 {
            tracing::warn!(handoff = %h.id, found, "redacted secrets from a handoff note before keeping it");
        }
        clean
    });
    let inserted = sqlx::query(
        "INSERT INTO handoffs (tenant, id, from_address, from_session_id, to_address, note, by_address, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&h.id)
    .bind(&from)
    .bind(&from_session_id)
    .bind(&to)
    .bind(&note)
    .bind(&caller)
    .bind(db::now_ms())
    .execute(&app.db)
    .await;
    if let Err(e) = inserted {
        return Err(if e.to_string().contains("UNIQUE") {
            RpcError::refused(format!("there's already a handoff {}: try again", h.id))
        } else {
            RpcError::internal(e)
        });
    }
    let cwd = h.start.spec.cwd.clone();
    match crate::route::start_session_via(app, tenant, from_node, h.start, "handoff").await {
        Ok(started) => {
            let to = format!("{}@{}", crate::route::started_name(&started), started.node);
            // The session has started: a record that can't be updated is logged, never answered as a failure (a switch
            // would take that for a start that may not have happened).
            let updated =
                sqlx::query("UPDATE handoffs SET to_address = ?, to_session_id = ? WHERE tenant = ? AND id = ?")
                    .bind(&to)
                    .bind(&started.session_id)
                    .bind(tenant)
                    .bind(&h.id)
                    .execute(&app.db)
                    .await;
            if let Err(e) = updated {
                tracing::warn!(handoff = %h.id, "recording where a handoff went: {e}");
            }
            // The new session takes over what the old one listened for: its --branch, --pr and --commit
            // subscriptions and its watches, kept by the old <tab>@<node> (or its session ID) and otherwise dead once
            // it closes.
            let mut olds = vec![from.clone(), format!("{from_name}@{from_node_name}")];
            olds.extend(from_session_id.iter().map(|id| format!("{id}@{from_node_name}")));
            let moved = match move_listeners(app, tenant, &olds, &to, cwd.as_deref()).await {
                Ok(m) => Some(m),
                Err(e) => {
                    tracing::warn!(handoff = %h.id, "moving {from}'s subscriptions to {to}: {e}");
                    None
                }
            };
            // A switch replaces the old session in its own tab: the new one keeps its usage tier and its parent, so
            // pausing still applies and whoever started the work still hears when it's done.
            if h.switch
                && let Some(old) = &from_session_id
            {
                if let Some(new) = &started.session_id {
                    crate::pausing::carry_tier(app, tenant, from_node_name, old, &started.node, new).await;
                }
                if let Some(p) = crate::parents::of(app, tenant, from_node_name, old, Some(&from_tab)).await {
                    let _ = crate::parents::record(
                        app,
                        tenant,
                        &started.node,
                        crate::route::started_name(&started),
                        started.session_id.as_deref(),
                        &p.parent,
                        None,
                        "switch",
                        Some(p.notify),
                        false,
                    )
                    .await;
                }
                crate::pausing::switched(app, tenant, from_node_name, old, &to).await;
            }
            Ok(l::HandoffStarted { handoff: h.id, started, moved })
        }
        // Only a start that certainly didn't happen takes the handoff back: one whose answer didn't come may have
        // started its session, which reads its note by the handoff's ID (`crates/fleetlayer-models/src/handoff_switch.rs`).
        Err(e) if start_failed(&e) => {
            let _ = sqlx::query("DELETE FROM handoffs WHERE tenant = ? AND id = ?")
                .bind(tenant)
                .bind(&h.id)
                .execute(&app.db)
                .await;
            Err(e)
        }
        Err(e) => {
            tracing::warn!(handoff = %h.id, "a handoff's start didn't say whether it started, so it's kept: {}", e.message);
            Err(e)
        }
    }
}

/// Whether `e` says for certain that no session started (`RpcError::certainly_not_started`).
fn start_failed(e: &RpcError) -> bool {
    e.certainly_not_started()
}

/// Move the subscriptions and live watches of the targets `olds` (one session's names) to `to`, each that `to` may
/// hold (the policy's `subscribe` on its channel); the rest stay and are named in `kept`. A subscription `to` already
/// has is dropped from the old target. A subscription that starts its session starts it in `cwd` when the handoff named
/// one: the old folder may not exist on the new node.
pub async fn move_listeners(
    app: &App,
    tenant: &str,
    olds: &[String],
    to: &str,
    cwd: Option<&str>,
) -> anyhow::Result<l::ListenersMoved> {
    let olds: Vec<&String> = olds.iter().filter(|o| o.as_str() != to).collect();
    let mut out = l::ListenersMoved::default();
    if olds.is_empty() {
        return Ok(out);
    }
    let old_names = olds;
    let olds = serde_json::to_string(&old_names)?;
    let may = async |channel: &str| -> Result<(), String> {
        crate::mentions::may_subscribe(app, tenant, to, channel).await.map_err(|e| e.message)?;
        crate::authz::check(app, tenant, to, "subscribe", &format!("channel:{channel}")).await.map_err(|e| e.message)
    };
    let name = |channel: &str, subject: Option<&str>| match subject {
        Some(s) => format!("{channel} {s}"),
        None => channel.to_string(),
    };
    // The new session by its ID when the plane knows it already (sc-9581): the moved subscriptions follow it, not the
    // old session, and the moved watches are its own.
    let to_session = db::session_subject(&app.db, tenant, to).await;
    let subs = sqlx::query(
        "SELECT id, channel, subject, start, session FROM subscriptions WHERE tenant = ?1
         AND (target IN (SELECT value FROM json_each(?2)) OR session IN (SELECT value FROM json_each(?2))) ORDER BY id",
    )
    .bind(tenant)
    .bind(&olds)
    .fetch_all(&app.db)
    .await?;
    for r in subs {
        let (id, channel, subject): (i64, String, Option<String>) = (r.get("id"), r.get("channel"), r.get("subject"));
        // Held by another session that runs now (one sharing the old session's tab), it's that session's and stays
        // (sc-9894). Events go to the session holding a subscription while it runs, and to the tab otherwise, so one
        // held by a session that has ended belongs to the tab and moves. Watches name no session: they go by target.
        if let Some(holder) = r.get::<Option<String>, _>("session")
            && !old_names.iter().any(|o| **o == holder)
            && db::running_name(&app.db, tenant, &holder).await.is_some()
        {
            continue;
        }
        if let Err(why) = may(&channel).await {
            out.kept.push(format!("{}: {why}", name(&channel, subject.as_deref())));
            continue;
        }
        let starts: bool = r.get("start");
        let moved = sqlx::query(
            // Held now by a target the session chose, under that target's own grant (checked above), not an admin's.
            "UPDATE OR IGNORE subscriptions SET target = ?, session = ?, admin_made = 0,
             start_cwd = CASE WHEN ? AND ? IS NOT NULL THEN ? ELSE start_cwd END WHERE id = ?",
        )
        .bind(to)
        .bind(&to_session)
        .bind(starts)
        .bind(cwd)
        .bind(cwd)
        .bind(id)
        .execute(&app.db)
        .await?;
        if moved.rows_affected() == 0 {
            // `to` already subscribes to it: the old one's copy goes.
            sqlx::query("DELETE FROM subscriptions WHERE id = ?").bind(id).execute(&app.db).await?;
        }
        out.subscriptions += 1;
    }
    let watches = sqlx::query(
        "SELECT id, channel, subject FROM watches WHERE tenant = ? AND target IN (SELECT value FROM json_each(?))
         AND expires_at > ? ORDER BY created_at",
    )
    .bind(tenant)
    .bind(&olds)
    .bind(db::now_ms())
    .fetch_all(&app.db)
    .await?;
    for r in watches {
        let (id, channel, subject): (String, String, Option<String>) =
            (r.get("id"), r.get("channel"), r.get("subject"));
        if let Err(why) = may(&channel).await {
            out.kept.push(format!("watch on {}: {why}", name(&channel, subject.as_deref())));
            continue;
        }
        sqlx::query("UPDATE watches SET target = ? WHERE tenant = ? AND id = ?")
            .bind(to_session.as_deref().unwrap_or(to))
            .bind(tenant)
            .bind(&id)
            .execute(&app.db)
            .await?;
        out.watches += 1;
    }
    Ok(out)
}

/// How long after a handoff to a sealed tab any session on the new session's node may read its note, while the plane
/// doesn't know the new session's ID yet.
const SEALED_NOTE_WINDOW_MS: i64 = 5 * 60 * 1000;

/// One handoff, for the session it went to or a caller who may read the session it came from.
pub async fn get(app: &App, tenant: &str, from_node: &str, g: l::HandoffGet) -> Result<l::Handoff, RpcError> {
    let caller = format!("{}@{from_node}", g.caller);
    let mut h = by_id(&app.db, tenant, &g.id)
        .await
        .map_err(RpcError::internal)?
        .ok_or_else(|| RpcError::refused(format!("there's no handoff {}", g.id)))?;
    let to_node = h.to.rsplit_once('@').map(|(_, n)| n).unwrap_or_default();
    // By session ID once the start has answered with one; before that (the new session can ask before its start
    // returns, and a harness that never reports an ID leaves it unset) by its tab, on its own node only, which can
    // claim any of its sessions anyway.
    // With names sealed the new session's tab isn't known here (`@<node>`): until its ID is, any of that node's
    // sessions counts, for the first minutes only (sc-10056).
    let sealed_window = || {
        let made = h.created_at.parse::<jiff::Timestamp>().map(|t| t.as_millisecond()).unwrap_or(0);
        h.to.starts_with('@') && db::now_ms() - made < SEALED_NOTE_WINDOW_MS
    };
    let is_new_session = from_node == to_node
        && match h.to_session_id.as_deref() {
            Some(id) => crate::authz::caller_session(&g.caller, g.caller_session_id.as_deref()) == Some(id),
            None => caller == h.to || sealed_window(),
        };
    if !is_new_session {
        crate::authz::check_why(app, tenant, &caller, "read", &h.from, g.justification.as_deref()).await?;
    }
    // A team's agent's note into a person's own session is outside data there, as its first prompt and its messages
    // are (sc-10310): a note too long for the first prompt is read here.
    let to_node = h.to.rsplit_once('@').map(|(_, n)| n).unwrap_or_default().to_string();
    let into = match h.to_session_id.as_deref() {
        Some(id) => format!("{id}@{to_node}"),
        None => h.to.clone(),
    };
    if let Some(n) = h.note.take() {
        let team = crate::authz::team_to_person(app, tenant, &h.by, &into).await;
        h.note = Some(if team {
            let head = format!("Message from {}{} via Fleetlayer", h.by, crate::route::TEAM_MARK);
            crate::route::untrusted_text(format!("{head}:\n\n{n}"))
        } else {
            n
        });
    }
    Ok(h)
}

fn row(r: sqlx::sqlite::SqliteRow) -> l::Handoff {
    let ms: i64 = r.get("created_at");
    l::Handoff {
        id: r.get("id"),
        from: r.get("from_address"),
        from_session_id: r.get("from_session_id"),
        to: r.get("to_address"),
        to_session_id: r.get("to_session_id"),
        note: r.get("note"),
        by: r.get("by_address"),
        created_at: jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default(),
    }
}

pub async fn by_id(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<l::Handoff>> {
    prune(db).await?;
    let r = sqlx::query("SELECT * FROM handoffs WHERE tenant = ? AND id = ? AND created_at >= ?")
        .bind(tenant)
        .bind(id)
        .bind(cutoff())
        .fetch_optional(db)
        .await?;
    Ok(r.map(row))
}

/// The newest handoffs first, without their notes (they can be long; `by_id` has them).
pub async fn recent(db: &Db, tenant: &str, limit: i64) -> anyhow::Result<Vec<l::Handoff>> {
    prune(db).await?;
    let rows = sqlx::query(
        "SELECT * FROM handoffs WHERE tenant = ? AND created_at >= ? ORDER BY created_at DESC, id DESC LIMIT ?",
    )
    .bind(tenant)
    .bind(cutoff())
    .bind(limit)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(row).map(|h| l::Handoff { note: None, ..h }).collect())
}

/// The handoffs written after `cursor` (`<created ms>:<id>`, from an earlier answer's `nextCursor`; empty for the
/// first), oldest first, without their notes, with the cursor to ask from next.
pub async fn feed(db: &Db, tenant: &str, cursor: &str, limit: i64) -> anyhow::Result<(Vec<l::Handoff>, String)> {
    prune(db).await?;
    let (ms, id) = match cursor {
        "" => (i64::MIN, String::new()),
        c => {
            let (ms, id) = c.split_once(':').ok_or_else(|| anyhow::anyhow!("a cursor is <ms>:<id>"))?;
            (ms.parse()?, id.to_string())
        }
    };
    let rows = sqlx::query(
        "SELECT * FROM handoffs WHERE tenant = ? AND created_at >= ? AND (created_at > ? OR (created_at = ? AND id > ?))
         ORDER BY created_at, id LIMIT ?",
    )
    .bind(tenant)
    .bind(cutoff())
    .bind(ms)
    .bind(ms)
    .bind(&id)
    .bind(limit)
    .fetch_all(db)
    .await?;
    let next = rows
        .last()
        .map(|r| format!("{}:{}", r.get::<i64, _>("created_at"), r.get::<String, _>("id")))
        .unwrap_or_else(|| cursor.to_string());
    Ok((rows.into_iter().map(row).map(|h| l::Handoff { note: None, ..h }).collect(), next))
}

/// The session ID of `name` (a tab or a session ID) on `node`, as the node last pushed its sessions.
/// The session ID of `name` (a tab or a session ID) on `node`: `own` if it's one of the sessions so named, otherwise the
/// first.
async fn session_id(
    db: &Db,
    tenant: &str,
    node: &str,
    name: &str,
    own: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let ids: Vec<String> = db::sessions(db, tenant)
        .await?
        .into_iter()
        .filter_map(|(n, s)| {
            let id = s["sessionId"].as_str()?;
            (n == node && (id == name || s["meta"]["tab"].as_str() == Some(name))).then(|| id.to_string())
        })
        .collect();
    Ok(own.and_then(|own| ids.iter().find(|id| *id == own)).or(ids.first()).cloned())
}

/// The tab of `name` (a tab or a session ID) on `node`.
async fn tab_of(db: &Db, tenant: &str, node: &str, name: &str) -> Option<String> {
    db::sessions(db, tenant).await.ok()?.into_iter().find_map(|(n, s)| {
        let tab = s["meta"]["tab"].as_str()?;
        (n == node && (s["sessionId"].as_str() == Some(name) || tab == name)).then(|| tab.to_string())
    })
}

/// Add `handoffFrom` (the handoff that started it) and `handoffTo` (the newest that took its work) to each session
/// of the fleet, `{id, from|to, at}`.
pub fn link_sessions(sessions: &mut [Value], handoffs: &[l::Handoff]) {
    // By session ID when it's known: a tab's name outlives its session.
    let matches = |s: &Value, address: &str, id: Option<&str>| match id {
        Some(id) => s["sessionId"].as_str() == Some(id),
        None => s["meta"]["tab"].as_str().zip(s["node"].as_str()).is_some_and(|(t, n)| format!("{t}@{n}") == address),
    };
    for s in sessions.iter_mut() {
        // Newest first, so the first match is the newest.
        if let Some(h) = handoffs.iter().find(|h| matches(s, &h.to, h.to_session_id.as_deref())) {
            s["handoffFrom"] =
                json!({"id": h.id, "from": h.from, "fromSessionId": h.from_session_id, "at": h.created_at});
        }
        if let Some(h) = handoffs.iter().find(|h| matches(s, &h.from, h.from_session_id.as_deref())) {
            s["handoffTo"] = json!({"id": h.id, "to": h.to, "toSessionId": h.to_session_id, "at": h.created_at});
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A handoff is taken back only when its start certainly didn't happen (sc-9944).
    #[test]
    fn only_a_certain_failure_takes_a_handoff_back() {
        use fleetlayer_protocol::rpc::code;
        assert!(start_failed(&RpcError::refused("a session is already starting in a tab named api")));
        assert!(start_failed(&RpcError::not_here("laptop isn't connected")));
        assert!(!start_failed(&RpcError::new(code::INTERNAL_ERROR, "node/session_start didn't answer within 160s")));
        assert!(!start_failed(&RpcError::new(code::CLOSED, "the connection closed")));
        let unsure = RpcError { data: Some(serde_json::json!({"mayHaveArrived": true})), ..RpcError::refused("x") };
        assert!(!start_failed(&unsure));
    }

    /// Secrets the node never knew (pasted from a vendor's page) are redacted from a note before it's kept.
    #[test]
    fn well_known_secret_formats_are_redacted_from_a_note() {
        let note = "Deploy with ghp_0123456789abcdefghijABCDEFGHIJ012345 and AKIAABCDEFGHIJKLMNOP;\n\
                    -----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n-----END OPENSSH PRIVATE KEY-----\nThe PR is #42.";
        let (clean, n) = redact_note(note);
        assert_eq!(n, 3, "{clean}");
        assert!(!clean.contains("ghp_0123") && !clean.contains("AKIAABCD") && !clean.contains("b3BlbnNz"), "{clean}");
        assert!(clean.contains("[REDACTED a GitHub token]") && clean.contains("[REDACTED a private key]"), "{clean}");
        assert!(clean.ends_with("The PR is #42."), "{clean}");
        assert_eq!(redact_note("Tests pass; deploy next.").1, 0);
    }

    /// A handoff moves the old session's subscriptions (filters and all) and live watches to the new session, under
    /// any of the old session's names; one the new session already has isn't doubled; one the policy doesn't let it
    /// hold stays with the old session and is named (sc-9357).
    #[tokio::test]
    async fn a_handoff_moves_subscriptions_and_watches_the_new_session_may_hold() {
        let app = App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        };
        for node in ["laptop", "server"] {
            db::enrol(&app.db, "default", node).await.unwrap();
        }
        crate::people::agent_admit(&app.db, "default", "api@server", "admin").await.unwrap();
        crate::authz::store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: api@server, can: subscribe, to: \"channel:errors\" }\n",
        )
        .await
        .unwrap();
        let sub = |channel: &str, subject: &str, target: &str| db::Subscription {
            channel: channel.into(),
            subject: Some(subject.into()),
            target: target.into(),
            ..Default::default()
        };
        let branch = db::Subscription {
            failures: true,
            actions: vec!["opened".into()],
            start: Some(db::StartWith { cwd: Some("/Users/me/api".into()), ..Default::default() }),
            ..sub("ci", "o/api@fix", "api@laptop")
        };
        db::subscribe(&app.db, "default", &branch).await.unwrap();
        db::subscribe(&app.db, "default", &sub("ci", "o/api#12", "1a2b3c4d-0000-0000-0000-000000000000@laptop"))
            .await
            .unwrap();
        db::subscribe(&app.db, "default", &sub("ci", "o/api", "api@laptop")).await.unwrap();
        db::subscribe(&app.db, "default", &sub("ci", "o/api", "api@server")).await.unwrap();
        db::subscribe(&app.db, "default", &sub("errors", "api", "api@laptop")).await.unwrap();
        db::subscribe(&app.db, "default", &sub("ci", "o/other", "web@laptop")).await.unwrap();
        let w = l::WatchRequest {
            channel: "ci".into(),
            subject: Some("o/api@main".into()),
            kinds: vec![],
            target: "api@laptop".into(),
            note: None,
            for_secs: None,
            address: None,
        };
        crate::watches::add(&app, "default", &w).await.unwrap();
        // Two sessions share the tab api on laptop: the old one (1a2b3c4d) and another, whose subscription stays with
        // it, while the old one's goes, named by its session ID (sc-9894).
        db::subscribe(&app.db, "default", &sub("ci", "o/api@theirs", "api@laptop")).await.unwrap();
        let held_by = async |subject: &str, session: &str| {
            sqlx::query("UPDATE subscriptions SET session = ? WHERE subject = ? AND target = 'api@laptop'")
                .bind(session)
                .bind(subject)
                .execute(&app.db)
                .await
                .unwrap();
        };
        held_by("o/api@theirs", "9f8e7d6c-0000-0000-0000-000000000000@laptop").await;
        held_by("o/api", "1a2b3c4d-0000-0000-0000-000000000000@laptop").await;
        // One held by a session in the same tab that has since ended belongs to the tab: it moves.
        db::subscribe(&app.db, "default", &sub("ci", "o/api@ended", "api@laptop")).await.unwrap();
        held_by("o/api@ended", "0e0d0c0b-0000-0000-0000-000000000000@laptop").await;
        db::replace_sessions(
            &app.db,
            "default",
            "laptop",
            &[serde_json::json!({"sessionId": "9f8e7d6c-0000-0000-0000-000000000000", "meta": {"tab": "api", "running": true}})],
        )
        .await
        .unwrap();

        let olds = ["api@laptop".to_string(), "1a2b3c4d-0000-0000-0000-000000000000@laptop".to_string()];
        let m = move_listeners(&app, "default", &olds, "api@server", Some("/srv/api")).await.unwrap();
        assert_eq!((m.subscriptions, m.watches), (4, 1), "{m:?}");
        assert_eq!(m.kept.len(), 1, "{m:?}");
        assert!(m.kept[0].starts_with("errors api: "), "{m:?}");

        let all = db::subscriptions(&app.db, "default").await.unwrap();
        let of = |t: &str| {
            let mut v: Vec<String> = all
                .iter()
                .filter(|s| s.target == t)
                .map(|s| format!("{} {}", s.channel, s.subject.clone().unwrap_or_default()))
                .collect();
            v.sort();
            v
        };
        assert_eq!(of("api@server"), ["ci o/api", "ci o/api#12", "ci o/api@ended", "ci o/api@fix"]);
        assert_eq!(
            of("api@laptop"),
            ["ci o/api@theirs", "errors api"],
            "what it may not hold stays, and so does what the other session sharing its tab holds"
        );
        assert_eq!(of("web@laptop"), ["ci o/other"], "another session's are untouched");
        let fix = all.iter().find(|s| s.subject.as_deref() == Some("o/api@fix")).unwrap();
        assert!(fix.failures && fix.actions == ["opened"], "filters move with it: {fix:?}");
        assert_eq!(fix.start.as_ref().and_then(|s| s.cwd.as_deref()), Some("/srv/api"), "it starts in the new folder");
        let e = fleetlayer_protocol::ext::Event {
            channel: "ci".into(),
            kind: "github.workflow_run".into(),
            subject: Some("o/api@main".into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: "CI".into(),
            body: serde_json::json!({}),
        };
        let fired = crate::watches::matching(&app.db, "default", &e).await.unwrap();
        assert_eq!(fired.iter().map(|f| f.target.as_str()).collect::<Vec<_>>(), ["api@server"]);
    }

    #[tokio::test]
    async fn a_note_to_a_sealed_tab_is_read_from_its_node_only_in_the_first_minutes() {
        let app = App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        };
        db::enrol(&app.db, "default", "laptop").await.unwrap();
        crate::people::agent_admit(&app.db, "default", "*@laptop", "admin").await.unwrap();
        crate::authz::store(&app.db, "default", "version: 2\ndefault: deny\nask: []\n").await.unwrap();
        let old = db::now_ms() - SEALED_NOTE_WINDOW_MS - 1000;
        for (id, at) in [("h0000000000000001", db::now_ms()), ("h0000000000000002", old)] {
            sqlx::query(
                "INSERT INTO handoffs (tenant, id, from_address, to_address, note, by_address, created_at)
                 VALUES ('default', ?, 'u0@home', '@laptop', 'n', 'u0@home', ?)",
            )
            .bind(id)
            .bind(at)
            .execute(&app.db)
            .await
            .unwrap();
        }
        let ask = |id: &str| l::HandoffGet {
            id: id.into(),
            caller: "u9".into(),
            caller_session_id: Some("u9".into()),
            justification: None,
        };
        // Just started, its ID not known yet: a session on its node reads it.
        assert_eq!(get(&app, "default", "laptop", ask("h0000000000000001")).await.unwrap().note.as_deref(), Some("n"));
        // From another node: never.
        assert!(get(&app, "default", "home", ask("h0000000000000001")).await.is_err());
        // Minutes later, with no ID ever: it needs read of the old session.
        assert!(get(&app, "default", "laptop", ask("h0000000000000002")).await.is_err());
    }

    /// A handoff older than the retention is forgotten, note and all.
    #[tokio::test]
    async fn handoffs_older_than_the_retention_are_forgotten() {
        let db = crate::db::open_memory().await.unwrap();
        let old = db::now_ms() - (i64::from(DEFAULT_DAYS) + 1) * 24 * 3600 * 1000;
        for (id, at) in [("h0000000000000001", old), ("h0000000000000002", db::now_ms())] {
            sqlx::query(
                "INSERT INTO handoffs (tenant, id, from_address, to_address, note, by_address, created_at)
                 VALUES ('default', ?, 'a@x', 'a@y', 'n', 'a@x', ?)",
            )
            .bind(id)
            .bind(at)
            .execute(&db)
            .await
            .unwrap();
        }
        assert!(by_id(&db, "default", "h0000000000000001").await.unwrap().is_none());
        assert!(by_id(&db, "default", "h0000000000000002").await.unwrap().is_some());
        assert_eq!(recent(&db, "default", 10).await.unwrap().len(), 1);
    }
}
