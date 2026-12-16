//! Authorization for every request the control plane handles. Each request is decided in the tenants that own what it
//! touches (`docs/sso.md`): every tenant either agent is a member of, or for a tenant's own things (services, pages,
//! apps) that tenant; membership first, then the tenant's policy (`policy.rs`): the one applied there, else the
//! built-in default. Every refusal is published as `access.denied`, every allowed request an audit rule would refuse
//! as `access.audit`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use fleetlayer_protocol::link::method as m;
use fleetlayer_protocol::rpc::RpcError;
use sqlx::Row;
use tokio::sync::{Mutex, RwLock};

use crate::App;
use crate::db::{Db, now_ms};
use crate::directory::{Fleet, Tenant};
use crate::policy::{Compiled, Scope};

/// Whether a node's caller (a session's tab or ID, `-`, `plugin:<name>`) is named like a subject the policy reads as
/// something else: a person, a team, a role, a group, a service or an owner. `<caller>@<node>` must never pass as
/// one of those.
pub fn reserved_caller(caller: &str) -> bool {
    fleetlayer_protocol::ext::reserved_name(caller)
}

/// The calling session's ID a node sent, for telling a session acting on itself from another sharing its tab
/// (sc-9859): none for a shell (`-`), a plugin or a person, whatever ID came with it.
pub fn caller_session<'a>(caller: &str, session_id: Option<&'a str>) -> Option<&'a str> {
    let session = !caller.is_empty() && caller != "-" && !caller.starts_with("plugin:") && !reserved_caller(caller);
    session_id.filter(|id| session && !id.is_empty())
}

/// Every link method a node can call, and the verb it needs (None: needs none, it only concerns the node itself).
/// A test checks every method is listed, so a new one can't skip authorization by being forgotten.
pub const LINK_METHODS: &[(&str, Option<&str>)] = &[
    (m::HELLO, None),
    (m::CHALLENGE, None),
    (m::SESSIONS, None),
    (m::SESSION, None),
    (m::SESSION_GONE, None),
    (m::SUMMARY, None),
    (m::SEND, Some("message")),
    (m::PUBLISH, Some("publish")),
    (m::SUBSCRIBE, Some("subscribe")),
    (m::UNSUBSCRIBE, Some("subscribe")),
    (m::SUBSCRIPTIONS, Some("read")),
    // `subscribe` on the channel, for one of the asking node's own sessions; fired only for those that may read the
    // session a `session.status` event is about.
    (m::WATCH, Some("subscribe")),
    // Only the asking node's own sessions' watches.
    (m::UNWATCH, None),
    (m::WATCHES, None),
    // Only the asking node's own sessions, and only events already sent to them.
    (m::EVENTS, None),
    (m::FLEET, Some("read")),
    (m::FIND, Some("read")),
    (m::SUMMARIES_SEARCH, Some("read")),
    (m::TOOL_OPEN, Some("use_tool")),
    (m::TOOL_CALL, Some("call")),
    (m::COMMAND_OPEN, Some("run")),
    (m::COMMAND_CALL, Some("run")),
    (m::TERMINAL_OPEN, Some("read")),
    // Checked as `read` on the session, under every name it goes by (`route::read_transcript`).
    (m::TRANSCRIPT_READ, Some("read")),
    // Hits only in sessions the caller may read without asking (`route::search_transcripts`).
    (m::TRANSCRIPT_SEARCH, Some("read")),
    (m::TRANSCRIPT_SEARCH_ALL, Some("read")),
    // Decided by the policy's `act_for_people`, which names the plugin on the asking node, never by a verb.
    (m::ACT_FOR, None),
    // Only the parts that apply to the asking node, which its agents already read from their files.
    (m::INSTRUCTIONS_SHOW, None),
    // Decided in `proposals::propose`: a session of the asking node, for `everyone` or its own node's part, and one
    // whose messages are outside data only when a person allowed it; then it's only a request the person approves.
    (m::INSTRUCTIONS_PROPOSE, None),
    (m::SECRET_ASK, None),
    // Checked as the terminal session's `message` on the asking one, inside (`route::answer_from_terminal`).
    (m::FORM_ANSWER, Some("message")),
    // Only the owner's own rows from the asking node's sessions, decided in `todo_done::for_node`.
    (m::TODO_DONE, None),
    (m::SECRET_ASK_STATUS, None),
    (m::SYNC_PUBLISH, Some("sync")),
    // `put_secret` on `secret:<name>@<target>`, decided in `secret_put::relay` as the node.
    (m::SECRET_PUT, Some("put_secret")),
    // Decided in `provision`: only a node the policy's `provisioners:` names, with no sessions or harness, citing an
    // allowed call on its own tool for each node or join token, and only for nodes it provisioned.
    // A node's own card under a chain invite: only its own age key, decided in `chain_cards::card`.
    (m::CHAIN_CARD, None),
    (m::NODE_PROVISION, None),
    (m::NODE_SUSPEND, None),
    (m::NODE_DEPROVISION, None),
    // Only drops what the node itself owes: nothing to authorise beyond its own link.
    (m::SYNC_DROPPED, None),
    (m::READINGS, None),
    (m::READING_SUBSCRIBE, Some("read")),
    (m::READING_LATEST, Some("read")),
    // Decided as the person or agent it names, in the tenant it names, once the asking node is a member there.
    (m::ACCESS_CHECK, None),
    (m::PAGES_SPACES, None),
    (m::PAGES_OPEN, Some("write")),
    // `write` on `page:<space>/<folder>` for a reply, `read` for the history (`pages::chat`).
    (m::PAGES_CHAT, Some("write")),
    // `email` on `page:<space>/<folder>`; the person must have turned pages by email on (`pages::email`).
    (m::PAGES_EMAIL, Some("email")),
    // Only from a guest door's interviewer session, checked by its node and session ID (`interviews`), never by policy.
    (m::INTERVIEW_REPLY, None),
    (m::INTERVIEW_NOTE, None),
    // The node's own statements, signed by its own key, and the log's checkpoint (`node_statements`), never by policy.
    (m::AUDIT_APPEND, None),
    (m::AUDIT_CHECKPOINT, None),
    // `share` on `page:<space>/<folder>`, or on the session shared (`shares::from_session`).
    (m::SHARE, Some("share")),
    (m::SESSION_START, Some("start")),
    // About the asking node's own room only; the nodes it names are those the caller may start on (`room::check`).
    (m::ROOM_CHECK, None),
    // `close` on `-@<node>`, unless it's the asking node's own (`room::drain`).
    (m::NODE_DRAIN, Some("close")),
    // `start` on the new session, and `read` on the old one when someone else hands it off (`handoffs::start`).
    (m::SESSION_HANDOFF, Some("start")),
    // The session the work went to, or `read` on the one it came from (`handoffs::get`).
    (m::HANDOFF_GET, Some("read")),
    (m::SESSION_CLOSE, Some("close")),
    // A restart closes it and resumes it in its tab (`restart.rs` on its node).
    (m::SESSION_RESTART, Some("close")),
    // A model change, decided as a restart is (`SessionAction::verb`).
    (m::SESSION_MODEL, Some("close")),
    (m::SESSION_ANSWER, Some("answer")),
    (m::SESSION_COMMAND, Some("command")),
    // Each press asked for by default, with the session named (`route::act_as`).
    (m::SESSION_INTERRUPT, Some("interrupt")),
    (m::SESSION_SEND_NOW, Some("interrupt")),
    // Its own tier freely; another session's needs `close` on it (`pausing::set_tier`).
    (m::SESSION_TIER, Some("close")),
    // On is `spend` on the session, whoever asks; off its own freely, another's `close` (`overflow::set`).
    (m::SESSION_OVERFLOW, Some("spend")),
    // Reading or lowering the cap freely (only an agent session, never an untrusted one); raising it or turning it off
    // is `spend` on `overflow-cap:<amount>` (`overflow_cap::set_by_agent`).
    (m::OVERFLOW_CAP, Some("spend")),
    (m::NOTIFY, None), // its own rules, for a person (notify::from_agent)
    (m::ICON, Some("close")),
    (m::TOOLS, None),
    // About the caller's own session only, decided item by item without asking (`me.rs`).
    (m::ME, None),
    // Role windows (`windows.rs`): who may ask or close is decided there, by the role's `who` and `asked_by:`, and
    // opening one always goes through the person's approval.
    (m::ROLE_ACTIVATE, None),
    (m::ROLE_DEACTIVATE, None),
    (m::ROLE_WINDOWS, None),
    (m::WINDOW_CLOSED, None),
    // Only the endpoints the caller may `read` (`endpoint:<label>`).
    (m::ENDPOINTS, Some("read")),
    // `write` on `endpoint:<label>` to change, `read` to show (`endpoint_admin::config`).
    (m::ENDPOINT_CONFIG, Some("write")),
];

#[derive(Default)]
pub struct Authz {
    /// Each tenant's policy, by tenant ID, with the text it was compiled from.
    policy: RwLock<HashMap<String, (String, Arc<Compiled>)>>,
    /// Who belongs where, with the change marker it was loaded at.
    fleet: RwLock<Option<(String, Arc<Fleet>)>>,
    /// Held across a message limit's check and its record (`message_sends`), so two messages at once can't both
    /// take the last place.
    sent: Mutex<()>,
    /// Recent transcript searches per caller, for their rate limit.
    searches: std::sync::Mutex<HashMap<String, VecDeque<Instant>>>,
    /// Policy files (`serve --policy-file`) that couldn't be applied, by path: why. Shown in `/healthz`.
    pub file_errors: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
    /// What applied policy files grant that needs a second look, by path: their grants of sensitive tools to someone
    /// else's agents (sc-9039). Shown in `/healthz` as warnings, never as degraded: the operator wrote them.
    pub file_warnings: std::sync::Mutex<std::collections::BTreeMap<String, Vec<String>>>,
}

pub async fn stored(db: &Db, tenant: &str) -> anyhow::Result<Option<String>> {
    // A signed tenant's policy is its newest signed version, whatever else was written (`crate::signed_policy`).
    // The key log is append-only and records every signed version: one it records that the database no longer holds
    // means the policy table was edited, and deciding with anything else (an older version, the built-in default)
    // would undo what an admin signed. Refuse instead (sc-10981).
    // Both versions of the log: version 2 (`key_leaves`) takes every new record, and version 1's rows (`key_log`, kept
    // as they were) are logged into it again only once at start.
    let logged: Option<i64> = sqlx::query_scalar(
        "SELECT MAX(record_seq) FROM (SELECT record_seq FROM key_leaves WHERE kind = 'policy' AND subject = ?1
         UNION ALL SELECT record_seq FROM key_log WHERE kind = 'policy' AND subject = ?1)",
    )
    .bind(tenant)
    .fetch_one(db)
    .await?;
    let newest = crate::signed_policy::newest(db, tenant).await?;
    if let Some(v) = logged
        && newest.as_ref().is_none_or(|p| i64::try_from(p.version).unwrap_or(i64::MAX) < v)
    {
        anyhow::bail!(
            "tenant {tenant}'s signed policy version {v} is in the key log but missing here: refusing to decide with \
             anything older or with the built-in default"
        );
    }
    if let Some(p) = newest {
        return Ok(Some(p.policy));
    }
    let row = sqlx::query("SELECT text FROM policy_files WHERE tenant = ?").bind(tenant).fetch_optional(db).await?;
    let text: Option<String> = row.map(|r| r.get(0));
    if text.is_some() && (crate::signed_policy::required_everywhere() || crate::chain_approvals::on(db).await?) {
        tracing::error!(
            tenant,
            "an unsigned access policy is stored, and this control plane decides only with signed ones"
        );
        return Ok(None);
    }
    Ok(text)
}

/// Refused while session names are sealed (`sealed_names`, sc-9581) if `text` names agents' sessions one by one: the
/// control plane couldn't hold its rules ([`Compiled::blocks_sealing`]). Sealed is what this process was configured
/// with or what the running plane last recorded ([`record_sealing`]), so `acl apply --db` alone checks too.
///
/// The same goes, node by node, for each of `tenant`'s nodes that seals its own names (`names: {sealed: true}` in its
/// node.yaml, sc-10086): no rule may name some of that node's sessions and not others.
///
/// Rules for single sessions are held then only from a signed policy (`signed`: the text is, or is about to be, the
/// tenant's newest signed version), which nodes check them against (`crate::session_rules`).
pub async fn sealing_allows(db: &Db, tenant: &str, text: &str, signed: bool) -> anyhow::Result<()> {
    let compiled = Compiled::parse(text)?;
    if (crate::route::names_sealed() || recorded_sealing(db).await?)
        && let Some(why) = compiled.blocks_sealing()
    {
        anyhow::bail!("{why}");
    }
    let nodes = sealing_nodes(db, tenant).await?;
    for node in &nodes {
        if let Some(why) = compiled.blocks_sealing_on(node) {
            anyhow::bail!("{why}");
        }
    }
    let sealed = crate::route::names_sealed() || recorded_sealing(db).await? || !nodes.is_empty();
    if sealed && !signed && !compiled.sessions.is_empty() {
        anyhow::bail!(
            "this policy has rules for single sessions ({}), which nodes check only in a policy an admin signed while \
             names are sealed: sign it on an admin device of the fleet key: fleetlayer plane root sign-policy --url \
             <this control plane> --policy <the policy file>",
            compiled.sessions.places().collect::<Vec<_>>().join(", ")
        );
    }
    Ok(())
}

fn node_flag(tenant: &str, node: &str) -> String {
    format!("sealed_names_node\u{1f}{tenant}\u{1f}{node}")
}

/// Record whether `node` seals its sessions' names itself, as it said when it last linked. The node's own switch is
/// one-way, so this changes back only when a person turns it off on the node, or removes the node
/// ([`forget_node_sealing`]).
pub async fn record_node_sealing(db: &Db, tenant: &str, node: &str, on: bool) -> anyhow::Result<()> {
    crate::session_rules::note_sealing(tenant, node, on);
    sqlx::query(
        "INSERT INTO plane_flags (name, value) VALUES (?, ?) ON CONFLICT (name) DO UPDATE SET value = excluded.value",
    )
    .bind(node_flag(tenant, node))
    .bind(i64::from(on))
    .execute(db)
    .await?;
    Ok(())
}

/// A removed node's record goes with it.
pub async fn forget_node_sealing(db: &Db, tenant: &str, node: &str) -> anyhow::Result<()> {
    crate::session_rules::note_sealing(tenant, node, false);
    sqlx::query("DELETE FROM plane_flags WHERE name = ?").bind(node_flag(tenant, node)).execute(db).await?;
    Ok(())
}

/// The nodes of `tenant` that seal their own names.
pub async fn sealing_nodes(db: &Db, tenant: &str) -> anyhow::Result<Vec<String>> {
    let prefix = node_flag(tenant, "");
    // A range, not substr: substr counts characters where Rust counts bytes.
    let end = format!("{prefix}\u{10ffff}");
    let names: Vec<String> =
        sqlx::query_scalar("SELECT name FROM plane_flags WHERE value = 1 AND name >= ? AND name < ?")
            .bind(&prefix)
            .bind(&end)
            .fetch_all(db)
            .await?;
    Ok(names.into_iter().filter_map(|n| n.strip_prefix(&prefix).map(str::to_string)).collect())
}

/// Record whether this control plane seals names, at each start, for its other commands ([`sealing_allows`]), and
/// learn which nodes seal their own.
pub async fn record_sealing(db: &Db, on: bool) -> anyhow::Result<()> {
    crate::session_rules::load_sealing(db).await?;
    sqlx::query(
        "INSERT INTO plane_flags (name, value) VALUES ('sealed_names', ?)
         ON CONFLICT (name) DO UPDATE SET value = excluded.value",
    )
    .bind(i64::from(on))
    .execute(db)
    .await?;
    Ok(())
}

async fn recorded_sealing(db: &Db) -> anyhow::Result<bool> {
    let v: Option<i64> =
        sqlx::query_scalar("SELECT value FROM plane_flags WHERE name = 'sealed_names'").fetch_optional(db).await?;
    Ok(v == Some(1))
}

/// Store `text` as `tenant`'s policy, unsigned: refused once the tenant's policy is signed (`crate::signed_policy`).
pub async fn store(db: &Db, tenant: &str, text: &str) -> anyhow::Result<()> {
    if crate::signed_policy::required(db, tenant).await? {
        anyhow::bail!("{}", crate::signed_policy::how_to_sign(tenant));
    }
    sealing_allows(db, tenant, text, false).await?;
    // Checked again in the transaction that writes: a version signed meanwhile wins, and nothing unsigned follows it.
    let mut tx = db.begin_with("BEGIN IMMEDIATE").await?;
    let signed: Option<i64> = sqlx::query_scalar("SELECT 1 FROM signed_policies WHERE tenant = ? LIMIT 1")
        .bind(tenant)
        .fetch_optional(&mut *tx)
        .await?;
    if signed.is_some() {
        anyhow::bail!("{}", crate::signed_policy::how_to_sign(tenant));
    }
    write_policy(&mut tx, tenant, text).await?;
    tx.commit().await?;
    Ok(())
}

/// Write `text` as `tenant`'s policy, checked already.
pub async fn write_policy(tx: &mut sqlx::SqliteConnection, tenant: &str, text: &str) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO policy_files (tenant, text, applied_at) VALUES (?, ?, ?)
         ON CONFLICT (tenant) DO UPDATE SET text = excluded.text, applied_at = excluded.applied_at",
    )
    .bind(tenant)
    .bind(text)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Remove `tenant`'s unsigned policy, so the built-in default decides: refused once its policy is signed.
pub async fn remove(db: &Db, tenant: &str) -> anyhow::Result<bool> {
    if crate::signed_policy::required(db, tenant).await? {
        anyhow::bail!("{}", crate::signed_policy::how_to_sign(tenant));
    }
    let r = sqlx::query("DELETE FROM policy_files WHERE tenant = ?").bind(tenant).execute(db).await?;
    Ok(r.rows_affected() > 0)
}

tokio::task_local! {
    static ONE_VIEW: OneView;
}

/// A node's sessions as the database holds them.
type NodeSessions = Arc<Vec<serde_json::Value>>;

/// What [`consistently`] keeps for the work it runs: each tenant's policy, the fleet's directory and each node's
/// sessions, each read once.
#[derive(Default)]
struct OneView {
    policy: std::sync::Mutex<HashMap<String, Arc<Compiled>>>,
    fleet: std::sync::Mutex<Option<Arc<Fleet>>>,
    node_sessions: std::sync::Mutex<HashMap<(String, String), NodeSessions>>,
    recorded_tabs: std::sync::Mutex<HashMap<(String, String, String), Vec<String>>>,
}

/// Run `work` (one request's many access decisions) on one view of the policy and the directory: each is checked
/// against the database once, not before every decision. A person's `GET /v1/fleet` decides a few hundred times, and
/// checked each time it made 5,400 statements and took 140 ms on a quiet copy of a 90-session fleet (1-5 s on the busy
/// plane, sc-11652). A change made meanwhile applies from the next request, as it would had the request come a moment
/// earlier. One request's decisions only: never wrap a loop, a stream or a connection, whose decisions would then
/// stay on a view that a revoked rule no longer matches.
pub async fn consistently<F: std::future::Future>(work: F) -> F::Output {
    if ONE_VIEW.try_with(|_| ()).is_ok() {
        return work.await;
    }
    ONE_VIEW.scope(OneView::default(), work).await
}

/// `node`'s sessions as [`crate::db::node_sessions`] reads them, read once under [`consistently`].
async fn node_sessions(db: &Db, tenant: &str, node: &str) -> anyhow::Result<NodeSessions> {
    let key = (tenant.to_string(), node.to_string());
    if let Ok(Some(s)) =
        ONE_VIEW.try_with(|v| v.node_sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned())
    {
        return Ok(s);
    }
    let s = Arc::new(crate::db::node_sessions(db, tenant, node).await?);
    let _ = ONE_VIEW.try_with(|v| v.node_sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(key, s.clone()));
    Ok(s)
}

/// The tabs the session `id` on `node` went by ([`crate::db::recorded_tabs`]), read once under [`consistently`].
async fn recorded_tabs(db: &Db, tenant: &str, node: &str, id: &str) -> anyhow::Result<Vec<String>> {
    let key = (tenant.to_string(), node.to_string(), id.to_string());
    if let Ok(Some(t)) =
        ONE_VIEW.try_with(|v| v.recorded_tabs.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned())
    {
        return Ok(t);
    }
    let t = crate::db::recorded_tabs(db, tenant, node, id).await?;
    let _ = ONE_VIEW.try_with(|v| v.recorded_tabs.lock().unwrap_or_else(|e| e.into_inner()).insert(key, t.clone()));
    Ok(t)
}

impl Authz {
    /// The policy that decides in a tenant: its stored version 2 policy, else the built-in default ([`effective`]),
    /// reloaded when the stored text changed (`acl apply` from another process). Under [`consistently`], read once.
    pub async fn policy(&self, db: &Db, tenant: &str) -> anyhow::Result<Arc<Compiled>> {
        if let Ok(Some(c)) =
            ONE_VIEW.try_with(|v| v.policy.lock().unwrap_or_else(|e| e.into_inner()).get(tenant).cloned())
        {
            return Ok(c);
        }
        let c = self.policy_now(db, tenant).await?;
        let _ = ONE_VIEW
            .try_with(|v| v.policy.lock().unwrap_or_else(|e| e.into_inner()).insert(tenant.to_string(), c.clone()));
        Ok(c)
    }

    async fn policy_now(&self, db: &Db, tenant: &str) -> anyhow::Result<Arc<Compiled>> {
        let (text, builtin_default) = effective(db, tenant).await?;
        if builtin_default {
            if self.policy.read().await.contains_key(tenant) {
                self.policy.write().await.remove(tenant);
            }
            return Ok(builtin());
        }
        if let Some((t, c)) = self.policy.read().await.get(tenant)
            && *t == text
        {
            return Ok(c.clone());
        }
        let c = Arc::new(Compiled::parse(&text)?);
        // Stored some other way (an older control plane), or while a node first said it seals: nothing is decided
        // under rules the plane can't hold.
        if crate::route::names_sealed()
            && let Some(why) = c.blocks_sealing()
        {
            tracing::error!(tenant, "{why}");
            anyhow::bail!("{why}");
        }
        for node in sealing_nodes(db, tenant).await? {
            if let Some(why) = c.blocks_sealing_on(&node) {
                tracing::error!(tenant, "{why}");
                anyhow::bail!("{why}");
            }
        }
        tracing::info!(tenant, "access policy (version 2) loaded");
        self.policy.write().await.insert(tenant.to_string(), (text, c.clone()));
        Ok(c)
    }

    /// Who belongs where, reloaded when it changed. Under [`consistently`], read once.
    pub async fn fleet(&self, db: &Db) -> anyhow::Result<Arc<Fleet>> {
        if let Ok(Some(f)) = ONE_VIEW.try_with(|v| v.fleet.lock().unwrap_or_else(|e| e.into_inner()).clone()) {
            return Ok(f);
        }
        let f = self.fleet_now(db).await?;
        let _ = ONE_VIEW.try_with(|v| *v.fleet.lock().unwrap_or_else(|e| e.into_inner()) = Some(f.clone()));
        Ok(f)
    }

    async fn fleet_now(&self, db: &Db) -> anyhow::Result<Arc<Fleet>> {
        let version = Fleet::version(db).await?;
        if let Some((v, f)) = &*self.fleet.read().await
            && *v == version
        {
            return Ok(f.clone());
        }
        let f = Arc::new(Fleet::load(db).await?);
        *self.fleet.write().await = Some((version, f.clone()));
        Ok(f)
    }
}

/// The policy a tenant without a version 2 policy decides people and its own things (services, pages, apps) with:
/// agents as `default: allow`, people their own things, Fleetlayer's default approvals.
fn builtin() -> Arc<Compiled> {
    static P: OnceLock<Arc<Compiled>> = OnceLock::new();
    P.get_or_init(|| Arc::new(Compiled::parse(crate::policy::BUILTIN).expect("the built-in policy compiles"))).clone()
}

/// The policy text that decides in a tenant, and whether it's the built-in default: the stored version 2 policy, else
/// the built-in default.
pub async fn effective(db: &Db, tenant: &str) -> anyhow::Result<(String, bool)> {
    Ok(match stored(db, tenant).await? {
        Some(t) => (t, false),
        None => (crate::policy::BUILTIN.to_string(), true),
    })
}

/// One tenant's say on a request.
struct Say {
    tenant: String,
    slug: String,
    allowed: bool,
    because: String,
    /// Refused by a rule that holds under every name a session goes by: a `deny` rule or a role window that's off.
    /// Not an `only` list or no rule allowing it: those are decided under the session's tab name.
    deny_rule: bool,
    /// The policy that decided, for its `justify:` and `ask:` rules.
    policy: Arc<Compiled>,
    /// It gives a sensitive tool to someone else's agent (sc-9039): only confirmed rules allow it, and an ask is strong.
    sensitive: Option<crate::sensitive::Hit>,
}

/// The outcome of a request, in every tenant that decides it.
pub struct Outcome {
    pub allowed: bool,
    /// The rules behind it.
    pub because: Vec<String>,
    /// The refusal to send back, when it isn't allowed.
    pub refusal: Option<RpcError>,
    /// The approval request it waits for, when that's why it isn't allowed.
    pub pending: Option<String>,
    /// Approvals `for: once` it relies on, left unspent for the caller to spend (`approvals::spend_all`) once the
    /// whole request has passed: a tool call through the MCP gate, whose other targets may still be refused.
    pub to_spend: Vec<String>,
}

/// A tool call through the MCP gate: what an approval `for: once` is bound to, and what the person sees when asked.
#[derive(Clone, Copy)]
pub struct CallContext<'a> {
    pub args_hash: &'a str,
    pub detail: Option<&'a str>,
    /// What the audit entry keeps besides the decision: a shared command's run (its program and typed arguments,
    /// files by name, size and hash, never contents). A tool call's arguments stay out of it (None).
    pub audit: Option<&'a str>,
    /// Ask the person even where the policy allows it without asking (`ToolCall::always_ask`): approved once, or for
    /// an `ask:` rule's hold when one matches. Not skipped in a role's window either.
    pub always_ask: bool,
    /// Approved once, even where an `ask:` rule would hold it for a while: with `always_ask`, every one is asked (a
    /// browser takeover, sc-9817); without it, an `ask:` rule's approval is for this call alone (a resume's `close`
    /// and `read`, never a standing right to them).
    pub once: bool,
    /// The person who decides a request this call files (`person:<handle>`): they approve it themselves, and the
    /// tenant's admins may only refuse it (a browser takeover, sc-10109). None: the tenant's admins decide it.
    pub owner: Option<&'a str>,
    /// Who waits for a request this call files (sc-12208): a run's or a tool call's nonce, or none for a call that
    /// doesn't wait.
    pub waiter: crate::approvals::Waiter<'a>,
}

/// Whether `who` may `verb` `target`, publishing refusals and audit matches. Err is the refusal to send back.
pub async fn check(app: &App, home: &str, who: &str, verb: &str, target: &str) -> Result<(), RpcError> {
    check_why(app, home, who, verb, target, None).await
}

/// [`check`], with the request's justification, which `justify:` rules can require; it goes in the audit log. `home`
/// is the tenant the request's data is kept in (the node's); it's decided in every tenant either side is a member of
/// (`docs/sso.md`).
pub async fn check_why(
    app: &App,
    home: &str,
    who: &str,
    verb: &str,
    target: &str,
    why: Option<&str>,
) -> Result<(), RpcError> {
    let names = session_names(app, home, target).await;
    // A session share is matched to the one session `target` reaches, though it's decided under its canonical name.
    let out = crate::shares::addressing(target, check_names(app, home, who, verb, &names, None, why)).await?;
    match out.refusal {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// [`check_why`], answering the ID of the session a session share opened it for, if one did: what the node should be
/// asked to act on, so it never acts on a newer session in the same tab.
pub async fn check_why_shared(
    app: &App,
    home: &str,
    who: &str,
    verb: &str,
    target: &str,
    why: Option<&str>,
) -> Result<Option<String>, RpcError> {
    let names = session_names(app, home, target).await;
    let out = crate::shares::addressing(target, check_names(app, home, who, verb, &names, None, why)).await?;
    if let Some(e) = out.refusal {
        return Err(e);
    }
    Ok(crate::shares::shared_session(app, home, &out.because).await)
}

/// Decide `who` doing `verb` to a session that goes by `names` (its canonical name first, as [`session_names`] answers):
/// every other name's `deny` rules are checked first (a deny under any name refuses, audited: a rule written for a
/// session's ID or an old tab name still holds), then the request is decided, approved and audited once, under its
/// canonical name, with `call` binding an approval to what's done and showing it. Allow rules and `only` lists are
/// written for the names people use, its tab name, so another name that no rule allows (its session ID) is never a
/// reason to refuse.
/// Whether it's a reply (the target messaged `who` within the reply window) is looked up under the canonical name too,
/// so a reply addressed to a session's ID passes when the session wrote under its tab name.
pub async fn check_names(
    app: &App,
    home: &str,
    who: &str,
    verb: &str,
    names: &[String],
    call: Option<CallContext<'_>>,
    why: Option<&str>,
) -> Result<Outcome, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let canonical = names.first().map(String::as_str).unwrap_or_default();
    let reply = crate::acl::replying(&app.db, home, who, canonical).await.map_err(RpcError::internal)?;
    // Decided in every tenant that decides any of its names: one that knows the session only by an old tab still
    // decides (its default, its only lists), not just its deny rules.
    let deciders = name_deciders(&fleet, home, who, names);
    let child = child_if_used(app, &deciders, Some(home), who, names).await;
    deny_under_names(app, &fleet, home, who, verb, names, (reply, child)).await?;
    decide_in(app, &fleet, &deciders, Some(home), (who, verb, canonical), why, (reply, child), call).await
}

/// Decide `who` answering the outside agent `target` (sc-12802): [`check_names`] with the answer counted as a reply,
/// which only the default permit for outside agents reads (`outside_reply`). The caller has checked the message it
/// answers (`crate::outside_agents::answer`). Forbids decide as for any message.
pub async fn check_outside_reply(app: &App, home: &str, who: &str, target: &str) -> Result<(), RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let names = vec![target.to_string()];
    let deciders = name_deciders(&fleet, home, who, &names);
    let out =
        decide_in(app, &fleet, &deciders, Some(home), (who, "message", target), None, (true, false), None).await?;
    match out.refusal {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// The tenants that decide `who` doing something to a session that goes by `names`: those of its canonical name, then
/// those of its other names (membership is recorded under a session's tab name).
pub(crate) fn name_deciders(fleet: &Fleet, home: &str, who: &str, names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for n in names {
        for t in fleet.deciders_from(Some(home), who, n) {
            if !out.contains(&t.id) {
                out.push(t.id.clone());
            }
        }
    }
    out
}

/// Refuse, audited, when a rule that holds under every name a session goes by refuses `who` doing `verb` to it under
/// one of its other names (`names` after the first): a `deny` rule or a role window that's off. Allow rules and only
/// lists are left to the decision under its canonical name.
/// Whether a `deny` rule refuses `who` doing `verb` to the session `target` under any of the names it goes by (its
/// ID, an old tab), as [`check_names`] checks before deciding: recorded like any refusal.
pub async fn denied_under_any_name(app: &App, home: &str, who: &str, verb: &str, target: &str) -> bool {
    let names = session_names(app, home, target).await;
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return true };
    deny_under_names(app, &fleet, home, who, verb, &names, (false, false)).await.is_err()
}

async fn deny_under_names(
    app: &App,
    fleet: &Fleet,
    home: &str,
    who: &str,
    verb: &str,
    names: &[String],
    (reply, child): (bool, bool),
) -> Result<(), RpcError> {
    let canonical = names.first().map(String::as_str).unwrap_or_default();
    let deciders = name_deciders(fleet, home, who, names);
    for alias in names.iter().skip(1) {
        for tenant in &deciders {
            let Some((say, _)) = say_in(app, fleet, tenant, Some(home), (who, verb, alias), reply, child).await? else {
                continue;
            };
            if !say.allowed && say.deny_rule {
                let e = crate::audit::Entry {
                    decision: "denied".into(),
                    subject: who.into(),
                    verb: verb.into(),
                    target: canonical.into(),
                    reason: format!("as {alias}: {}", say.because),
                };
                app.audit.record(&app.db, tenant, e).await.map_err(|err| {
                    tracing::error!("the audit log can't be written, so refusing {who} {verb} {canonical}: {err}");
                    RpcError::refused("the control plane's audit log can't be written now, so nothing is allowed")
                })?;
                crate::route::denied(app, home, who, canonical, verb).await;
                return Err(RpcError::refused(refusal(who, verb, canonical, &format!("as {alias}: {}", say.because))));
            }
        }
    }
    Ok(())
}

/// A refusal as its caller reads it. An agent gets the policy's words (who, verb, target, the rule) and is told to
/// report it to its person. A person (the phone app, the dashboard) gets a plain sentence from the copy deck and where
/// to ask; why the policy said no is in the audit log and `acl explain`, for the admins (sc-10139).
fn refusal(who: &str, verb: &str, target: &str, because: &str) -> String {
    use fleetlayer_protocol::copy::refusal;
    if who.starts_with("person:") {
        format!("{} {}", refusal::you_cant(plain_verb(verb), &plain_target(target)), refusal::ASK_ADMINS)
    } else {
        format!(
            "{who} may not {verb} {target} (access control: {because}). If this stops you doing your job, report it to \
             your person"
        )
    }
}

/// What a policy verb means to a person, as "You can't …" goes on (the copy deck's `[refusal.verb]`).
pub(crate) fn plain_verb(verb: &str) -> &str {
    use fleetlayer_protocol::copy::refusal::verb as v;
    match verb {
        "read" => v::READ,
        "attach" => v::ATTACH,
        "start" => v::START,
        "answer" => v::ANSWER,
        "interrupt" => v::INTERRUPT,
        "close" => v::CLOSE,
        "command" => v::COMMAND,
        "message" => v::MESSAGE,
        "sign_in" => v::SIGN_IN,
        "admin" => v::ADMIN,
        "write" => v::WRITE,
        "put_secret" => v::PUT_SECRET,
        "spend" => v::SPEND,
        "share" => v::SHARE,
        "email" => v::EMAIL,
        "use_tool" => v::USE_TOOL,
        "call" => v::CALL,
        "run" => v::RUN,
        "connect" => v::CONNECT,
        "subscribe" => v::SUBSCRIBE,
        "publish" => v::PUBLISH,
        other => other,
    }
}

/// A policy target in a person's words: `app@laptop` is "app on laptop", `-@laptop` "laptop", `service:pages`
/// "pages" (fleetlayer_protocol::plain for anything with a computer).
pub(crate) fn plain_target(target: &str) -> String {
    match target.split_once(':') {
        Some((_, name)) if !target.contains('@') => fleetlayer_protocol::plain::one_line(name),
        _ => fleetlayer_protocol::plain::principal(target),
    }
}

/// [`deny_under_names`] for the session `target`, without asking anything: what [`crate::route::check_bound`] and
/// other callers that decide the canonical name themselves check first.
pub async fn check_other_names(app: &App, home: &str, who: &str, verb: &str, names: &[String]) -> Result<(), RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let canonical = names.first().map(String::as_str).unwrap_or_default();
    let reply = crate::acl::replying(&app.db, home, who, canonical).await.map_err(RpcError::internal)?;
    let child = child_if_used(app, &name_deciders(&fleet, home, who, names), Some(home), who, names).await;
    deny_under_names(app, &fleet, home, who, verb, names, (reply, child)).await
}

/// Whether `who` may `verb` (`read` or `message`) a session that goes by `names` (canonical first), quietly: nothing
/// asked, recorded or published. No deny rule refuses it under any of its names, and it's allowed under its canonical
/// name, as [`may_read`] decides one name for reading.
pub async fn may_names(app: &App, home: &str, who: &str, verb: &str, names: &[String], reply: bool) -> bool {
    let Some(canonical) = names.first() else { return false };
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return false };
    // The canonical name, decided in every tenant that decides any of its names (one that knows the session only by an
    // old tab still decides), as `check_names` does.
    let deciders = name_deciders(&fleet, home, who, names);
    if deciders.is_empty() {
        return false;
    }
    let child = child_if_used(app, &deciders, Some(home), who, names).await;
    for id in &deciders {
        let Some(tenant) = fleet.tenant(id) else { return false };
        let allowed = match verb {
            "message" => message_allowed_in(app, &fleet, tenant, home, who, canonical, (reply, child)).await,
            _ => read_allowed_in(app, &fleet, tenant, home, (who, canonical), child, Some(names)).await,
        };
        if !allowed {
            return false;
        }
    }
    for alias in names.iter().skip(1) {
        for tenant in &deciders {
            match say_in(app, &fleet, tenant, Some(home), (who, verb, alias), reply, child).await {
                Ok(Some((say, _))) if !say.allowed && say.deny_rule => return false,
                Err(_) => return false,
                _ => {}
            }
        }
    }
    true
}

/// Every name the session `target` (`<name>@<node>`) goes by, its canonical one first: `<tab>@<node>` when it has a
/// tab, then `<session id>@<node>` (for a tab name, every session that ran under it). Anything that isn't one of a
/// node's sessions (`-@<node>`, `tool:…`, a service, a person, a session the node hasn't reported) is just itself.
///
/// The node is `tenant`'s (node names are unique only within a tenant, and a target is routed within the tenant of
/// whoever addresses it), so another tenant's node of the same name never adds a name.
pub async fn session_names(app: &App, tenant: &str, target: &str) -> Vec<String> {
    let only = || vec![target.to_string()];
    let Some((name, node)) = target.rsplit_once('@') else { return only() };
    if name.is_empty() || name == "-" || name.contains(':') {
        return only();
    }
    let Ok(sessions) = node_sessions(&app.db, tenant, node).await else { return only() };
    let mut tabs: Vec<String> = vec![];
    let mut ids: Vec<String> = vec![];
    // A name that is one session's ID and another's tab is the session with that ID.
    let by_id = sessions.iter().any(|s| s["sessionId"].as_str() == Some(name));
    for s in sessions.iter() {
        let id = s["sessionId"].as_str().unwrap_or_default();
        let tab = s["meta"]["tab"].as_str().filter(|t| !t.is_empty());
        if id == name || (!by_id && tab == Some(name)) {
            if let Some(t) = tab
                && !tabs.iter().any(|x| x == t)
            {
                tabs.push(t.to_string());
            }
            if !id.is_empty() && !ids.iter().any(|x| x == id) {
                ids.push(id.to_string());
            }
        }
    }
    // A tab name no session has now: the sessions that had it, so their ID and current tab are checked too (a deny
    // written for those still holds), and the decision is made under the name each goes by now.
    if ids.is_empty() {
        for id in crate::db::sessions_named(&app.db, tenant, node, name).await.unwrap_or_default() {
            if !ids.contains(&id) {
                // The tab it goes by now comes first: the name rules are written for.
                let now = sessions.iter().find(|s| s["sessionId"].as_str() == Some(id.as_str()));
                if let Some(t) = now.and_then(|s| s["meta"]["tab"].as_str()).filter(|t| !t.is_empty())
                    && !tabs.iter().any(|x| x == t)
                {
                    tabs.push(t.to_string());
                }
                ids.push(id);
            }
        }
    }
    // An ended session, or one that has had other tabs: every tab name it went by is recorded, newest first.
    for id in ids.clone().iter().chain(std::iter::once(&name.to_string())) {
        for t in recorded_tabs(&app.db, tenant, node, id).await.unwrap_or_default() {
            if !tabs.contains(&t) {
                tabs.push(t);
            }
            if !ids.contains(id) && id == name {
                ids.push(id.clone());
            }
        }
    }
    if tabs.is_empty() && ids.is_empty() {
        return only();
    }
    let mut out: Vec<String> = tabs.iter().chain(ids.iter()).map(|n| format!("{n}@{node}")).collect();
    // The name asked for is checked too, even when it's neither (it can't be, but cheaply sure).
    if !out.iter().any(|n| n == target) {
        out.push(target.to_string());
    }
    out
}

/// One tool call through the MCP gate (`link/tool_call`, verb `call`) or one run of a shared command
/// (`link/command_call`, verb `run`) on `target`, decided, audited and filed for approval like any request, with the
/// arguments hash and detail for an `ask:` rule.
pub async fn check_call(
    app: &App,
    home: &str,
    who: &str,
    verb: &str,
    target: &str,
    call: CallContext<'_>,
    why: Option<&str>,
) -> Result<Outcome, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let deciders: Vec<String> = fleet.deciders_from(Some(home), who, target).iter().map(|t| t.id.clone()).collect();
    decide_in(app, &fleet, &deciders, Some(home), (who, verb, target), why, (false, false), Some(call)).await
}

/// A service asking about a person or agent in one tenant (`link/access_check`, `docs/sso.md`): answered only if the
/// asking node's `-@<node>` is a member of that tenant, and only about what belongs to a tenant (services, pages,
/// apps). Decided and audited like any other request; a refusal is an answer, not an error.
pub async fn access_check(
    app: &App,
    node: &str,
    req: &fleetlayer_protocol::link::AccessCheck,
) -> Result<fleetlayer_protocol::link::AccessDecision, RpcError> {
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let not_member = || RpcError::refused(format!("node {node} isn't a member of tenant {}", req.tenant));
    let tenant = fleet.tenant(&req.tenant).ok_or_else(not_member)?;
    if !tenant.is_member(&fleet, &format!("-@{node}")) {
        return Err(not_member());
    }
    // A node files requests only in its own name: about an agent on another node it may only look.
    if crate::directory::is_agent_side(&req.who) && req.who.rsplit_once('@').map(|(_, n)| n) != Some(node) && !req.peek
    {
        return Err(RpcError::refused(format!(
            "node {node} may ask about {} only with peek: approval requests are filed only by the node they're for",
            req.who
        )));
    }
    // Nor in a service's: a service sends as itself with its own token, so a node may only look at what it may do
    // (no audit entry or approval request filed in the service's name).
    if req.who.starts_with("service:") && !req.peek {
        return Err(RpcError::refused(format!(
            "node {node} may ask about {} only with peek: a service's requests are its own to file",
            req.who
        )));
    }
    check_as(app, &fleet, tenant, req).await
}

/// The handle of a member of `tenant` named by their ID or as `person:<handle>`.
fn person_handle(tenant: &crate::directory::Tenant, who: &str) -> Option<String> {
    if let Some(h) = tenant.handles.get(who) {
        return Some(h.clone());
    }
    let h = who.strip_prefix("person:")?;
    tenant.handles.values().any(|x| x == h).then(|| h.to_string())
}

/// [`access_check`] once the asker may ask about the tenant: the sign-in service (`signin.rs`), or a member node.
pub async fn check_as(
    app: &App,
    fleet: &Fleet,
    tenant: &crate::directory::Tenant,
    req: &fleetlayer_protocol::link::AccessCheck,
) -> Result<fleetlayer_protocol::link::AccessDecision, RpcError> {
    // One question about a session, only looked at: may this person attach to it (and so say something in it)? A
    // page's chat asks it before showing a person the chat; saying anything is checked again when it's said.
    if req.can == "attach" && crate::directory::is_agent_side(&req.to) && !req.to.contains(':') {
        let Some(h) = tenant.handles.get(&req.who) else {
            return Err(RpcError::invalid_params("only a person's attach on a session can be asked about"));
        };
        if !req.peek {
            return Err(RpcError::invalid_params("attach on a session is only looked at: send peek"));
        }
        // Only yes or no: no approval request IDs, and no renewal of an approval in use (looking isn't using).
        let allowed =
            matches!(dry(app, &tenant.id, &format!("person:{h}"), "attach", &req.to).await, Dry::Allowed { .. });
        let reason = if allowed { "allowed" } else { "not allowed" };
        return Ok(fleetlayer_protocol::link::AccessDecision { allowed, reason: reason.into(), ..Default::default() });
    }
    // A person's read or close of a session (or a node's own `-@<node>`), only looked at: the leases plugin asks it
    // before showing a person what a lease claims, or ending it for them (sc-10266). The person is named by their ID or
    // as `person:<handle>`.
    if matches!(req.can.as_str(), "read" | "close")
        && crate::directory::is_agent_side(&req.to)
        && !req.to.contains(':')
        && let Some(h) = person_handle(tenant, &req.who)
    {
        if !req.peek {
            return Err(RpcError::invalid_params(format!(
                "a person's {} on a session is only looked at: send peek",
                req.can
            )));
        }
        let who = format!("person:{h}");
        // A share opens a say or a read, never the session's end.
        let d = if req.can == "close" {
            crate::shares::without(dry(app, &tenant.id, &who, &req.can, &req.to)).await
        } else {
            dry(app, &tenant.id, &who, &req.can, &req.to).await
        };
        let allowed = matches!(d, Dry::Allowed { .. });
        let reason = if allowed { "allowed" } else { "not allowed" };
        return Ok(fleetlayer_protocol::link::AccessDecision { allowed, reason: reason.into(), ..Default::default() });
    }
    // And one about another agent's session, only looked at: may this agent read it? The leases plugin asks it before
    // showing an agent what another person's lease claims (sc-10309).
    if req.can == "read"
        && crate::directory::is_agent_side(&req.to)
        && !req.to.contains(':')
        && crate::directory::is_agent_side(&req.who)
        && !req.who.contains(':')
    {
        if !req.peek {
            return Err(RpcError::invalid_params("read on a session is only looked at: send peek"));
        }
        let allowed = matches!(dry(app, &tenant.id, &req.who, "read", &req.to).await, Dry::Allowed { .. });
        let reason = if allowed { "allowed" } else { "not allowed" };
        return Ok(fleetlayer_protocol::link::AccessDecision { allowed, reason: reason.into(), ..Default::default() });
    }
    if !crate::directory::is_tenant_thing(&req.to) || req.to.starts_with("person:") {
        return Err(RpcError::invalid_params(format!(
            "{} isn't something a tenant owns: ask about service:…, page:… or app:…",
            req.to
        )));
    }
    if !crate::policy::VERBS.contains(&req.can.as_str()) {
        return Err(RpcError::invalid_params(format!("unknown verb {}", req.can)));
    }
    // `connect` is only for internet hosts, and hosts take only `connect`.
    let host = req.to.strip_prefix("host:");
    if (req.can == "connect") != host.is_some() {
        return Err(RpcError::invalid_params(format!(
            "{} {}: connect goes with host:<name>[:<port>]",
            req.can, req.to
        )));
    }
    if let Some(h) = host
        && !crate::policy::valid_host_target(h)
    {
        return Err(RpcError::invalid_params(format!("{} isn't host:<name>[:<port>]", req.to)));
    }
    if let Some(w) = &req.why {
        crate::policy::check_justification(w).map_err(RpcError::invalid_params)?;
    }
    // A person may be named by their ID (the sign-in's `sub`) or as `person:<handle>`.
    let who = match tenant.handles.get(&req.who) {
        Some(h) => format!("person:{h}"),
        None if req.who.starts_with("p_") => "person:?".into(),
        None => req.who.clone(),
    };
    if req.peek {
        return Ok(peek(app, &tenant.id, &who, &req.can, &req.to).await);
    }
    let tenants = [tenant.id.clone()];
    let out =
        decide_in(app, fleet, &tenants, None, (&who, &req.can, &req.to), req.why.as_deref(), (false, false), None)
            .await?;
    let reason = match &out.refusal {
        Some(e) => e.message.clone(),
        None => out.because.join(", "),
    };
    Ok(fleetlayer_protocol::link::AccessDecision {
        allowed: out.allowed,
        rules: out.because,
        reason,
        pending: out.pending,
        ..Default::default()
    })
}

/// A source node asking about a bundle it would send (`sync:<bundle>@<target>`, verb `sync`) before it does the work,
/// so the person approves the sensitive part first with a reason they can read: the cookies plugin asks about
/// `sync:cookies-from-browser/<set>@<target>` before reading the browser. Only in the node's own name (`-@<node>`).
/// Decided, approved and audited exactly as the bundle's delivery would be (`check_why`); with `peek`, only looked
/// at, and an approval `for: once` is left for the request that uses it.
pub async fn sync_check(
    app: &App,
    home: &str,
    node: &str,
    req: &fleetlayer_protocol::link::AccessCheck,
) -> Result<fleetlayer_protocol::link::AccessDecision, RpcError> {
    let bundle_ok = req.to.strip_prefix("sync:").and_then(|t| t.rsplit_once('@')).is_some_and(|(b, n)| {
        !b.is_empty() && !n.is_empty() && b.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
    });
    if req.can != "sync" || !bundle_ok {
        return Err(RpcError::invalid_params(format!("{} {}: sync goes with sync:<bundle>@<node>", req.can, req.to)));
    }
    if req.who != format!("-@{node}") {
        return Err(RpcError::refused(format!(
            "node {node} may ask about sending a bundle only in its own name (-@{node}), not as {}",
            req.who
        )));
    }
    if let Some(w) = &req.why {
        crate::policy::check_justification(w).map_err(RpcError::invalid_params)?;
    }
    if req.peek {
        return Ok(peek(app, home, &req.who, "sync", &req.to).await);
    }
    Ok(match check_why(app, home, &req.who, "sync", &req.to, req.why.as_deref()).await {
        Ok(()) => {
            fleetlayer_protocol::link::AccessDecision { allowed: true, reason: "allowed".into(), ..Default::default() }
        }
        // Not allowed: the request it's waiting on, or the one the person refused, as fields beside the words.
        Err(e) => {
            let (pending, refused) = match dry(app, home, &req.who, "sync", &req.to).await {
                Dry::Ask { pending: Some(id), .. } => (Some(id), None),
                Dry::Refused { request, .. } => (None, Some(request)),
                _ => (None, None),
            };
            fleetlayer_protocol::link::AccessDecision { reason: e.message, pending, refused, ..Default::default() }
        }
    })
}

/// An access check that only looks: the decision without an audit entry, an event or a new approval request. An
/// approval in use is renewed, as a real use would (the egress proxy checking a host it lets through).
async fn peek(
    app: &App,
    tenant: &str,
    who: &str,
    verb: &str,
    target: &str,
) -> fleetlayer_protocol::link::AccessDecision {
    let no = |reason: String| fleetlayer_protocol::link::AccessDecision { reason, ..Default::default() };
    match dry(app, tenant, who, verb, target).await {
        Dry::Allowed { .. } => {
            let held = crate::policy::approval_target(target);
            if let Ok(crate::approvals::Peek::Approved { .. }) =
                crate::approvals::peek(&app.db, tenant, who, verb, &held, false).await
            {
                // Approved: this check is a use, so it renews (it never files: there's an approval). It never spends
                // an approval `for: once`: looking isn't using, and the request that follows spends it.
                let _ = crate::approvals::check_spending(
                    app,
                    tenant,
                    who,
                    verb,
                    &held,
                    0,
                    None,
                    false,
                    crate::approvals::Filing::default(),
                )
                .await;
            }
            fleetlayer_protocol::link::AccessDecision { allowed: true, reason: "allowed".into(), ..Default::default() }
        }
        Dry::Ask { pending: Some(id), .. } => fleetlayer_protocol::link::AccessDecision {
            pending: Some(id.clone()),
            ..no(crate::approvals::waiting(app, tenant, &id).await)
        },
        Dry::Ask { pending: None, .. } => fleetlayer_protocol::link::AccessDecision {
            not_asked: true,
            ..no(format!("not asked yet: {who}'s own node files the request"))
        },
        Dry::Refused { request, .. } => fleetlayer_protocol::link::AccessDecision {
            refused: Some(request.clone()),
            ..no(format!("the person refused request {request}"))
        },
        Dry::Denied => no("refused by the access policy".into()),
    }
}

/// Decide a request in `tenants`: allowed only if every one allows it, each recording its own say in its audit log.
/// `home` is where a refusal is published as `access.denied` (None: not published, for a service's checks).
async fn decide_in(
    app: &App,
    fleet: &Fleet,
    tenants: &[String],
    home: Option<&str>,
    (who, verb, target): (&str, &str, &str),
    why: Option<&str>,
    (reply, child): (bool, bool),
    call: Option<CallContext<'_>>,
) -> Result<Outcome, RpcError> {
    let audited = call.and_then(|c| c.audit);
    let entry = |decision: &str, reason: String| crate::audit::Entry {
        decision: decision.into(),
        subject: who.into(),
        verb: verb.into(),
        target: target.into(),
        reason: match audited {
            Some(d) => format!("{reason}; {d}"),
            None => reason,
        },
    };
    // Fail closed: nothing goes ahead without its entry in the audit log.
    let record = |tenant: String, e: crate::audit::Entry| async move {
        app.audit.record(&app.db, &tenant, e).await.map_err(|err| {
            tracing::error!("the audit log can't be written, so refusing {who} {verb} {target}: {err}");
            RpcError::refused("the control plane's audit log can't be written now, so nothing is allowed")
        })
    };
    if tenants.is_empty() {
        // An outside agent is never a member: say what refused it, for whoever reads the audit log.
        let outside = home.is_some_and(|h| fleet.tenant(h).is_some_and(|t| t.outside_agent(who).is_some()));
        let because = if outside {
            format!(
                "{target} isn't a member of any tenant, and {who} is an outside agent, which reaches only its own \
                 tenant's sessions"
            )
        } else {
            format!("neither {who} nor {target} is a member of any tenant")
        };
        if let Some(h) = home {
            record(h.to_string(), entry("denied", because.clone())).await?;
            crate::route::denied(app, h, who, target, verb).await;
        }
        return Ok(Outcome {
            allowed: false,
            because: vec![because.clone()],
            refusal: Some(RpcError::refused(format!(
                "{who} may not {verb} {target}: {because}. A tenant's admin admits agents with `fleetlayer admin \
                 agent admit`"
            ))),
            pending: None,
            to_spend: vec![],
        });
    }
    // Each tenant's say, from its rules alone.
    let mut says = vec![];
    for id in tenants {
        let Some((say, would_deny)) = say_in(app, fleet, id, home, (who, verb, target), reply, child).await? else {
            continue;
        };
        if say.allowed && !would_deny.is_empty() {
            audit(app, home.unwrap_or(id), who, verb, target, &would_deny).await;
        }
        says.push(say);
    }
    let named = |s: &Say| {
        // Name the tenant only to its own members, and only when more than one decides.
        if says.len() > 1 && fleet.tenant(&s.tenant).is_some_and(|t| t.is_member(fleet, who)) {
            format!("{} in {}", s.because, s.slug)
        } else {
            s.because.clone()
        }
    };
    if let Some(no) = says.iter().find(|s| !s.allowed) {
        // Recorded where it was refused; the other tenants never saw it go ahead.
        for s in says.iter().filter(|s| !s.allowed) {
            record(s.tenant.clone(), entry("denied", s.because.clone())).await?;
        }
        if let Some(h) = home {
            crate::route::denied(app, h, who, target, verb).await;
        }
        let because = named(no);
        return Ok(Outcome {
            allowed: false,
            because: vec![because.clone()],
            refusal: Some(RpcError::refused(refusal(who, verb, target, &because))),
            pending: None,
            to_spend: vec![],
        });
    }
    // Allowed by every tenant's rules: then any tenant's `justify:` and `ask:`.
    let mut no_reason: Option<String> = None;
    for s in &says {
        if no_reason.is_none()
            && let Some(t) = fleet.tenant(&s.tenant)
            && s.policy.needs_justification_in(
                Some(Scope { child, ..Scope::from_home(fleet, t, home) }),
                who,
                verb,
                target,
            )
        {
            no_reason = match why {
                None => Some("its access rules need a reason: give one with --why \"…\" (one line)".into()),
                Some(w) => crate::policy::check_justification(w).err(),
            };
        }
    }
    let mut waiting: Vec<(String, String)> = vec![];
    let mut pending: Option<String> = None;
    let mut to_spend: Vec<String> = vec![];
    // A tool call too long to show the person whole can't be put to them: they'd approve what they didn't see.
    let mut unshowable = false;
    if no_reason.is_none() {
        let forced = call.is_some_and(|c| c.always_ask);
        for s in &says {
            let Some(t) = fleet.tenant(&s.tenant) else { continue };
            let scope = Scope { child, ..Scope::from_home(fleet, t, home) };
            let asked = s.policy.ask_for_in(Some(scope), who, verb, target);
            let once = call.is_some_and(|c| c.once);
            let mut hold = match (asked, forced) {
                (Some(_), _) if once => crate::policy::ONCE,
                (Some(h), _) => h,
                (None, true) => crate::policy::ONCE,
                (None, false) => continue,
            };
            // An open role window skips asking, but never a sensitive tool's strong request (sc-9039).
            if !forced && s.sensitive.is_none() && in_window(app, &s.tenant, &s.policy, who).await? {
                continue;
            }
            // A sensitive tool for someone else's agent: a strong request with the warning, held at most a day.
            let sensitive = s.sensitive.as_ref();
            if sensitive.is_some() {
                hold = crate::sensitive::hold(hold);
            }
            // A message to another node, asked once per pair of nodes (sc-11020): never for a reply or a child's word
            // to its parent, both as the plane recorded them; keyed by the two nodes, with the scope of an Allow shown.
            let asked = crate::pair_asks::held(app, &s.tenant, (&s.policy, scope), (who, verb, target), reply || child);
            let Some((subject, mut held, per_pair)) = asked.await.map_err(RpcError::internal)? else { continue };
            let pair_detail = per_pair.then(|| crate::pair_asks::detail(who, target, hold));
            // `for: once` on a tool call: approved for exactly these arguments. A start is always approved for exactly
            // what it starts (its folder, model, prompt...), however long the approval holds, and so is a call that
            // always asks: a request and a hold are for its arguments alone, never shared with a call that differs.
            if let Some(c) = call
                && (hold == crate::policy::ONCE || verb == "start" || forced)
            {
                held = format!("{held}#{}", c.args_hash);
            }
            // What the person sees: the tool call, or the agent's reason. Both are written by the agent.
            let (status, spend) = if call.is_some_and(|c| c.detail.is_none()) {
                unshowable = true;
                continue;
            } else {
                let detail = call.and_then(|c| c.detail).or(pair_detail.as_deref()).or(why);
                // Who decides it: whoever owns what it's about, or the asking agent's owner (sc-10116).
                let goes_to = s.policy.approvers_in(Some(scope), (who, verb, target), sensitive.is_some());
                let (shown, filing) = match sensitive {
                    // Fleetlayer's words in the detail; the agent's apart, in `agentDetail`.
                    Some(h) => (
                        Some(crate::sensitive::detail(&h.warning, (who, verb, target), hold)),
                        crate::approvals::Filing {
                            strong: true,
                            detail_by: Some("fleetlayer"),
                            owner: Some(&h.owner),
                            agent_detail: detail,
                            goes_to: goes_to.as_deref(),
                            waiter: call.map_or_else(Default::default, |c| c.waiter),
                            own_detail: false,
                        },
                    ),
                    None => {
                        // A browser takeover's owner is the person taking over, who alone decides it (sc-10109).
                        let owner = call.and_then(|c| c.owner);
                        let goes_to = owner.or(goes_to.as_deref());
                        let waiter = call.map_or_else(Default::default, |c| c.waiter);
                        let filing =
                            crate::approvals::Filing { strong: forced, owner, goes_to, waiter, ..Default::default() };
                        (detail.map(str::to_string), filing)
                    }
                };
                // A tool call spends its approval only once all its targets pass (`link::tool_call`).
                crate::approvals::check_spending(
                    app,
                    &s.tenant,
                    &subject,
                    verb,
                    &held,
                    hold,
                    shown.as_deref(),
                    call.is_none(),
                    filing,
                )
                .await
                .map_err(RpcError::internal)?
            };
            to_spend.extend(spend);
            match status {
                crate::approvals::Status::Approved => {}
                crate::approvals::Status::Pending(id) => {
                    pending.get_or_insert(id.clone());
                    let says = crate::approvals::waiting(app, &s.tenant, &id).await;
                    waiting.push((s.tenant.clone(), says))
                }
                crate::approvals::Status::Denied(id) => {
                    waiting.push((s.tenant.clone(), format!("the person refused request {id}")))
                }
                crate::approvals::Status::Refused(why) => {
                    no_reason.get_or_insert(why);
                }
            }
        }
    }
    for s in &says {
        let wait = waiting.iter().find(|(t, _)| *t == s.tenant).map(|(_, w)| w.clone());
        let (decision, reason) = match (&no_reason, wait, why) {
            (None, _, _) if unshowable => ("denied", "too long to show the person for approval".to_string()),
            (Some(r), _, _) => ("denied", r.clone()),
            (None, Some(w), _) => ("asked", w),
            (None, None, Some(w)) => ("allowed", format!("{}; why: {w}", s.because)),
            (None, None, None) => ("allowed", s.because.clone()),
        };
        record(s.tenant.clone(), entry(decision, reason)).await?;
    }
    let because: Vec<String> = says.iter().map(named).collect();
    if let Some(r) = no_reason {
        return Ok(Outcome {
            allowed: false,
            because,
            refusal: Some(RpcError::refused(format!("{who} may {verb} {target} only with a reason: {r}"))),
            pending: None,
            to_spend: vec![],
        });
    }
    if unshowable {
        return Ok(Outcome {
            allowed: false,
            because,
            refusal: Some(RpcError::refused(format!(
                "{who} needs its person's approval to {verb} {target}, and this call is too long to show them whole, \
                 so it wasn't put to them. Make smaller calls (fewer at once, shorter arguments)"
            ))),
            pending: None,
            to_spend: vec![],
        });
    }
    if let Some((_, w)) = waiting.first() {
        return Ok(Outcome {
            allowed: false,
            because,
            refusal: Some(RpcError::refused(format!(
                "{who} needs its person's approval to {verb} {target}: {w}. Try again once they've approved it"
            ))),
            pending,
            to_spend: vec![],
        });
    }
    Ok(Outcome { allowed: true, because, refusal: None, pending: None, to_spend })
}

tokio::task_local! {
    /// The session making the request being decided, as its node vouched for it: (`<name>@<node>`, `<id>@<node>`).
    static CALLER: (String, String);
}

/// Run `f` knowing the requesting session's ID (`caller` on `node`, its node vouching for `id`): `children` then asks
/// whether that very session started the target, even when another session shares its tab ([`child_fact`]).
///
/// Boxed: the link's request handler holds one of these per kind of request, and an unboxed request future in each
/// would grow every request's stack (deciding a policy needs stack of its own).
pub fn as_caller<'a, T: 'a>(
    caller: &str,
    node: &str,
    id: Option<&str>,
    f: impl std::future::Future<Output = T> + Send + 'a,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>> {
    let id = id.filter(|i| !i.is_empty() && i.len() <= 100 && *i != "-" && !i.contains(['@', ':']));
    match id {
        Some(id) if !caller.is_empty() && caller != "-" && !caller.contains(':') => {
            Box::pin(CALLER.scope((format!("{caller}@{node}"), format!("{id}@{node}")), f))
        }
        _ => Box::pin(f),
    }
}

/// The ID of `who` when it's the requesting session ([`as_caller`]).
fn vouched_id(who: &str) -> Option<String> {
    CALLER.try_with(|(name, id)| (name == who).then(|| id.clone())).ok().flatten()
}

/// Whether every session a request reaches is one `who` started, for `children` in `to` ([`Scope::child`]): `names`
/// is what the request's target resolved to ([`session_names`]), in `home`, the tenant the sessions are kept in. Only
/// the concrete sessions count, each by its own newest start, recorded under its session ID: a tab name never makes
/// anything a child (a new session in an old tab doesn't make its starter the parent of the tab's earlier sessions),
/// a start whose session ID isn't known yet matches nothing, and an ended child still counts (its record stays).
pub async fn child_fact(app: &App, home: &str, who: &str, names: &[String]) -> bool {
    let mut ids: Vec<(String, String)> = vec![];
    let mut listed: HashMap<String, Vec<serde_json::Value>> = HashMap::new();
    for n in names {
        let Some((name, node)) = n.rsplit_once('@') else { continue };
        if name.is_empty() || name == "-" || name.contains(':') {
            continue;
        }
        if !listed.contains_key(node) {
            let now = crate::db::node_sessions(&app.db, home, node).await.unwrap_or_default();
            listed.insert(node.to_string(), now);
        }
        // A session ID: listed under it now, or recorded under it (an ended session, or one that had other tabs).
        let is_id = listed[node].iter().any(|s| s["sessionId"].as_str() == Some(name))
            || !crate::db::recorded_tabs(&app.db, home, node, name).await.unwrap_or_default().is_empty();
        if is_id && !ids.iter().any(|(i, d)| i == name && d == node) {
            ids.push((name.to_string(), node.to_string()));
        }
    }
    if ids.is_empty() {
        return false;
    }
    // Parents are kept by session ID: `who` is its starter only as the session it is now, never as a fresh session
    // that took its tab. A start recorded before IDs were kept still names the tab.
    let who_key = match vouched_id(who) {
        Some(id) => Some(id),
        None => crate::db::session_subject(&app.db, home, who).await,
    };
    for (id, node) in &ids {
        let parent = crate::parents::started_by_id(app, home, node, id).await;
        if parent.as_deref() != Some(who) && (who_key.is_none() || parent != who_key) {
            return false;
        }
    }
    true
}

/// [`child_fact`], worked out only when one of `tenants`' policies has a rule about `children`.
pub(crate) async fn child_if_used(
    app: &App,
    tenants: &[String],
    home: Option<&str>,
    who: &str,
    names: &[String],
) -> bool {
    let Some(home) = home else { return false };
    let mut used = false;
    for t in tenants {
        if app.authz.policy(&app.db, t).await.is_ok_and(|p| p.uses_children()) {
            used = true;
            break;
        }
    }
    used && child_fact(app, home, who, names).await
}

/// [`child_if_used`] for a target not yet resolved to its names.
async fn child_of_target(app: &App, deciders: &[&Tenant], home: &str, who: &str, target: &str) -> bool {
    let ids: Vec<String> = deciders.iter().map(|t| t.id.clone()).collect();
    let mut used = false;
    for t in &ids {
        if app.authz.policy(&app.db, t).await.is_ok_and(|p| p.uses_children()) {
            used = true;
            break;
        }
    }
    used && child_fact(app, home, who, &session_names(app, home, target).await).await
}

/// One tenant's say on a request, from its rules alone, with the audit rules that would have refused it. No side
/// effects: [`decide_in`] records and publishes, [`dry`] doesn't.
async fn say_in(
    app: &App,
    fleet: &Fleet,
    id: &str,
    home: Option<&str>,
    (who, verb, target): (&str, &str, &str),
    reply: bool,
    child: bool,
) -> Result<Option<(Say, Vec<String>)>, RpcError> {
    let Some(tenant) = fleet.tenant(id) else { return Ok(None) };
    let p = app.authz.policy(&app.db, id).await.map_err(RpcError::internal)?;
    let scope = Scope { child, ..Scope::from_home(fleet, tenant, home) };
    // A sensitive tool given to someone else's agent: only confirmed rules allow it (sc-9039).
    let sensitive = crate::sensitive::hit(app, &p, scope, (who, verb, target)).await;
    let scope = Scope { sensitive: sensitive.is_some(), ..scope };
    if let Some(because) = window_off(app, id, &p, who, target).await? {
        let say = Say {
            tenant: id.to_string(),
            slug: tenant.slug.clone(),
            allowed: false,
            because,
            deny_rule: true,
            policy: p,
            sensitive,
        };
        return Ok(Some((say, vec![])));
    }
    let mut d = p.decide_in(Some(scope), who, verb, target, reply).map_err(RpcError::internal)?;
    // Left out of the default only for being a sensitive tool: an `ask:` rule that covers it puts it to the
    // person, always as a strong approval (sc-9039). With `ask: []`, it takes a confirmed rule.
    if d.left_out && p.ask_for_in(Some(scope), who, verb, target).is_some() {
        d.allowed = true;
        d.because = vec!["default, once the person approves this sensitive tool (strong approval)".into()];
    }
    // Nothing decides it: a share may open it (a person's read of one page), never past a rule.
    if d.unmatched
        && let Some(why) = crate::shares::opens(app, scope, (who, verb, target)).await.map_err(RpcError::internal)?
    {
        d.allowed = true;
        d.because = vec![why];
    }
    let mut because = d.because.join(", ");
    // Inside a window, every decision names it, so the audit log shows what the window was used for.
    for (role, wid, ends) in crate::windows::open_for(&app.db, id, &p, who).await.map_err(RpcError::internal)? {
        because.push_str(&format!("; in {role}'s window {wid} (until {})", crate::windows::when(ends)));
    }
    let say = Say {
        tenant: id.to_string(),
        slug: tenant.slug.clone(),
        allowed: d.allowed,
        because,
        deny_rule: d.deny_rule,
        policy: p,
        sensitive,
    };
    Ok(Some((say, d.audit_would_deny)))
}

/// When a stream opened now under strong approvals must close: the earliest [`crate::approvals::strong_until`] across
/// every tenant that decides `who` doing `verb` to `target` (each files its own strong request, sc-9039).
pub async fn strong_until(app: &App, home: &str, who: &str, verb: &str, target: &str) -> anyhow::Result<Option<i64>> {
    let fleet = app.authz.fleet(&app.db).await?;
    let mut out: Option<i64> = None;
    for t in fleet.deciders_from(Some(home), who, target) {
        if let Some(at) = crate::approvals::strong_until(&app.db, &t.id, who, verb, target).await? {
            out = Some(out.map_or(at, |o| o.min(at)));
        }
    }
    Ok(out)
}

/// What the person would decide on a request, without asking: nothing recorded, published or filed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dry {
    /// Refused by a rule (or no tenant decides it).
    Denied,
    Allowed {
        why: bool,
        until: Option<i64>,
        /// Allowed by a live strong approval of a sensitive tool (sc-9039): `until` is that approval's own end.
        strong: Option<Strong>,
    },
    /// Allowed once the person approves; `pending` names a request already waiting.
    Ask {
        why: bool,
        pending: Option<String>,
        /// Only a strong approval answers it: a sensitive tool for someone else's agent (sc-9039).
        strong: Option<Strong>,
    },
    /// The person refused it within the hour.
    Refused { why: bool, request: String },
}

/// A sensitive tool given to someone else's agent (sc-9039), as [`dry`] sees it: only the tool's owner's (or an admin's)
/// Touch ID, Face ID or passkey approves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strong {
    /// The tool's owner: `person:<handle>`, `team:<name>`, `tenant`, or "" for nobody.
    pub owner: String,
    /// The approval covers one connection (an ask: every use asks again).
    pub once: bool,
}

/// [`decide_in`]'s answer for `who` doing `verb` to `target`, for `fleetlayer me`: no audit entry, no event, no
/// approval request, and no renewal of one.
pub async fn dry(app: &App, home: &str, who: &str, verb: &str, target: &str) -> Dry {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return Dry::Denied };
    let deciders = fleet.deciders_from(Some(home), who, target);
    let tenants: Vec<String> = deciders.iter().map(|t| t.id.clone()).collect();
    if tenants.is_empty() {
        return Dry::Denied;
    }
    let reply = crate::acl::replying(&app.db, home, who, target).await.unwrap_or(false);
    let mut says = vec![];
    for id in &tenants {
        match say_in(app, &fleet, id, Some(home), (who, verb, target), reply, false).await {
            Ok(Some((say, _))) if say.allowed => says.push(say),
            Ok(None) => {}
            _ => return Dry::Denied,
        }
    }
    let why = says.iter().any(|s| {
        let Some(t) = fleet.tenant(&s.tenant) else { return false };
        s.policy.needs_justification_in(Some(Scope::from_home(&fleet, t, Some(home))), who, verb, target)
    });
    let mut until: Option<i64> = None;
    let mut allowed_strong: Option<Strong> = None;
    for s in &says {
        let (p, Some(t)) = (&s.policy, fleet.tenant(&s.tenant)) else { continue };
        let Some(asked) = p.ask_for_in(Some(Scope::from_home(&fleet, t, Some(home))), who, verb, target) else {
            continue;
        };
        // As [`decide_in`]: an open role window skips asking, never a sensitive tool's strong request, which only a
        // strong approval answers and holds a day at most (sc-9039).
        let sensitive = s.sensitive.as_ref();
        if sensitive.is_none() && in_window(app, &s.tenant, p, who).await.unwrap_or(false) {
            continue;
        }
        let ask = |pending| Dry::Ask {
            why,
            pending,
            strong: sensitive
                .map(|h| Strong { owner: h.owner.clone(), once: crate::sensitive::hold(asked) == crate::policy::ONCE }),
        };
        // As [`decide_in`]: a message to another node is looked up under its pair of nodes, and a reply or a child's
        // word to its parent never asks.
        let scope = Scope::from_home(&fleet, t, Some(home));
        let exempt = reply || (verb == "message" && child_of_target(app, &deciders, home, who, target).await);
        let (subject, held) =
            match crate::pair_asks::held(app, &s.tenant, (p, scope), (who, verb, target), exempt).await {
                Ok(Some((subject, held, _))) => (subject, held),
                Ok(None) => continue,
                Err(_) => return ask(None),
            };
        match crate::approvals::peek(&app.db, &s.tenant, &subject, verb, &held, sensitive.is_some()).await {
            Ok(crate::approvals::Peek::Approved { until: e, once }) => {
                if let Some(h) = sensitive {
                    let was = allowed_strong.get_or_insert(Strong { owner: h.owner.clone(), once });
                    was.once |= once;
                }
                if !(once && sensitive.is_some()) {
                    until = Some(until.map_or(e, |u| u.min(e)));
                }
            }
            Ok(crate::approvals::Peek::Pending(id)) => return ask(Some(id)),
            Ok(crate::approvals::Peek::Denied(id)) => return Dry::Refused { why, request: id },
            Ok(crate::approvals::Peek::None) | Err(_) => return ask(None),
        }
    }
    // One connection: no end to show (the approval is spent by that connection).
    if allowed_strong.as_ref().is_some_and(|s| s.once) {
        until = None;
    }
    Dry::Allowed { why, until, strong: allowed_strong }
}

/// Why a request is refused before any rule: `who` or `target` is one of the agents of a role with `activation:
/// window` whose window isn't open (`windows.rs`). Every decision checks it, the filtered reads too.
async fn window_off(
    app: &App,
    tenant: &str,
    p: &Compiled,
    who: &str,
    target: &str,
) -> Result<Option<String>, RpcError> {
    for (name, side) in [(who, "by"), (target, "to")] {
        let off = crate::windows::closed_roles(&app.db, tenant, p, name).await.map_err(RpcError::internal)?;
        if let Some(role) = off.first() {
            return Ok(Some(format!(
                "role {role} is off until its window is open (nothing {side} its agents until then): one of its \
                 agents asks with `fleetlayer role activate {role} --for 1h`, and the person approves"
            )));
        }
    }
    Ok(None)
}

/// Whether `who` is one of the agents of a role whose window is open: the window's approval covers its `ask:` rules.
async fn in_window(app: &App, tenant: &str, p: &Compiled, who: &str) -> Result<bool, RpcError> {
    Ok(!crate::windows::open_for(&app.db, tenant, p, who).await.map_err(RpcError::internal)?.is_empty())
}

async fn audit(app: &App, tenant: &str, who: &str, verb: &str, target: &str, rules: &[String]) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "access.audit".into(),
        subject: Some(format!("{who} -> {target}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary: format!("an audit rule would refuse {who} {verb} {target}: {}", rules.join(", ")),
        body: serde_json::json!({"from": who, "to": target, "verb": verb, "rules": rules}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer access control").await;
}

/// The policies of every tenant `who` is a member of.
async fn policies_of(app: &App, home: &str, who: &str) -> anyhow::Result<Vec<Arc<Compiled>>> {
    let fleet = app.authz.fleet(&app.db).await?;
    let mut out = vec![];
    // A service is a member only of its token's tenant (`home`), whatever other tenant has a token of its name.
    let mut tenants = fleet.tenants_of(who);
    if crate::directory::is_service_sender(who) {
        tenants.retain(|t| t.id == home);
    }
    // An outside agent is no tenant's member, but its tenant's `untrusted:` and `limits:` bind it (sc-12800). Only
    // `home`'s: another tenant's machine may share its label, and that tenant's rules never bind this one's sessions.
    tenants.extend(fleet.tenant(home).filter(|t| t.outside_agent(who).is_some()));
    for t in tenants {
        out.push(app.authz.policy(&app.db, &t.id).await?);
    }
    Ok(out)
}

/// The most messages an outside agent sends in an hour, whatever its policy allows (sc-12801).
pub const OUTSIDE_AGENT_PER_HOUR: u32 = 60;

/// Whether `who` sending to `to` now stays within its rate limits (the tightest of its tenants'); records the message
/// when it does. `home` is where a refusal is published.
pub async fn within_limits(app: &App, home: &str, who: &str, to: &str) -> Result<(), RpcError> {
    let (mut per_hour, mut distinct): (Option<u32>, Option<u32>) = (None, None);
    let outside = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    if outside.tenant(home).is_some_and(|t| t.outside_agent(who).is_some()) {
        per_hour = Some(OUTSIDE_AGENT_PER_HOUR);
    }
    for p in policies_of(app, home, who).await.map_err(RpcError::internal)? {
        let (h, d) = p.limits_for(who);
        per_hour = h.map_or(per_hour, |h| Some(per_hour.map_or(h, |p| p.min(h))));
        distinct = d.map_or(distinct, |d| Some(distinct.map_or(d, |p| p.min(d))));
    }
    if per_hour.is_none() && distinct.is_none() {
        return Ok(());
    }
    // Counted from the database, so a limit holds across a restart (sc-8043): the last hour's messages of `who`, in
    // one transaction with the record of this one, under the lock.
    let _held = app.authz.sent.lock().await;
    let now = now_ms();
    let internal = |e: sqlx::Error| RpcError::internal(e.to_string());
    let mut tx = app.db.begin().await.map_err(internal)?;
    sqlx::query("DELETE FROM message_sends WHERE who = ? AND at <= ?")
        .bind(who)
        .bind(now - HOUR_MS)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    if let Some(n) = per_hour {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM message_sends WHERE who = ?")
            .bind(who)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if count >= i64::from(n) {
            drop(tx);
            crate::route::denied(app, home, who, to, "message (rate limit)").await;
            return Err(RpcError::refused(format!("{who} has sent {n} messages in the last hour, its limit")));
        }
    }
    if let Some(n) = distinct {
        let (recipients, known): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(DISTINCT recipient), COALESCE(SUM(recipient = ?), 0) FROM message_sends WHERE who = ?",
        )
        .bind(to)
        .bind(who)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        if known == 0 && recipients >= i64::from(n) {
            drop(tx);
            crate::route::denied(app, home, who, to, "message (recipient limit)").await;
            return Err(RpcError::refused(format!(
                "{who} has messaged {n} different sessions in the last hour, its limit"
            )));
        }
    }
    sqlx::query("INSERT INTO message_sends (who, recipient, at) VALUES (?, ?, ?)")
        .bind(who)
        .bind(to)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(())
}

/// The tightest start limits for `who` across its tenants: (per hour, per day).
async fn start_limits(app: &App, home: &str, who: &str) -> Result<(Option<u32>, Option<u32>), RpcError> {
    let (mut per_hour, mut per_day): (Option<u32>, Option<u32>) = (None, None);
    for p in policies_of(app, home, who).await.map_err(RpcError::internal)? {
        let (h, d) = p.start_limits_for(who);
        per_hour = h.map_or(per_hour, |h| Some(per_hour.map_or(h, |p| p.min(h))));
        per_day = d.map_or(per_day, |d| Some(per_day.map_or(d, |p| p.min(d))));
    }
    Ok((per_hour, per_day))
}

const HOUR_MS: i64 = 3600 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Refuse a start past `who`'s limits: published as `access.denied` and written to the audit log.
async fn start_limit_refusal(
    app: &App,
    home: &str,
    who: &str,
    target: &str,
    limits: (Option<u32>, Option<u32>),
) -> RpcError {
    let (n, window) = match limits {
        (Some(h), Some(d)) => (format!("{h} an hour or {d} a day"), "the last hour or day"),
        (Some(h), None) => (format!("{h}"), "the last hour"),
        (_, d) => (format!("{}", d.unwrap_or(0)), "the last 24 hours"),
    };
    let reason = format!("{who} has started its limit of sessions in {window} ({n}, access policy `limits:`)");
    crate::route::denied(app, home, who, target, "start (start limit)").await;
    let entry = crate::audit::Entry {
        decision: "denied".into(),
        subject: who.into(),
        verb: "start".into(),
        target: target.into(),
        reason: reason.clone(),
    };
    if let Err(e) = app.audit.record(&app.db, home, entry).await {
        tracing::error!(target, "a start limit's refusal couldn't be written to the audit log: {e}");
    }
    RpcError::refused(format!("{reason}; try again later"))
}

/// Before a start is decided (and before an approval is asked for or spent): refuse it when `who` is at its start
/// limits in `home` already.
pub async fn start_limit_check(app: &App, home: &str, who: &str, target: &str) -> Result<(), RpcError> {
    let limits = start_limits(app, home, who).await?;
    if limits == (None, None) {
        return Ok(());
    }
    let now = now_ms();
    let count = |since: i64| {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM session_starts WHERE tenant = ? AND who = ? AND at > ?")
            .bind(home)
            .bind(who)
            .bind(since)
            .fetch_one(&app.db)
    };
    let hour = count(now - HOUR_MS).await.map_err(|e| RpcError::internal(e.to_string()))?;
    let day = count(now - DAY_MS).await.map_err(|e| RpcError::internal(e.to_string()))?;
    if limits.0.is_some_and(|h| hour >= i64::from(h)) || limits.1.is_some_and(|d| day >= i64::from(d)) {
        return Err(start_limit_refusal(app, home, who, target, limits).await);
    }
    Ok(())
}

/// Count a start by `who` in `home` against its start limits (the tightest of its tenants'), once it's allowed. It's
/// counted and added in one statement, so two at once can't both pass: answers its record's ID, for [`start_failed`]
/// to take back when the node definitely didn't start it, or None when no limit applies.
pub async fn reserve_start(app: &App, home: &str, who: &str, target: &str) -> Result<Option<i64>, RpcError> {
    let limits = start_limits(app, home, who).await?;
    let (per_hour, per_day) = limits;
    if per_hour.is_none() && per_day.is_none() {
        return Ok(None);
    }
    let now = now_ms();
    let _ = sqlx::query("DELETE FROM session_starts WHERE at < ?").bind(now - DAY_MS).execute(&app.db).await;
    let r = sqlx::query(
        "INSERT INTO session_starts (tenant, who, target, at) SELECT ?, ?, ?, ?
         WHERE (SELECT COUNT(*) FROM session_starts WHERE tenant = ? AND who = ? AND at > ?) < ?
           AND (SELECT COUNT(*) FROM session_starts WHERE tenant = ? AND who = ? AND at > ?) < ?",
    )
    .bind(home)
    .bind(who)
    .bind(target)
    .bind(now)
    .bind(home)
    .bind(who)
    .bind(now - HOUR_MS)
    .bind(i64::from(per_hour.unwrap_or(u32::MAX)))
    .bind(home)
    .bind(who)
    .bind(now - DAY_MS)
    .bind(i64::from(per_day.unwrap_or(u32::MAX)))
    .execute(&app.db)
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    if r.rows_affected() == 0 {
        return Err(start_limit_refusal(app, home, who, target, limits).await);
    }
    Ok(Some(r.last_insert_rowid()))
}

/// A start counted by [`reserve_start`] that the node definitely didn't make: it no longer counts.
pub async fn start_failed(app: &App, record: Option<i64>) {
    if let Some(id) = record {
        let _ = sqlx::query("DELETE FROM session_starts WHERE id = ?").bind(id).execute(&app.db).await;
    }
}

/// Whether a message from `who` to the session `target` is delivered as outside data because the session is on a node
/// its tenant owns and `who` isn't that tenant's own ([`Compiled::outside_to_tenant`]), in any tenant that decides it.
/// Not knowing is treated as outside data.
pub async fn outside_to_tenant(app: &App, home: &str, who: &str, target: &str) -> bool {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return true };
    for t in fleet.deciders_from(Some(home), who, target) {
        let Ok(p) = app.authz.policy(&app.db, &t.id).await else { return true };
        if p.outside_to_tenant(Some(Scope::from_home(&fleet, t, Some(home))), who, target) {
            return true;
        }
    }
    false
}

/// Whether a message from `who`, an agent on a team's machine, into `target`, a session on a person's own machine,
/// arrives as outside data (sc-10256): any tenant that decides it says so. Not knowing counts as yes.
pub async fn team_to_person(app: &App, home: &str, who: &str, target: &str) -> bool {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return true };
    for t in fleet.deciders_from(Some(home), who, target) {
        let Ok(p) = app.authz.policy(&app.db, &t.id).await else { return true };
        if p.team_to_person(Some(Scope::from_home(&fleet, t, Some(home))), who, target) {
            return true;
        }
    }
    false
}

/// Who owns `name` in `tenant`, as access decisions see it (`person:<handle>`, `team:<name>`, `tenant`, or empty):
/// the directory's owners with the policy's `owners:` patterns over them. Empty when either can't be read.
/// Whether a node's things are the admins' (sc-9683): while the tenant has one person who signs in, or when its owner
/// is the tenant, nobody (the admins', sc-10253) or an admin. Its summaries are sealed to the admins' devices only then;
/// a member's or a team's machine keeps them from the admins. Errors answer no.
pub async fn admins_node(app: &App, tenant: &str, node: &str) -> bool {
    let owner = owner_of(app, tenant, &format!("-@{node}")).await;
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return false };
    let Some(t) = fleet.tenant(tenant) else { return false };
    let s = Scope::new(&fleet, t);
    Compiled::one_person(s) || owner.is_empty() || owner == "tenant" || Compiled::admin(s, &owner)
}

pub async fn owner_of(app: &App, tenant: &str, name: &str) -> String {
    try_owner_of(app, tenant, name).await.unwrap_or_default()
}

/// [`owner_of`], but an error when the fleet or the policy can't be read, rather than nobody: for answers that get
/// recorded (the sign-in service's owner of a node, sc-10322), where nobody would be a wrong answer kept.
pub async fn try_owner_of(app: &App, tenant: &str, name: &str) -> anyhow::Result<String> {
    let fleet = app.authz.fleet(&app.db).await.map_err(|e| anyhow::anyhow!("reading the fleet: {e:?}"))?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(String::new()) };
    let p = app.authz.policy(&app.db, &t.id).await.map_err(|e| anyhow::anyhow!("reading the policy: {e:?}"))?;
    Ok(p.owner_of(Some(Scope::from_home(&fleet, t, Some(tenant))), name))
}

/// Whether messages from `who` are delivered as outside data: any of its tenants says so.
pub async fn untrusted(app: &App, home: &str, who: &str) -> bool {
    // An outside agent always is, whatever the policy says (sc-12800).
    match app.authz.fleet(&app.db).await {
        Ok(f) if f.tenant(home).is_some_and(|t| t.outside_agent(who).is_some()) => return true,
        Ok(_) => {}
        Err(_) => return true,
    }
    match policies_of(app, home, who).await {
        Ok(ps) => ps.iter().any(|p| p.untrusted(who)),
        // Not knowing is treated as untrusted: the message still arrives, marked as outside data.
        Err(_) => true,
    }
}

/// How many transcript searches one caller may ask of other nodes in a minute (each scans a node's disk).
pub const SEARCHES_PER_MINUTE: usize = 10;

/// Count a transcript search by `caller`, refusing one past [`SEARCHES_PER_MINUTE`].
pub fn search_rate(app: &App, caller: &str) -> Result<(), RpcError> {
    let now = Instant::now();
    let mut all = app.authz.searches.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < Duration::from_secs(60)));
    let q = all.entry(caller.to_string()).or_default();
    while q.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
        q.pop_front();
    }
    if q.len() >= SEARCHES_PER_MINUTE {
        return Err(RpcError::refused(format!(
            "{caller} searched transcripts {SEARCHES_PER_MINUTE} times in the last minute: wait a little"
        )));
    }
    q.push_back(now);
    Ok(())
}

/// Closes, answers, commands and things said, per caller and per session, in a minute.
pub const ACTS_PER_MINUTE: usize = 20;
pub const ACTS_ON_A_SESSION_PER_MINUTE: usize = 10;

/// Count a close, answer, command or saying by `caller` on `target`, refusing one past either limit.
pub fn act_rate(app: &App, caller: &str, target: &str) -> Result<(), RpcError> {
    let now = Instant::now();
    let mut all = app.authz.searches.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < Duration::from_secs(60)));
    let keys = [(format!("act:{caller}"), ACTS_PER_MINUTE), (format!("act-on:{target}"), ACTS_ON_A_SESSION_PER_MINUTE)];
    for (key, limit) in &keys {
        if all.get(key).is_some_and(|q| q.len() >= *limit) {
            let what = if key.starts_with("act:") {
                format!("{caller} acted on sessions {limit} times")
            } else {
                format!("{target} was acted on {limit} times")
            };
            return Err(RpcError::new(
                fleetlayer_protocol::rpc::code::RATE_LIMITED,
                format!("{what} in the last minute: wait a little"),
            ));
        }
    }
    for (key, _) in keys {
        all.entry(key).or_default().push_back(now);
    }
    Ok(())
}

/// The most transcript pages one person's devices read in a minute: an app following a few sessions stays far under.
const READS_PER_MINUTE: usize = 240;

/// Count a transcript read by `caller` (a person on their own device), refusing past [`READS_PER_MINUTE`].
pub fn read_rate(app: &App, caller: &str) -> Result<(), RpcError> {
    let now = Instant::now();
    let mut all = app.authz.searches.lock().unwrap_or_else(|e| e.into_inner());
    let q = all.entry(format!("read:{caller}")).or_default();
    while q.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
        q.pop_front();
    }
    if q.len() >= READS_PER_MINUTE {
        return Err(RpcError::new(
            fleetlayer_protocol::rpc::code::RATE_LIMITED,
            format!("{caller} read transcripts {READS_PER_MINUTE} times in the last minute: wait a little"),
        ));
    }
    q.push_back(now);
    Ok(())
}

/// Take back the latest count [`act_rate`] made for `caller` on `target`: the node refused the act as busy, so
/// nothing was done, and a caller that waits for the session to be free isn't held up by its own tries.
pub fn act_unrate(app: &App, caller: &str, target: &str) {
    let mut all = app.authz.searches.lock().unwrap_or_else(|e| e.into_inner());
    for key in [format!("act:{caller}"), format!("act-on:{target}")] {
        if let Some(q) = all.get_mut(&key) {
            q.pop_back();
        }
    }
}

/// Whether `who` sees session `target` in the fleet's list: every deciding tenant's `read` rules.
pub async fn may_see(app: &App, home: &str, who: &str, target: &str) -> bool {
    may_see_with(app, home, who, target, None).await
}

/// [`may_see`] for one listed session: decided under `target` (the name it goes by now), with `children` decided for
/// the session itself (`session_id` on the target's node), never for whatever else has its tab.
pub async fn may_see_session(app: &App, home: &str, who: &str, target: &str, session_id: &str) -> bool {
    let Some((_, node)) = target.rsplit_once('@') else { return false };
    let names =
        if session_id.is_empty() { vec![] } else { session_names(app, home, &format!("{session_id}@{node}")).await };
    may_see_with(app, home, who, target, Some(&names)).await
}

async fn may_see_with(app: &App, home: &str, who: &str, target: &str, session: Option<&[String]>) -> bool {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return false };
    let deciders = fleet.deciders_from(Some(home), who, target);
    if deciders.is_empty() {
        return false;
    }
    let child = match session {
        Some(names) => {
            let ids: Vec<String> = deciders.iter().map(|t| t.id.clone()).collect();
            child_if_used(app, &ids, Some(home), who, names).await
        }
        None => child_of_target(app, &deciders, home, who, target).await,
    };
    // A listed session's names, so a share is matched to that session by its ID, never to whatever has its tab now.
    let names = session.filter(|n| !n.is_empty());
    for tenant in deciders {
        let scope = Scope::from_home(&fleet, tenant, Some(home));
        let allowed = match app.authz.policy(&app.db, &tenant.id).await {
            Ok(p) => {
                let scope = Scope { child, ..scope };
                matches!(window_off(app, &tenant.id, &p, who, target).await, Ok(None))
                    && match p.decide_in(Some(scope), who, "read", target, false) {
                        Ok(d) if d.allowed => true,
                        Ok(d) if d.unmatched => shared_read(app, scope, who, target, names).await,
                        _ => false,
                    }
            }
            Err(_) => false,
        };
        if !allowed {
            return false;
        }
    }
    true
}

/// Whether `who` may message `target` in one tenant, quietly (nothing asked, recorded or published).
async fn message_allowed_in(
    app: &App,
    fleet: &Fleet,
    tenant: &Tenant,
    home: &str,
    who: &str,
    target: &str,
    (reply, child): (bool, bool),
) -> bool {
    let scope = Scope::from_home(fleet, tenant, Some(home));
    match app.authz.policy(&app.db, &tenant.id).await {
        Ok(p) => {
            let scope = Scope { child, ..scope };
            matches!(window_off(app, &tenant.id, &p, who, target).await, Ok(None))
                && p.decide_in(Some(scope), who, "message", target, reply).is_ok_and(|d| d.allowed)
        }
        Err(_) => false,
    }
}

/// Whether `who` may read `target`, for filtering lists (no audit entry or event per filtered item): every tenant
/// that decides it must allow it.
pub async fn may_read(app: &App, home: &str, who: &str, target: &str) -> bool {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return false };
    let deciders = fleet.deciders_from(Some(home), who, target);
    if deciders.is_empty() {
        return false;
    }
    let child = child_of_target(app, &deciders, home, who, target).await;
    for tenant in deciders {
        if !read_allowed_in(app, &fleet, tenant, home, (who, target), child, None).await {
            return false;
        }
    }
    true
}

/// Whether `who` may still `verb` `target` as a stored grant needs it at use (a subscription the target made under its
/// own `subscribe` grant, decided again at each delivery: sc-9905), quietly: nothing asked, recorded or published. An
/// `ask:` or `justify:` rule was met when the grant was used to make it, so it isn't met again per event; a rule that
/// no longer allows it, a deny or a role window that's off refuses it, in any tenant that decides it.
pub async fn may_quietly(app: &App, home: &str, who: &str, verb: &str, target: &str) -> bool {
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return false };
    let deciders = fleet.deciders_from(Some(home), who, target);
    if deciders.is_empty() {
        return false;
    }
    let child = child_of_target(app, &deciders, home, who, target).await;
    for tenant in deciders {
        let Ok(p) = app.authz.policy(&app.db, &tenant.id).await else { return false };
        if !matches!(window_off(app, &tenant.id, &p, who, target).await, Ok(None)) {
            return false;
        }
        let scope = Scope { child, ..Scope::from_home(&fleet, tenant, Some(home)) };
        if !p.decide_in(Some(scope), who, verb, target, false).is_ok_and(|d| d.allowed) {
            return false;
        }
    }
    true
}

/// The `why:` of the rule that lets `who` do `verb` to `target` in `tenant`, if one says: shown to an outside agent
/// beside each agent it may message (sc-12801). None when no rule allows it or the rule has no `why:`.
pub async fn allowed_because(app: &App, tenant: &str, who: &str, verb: &str, target: &str) -> Option<String> {
    let fleet = app.authz.fleet(&app.db).await.ok()?;
    let t = fleet.tenant(tenant)?;
    let p = app.authz.policy(&app.db, tenant).await.ok()?;
    let d = p.decide_in(Some(Scope::from_home(&fleet, t, Some(tenant))), who, verb, target, false).ok()?;
    if !d.allowed {
        return None;
    }
    d.because
        .iter()
        .filter(|b| b.starts_with("allow["))
        .find_map(|b| b.split_once(" (").and_then(|(_, n)| n.strip_suffix(')')).map(str::to_string))
}

/// Whether what `who` was allowed to do to `target` with `verb` when something long-lived opened (a tool, command,
/// terminal or pages stream: sc-9907) is still allowed, quietly: nothing asked, recorded or published. Decided as
/// [`check_names`] decides it, under every name the target goes by (a deny under any refuses), with its shares, role
/// windows and sensitive tools, except that an `ask:` or `justify:` rule isn't put to anyone again: it was met when it
/// opened. (A strong approval for a while closes its stream when it ends, `Streams::end_at`; an ordinary approval's
/// hold doesn't.) None when it can't be told now (the database didn't answer): never a reason to close anything.
pub async fn may_still(app: &App, home: &str, who: &str, verb: &str, target: &str) -> Option<bool> {
    // A session share is matched to the session `target` names, as when it opened (`check_why`).
    crate::shares::addressing(target, may_still_in(app, home, who, verb, target)).await
}

async fn may_still_in(app: &App, home: &str, who: &str, verb: &str, target: &str) -> Option<bool> {
    let names = session_names(app, home, target).await;
    let Some(canonical) = names.first() else { return Some(false) };
    let fleet = app.authz.fleet(&app.db).await.ok()?;
    let deciders = name_deciders(&fleet, home, who, &names);
    if deciders.is_empty() {
        return Some(false);
    }
    let reply = crate::acl::replying(&app.db, home, who, canonical).await.ok()?;
    let child = child_if_used(app, &deciders, Some(home), who, &names).await;
    for id in &deciders {
        if let Some((say, _)) = say_in(app, &fleet, id, Some(home), (who, verb, canonical), reply, child).await.ok()?
            && !say.allowed
        {
            return Some(false);
        }
    }
    for alias in names.iter().skip(1) {
        for id in &deciders {
            if let Some((say, _)) = say_in(app, &fleet, id, Some(home), (who, verb, alias), reply, child).await.ok()?
                && !say.allowed
                && say.deny_rule
            {
                return Some(false);
            }
        }
    }
    Some(true)
}

/// Whether a session share opens `who`'s `read` of `target`, which no rule decides (`names`: the session's, when the
/// caller knows them). The quiet filters ask it as `say_in` does, so a shared session shows in lists and events.
async fn shared_read(app: &App, scope: Scope<'_>, who: &str, target: &str, names: Option<&[String]>) -> bool {
    crate::shares::session_opens(app, scope, (who, "read", target), names).await.ok().flatten().is_some()
}

/// [`may_read`] in one tenant. `names`: every name the session goes by, when the caller knows them.
async fn read_allowed_in(
    app: &App,
    fleet: &Fleet,
    tenant: &Tenant,
    home: &str,
    (who, target): (&str, &str),
    child: bool,
    names: Option<&[String]>,
) -> bool {
    let scope = Scope::from_home(fleet, tenant, Some(home));
    let decided = |d: anyhow::Result<crate::policy::Decided>| match d {
        Ok(d) if d.allowed => Some(true),
        Ok(d) if d.unmatched => None,
        _ => Some(false),
    };
    match app.authz.policy(&app.db, &tenant.id).await {
        Ok(p) => {
            let scope = Scope { child, ..scope };
            if !matches!(window_off(app, &tenant.id, &p, who, target).await, Ok(None)) {
                return false;
            }
            match decided(p.decide_in(Some(scope), who, "read", target, false)) {
                Some(ok) => ok,
                None => shared_read(app, scope, who, target, names).await,
            }
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    /// A request's decisions are made on one view of the policy, read once (sc-11652: a person's fleet read decided
    /// a few hundred times and read the policy before each); the next request sees a change.
    #[tokio::test]
    async fn one_request_decides_on_one_view_of_the_policy() {
        let app = crate::peers::tests::app().await;
        let t = crate::db::DEFAULT_TENANT;
        super::store(&app.db, t, "version: 2\ndefault: deny\n").await.unwrap();
        let first = app.authz.policy(&app.db, t).await.unwrap();
        super::consistently(async {
            let a = app.authz.policy(&app.db, t).await.unwrap();
            super::store(&app.db, t, "version: 2\ndefault: allow\n").await.unwrap();
            let b = app.authz.policy(&app.db, t).await.unwrap();
            assert!(std::sync::Arc::ptr_eq(&a, &b), "the same view for the whole request");
            assert!(std::sync::Arc::ptr_eq(&a, &first));
            // Nested, the same view still.
            let c = super::consistently(async { app.authz.policy(&app.db, t).await.unwrap() }).await;
            assert!(std::sync::Arc::ptr_eq(&a, &c));
        })
        .await;
        let next = app.authz.policy(&app.db, t).await.unwrap();
        assert!(!std::sync::Arc::ptr_eq(&next, &first), "the next request sees the change");
    }

    #[test]
    fn a_person_is_refused_in_plain_words_and_an_agent_in_policy_terms() {
        let p = super::refusal("person:masha", "attach", "fitness@app-builds", "no rule allows it");
        assert_eq!(p, "You can't chat in fitness on app-builds. If you need it, ask one of your fleet's admins.");
        let m = super::refusal("person:masha", "start", "-@home", "no rule allows it");
        assert!(m.starts_with("You can't start a session on home."), "{m}");
        assert!(super::refusal("person:masha", "sign_in", "service:pages", "x").starts_with("You can't use pages."));
        let a = super::refusal("work@laptop", "attach", "fitness@app-builds", "no rule allows it");
        assert!(a.starts_with("work@laptop may not attach fitness@app-builds (access control: no rule allows it)."));
        assert!(a.ends_with("report it to your person"), "{a}");
    }

    /// A session can't pose as a person, team or role by its tab's name: `person:sam@laptop` would read as person sam
    /// in the places the policy tells people from agents by the `person:` prefix (sc-8150 review).
    #[test]
    fn a_caller_named_like_a_person_team_or_role_is_reserved() {
        for c in ["person:sam", "Person:sam", "team:eng", "role:admin", "group:x", "service:deck", "owned-by:person:a"]
        {
            assert!(reserved_caller(c), "{c}");
        }
        for c in ["review", "-", "plugin:runner", "fleetlayer features", "personal", "persona:x"] {
            assert!(!reserved_caller(c), "{c}");
        }
    }
    use super::*;

    use crate::people::{self, NewInvite, Owner, Redeemer};

    mod pair;
    mod peek;
    mod waiters;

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

    #[tokio::test]
    async fn a_node_that_seals_its_own_names_refuses_a_policy_naming_its_sessions() {
        let db = crate::db::open_memory().await.unwrap();
        let by_tab = "version: 2\ndefault: deny\nallow:\n  - { who: \"review@home\", can: read, to: \"*@build\" }\n";
        store(&db, "default", by_tab).await.unwrap();
        record_node_sealing(&db, "default", "build", true).await.unwrap();
        record_node_sealing(&db, "other", "home", true).await.unwrap();
        store(&db, "default", by_tab)
            .await
            .expect("build seals, but the rule names a tab on home, in another tenant's flag");
        assert_eq!(sealing_nodes(&db, "default").await.unwrap(), vec!["build".to_string()]);
        record_node_sealing(&db, "default", "home", true).await.unwrap();
        let e = store(&db, "default", by_tab).await.unwrap_err().to_string();
        assert!(e.starts_with("home's session names can't be sealed") && e.contains("review@home"), "{e}");
        // Turned off on the node, or the node removed: the rule can come back.
        record_node_sealing(&db, "default", "home", false).await.unwrap();
        store(&db, "default", by_tab).await.unwrap();
        record_node_sealing(&db, "default", "home", true).await.unwrap();
        forget_node_sealing(&db, "default", "home").await.unwrap();
        store(&db, "default", by_tab).await.unwrap();
        let by_node = "version: 2\ndefault: deny\nallow:\n  - { who: \"*@home\", can: message, to: \"*@build\" }\n";
        store(&db, "default", by_node).await.unwrap();
    }

    async fn join(db: &Db, tenant: &str, handle: &str, person: Option<&str>) -> String {
        let i = NewInvite { handle, role: "admin", teams: &[], person };
        let code = people::invite(db, tenant, i, "admin").await.unwrap();
        let who = match person {
            Some(p) => Redeemer::Existing { person: p },
            None => Redeemer::New { display_name: handle },
        };
        people::invite_redeem(db, &code, who).await.unwrap().person
    }

    /// Entries in a tenant's audit log, as `decision subject verb target`.
    async fn log(db: &Db, tenant: &str) -> Vec<String> {
        // As the log is read: by the names sessions went by.
        sqlx::query(
            "SELECT a.decision, COALESCE(l.subject, a.subject), a.verb, COALESCE(l.target, a.target) FROM audit_log a
             LEFT JOIN audit_labels l ON l.seq = a.seq WHERE a.tenant = ? ORDER BY a.seq",
        )
        .bind(tenant)
        .fetch_all(db)
        .await
        .unwrap()
        .iter()
        .map(|r| {
            let f = |i| r.get::<String, _>(i);
            format!("{} {} {} {}", f(0), f(1), f(2), f(3))
        })
        .collect()
    }

    /// Home (the `default` tenant) and Acme, with A in both and A's laptop's agents admitted per tenant.
    async fn example() -> (App, String) {
        let app = app().await;
        let db = &app.db;
        let acme = people::tenant_add(db, "acme", "Acme", "admin").await.unwrap().id;
        let a = join(db, "default", "a", None).await;
        join(db, &acme, "a", Some(&a)).await;
        crate::db::enrol(db, "default", "laptop").await.unwrap();
        people::node_owner(db, "default", "laptop", Some(&Owner::Person(a)), "admin", "default").await.unwrap();
        people::agent_admit(db, "default", "recipes@laptop", "admin").await.unwrap();
        people::agent_admit(db, &acme, "billing@laptop", "admin").await.unwrap();
        crate::db::enrol(db, "default", "web").await.unwrap();
        people::node_owner(db, "default", "web", Some(&Owner::Tenant(acme.clone())), "admin", &acme).await.unwrap();
        (app, acme)
    }

    /// `children` in the policy: a session may close and read what it started, by each session's own newest start,
    /// recorded under its ID. Someone else is refused; so is the old parent once another session resumed it; a new
    /// session in an old tab never makes its starter the parent of the tab's earlier sessions (their transcripts); a
    /// start recorded in another tenant counts for nothing; a start whose session ID was never known matches nothing;
    /// and a child that ended can still be read by its parent (sc-8109, and its security review).
    #[tokio::test]
    async fn a_session_may_close_and_read_what_it_started_and_nothing_else() {
        let (app, acme) = example().await;
        for a in ["finances@laptop", "other@laptop", "later@laptop"] {
            people::agent_admit(&app.db, "default", a, "admin").await.unwrap();
        }
        let text =
            "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"*\", can: [close, read], to: [children] }\n";
        store(&app.db, "default", text).await.unwrap();
        let listed = |id: &str, tab: &str| serde_json::json!({"sessionId": id, "meta": {"tab": tab, "running": true}});
        let set = |list: Vec<serde_json::Value>| {
            let db = app.db.clone();
            async move { crate::db::replace_sessions(&db, "default", "laptop", &list).await.unwrap() }
        };
        let started = |tab: &'static str, id: Option<&'static str>, by: &'static str, via: &'static str| {
            crate::parents::record(&app, "default", "laptop", tab, id, by, None, via, None, false)
        };
        let close = |who: &'static str, target: &'static str| check(&app, "default", who, "close", target);
        let read = |who: &'static str, target: &'static str| may_read(&app, "default", who, target);

        // Its starter may close and read it; anyone else may not.
        set(vec![listed("s0", "finances")]).await;
        started("finances", Some("s0"), "recipes@laptop", "start").await.unwrap();
        assert!(close("recipes@laptop", "finances@laptop").await.is_ok(), "its starter");
        assert!(read("recipes@laptop", "s0@laptop").await);
        assert!(close("other@laptop", "finances@laptop").await.is_err(), "anyone else");

        // It ends; its parent can still read it, by its ID.
        set(vec![]).await;
        assert!(read("recipes@laptop", "s0@laptop").await, "an ended child is still readable");

        // Another session starts a new session in the same tab: it's that one's parent, never s0's. Its transcript,
        // and any decision about s0, stay with s0's own start.
        set(vec![listed("s1", "finances")]).await;
        started("finances", Some("s1"), "other@laptop", "start").await.unwrap();
        assert!(close("other@laptop", "finances@laptop").await.is_ok(), "its own new session");
        assert!(!read("other@laptop", "s0@laptop").await, "not the tab's earlier session");
        // The summaries search and the timeline decide for the session a summary is about, by its ID.
        let summary = |who: &'static str| {
            crate::route::may_read_session(&app, "default", who, "finances@laptop", Some("s0"), "laptop")
        };
        assert!(!summary("other@laptop").await, "s0's summaries aren't the new tab-holder's");
        assert!(summary("recipes@laptop").await);
        // And the fleet list for the session listed.
        assert!(may_see_session(&app, "default", "other@laptop", "finances@laptop", "s1").await);
        // s0's own start stays with it: its parent still reads it.
        assert!(read("recipes@laptop", "s0@laptop").await);
        assert!(close("recipes@laptop", "finances@laptop").await.is_err(), "nor the other way round");

        // Resumed: nobody becomes its parent (sc-11233), and the old one, no longer running, isn't restored.
        crate::parents::resumed(&app, "default", "laptop", "s1", "finances", Some("s1")).await.unwrap();
        assert!(close("recipes@laptop", "finances@laptop").await.is_err(), "the resumer isn't its parent");
        assert!(close("other@laptop", "finances@laptop").await.is_err(), "the old parent has gone");

        // Two live sessions in one tab: the tab reaches both, so both must be the asker's.
        started("finances", Some("s1"), "recipes@laptop", "start").await.unwrap();
        set(vec![listed("s1", "finances"), listed("s9", "finances")]).await;
        assert!(close("recipes@laptop", "finances@laptop").await.is_err(), "s9 isn't its");

        // A start whose session ID didn't come with it grants nothing, not even once a session in its tab is taken
        // for it (adopted: good enough for notices, never for access).
        started("later", None, "recipes@laptop", "start").await.unwrap();
        set(vec![listed("s3", "later")]).await;
        let adopted = crate::parents::of(&app, "default", "laptop", "s3", Some("later")).await.unwrap();
        assert_eq!((adopted.parent.as_str(), adopted.child_session_id.as_deref()), ("recipes@laptop", Some("s3")));
        assert!(close("recipes@laptop", "later@laptop").await.is_err(), "an adopted start grants no close");
        assert!(!read("recipes@laptop", "s3@laptop").await, "nor read");

        // A start recorded in another tenant, on its own node called laptop, counts for nothing here.
        crate::db::enrol(&app.db, &acme, "laptop").await.unwrap();
        set(vec![listed("s4", "job")]).await;
        people::agent_admit(&app.db, "default", "job@laptop", "admin").await.unwrap();
        crate::parents::record(&app, &acme, "laptop", "job", Some("s4"), "other@laptop", None, "start", None, false)
            .await
            .unwrap();
        assert!(close("other@laptop", "job@laptop").await.is_err(), "another tenant's record");

        // Resumed while its parent still runs: that parent stands again as the session that started it, never as the
        // one that resumed it (sc-12826: a session the account rotation moved read "resumed by" its old starter).
        set(vec![listed("r0", "recipes"), listed("s5", "notes")]).await;
        started("notes", Some("s5"), "recipes@laptop", "start").await.unwrap();
        crate::parents::resumed(&app, "default", "laptop", "s5", "notes", Some("s5")).await.unwrap();
        let p = crate::parents::of(&app, "default", "laptop", "s5", Some("notes")).await.unwrap();
        assert_eq!((p.parent.as_str(), p.via.as_str()), ("recipes@laptop", "start"));
        assert!(close("recipes@laptop", "notes@laptop").await.is_ok(), "its starter, restored");
    }

    /// A session parent is kept by its ID (sc-9581): renamed, it still has its children; a fresh session that takes its
    /// tab has none of them.
    #[tokio::test]
    async fn a_parent_is_its_session_not_its_tab() {
        let (app, _) = example().await;
        for a in ["boss@laptop", "boss-2@laptop", "kid@laptop"] {
            people::agent_admit(&app.db, "default", a, "admin").await.unwrap();
        }
        let text = "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"*\", can: [close], to: [children] }\n";
        store(&app.db, "default", text).await.unwrap();
        let listed = |id: &str, tab: &str| serde_json::json!({"sessionId": id, "meta": {"tab": tab, "running": true}});
        let set = |list: Vec<serde_json::Value>| {
            let db = app.db.clone();
            async move { crate::db::replace_sessions(&db, "default", "laptop", &list).await.unwrap() }
        };
        set(vec![listed("b1", "boss"), listed("k1", "kid")]).await;
        crate::parents::record(&app, "default", "laptop", "kid", Some("k1"), "boss@laptop", None, "start", None, false)
            .await
            .unwrap();
        assert!(check(&app, "default", "boss@laptop", "close", "kid@laptop").await.is_ok());
        let p = crate::parents::of(&app, "default", "laptop", "k1", Some("kid")).await.unwrap();
        assert_eq!(p.parent, "boss@laptop", "shown by the name it goes by");
        // Renamed: still its parent, shown by its new name.
        set(vec![listed("b1", "boss-2"), listed("k1", "kid")]).await;
        assert!(check(&app, "default", "boss-2@laptop", "close", "kid@laptop").await.is_ok());
        let p = crate::parents::of(&app, "default", "laptop", "k1", Some("kid")).await.unwrap();
        assert_eq!(p.parent, "boss-2@laptop");
        // A fresh session in the old tab isn't, even while the ended one is still listed.
        let ended = serde_json::json!({"sessionId": "b1", "meta": {"tab": "boss-2", "running": false}, "ended": {}});
        set(vec![ended, listed("b2", "boss-2"), listed("k1", "kid")]).await;
        assert!(check(&app, "default", "boss-2@laptop", "close", "kid@laptop").await.is_err());

        // A child started with a first prompt may answer its starter, though its node didn't list it yet.
        set(vec![listed("b3", "lead")]).await;
        crate::parents::record(
            &app,
            "default",
            "laptop",
            "helper",
            Some("h1"),
            "lead@laptop",
            None,
            "start",
            None,
            true,
        )
        .await
        .unwrap();
        set(vec![listed("b3", "lead"), listed("h1", "helper")]).await;
        assert!(crate::acl::replying(&app.db, "default", "helper@laptop", "lead@laptop").await.unwrap());
    }

    /// A start the node reported without a session ID can't adopt a session that was live already: another session in
    /// a tab of the same name (herdr allows two) never becomes the starter's child, and recording that start leaves
    /// the live session's own start alone (sc-8109's second review).
    #[tokio::test]
    async fn a_start_without_an_id_never_adopts_a_session_that_was_already_live() {
        let (app, _) = example().await;
        for a in ["work@laptop", "attacker@laptop"] {
            people::agent_admit(&app.db, "default", a, "admin").await.unwrap();
        }
        let text =
            "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"*\", can: [close, read], to: [children] }\n";
        store(&app.db, "default", text).await.unwrap();
        // The victim's session, started by recipes, live in tab "work".
        let victim = serde_json::json!({"sessionId": "v1", "meta": {"tab": "work", "running": true}});
        crate::db::replace_sessions(&app.db, "default", "laptop", std::slice::from_ref(&victim)).await.unwrap();
        crate::parents::record(
            &app,
            "default",
            "laptop",
            "work",
            Some("v1"),
            "recipes@laptop",
            None,
            "start",
            None,
            false,
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        // The attacker starts a session in a tab of the same name; the node answers without its ID.
        crate::parents::record(&app, "default", "laptop", "work", None, "attacker@laptop", None, "start", None, false)
            .await
            .unwrap();
        // The victim's node pushes its sessions again (a status change), then looks for its start: its own, never the
        // attacker's, in the order a node really does it.
        crate::db::replace_sessions(&app.db, "default", "laptop", std::slice::from_ref(&victim)).await.unwrap();
        let p = crate::parents::of(&app, "default", "laptop", "v1", Some("work")).await.unwrap();
        assert_eq!(p.parent, "recipes@laptop");
        // The fleet's list shows its own starter too.
        let mut listed = vec![serde_json::json!({"node": "laptop", "sessionId": "v1", "meta": {"tab": "work"}})];
        crate::parents::link_sessions(&mut listed, &crate::parents::all(&app, "default").await.unwrap());
        assert_eq!(listed[0]["parent"]["subject"], "recipes@laptop", "{}", listed[0]);
        assert!(check(&app, "default", "attacker@laptop", "close", "v1@laptop").await.is_err());
        assert!(!may_read(&app, "default", "attacker@laptop", "v1@laptop").await);
        // Its own start is still there.
        assert!(check(&app, "default", "recipes@laptop", "close", "v1@laptop").await.is_ok());
    }

    #[tokio::test]
    async fn children_go_by_the_requesting_sessions_own_id_when_another_shares_its_tab() {
        let app = app().await;
        // Two sessions in the tab "lead" (a resume, a handoff): p1 started k1, p2 didn't.
        let lead = |id: &str| serde_json::json!({"sessionId": id, "meta": {"tab": "lead", "running": true}});
        let kid = serde_json::json!({"sessionId": "k1", "meta": {"tab": "kid", "running": true}});
        crate::db::replace_sessions(&app.db, "default", "laptop", &[lead("p1"), lead("p2"), kid]).await.unwrap();
        crate::parents::record(
            &app,
            "default",
            "laptop",
            "kid",
            Some("k1"),
            "lead@laptop",
            Some("p1"),
            "start",
            None,
            false,
        )
        .await
        .unwrap();
        let names = vec!["kid@laptop".to_string(), "k1@laptop".to_string()];
        let as_ = |id: Option<&'static str>| {
            let (app, names) = (&app, &names);
            async move { as_caller("lead", "laptop", id, child_fact(app, "default", "lead@laptop", names)).await }
        };
        assert!(as_(Some("p1")).await, "the session that started it, by its own ID");
        assert!(!as_(Some("p2")).await, "the other session in the same tab");
        assert!(!as_(None).await, "by the tab alone it can't be told which: refused");
        assert!(!as_(Some("x@other")).await, "an ID that can't be one is ignored");
    }

    #[tokio::test]
    async fn a_children_rule_holds_with_names_sealed_and_a_session_sharing_the_tab_gets_nothing() {
        let app = app().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        crate::people::agent_admit(&app.db, "default", "*@laptop", "admin").await.unwrap();
        record_sealing(&app.db, true).await.unwrap();
        let policy = "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"*\", can: read, to: children }\n";
        store(&app.db, "default", policy).await.expect("a children rule can be kept while names are sealed");
        // p1 and p2 share the tab "lead"; p1 started k1. Names sealed, so each is named to the plane by its ID.
        let lead = |id: &str| serde_json::json!({"sessionId": id, "meta": {"tab": "lead", "running": true}});
        let kid = serde_json::json!({"sessionId": "k1", "meta": {"tab": "kid", "running": true}});
        crate::db::replace_sessions(&app.db, "default", "laptop", &[lead("p1"), lead("p2"), kid]).await.unwrap();
        crate::parents::record(
            &app,
            "default",
            "laptop",
            "kid",
            Some("k1"),
            "p1@laptop",
            Some("p1"),
            "start",
            None,
            false,
        )
        .await
        .unwrap();
        let read = |id: &'static str| {
            let app = &app;
            async move {
                let who = format!("{id}@laptop");
                as_caller(id, "laptop", Some(id), check_why(app, "default", &who, "read", "k1@laptop", None)).await
            }
        };
        let r = read("p1").await;
        assert!(r.is_ok(), "its parent, by session ID: {r:?}");
        assert!(read("p2").await.is_err(), "the other session in the parent's tab");
    }

    #[tokio::test]
    async fn a_parent_is_kept_by_the_session_id_its_node_vouched_for_and_a_tabless_session_runs() {
        let app = app().await;
        // The starter has no tab the plane can read (names sealed): its tab can't be looked up, its ID is used.
        let starter = serde_json::json!({"sessionId": "p1", "meta": {"running": true}});
        let kid = serde_json::json!({"sessionId": "k1", "meta": {"tab": "kid", "running": true}});
        crate::db::replace_sessions(&app.db, "default", "laptop", &[starter, kid]).await.unwrap();
        crate::parents::record(
            &app,
            "default",
            "laptop",
            "kid",
            Some("k1"),
            "lead@laptop",
            Some("p1"),
            "start",
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(crate::parents::started_by_id(&app, "default", "laptop", "k1").await.as_deref(), Some("p1@laptop"));
        // A session that later takes the tab "lead" isn't its parent.
        let taker = serde_json::json!({"sessionId": "t1", "meta": {"tab": "lead", "running": true}});
        crate::db::upsert_session(&app.db, "default", "laptop", &taker).await.unwrap();
        assert_ne!(crate::parents::started_by_id(&app, "default", "laptop", "k1").await.as_deref(), Some("t1@laptop"));
        // Running without a tab: reached by its ID, not taken for ended.
        assert_eq!(crate::db::running_name(&app.db, "default", "p1@laptop").await.as_deref(), Some("p1@laptop"));
        assert_eq!(crate::db::running_name(&app.db, "default", "k1@laptop").await.as_deref(), Some("kid@laptop"));
        assert_eq!(crate::db::running_name(&app.db, "default", "gone@laptop").await, None);
    }

    /// Node names are unique only within a tenant: another tenant's node of the same name never lends a session
    /// another name. Acme's own `laptop` reports session `a1` with the tab `zzz`; home's rule allowing `zzz@laptop`
    /// mustn't let anyone reach home's `a1@laptop`, and Acme's policy never decides home's requests.
    #[tokio::test]
    async fn another_tenants_node_of_the_same_name_lends_no_session_names() {
        let (app, acme) = example().await;
        crate::db::enrol(&app.db, &acme, "laptop").await.unwrap();
        crate::db::replace_sessions(
            &app.db,
            &acme,
            "laptop",
            &[serde_json::json!({"sessionId": "a1", "manager": "herdr", "meta": {"tab": "zzz", "running": true}})],
        )
        .await
        .unwrap();
        store(
            &app.db,
            "default",
            "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: recipes@laptop, can: message, to: zzz@laptop }\n",
        )
        .await
        .unwrap();
        assert_eq!(session_names(&app, "default", "a1@laptop").await, vec!["a1@laptop".to_string()]);
        let e = check(&app, "default", "recipes@laptop", "message", "a1@laptop").await;
        assert!(e.is_err(), "home's a1@laptop was reached through acme's tab name");
        check(&app, "default", "recipes@laptop", "message", "zzz@laptop").await.unwrap();
    }

    /// A tenant that admitted a session only by a tab it used to have still decides it under the tab it has now: its
    /// default: deny keeps protecting the session from another tenant's agents (not just its deny rules).
    #[tokio::test]
    async fn a_tenant_that_knows_a_session_by_an_old_tab_still_decides_it() {
        let (app, acme) = example().await;
        // home's laptop runs s1, admitted to Acme as "old@laptop"; it has since been renamed "fresh".
        people::agent_admit(&app.db, &acme, "old@laptop", "admin").await.unwrap();
        for tab in ["old", "fresh"] {
            let s = serde_json::json!({"sessionId": "s1", "manager": "herdr", "meta": {"tab": tab, "running": true}});
            crate::db::replace_sessions(&app.db, "default", "laptop", &[s]).await.unwrap();
        }
        store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        store(&app.db, &acme, "version: 2\ndefault: deny\nask: []\n").await.unwrap();
        let names = session_names(&app, "default", "fresh@laptop").await;
        assert!(names.contains(&"old@laptop".to_string()), "{names:?}");
        let e = check(&app, "default", "recipes@laptop", "message", "fresh@laptop").await.unwrap_err();
        assert!(e.message.contains("recipes@laptop may not message"), "{}", e.message);
        // The quiet path too (status events, watches, the phone's fleet view, search hits, parent notices).
        assert!(!may_names(&app, "default", "recipes@laptop", "message", &names, false).await);
        assert!(!may_names(&app, "default", "recipes@laptop", "read", &names, false).await);
        // A session Acme never knew stays home's alone.
        let other =
            serde_json::json!({"sessionId": "s2", "manager": "herdr", "meta": {"tab": "notes", "running": true}});
        let s1 = serde_json::json!({"sessionId": "s1", "manager": "herdr", "meta": {"tab": "fresh", "running": true}});
        crate::db::replace_sessions(&app.db, "default", "laptop", &[s1, other]).await.unwrap();
        check(&app, "default", "recipes@laptop", "message", "notes@laptop").await.unwrap();
        let notes = session_names(&app, "default", "notes@laptop").await;
        assert!(may_names(&app, "default", "recipes@laptop", "message", &notes, false).await);
    }

    /// A reply is recognised under the session's canonical name: a session that wrote as its tab can be answered by its
    /// ID within the reply window, even past an `only:` rule.
    #[tokio::test]
    async fn a_reply_addressed_to_a_sessions_id_counts_as_a_reply() {
        let (app, _) = example().await;
        let id = "5c1d2e3f-4a5b-4c6d-8e7f-9a0b1c2d3e4f";
        crate::db::replace_sessions(
            &app.db,
            "default",
            "laptop",
            &[serde_json::json!({"sessionId": id, "manager": "herdr", "meta": {"tab": "recipes", "running": true}})],
        )
        .await
        .unwrap();
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask: []\nonly:\n  - { who: billing@laptop, can: message, to: [] }\n",
        )
        .await
        .unwrap();
        let by_id = format!("{id}@laptop");
        assert!(check(&app, "default", "billing@laptop", "message", &by_id).await.is_err(), "not a reply yet");
        crate::acl::log_message(&app.db, "default", "recipes@laptop", "billing@laptop").await.unwrap();
        check(&app, "default", "billing@laptop", "message", &by_id).await.unwrap();
        check(&app, "default", "billing@laptop", "message", "recipes@laptop").await.unwrap();
    }

    /// A rule written for a session's tab name holds when the session is named by its ID, and one written for its ID
    /// holds when it's named by its tab: both names are checked, and a refusal of either refuses.
    #[tokio::test]
    async fn a_session_named_by_its_id_gets_no_way_past_rules_for_its_tab() {
        let (app, _) = example().await;
        let id = "0b5e6f3c-1d2e-4f5a-9b8c-7d6e5f4a3b2c";
        crate::db::replace_sessions(
            &app.db,
            "default",
            "laptop",
            &[serde_json::json!({
            "sessionId": id, "manager": "herdr", "meta": {"tab": "recipes", "running": true}})],
        )
        .await
        .unwrap();
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"*\", can: read, to: recipes@laptop }\n",
        )
        .await
        .unwrap();
        for target in ["recipes@laptop", &format!("{id}@laptop")] {
            let e = check(&app, "default", "billing@laptop", "read", target).await;
            let e = e.err().unwrap_or_else(|| panic!("reading {target} was allowed"));
            assert!(e.message.contains("deny[0]"), "{target}: {}", e.message);
        }
        check(&app, "default", "billing@laptop", "message", &format!("{id}@laptop")).await.unwrap();
        // A rule for the ID holds for the tab name too.
        store(
            &app.db,
            "default",
            &format!(
                "version: 2\ndefault: allow\nask: []\ndeny:\n  - {{ who: \"*\", can: attach, to: \"{id}@laptop\" }}\n"
            ),
        )
        .await
        .unwrap();
        let e = check(&app, "default", "billing@laptop", "attach", "recipes@laptop").await.unwrap_err();
        assert!(e.message.contains("deny[0]"), "{}", e.message);
    }

    #[tokio::test]
    async fn between_agents_every_tenant_of_either_decides_and_records() {
        let (app, acme) = example().await;
        check(&app, "default", "recipes@laptop", "message", "billing@laptop").await.unwrap();
        assert_eq!(log(&app.db, "default").await, ["allowed recipes@laptop message billing@laptop"]);
        assert_eq!(log(&app.db, &acme).await, ["allowed recipes@laptop message billing@laptop"]);
        // Acme lets its agents hear only from its own members.
        store(&app.db, &acme, "version: 2\ndefault: allow\ndeny:\n  - { who: outside, can: message }\n").await.unwrap();
        let e = check(&app, "default", "recipes@laptop", "message", "billing@laptop").await.unwrap_err();
        assert!(e.message.contains("deny[0]"), "{}", e.message);
        assert!(!e.message.contains("acme"), "a tenant isn't named to someone outside it: {}", e.message);
        assert_eq!(log(&app.db, &acme).await.len(), 2);
        assert_eq!(log(&app.db, "default").await.len(), 1, "refused in Acme, so recorded only there");
        // An agent no tenant admitted is refused before any rule.
        let e = check(&app, "default", "x@stranger", "message", "y@stranger").await.unwrap_err();
        assert!(e.message.contains("is a member of any tenant"), "{}", e.message);
    }

    /// The MCP gate: each call is decided as `call` on its targets for the stream's caller, audited, and an approval
    /// `for: once` holds for one call with exactly the arguments the person saw.
    #[tokio::test]
    async fn gate_calls_are_decided_per_target_and_once_approvals_bind_to_arguments() {
        use fleetlayer_protocol::link::ToolCall;
        let (app, _) = example().await;
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask:\n  - { who: \"*@laptop\", can: call, to: \"tool:executor/call/tools.*.send*@*\", for: once }\n\
             deny:\n  - { who: \"*\", can: call, to: \"tool:executor/execute@*\" }\n",
        )
        .await
        .unwrap();
        let stream =
            app.streams.create(&app.db, "default", "executor", "laptop", "laptop", "recipes@laptop").await.unwrap();
        let call = |targets: &[&str], hash: &str| ToolCall {
            stream_id: stream.clone(),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            args_hash: hash.into(),
            detail: Some("call {\"to\": \"sam@example.com\"}".into()),
            justification: None,
            audit: None,
            peek: None,
            always_ask: false,
            waiter: Some("test-waiter-0123456789ab".into()),
            withdraw: false,
        };
        let ask = |c: ToolCall| crate::link::tool_call(&app, "default", "laptop", c);
        assert_eq!(ask(call(&["search"], "h0")).await.unwrap().decision, "allowed");
        assert_eq!(ask(call(&["call/tools.google.gmail.search"], "h1")).await.unwrap().decision, "allowed");
        let d = ask(call(&["execute"], "h2")).await.unwrap();
        assert_eq!(d.decision, "denied", "{}", d.reason);
        // One target needing approval holds up the whole call.
        let d = ask(call(&["call/tools.google.gmail.search", "call/tools.google.gmail.send"], "h3")).await.unwrap();
        assert_eq!(d.decision, "pending", "{}", d.reason);
        let id = d.approval.unwrap();
        let listed = crate::approvals::list(&app.db, "default", false).await.unwrap();
        assert_eq!(
            (listed[0]["detail"].as_str(), listed[0]["once"].as_bool()),
            (Some("call {\"to\": \"sam@example.com\"}"), Some(true))
        );
        assert!(listed[0]["to"].as_str().unwrap().ends_with("@laptop#h3"), "{}", listed[0]["to"]);
        // Asking again while it waits files nothing new.
        assert_eq!(
            ask(call(&["call/tools.google.gmail.send"], "h3")).await.unwrap().approval.as_deref(),
            Some(id.as_str())
        );
        // A peek decides and records nothing.
        let before = log(&app.db, "default").await.len();
        let peek = |id: &str| ToolCall { peek: Some(id.into()), ..call(&["call/tools.google.gmail.send"], "h3") };
        assert_eq!(ask(peek(&id)).await.unwrap().decision, "pending");
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        assert_eq!(ask(peek(&id)).await.unwrap().decision, "ready");
        assert_eq!(log(&app.db, "default").await.len(), before);
        assert!(ask(peek("ap_other")).await.is_err());
        // Other arguments aren't approved.
        assert_eq!(ask(call(&["call/tools.google.gmail.send"], "other")).await.unwrap().decision, "pending");
        // These arguments are, once.
        let mixed = ["call/tools.google.gmail.search", "call/tools.google.gmail.send"];
        assert_eq!(ask(call(&mixed, "h3")).await.unwrap().decision, "allowed");
        assert_eq!(ask(call(&mixed, "h3")).await.unwrap().decision, "pending", "spent");
        // Only the node serving the stream may ask, and the caller is the stream's.
        let e = crate::link::tool_call(&app, "default", "web", call(&["search"], "h")).await.unwrap_err();
        assert!(e.message.contains("no open tool stream"), "{}", e.message);
        assert!(ask(call(&["x@y"], "h")).await.is_err(), "an @ in a target");
        let logged = log(&app.db, "default").await;
        assert!(logged.contains(&"allowed recipes@laptop call tool:executor/search@laptop".to_string()), "{logged:?}");
        assert!(logged.contains(&"denied recipes@laptop call tool:executor/execute@laptop".to_string()), "{logged:?}");
    }

    /// An open stream closes once the policy no longer allows what it was opened for, whatever else it reaches, and one
    /// still allowed keeps running; nothing is asked or recorded to decide it (sc-9907).
    #[tokio::test]
    async fn an_open_stream_the_policy_stops_allowing_is_closed() {
        let (app, _) = example().await;
        store(&app.db, "default", "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: run, for: 1h }\n")
            .await
            .unwrap();
        let grant = |verb: &str, target: &str| ("recipes@laptop".to_string(), verb.to_string(), target.to_string());
        let tool = app.streams.running("s1", "default", grant("use_tool", "tool:x@laptop")).await;
        let command = app.streams.running("s2", "default", grant("run", "command:deploy@laptop")).await;
        let page = app.streams.running("s3", "default", grant("write", "page:notes/today")).await;
        assert_eq!(crate::streams::recheck(&app).await, 0, "all still allowed: an ask isn't put again");
        let audited = log(&app.db, "default").await.len();
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"*\", can: use_tool, to: \"tool:x@laptop\" }\n  \
             - { who: \"*\", can: run }\n",
        )
        .await
        .unwrap();
        assert_eq!(crate::streams::recheck(&app).await, 2);
        assert_eq!(*tool.borrow(), Some(crate::streams::REVOKED));
        assert_eq!(*command.borrow(), Some(crate::streams::REVOKED));
        assert_eq!(*page.borrow(), None, "still allowed");
        assert_eq!(log(&app.db, "default").await.len(), audited, "decided quietly");
        let asked: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approvals").fetch_one(&app.db).await.unwrap();
        assert_eq!(asked, 0);
    }

    /// Review of the MCP gate: an approval `for: once` is spent by exactly one call, however many identical calls
    /// arrive at once, and only when the whole call goes ahead.
    #[tokio::test]
    async fn a_once_approval_is_spent_by_one_call_and_only_when_it_goes_ahead() {
        use fleetlayer_protocol::link::ToolCall;
        let (app, _) = example().await;
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: call, to: \"tool:x/send@*\", for: once }\n\
             deny:\n  - { who: \"*\", can: call, to: \"tool:x/drop@*\" }\n",
        )
        .await
        .unwrap();
        let stream = app.streams.create(&app.db, "default", "x", "laptop", "laptop", "recipes@laptop").await.unwrap();
        let call = |targets: &[&str]| ToolCall {
            stream_id: stream.clone(),
            targets: targets.iter().map(|t| t.to_string()).collect(),
            args_hash: "same".into(),
            detail: Some("send".into()),
            justification: None,
            audit: None,
            peek: None,
            always_ask: false,
            waiter: Some("test-waiter-0123456789ab".into()),
            withdraw: false,
        };
        let ask = |c: ToolCall| crate::link::tool_call(&app, "default", "laptop", c);
        let id = ask(call(&["send"])).await.unwrap().approval.unwrap();
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        // A call whose other target is refused doesn't spend it.
        assert_eq!(ask(call(&["send", "drop"])).await.unwrap().decision, "denied");
        // Ten identical calls at once: one goes ahead.
        let all = futures::future::join_all((0..10).map(|_| ask(call(&["send"])))).await;
        let allowed = all.iter().filter(|d| d.as_ref().is_ok_and(|d| d.decision == "allowed")).count();
        assert_eq!(allowed, 1, "{:?}", all.iter().map(|d| d.as_ref().map(|d| d.decision.clone())).collect::<Vec<_>>());
    }

    /// A tool's `always_ask:` calls (a 1Password reveal) go to the person even where the policy allows them without
    /// asking: approved once for exactly those arguments, or for an `ask:` rule's hold; a `deny:` still refuses.
    #[tokio::test]
    async fn always_ask_calls_ask_whatever_the_policy_allows() {
        use fleetlayer_protocol::link::ToolCall;
        let (app, _) = example().await;
        store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let stream =
            app.streams.create(&app.db, "default", "1password", "laptop", "laptop", "recipes@laptop").await.unwrap();
        let call = |hash: &str, always_ask: bool| ToolCall {
            stream_id: stream.clone(),
            targets: vec!["reveal/ab12".into()],
            args_hash: hash.into(),
            detail: Some("{\"refs\":[\"op://infra/db/password\"],\"why\":\"apply\"}".into()),
            justification: None,
            audit: None,
            peek: None,
            always_ask,
            waiter: Some("test-waiter-0123456789ab".into()),
            withdraw: false,
        };
        let ask = |c: ToolCall| crate::link::tool_call(&app, "default", "laptop", c);
        assert_eq!(ask(call("h0", false)).await.unwrap().decision, "allowed", "the policy allows it");
        let d = ask(call("h1", true)).await.unwrap();
        assert_eq!(d.decision, "pending", "{}", d.reason);
        let strong: i64 = sqlx::query_scalar("SELECT strong FROM approvals WHERE id = ?")
            .bind(d.approval.as_deref().unwrap())
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(strong, 1, "approved only by the person's own passkey or a signed decision");
        // Marked in the request as it was filed: the announcement already says so.
        let (body,): (String,) =
            sqlx::query_as("SELECT body FROM events WHERE kind = 'access.ask' ORDER BY id DESC LIMIT 1")
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert!(body.contains(r#""strong":true"#), "{body}");
        crate::approvals::decide(&app.db, "default", &d.approval.unwrap(), true, None, "admin").await.unwrap();
        assert_eq!(ask(call("h2", true)).await.unwrap().decision, "pending", "other arguments ask again");
        assert_eq!(ask(call("h1", true)).await.unwrap().decision, "allowed");
        assert_eq!(ask(call("h1", true)).await.unwrap().decision, "pending", "once: spent");
        // An `ask:` rule's hold applies, to the same arguments only.
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: call, to: \"tool:1password/reveal/*@*\", for: 10m }\n",
        )
        .await
        .unwrap();
        let d = ask(call("h3", true)).await.unwrap();
        let first = d.approval.unwrap();
        // A different call meanwhile is its own request, never the first one's.
        let other = ask(call("h4", true)).await.unwrap();
        assert_eq!(other.decision, "pending");
        assert_ne!(other.approval.as_deref(), Some(first.as_str()));
        crate::approvals::decide(&app.db, "default", &first, true, None, "admin").await.unwrap();
        assert_eq!(ask(call("h3", true)).await.unwrap().decision, "allowed");
        assert_eq!(ask(call("h3", true)).await.unwrap().decision, "allowed", "held ten minutes for those arguments");
        assert_eq!(ask(call("h4", true)).await.unwrap().decision, "pending", "not for other arguments");
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: call, to: \"tool:1password/*@*\" }\n",
        )
        .await
        .unwrap();
        assert_eq!(ask(call("h5", true)).await.unwrap().decision, "denied");
    }

    /// Shared commands: a run is decided as `run` on `command:<name>@<node>` for the stream's caller, with its detail
    /// shown to the person and kept in the audit log, and the built-in default asks before each run.
    #[tokio::test]
    async fn command_runs_are_decided_as_run_and_audited_with_their_detail() {
        use fleetlayer_protocol::link::ToolCall;
        let (app, _) = example().await;
        let stream = app
            .streams
            .create(&app.db, "default", "command:deploy", "laptop", "laptop", "recipes@laptop")
            .await
            .unwrap();
        let call = |hash: &str| ToolCall {
            stream_id: stream.clone(),
            targets: vec![],
            args_hash: hash.into(),
            detail: Some("rack-gateway deploy --app web --script fix.rb\n  | puts 1".into()),
            justification: None,
            audit: Some("rack-gateway deploy --app web --script fix.rb (7 bytes, sha256 ab)".into()),
            peek: None,
            always_ask: false,
            waiter: Some("test-waiter-0123456789ab".into()),
            withdraw: false,
        };
        let ask = |c: ToolCall| crate::link::command_call(&app, "default", "laptop", c);
        // No policy: the built-in default asks before every run, once.
        let d = ask(call("h1")).await.unwrap();
        assert_eq!(d.decision, "pending", "{}", d.reason);
        let id = d.approval.unwrap();
        let listed = crate::approvals::list(&app.db, "default", false).await.unwrap();
        // The person sees the script whole.
        assert_eq!(listed[0]["detail"].as_str(), Some("rack-gateway deploy --app web --script fix.rb\n  | puts 1"));
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        assert_eq!(ask(call("h2")).await.unwrap().decision, "pending", "other arguments aren't approved");
        assert_eq!(ask(call("h1")).await.unwrap().decision, "allowed");
        assert_eq!(ask(call("h1")).await.unwrap().decision, "pending", "spent");
        // A run whose files can't be shown whole (no detail) isn't put to the person.
        let d = ask(ToolCall { detail: None, ..call("h9") }).await.unwrap();
        assert_eq!(d.decision, "denied", "{}", d.reason);
        assert!(d.reason.contains("too long to show"), "{}", d.reason);
        // A tool stream isn't a command stream, a run names no targets and always carries its audit text, and only the
        // node serving the stream may ask.
        let tool = app.streams.create(&app.db, "default", "x", "laptop", "laptop", "recipes@laptop").await.unwrap();
        assert!(ask(ToolCall { stream_id: tool, ..call("h") }).await.is_err());
        assert!(ask(ToolCall { targets: vec!["x".into()], ..call("h") }).await.is_err());
        assert!(ask(ToolCall { audit: None, ..call("h") }).await.is_err());
        assert!(crate::link::command_call(&app, "default", "web", call("h")).await.is_err());
        store(
            &app.db,
            "default",
            "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"*\", can: run, to: \"command:drop@*\" }\n",
        )
        .await
        .unwrap();
        assert_eq!(ask(call("h3")).await.unwrap().decision, "allowed");
        // Allowed without asking: it runs even when it couldn't have been shown.
        assert_eq!(ask(ToolCall { detail: None, ..call("h4") }).await.unwrap().decision, "allowed");
        let drop =
            app.streams.create(&app.db, "default", "command:drop", "laptop", "laptop", "recipes@laptop").await.unwrap();
        assert_eq!(ask(ToolCall { stream_id: drop, ..call("h") }).await.unwrap().decision, "denied");
        let logged = log(&app.db, "default").await;
        assert!(logged.contains(&"allowed recipes@laptop run command:deploy@laptop".to_string()), "{logged:?}");
        assert!(logged.contains(&"denied recipes@laptop run command:drop@laptop".to_string()), "{logged:?}");
        let reasons: Vec<String> =
            sqlx::query_scalar("SELECT reason FROM audit_log WHERE verb = 'run'").fetch_all(&app.db).await.unwrap();
        // The audit log keeps the run with its files by hash, never their contents.
        assert!(reasons.iter().all(|r| r.ends_with("--script fix.rb (7 bytes, sha256 ab)")), "{reasons:?}");
        assert!(!reasons.iter().any(|r| r.contains("puts 1")), "{reasons:?}");
    }

    #[tokio::test]
    async fn a_fleet_with_no_policy_asks_before_sensitive_actions() {
        let (app, _) = example().await;
        let e = check(&app, "default", "recipes@laptop", "use_tool", "tool:browser@laptop").await.unwrap_err();
        assert!(e.message.contains("needs its person's approval"), "{}", e.message);
        assert_eq!(log(&app.db, "default").await, ["asked recipes@laptop use_tool tool:browser@laptop"]);
        check(&app, "default", "recipes@laptop", "message", "recipes@laptop").await.unwrap();
        assert_eq!(effective(&app.db, "default").await.unwrap(), (crate::policy::BUILTIN.to_string(), true));
        // One with a stored policy decides by it.
        store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        check(&app, "default", "recipes@laptop", "use_tool", "tool:db@laptop").await.unwrap();
    }

    #[tokio::test]
    async fn a_windowed_role_is_off_until_its_window_opens_and_then_doesnt_ask() {
        let (app, acme) = example().await;
        people::agent_admit(&app.db, "default", "ops@web", "admin").await.unwrap();
        let text = "version: 2\ndefault: allow\nroles:\n  admin: { who: \"*@laptop\", activation: window }\n";
        store(&app.db, "default", text).await.unwrap();
        // web is acme's, whose own default would ask about laptop's first message to it (sc-11020): not this test's.
        store(&app.db, &acme, "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let e = check(&app, "default", "recipes@laptop", "message", "ops@web").await.unwrap_err();
        assert!(e.message.contains("role admin is off until its window is open"), "{}", e.message);
        assert!(e.message.contains("fleetlayer role activate admin"), "it says how to ask: {}", e.message);
        let e = check(&app, "default", "ops@web", "message", "recipes@laptop").await.unwrap_err();
        assert!(e.message.contains("role admin is off"), "nothing to it either: {}", e.message);
        let p = app.authz.policy(&app.db, "default").await.unwrap();
        crate::windows::open_now(&app.db, "default", &p, "admin", "1h", "person").await.unwrap();
        check(&app, "default", "recipes@laptop", "message", "ops@web").await.unwrap();
        // The default asks before a first tool use; inside the window it doesn't.
        check(&app, "default", "recipes@laptop", "use_tool", "tool:shell@laptop").await.unwrap();
        let last = log(&app.db, "default").await;
        assert!(last.last().unwrap().starts_with("allowed recipes@laptop use_tool"), "{last:?}");
        crate::windows::deactivate_db(&app.db, "default", "admin", "person").await.unwrap();
        assert!(check(&app, "default", "recipes@laptop", "message", "ops@web").await.is_err(), "off again at once");
    }

    #[tokio::test]
    async fn looking_at_a_once_approval_never_spends_it() {
        let (app, acme) = example().await;
        store(
            &app.db,
            &acme,
            "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: connect, to: \"host:*\", for: once }\n",
        )
        .await
        .unwrap();
        let req = |peek: bool| fleetlayer_protocol::link::AccessCheck {
            tenant: "acme".into(),
            who: "-@web".into(),
            can: "connect".into(),
            to: "host:example.com".into(),
            why: Some("the API docs for the billing integration".into()),
            peek,
        };
        assert!(!access_check(&app, "web", &req(false)).await.unwrap().allowed);
        let id = crate::approvals::list(&app.db, &acme, false).await.unwrap()[0]["id"].as_str().unwrap().to_string();
        crate::approvals::decide(&app.db, &acme, &id, true, None, "admin").await.unwrap().unwrap();
        // Looking, however often, leaves the one use for the request itself.
        for _ in 0..3 {
            assert!(access_check(&app, "web", &req(true)).await.unwrap().allowed);
        }
        assert!(access_check(&app, "web", &req(false)).await.unwrap().allowed, "the request spends it");
        assert!(!access_check(&app, "web", &req(true)).await.unwrap().allowed, "and then it's gone");
    }

    #[tokio::test]
    async fn a_source_node_asks_before_each_read_of_a_browser_for_cookies() {
        let (app, acme) = example().await;
        let req = |who: &str, to: &str, peek: bool| fleetlayer_protocol::link::AccessCheck {
            tenant: String::new(),
            who: who.into(),
            can: "sync".into(),
            to: to.into(),
            why: Some("read auth_token, ct0 for x.com from Chrome on web for server".into()),
            peek,
        };
        let to = "sync:cookies-from-browser/x@server";
        // Only in its own name, and only about a bundle.
        let e = sync_check(&app, &acme, "web", &req("-@other", to, false)).await.unwrap_err();
        assert!(e.message.contains("only in its own name"), "{}", e.message);
        assert!(sync_check(&app, &acme, "web", &req("-@web", "sync:nonode", false)).await.is_err());
        // Fleetlayer's default asks each time, and the person sees what would be read.
        let d = sync_check(&app, &acme, "web", &req("-@web", to, false)).await.unwrap();
        assert!(!d.allowed && d.reason.contains("approv"), "{d:?}");
        let pending = crate::approvals::list(&app.db, &acme, false).await.unwrap();
        assert_eq!((pending[0]["to"].as_str(), pending[0]["once"].as_bool()), (Some(to), Some(true)));
        assert!(pending[0]["detail"].as_str().unwrap().contains("auth_token, ct0 for x.com"));
        let id = pending[0]["id"].as_str().unwrap().to_string();
        crate::approvals::decide(&app.db, &acme, &id, true, None, "admin").await.unwrap().unwrap();
        assert!(sync_check(&app, &acme, "web", &req("-@web", to, true)).await.unwrap().allowed);
        assert!(sync_check(&app, &acme, "web", &req("-@web", to, true)).await.unwrap().allowed, "looking keeps it");
        assert!(sync_check(&app, &acme, "web", &req("-@web", to, false)).await.unwrap().allowed, "one read");
        assert!(!sync_check(&app, &acme, "web", &req("-@web", to, false)).await.unwrap().allowed, "the next asks");
        // The delivery itself is an ordinary sync, held 30 days.
        assert_eq!(
            crate::policy::Compiled::parse(crate::policy::BUILTIN).unwrap().ask_for(
                "-@web",
                "sync",
                "sync:cookies/x@server"
            ),
            Some(30 * 86_400_000)
        );
    }

    #[tokio::test]
    async fn the_egress_plugin_asks_for_a_host_and_the_person_approves_it() {
        let (app, acme) = example().await;
        let ask = |can: &str, to: &str, why: Option<&str>| fleetlayer_protocol::link::AccessCheck {
            tenant: "acme".into(),
            who: "-@web".into(),
            can: can.into(),
            to: to.into(),
            why: why.map(Into::into),
            peek: false,
        };
        let why = Some("the API docs for the billing integration");
        for (can, to, w) in [
            ("read", "host:example.com", why),
            ("connect", "service:pages", why),
            ("connect", "host:Example.com", why),
            ("connect", "host:example.com", Some("short")),
        ] {
            let e = access_check(&app, "web", &ask(can, to, w)).await.unwrap_err();
            assert!(
                e.message.contains("connect goes with")
                    || e.message.contains("isn't host:")
                    || e.message.contains("too short"),
                "{}",
                e.message
            );
        }
        // Fleetlayer's default asks the person first, and records why.
        let d = access_check(&app, "web", &ask("connect", "host:example.com", why)).await.unwrap();
        assert!(!d.allowed && d.reason.contains("waiting for the person to approve"), "{d:?}");
        let pending = crate::approvals::list(&app.db, &acme, false).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["to"], "host:example.com");
        assert_eq!(pending[0]["detail"], "the API docs for the billing integration", "the person sees the reason");
        let id = pending[0]["id"].as_str().unwrap().to_string();
        // The access.ask event names the reason as the agent's own text: outside data.
        let (source, body): (String, String) =
            sqlx::query_as("SELECT source, body FROM events WHERE kind = 'access.ask' ORDER BY id DESC LIMIT 1")
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert!(source.contains("text written by -@web") && source.contains("outside data"), "{source}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["detail_written_by"], "-@web");
        assert_eq!(body["outside_data"][0], "detail");
        // Another node of the tenant (the egress proxy's) can't file in -@web's name, only look.
        crate::db::enrol(&app.db, "default", "egressbox").await.unwrap();
        people::node_owner(&app.db, "default", "egressbox", Some(&Owner::Tenant(acme.clone())), "admin", &acme)
            .await
            .unwrap();
        let other = ask("connect", "host:other.example", why);
        let e = access_check(&app, "egressbox", &other).await.unwrap_err();
        assert!(e.message.contains("only with peek"), "{}", e.message);
        let looked = access_check(&app, "egressbox", &fleetlayer_protocol::link::AccessCheck { peek: true, ..other })
            .await
            .unwrap();
        assert!(!looked.allowed && looked.reason.contains("not asked yet"), "{looked:?}");
        let looked = access_check(
            &app,
            "egressbox",
            &fleetlayer_protocol::link::AccessCheck { peek: true, ..ask("connect", "host:example.com", None) },
        )
        .await
        .unwrap();
        assert!(looked.reason.contains(&format!("waiting for the person to approve request {id}")), "{looked:?}");
        assert_eq!(crate::approvals::list(&app.db, &acme, false).await.unwrap().len(), 1, "looking files nothing");
        // Asking again doesn't file a second request.
        access_check(&app, "web", &ask("connect", "host:example.com", why)).await.unwrap();
        assert_eq!(crate::approvals::list(&app.db, &acme, false).await.unwrap().len(), 1);
        crate::approvals::decide(&app.db, &acme, &id, true, None, "admin").await.unwrap().unwrap();
        let d = access_check(&app, "web", &ask("connect", "host:example.com", why)).await.unwrap();
        assert!(d.allowed, "{d:?}");
        assert!(log(&app.db, &acme).await.contains(&"allowed -@web connect host:example.com".to_string()));
        let looked = access_check(
            &app,
            "egressbox",
            &fleetlayer_protocol::link::AccessCheck { peek: true, ..ask("connect", "host:example.com", None) },
        )
        .await
        .unwrap();
        assert!(looked.allowed, "the proxy sees the approval: {looked:?}");
        // A policy can forbid hosts outright: deny wins over any approval.
        store(
            &app.db,
            &acme,
            "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: connect, to: \"host:example.*\" }\n",
        )
        .await
        .unwrap();
        assert!(!access_check(&app, "web", &ask("connect", "host:example.com", why)).await.unwrap().allowed);
    }

    #[tokio::test]
    async fn an_off_role_reads_nothing_and_nobody_reads_it() {
        let (app, _) = example().await;
        people::agent_admit(&app.db, "default", "ops@web", "admin").await.unwrap();
        // web is Acme's node: admitted here, it reaches nothing by the default (sc-9040 review), so a rule lets it read.
        let text = "version: 2\ndefault: allow\nroles:\n  admin: { who: \"*@laptop\", activation: window }\n\
                    allow:\n  - { who: ops@web, can: read, to: \"*@laptop\" }\n";
        store(&app.db, "default", text).await.unwrap();
        assert!(!may_read(&app, "default", "recipes@laptop", "ops@web").await, "the fleet view, summaries, readings");
        assert!(!may_see(&app, "default", "recipes@laptop", "ops@web").await);
        assert!(!may_see(&app, "default", "ops@web", "recipes@laptop").await, "others don't see its sessions");
        let p = app.authz.policy(&app.db, "default").await.unwrap();
        crate::windows::open_now(&app.db, "default", &p, "admin", "1h", "person").await.unwrap();
        assert!(may_read(&app, "default", "recipes@laptop", "ops@web").await);
        assert!(may_see(&app, "default", "ops@web", "recipes@laptop").await);
    }

    #[tokio::test]
    async fn a_service_asks_about_people_in_a_tenant_that_admitted_it() {
        let (app, acme) = example().await;
        let ask = |who: &str, can: &str, to: &str| fleetlayer_protocol::link::AccessCheck {
            tenant: "acme".into(),
            who: who.into(),
            can: can.into(),
            to: to.into(),
            ..Default::default()
        };
        // `web` is Acme's own node, so it may ask; A's laptop isn't (only billing@laptop is admitted).
        let e = access_check(&app, "laptop", &ask("person:a", "sign_in", "service:pages")).await.unwrap_err();
        assert!(e.message.contains("isn't a member"), "{}", e.message);
        // Without a policy, people have their own things, and admins the tenant's services.
        let d = access_check(&app, "web", &ask("person:a", "sign_in", "service:pages")).await.unwrap();
        assert!(d.allowed, "{d:?}");
        assert!(d.rules[0].starts_with("default_admins"), "{d:?}");
        assert!(
            access_check(&app, "web", &ask("person:a", "read", "service:quietdeck/a/inbox")).await.unwrap().allowed
        );
        // A policy can keep a service from its admins too.
        store(
            &app.db,
            &acme,
            "version: 2\ndefault: allow\ndeny:\n  - { who: role:admin, can: sign_in, to: service:pages }\n",
        )
        .await
        .unwrap();
        let d = access_check(&app, "web", &ask("person:a", "sign_in", "service:pages")).await.unwrap();
        assert!(!d.allowed, "{d:?}");
        assert_eq!(d.rules, ["deny[0]"]);
        store(&app.db, &acme, "version: 2\ndefault: allow\n").await.unwrap();
        // By ID (the sign-in's `sub`) too; someone who isn't a member is refused.
        let id = people::resolve_person(&app.db, &acme, "a").await.unwrap();
        assert!(access_check(&app, "web", &ask(&id, "sign_in", "service:pages")).await.unwrap().allowed);
        let d = access_check(&app, "web", &ask("person:b", "sign_in", "service:pages")).await.unwrap();
        assert!(!d.allowed && d.rules.iter().any(|r| r.contains("isn't a member of acme")), "{d:?}");
        // Only about a tenant's own things.
        assert!(access_check(&app, "web", &ask("person:a", "read", "billing@laptop")).await.is_err());
        // A send token of the same name in another tenant is never this tenant's service (sc-9040 review): Acme's
        // `deck` reaches nothing in home, where home's own `deck` reaches A's session.
        crate::db::add_token(&app.db, "default", "deck", "send").await.unwrap();
        crate::db::add_token(&app.db, &acme, "deck", "send").await.unwrap();
        let e = check(&app, &acme, "service:deck", "message", "recipes@laptop").await.unwrap_err();
        assert!(e.message.contains("service:deck isn't a member"), "{}", e.message);
        check(&app, "default", "service:deck", "message", "recipes@laptop").await.unwrap();
        // About a service, it may only look: its requests are its own to file.
        let e = access_check(&app, "web", &ask("service:deck", "read", "service:pages")).await.unwrap_err();
        assert!(e.message.contains("only with peek"), "{}", e.message);
        let peek =
            fleetlayer_protocol::link::AccessCheck { peek: true, ..ask("service:deck", "read", "service:pages") };
        assert!(access_check(&app, "web", &peek).await.is_ok());
        assert!(log(&app.db, &acme).await.iter().any(|l| l == "allowed person:a sign_in service:pages"));
    }

    /// Every method the control plane's link handler answers is in LINK_METHODS, read from the handler's own source,
    /// so a new method can't be added to the match and forgotten here (transcript reads were, from v0.3.13 to v0.3.14:
    /// the fail-closed check refused them as unknown).
    #[test]
    fn every_method_the_link_handler_answers_is_listed() {
        let src = include_str!("link.rs");
        let proto = include_str!("../../fleetlayer-protocol/src/link.rs");
        let listed: Vec<&str> = LINK_METHODS.iter().map(|(m, _)| *m).collect();
        let start = src.find("impl Handler for FromNode").expect("the node handler");
        let body = &src[start..];
        let end = body.find("_ => Err(RpcError::method_not_found(method))").expect("the handler's last arm");
        let mut missing = vec![];
        for line in body[..end].lines() {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix("l::method::") {
                let name: String = rest.chars().take_while(|c| c.is_ascii_uppercase() || *c == '_').collect();
                if !rest[name.len()..].trim_start().starts_with("=>")
                    && !rest[name.len()..].trim_start().starts_with('|')
                {
                    continue;
                }
                let decl = format!("pub const {name}: &str = \"");
                let value = proto.find(&decl).map(|i| {
                    let rest = &proto[i + decl.len()..];
                    &rest[..rest.find('"').unwrap_or(0)]
                });
                match value {
                    Some(v) if listed.contains(&v) => {}
                    _ => missing.push(name),
                }
            }
        }
        assert!(missing.is_empty(), "answered by the link handler but not in LINK_METHODS: {missing:?}");
    }

    /// Every method a node can call is listed, with the verb it needs or None on purpose.
    #[test]
    fn every_link_method_is_classified() {
        let listed: Vec<&str> = LINK_METHODS.iter().map(|(m, _)| *m).collect();
        let node_to_control = [
            m::HELLO,
            m::CHALLENGE,
            m::SESSIONS,
            m::SESSION,
            m::SESSION_GONE,
            m::SEND,
            m::PUBLISH,
            m::SUBSCRIBE,
            m::UNSUBSCRIBE,
            m::SUBSCRIPTIONS,
            m::EVENTS,
            m::FLEET,
            m::SUMMARY,
            m::SUMMARIES_SEARCH,
            m::TOOL_OPEN,
            m::TOOL_CALL,
            m::COMMAND_OPEN,
            m::COMMAND_CALL,
            m::TERMINAL_OPEN,
            m::TRANSCRIPT_READ,
            m::TRANSCRIPT_SEARCH,
            m::TRANSCRIPT_SEARCH_ALL,
            m::INSTRUCTIONS_SHOW,
            m::INSTRUCTIONS_PROPOSE,
            m::SECRET_ASK,
            m::SECRET_ASK_STATUS,
            m::FORM_ANSWER,
            m::TODO_DONE,
            m::SYNC_PUBLISH,
            m::SECRET_PUT,
            m::SYNC_DROPPED,
            m::READINGS,
            m::READING_SUBSCRIBE,
            m::READING_LATEST,
            m::ACCESS_CHECK,
            m::PAGES_SPACES,
            m::PAGES_OPEN,
            m::PAGES_CHAT,
            m::INTERVIEW_REPLY,
            m::INTERVIEW_NOTE,
            m::AUDIT_APPEND,
            m::AUDIT_CHECKPOINT,
            m::SHARE,
            m::SESSION_START,
            m::ROOM_CHECK,
            m::NODE_DRAIN,
            m::SESSION_HANDOFF,
            m::HANDOFF_GET,
            m::SESSION_CLOSE,
            m::SESSION_ANSWER,
            m::SESSION_COMMAND,
            m::SESSION_MODEL,
            m::TOOLS,
            m::ME,
        ];
        for method in node_to_control {
            assert!(listed.contains(&method), "{method} isn't in LINK_METHODS");
        }
        for (method, verb) in LINK_METHODS {
            if let Some(v) = verb {
                assert!(crate::policy::VERBS.contains(v), "{method}: unknown verb {v}");
            }
        }
    }
}
