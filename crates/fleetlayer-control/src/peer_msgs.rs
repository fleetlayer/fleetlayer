//! Messages between connected fleets (federation stage 3 part B, sc-8088), over the link (`peer_link`).
//!
//! **Who may write to whom.** Each side keeps its own record and neither relies on the other's word:
//!
//! - **Pairs** (`fleetlayer-control peer pair add <peer> --local <tab>@<node> --remote <tab>@<node>`): one local agent
//!   and one named agent of one peer. `send`: `start` (may write first), `reply` (only within 24 hours of the remote
//!   agent's last delivered message), `none`. `receive`: whether the remote agent may write to it.
//! - **Opened agents** (`fleetlayer-control peer open <tab>@<node> --to collaborators`): any agent of a peer at that
//!   trust level may write to it, and it may reply within 24 hours. Guests (`guests:<door>`) come with the guest doors.
//!   An opened agent may not write to local sessions, start sessions or publish events, except through a local pair an
//!   admin made, and what it sends that way arrives framed as outside data.
//!
//! A message crosses only if the sender's side allows it (a pair that may send, or a reply within the window, and
//! `check_why`, so `deny` and `only` rules bind) and the receiving side allows it (a pair that receives, or the agent
//! opened to the peer's trust level). Pairs and opened agents trust the peer's control plane for the names it speaks
//! for: it's the only one that can say which of its agents sent something.
//!
//! **What's recorded.** Each side audits under one federation ID (`fx_` and 16 hex digits) with its own names for both
//! ends, the text's length and an HMAC of it (a per-plane key), never the text. A name no pair or opened agent matches
//! is never written as the peer sent it: it's "an unpaired name, length N, hmac …", since a peer controls it.
//!
//! **What a peer learns:** only whether its message was delivered. Not why, not whether the agent exists.

use std::time::Duration;

use fleetlayer_protocol::ext::{Delivered, DeliveryKind, From, Via};
use fleetlayer_protocol::link::{DeliverRequest, SendRequest};
use fleetlayer_protocol::rpc::RpcError;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::Row;

use crate::App;
use crate::db::Db;
use crate::peer_link::Peer;

/// The longest message across, in bytes.
pub const MAX_TEXT: usize = 16 * 1024;
/// Messages a peer may send here, and this plane there, in an hour (refused ones count too).
pub const PEER_HOUR: i64 = 120;
/// Messages one pair may carry each way in an hour, and in a day.
pub const PAIR_HOUR: i64 = 30;
pub const PAIR_DAY: i64 = 300;
/// How long a delivered message lets the local agent reply.
pub const REPLY_SECS: i64 = 24 * 3600;
/// How long federation IDs are kept against replays.
const FX_KEEP: i64 = 7 * 86_400;
/// How long to wait for the other plane's answer: under the 12 seconds a node waits for the control plane's.
const ANSWER: Duration = Duration::from_secs(10);

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

// ---------------------------------------------------------------- names

/// A node name or a peer name as this module takes it from another plane: letters, digits, `.`, `_` and `-`, at most
/// 64.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// An agent's name across planes, `<tab>@<node>`: the tab one line of at most 128 characters, the node plain.
pub fn valid_agent(s: &str) -> bool {
    match s.rsplit_once('@') {
        Some((tab, node)) => !tab.is_empty() && fleetlayer_protocol::ext::check_name("tab", tab).is_ok() && plain(node),
        None => false,
    }
}

/// A tab's name as it may appear in Fleetlayer's own words: plain, or with single spaces between plain words.
fn plain_tab(s: &str) -> bool {
    s.len() <= 64 && !s.contains("  ") && s.split(' ').all(plain)
}

/// How a peer's agent is shown: `tab (node)` when both are plain, otherwise quoted and cut.
fn shown(agent: &str) -> String {
    match agent.rsplit_once('@') {
        Some((tab, node)) if plain_tab(tab) && plain(node) => format!("{tab} ({node})"),
        _ => {
            // Quoted with quotes and backslashes escaped, so it can't close its own quotes.
            let s: String = fleetlayer_protocol::ext::one_line(agent).chars().take(64).collect();
            format!("{s:?}")
        }
    }
}

/// `to` names a peer's agent when its last part is an active peer of the tenant and the rest is `<tab>@<node>`. Peer
/// names are kept apart from node names (`peer invite`/`join` refuse a node's name), so this never takes a node.
pub async fn peer_target(app: &App, tenant: &str, to: &str) -> Option<(Peer, String)> {
    let (rest, last) = to.rsplit_once('@')?;
    if !rest.contains('@') || !plain(last) {
        return None;
    }
    // A node registered after the peer was named keeps its name: the message stays local.
    let node: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(last)
        .fetch_one(&app.db)
        .await
        .unwrap_or(1);
    if node > 0 {
        return None;
    }
    let name: Option<String> =
        sqlx::query_scalar("SELECT plane_id FROM peers WHERE tenant = ? AND name = ? AND state = 'active'")
            .bind(tenant)
            .bind(last)
            .fetch_optional(&app.db)
            .await
            .ok()
            .flatten();
    let peer = crate::peer_link::active_peer(&app.db, &name?).await?;
    Some((peer, rest.to_string()))
}

// ---------------------------------------------------------------- the per-plane key

async fn plane_key(db: &Db) -> Vec<u8> {
    let kept: Option<String> =
        sqlx::query_scalar("SELECT key FROM peer_keys WHERE name = 'hmac'").fetch_optional(db).await.ok().flatten();
    if let Some(k) = kept.and_then(|k| hex::decode(k).ok()) {
        return k;
    }
    let k: [u8; 32] = rand::random();
    let _ = sqlx::query("INSERT OR IGNORE INTO peer_keys (name, key) VALUES ('hmac', ?)")
        .bind(hex::encode(k))
        .execute(db)
        .await;
    let kept: Option<String> =
        sqlx::query_scalar("SELECT key FROM peer_keys WHERE name = 'hmac'").fetch_optional(db).await.ok().flatten();
    kept.and_then(|k| hex::decode(k).ok()).unwrap_or(k.to_vec())
}

/// 16 hex digits of an HMAC of `data` with the plane's key: matchable in the records, unreadable from them.
async fn hmac16(db: &Db, data: &[u8]) -> String {
    let key = plane_key(db).await;
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(&key).expect("HMAC takes any key length");
    m.update(data);
    hex::encode(&m.finalize().into_bytes()[..8])
}

/// A name a peer sent, as it may be written down: as it is when a pair or opened agent matched it, otherwise only
/// its length and HMAC.
async fn recorded(db: &Db, name: &str, matched: bool) -> String {
    if matched {
        name.to_string()
    } else {
        format!("an unpaired name, length {}, hmac {}", name.chars().count(), hmac16(db, name.as_bytes()).await)
    }
}

// ---------------------------------------------------------------- pairs and opened agents

/// What makes a node too privileged to talk to another fleet: tools it shares (a browser, folders), the plane signer,
/// and secrets delivered to it (anything but its Claude and Codex sign-ins).
pub async fn privileged(db: &Db, tenant: &str, node: &str, signer_node: Option<&str>) -> Vec<String> {
    let mut out = vec![];
    let tools: Option<String> = sqlx::query_scalar("SELECT tools FROM node_tools WHERE tenant = ? AND node = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    let names: Vec<String> = tools
        .and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok())
        .unwrap_or_default()
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect();
    if !names.is_empty() {
        out.push(format!("it shares tools ({})", names.join(", ")));
    }
    let bundles: Vec<String> = sqlx::query(
        "SELECT DISTINCT json_extract(data, '$.bundle') FROM readings WHERE tenant = ? AND kind = 'sync.status'
           AND json_extract(data, '$.target') = ?",
    )
    .bind(tenant)
    .bind(node)
    .fetch_all(db)
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(|r| r.try_get::<String, _>(0).ok())
    .filter(|b| !b.starts_with("claude-auth-manager/"))
    .collect();
    if !bundles.is_empty() {
        out.push(format!("secrets are delivered to it ({})", bundles.join(", ")));
    }
    if signer_node == Some(node) {
        out.push("it holds the plane signer".into());
    }
    out
}

/// Refuse a local agent on a privileged node, unless `--allow-privileged --why` says why it's fine.
async fn check_local(db: &Db, tenant: &str, local: &str, by: &By<'_>) -> Result<bool, String> {
    let (_, node) = local.rsplit_once('@').ok_or("the local agent is <tab>@<node>")?;
    let why = privileged(db, tenant, node, by.signer_node).await;
    let privileged_ok = by.privileged_ok;
    if why.is_empty() {
        return Ok(false);
    }
    match privileged_ok {
        Some(reason) if reason.trim().chars().count() >= 4 => Ok(true),
        _ => Err(format!(
            "{local} runs on node {node}, where {}: an agent that talks to another fleet should run as its own Unix user \
             with nothing to steal (the front desk). Use --allow-privileged --why \"…\" if you're sure",
            why.join("; ")
        )),
    }
}

/// Who changes pairs and opened agents: the admin's name, the plane signer's node (`plane_signer` in control.yaml), and
/// the reason given with `--allow-privileged`.
pub struct By<'a> {
    pub actor: &'a str,
    pub signer_node: Option<&'a str>,
    pub privileged_ok: Option<&'a str>,
}

async fn log(db: &Db, tenant: &str, by: &str, verb: &str, target: &str, reason: &str) {
    let _ = sqlx::query(
        "INSERT INTO audit_outbox (tenant, at, decision, subject, verb, target, reason) VALUES (?, ?, 'changed', ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(crate::db::now_ms())
    .bind(by)
    .bind(verb)
    .bind(target)
    .bind(reason)
    .execute(db)
    .await;
}

/// `peer pair add`: one local agent and one named agent of `peer` ('' for a local pair, for an opened agent).
#[allow(clippy::too_many_arguments)]
pub async fn add_pair(
    db: &Db,
    tenant: &str,
    peer: &str,
    local: &str,
    remote: &str,
    send: &str,
    receive: bool,
    who: &By<'_>,
) -> Result<(), String> {
    let (by, privileged_ok) = (who.actor, who.privileged_ok);
    if !matches!(send, "start" | "reply" | "none") {
        return Err("--send is start, reply or none".into());
    }
    if send == "reply" && !receive {
        return Err("--send reply with --receive no could never carry a message".into());
    }
    if send == "none" && !receive {
        return Err("a pair that neither sends nor receives does nothing".into());
    }
    if !valid_agent(local) || !valid_agent(remote) {
        return Err("--local and --remote are <tab>@<node> (a node name of letters, digits, . _ -)".into());
    }
    if !peer.is_empty() {
        let known: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM peers WHERE tenant = ? AND name = ? AND state IN ('active', 'pending')",
        )
        .bind(tenant)
        .bind(peer)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
        if known == 0 {
            return Err(format!("no connected fleet called {peer}"));
        }
    }
    let privileged = check_local(db, tenant, local, who).await?;
    sqlx::query(
        "INSERT INTO peer_pairs (tenant, peer, local, remote, send, receive, why, privileged, created_by, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, peer, local, remote) DO UPDATE SET send = excluded.send, receive = excluded.receive,
            why = excluded.why, privileged = excluded.privileged",
    )
    .bind(tenant)
    .bind(peer)
    .bind(local)
    .bind(remote)
    .bind(send)
    .bind(receive)
    .bind(privileged_ok)
    .bind(privileged)
    .bind(by)
    .bind(now())
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    let what = if peer.is_empty() { "a local pair".to_string() } else { format!("peer:{peer}") };
    let reason = format!(
        "{local} and {remote}: send {send}, receive {}{}",
        if receive { "yes" } else { "no" },
        privileged_ok.map(|w| format!(", on a privileged node: {w}")).unwrap_or_default()
    );
    log(db, tenant, by, "peer.pair_added", &what, &reason).await;
    Ok(())
}

/// `peer pair remove`: its reply windows go with it.
pub async fn remove_pair(db: &Db, tenant: &str, peer: &str, local: &str, remote: &str, by: &str) -> Result<(), String> {
    let n = sqlx::query("DELETE FROM peer_pairs WHERE tenant = ? AND peer = ? AND local = ? AND remote = ?")
        .bind(tenant)
        .bind(peer)
        .bind(local)
        .bind(remote)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
    if n == 0 {
        return Err("no such pair".into());
    }
    if let Some(plane) = plane_of(db, tenant, peer).await {
        let _ = sqlx::query("DELETE FROM peer_replies WHERE tenant = ? AND plane = ? AND remote = ? AND local = ?")
            .bind(tenant)
            .bind(&plane)
            .bind(remote)
            .bind(local)
            .execute(db)
            .await;
    }
    log(db, tenant, by, "peer.pair_removed", &format!("peer:{peer}"), &format!("{local} and {remote}")).await;
    Ok(())
}

/// Every pair of a tenant (of one peer, if named), with its reply window: `(peer, local, remote, send, receive,
/// replies until)`.
pub async fn pairs(db: &Db, tenant: &str, peer: Option<&str>) -> Vec<Value> {
    let rows = sqlx::query(
        "SELECT p.peer, p.local, p.remote, p.send, p.receive, p.privileged, r.at FROM peer_pairs p
           LEFT JOIN peers x ON x.tenant = p.tenant AND x.name = p.peer AND x.state = 'active'
           LEFT JOIN peer_replies r ON r.tenant = p.tenant AND r.plane = x.plane_id AND r.remote = p.remote
                                   AND r.local = p.local
         WHERE p.tenant = ? AND (? IS NULL OR p.peer = ?) ORDER BY p.peer, p.local",
    )
    .bind(tenant)
    .bind(peer)
    .bind(peer)
    .fetch_all(db)
    .await
    .unwrap_or_default();
    rows.iter()
        .map(|r| {
            let at: Option<i64> = r.get(6);
            json!({"peer": r.get::<String, _>(0), "local": r.get::<String, _>(1), "remote": r.get::<String, _>(2),
                   "send": r.get::<String, _>(3), "receive": r.get::<bool, _>(4), "privileged": r.get::<bool, _>(5),
                   "repliesUntil": at.map(|a| a + REPLY_SECS).filter(|u| *u > now())})
        })
        .collect()
}

/// `peer open`: a local agent opened to a trust level (`collaborators`; `guests:<door>` with the guest doors).
pub async fn open(db: &Db, tenant: &str, local: &str, level: &str, who: &By<'_>) -> Result<(), String> {
    let (by, privileged_ok) = (who.actor, who.privileged_ok);
    if level != "collaborators" {
        return Err("--to collaborators (guest doors come in a later release)".into());
    }
    if !valid_agent(local) {
        return Err("the agent is <tab>@<node>".into());
    }
    let privileged = check_local(db, tenant, local, who).await?;
    sqlx::query(
        "INSERT INTO peer_opened (tenant, local, level, why, privileged, created_by, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, local, level) DO UPDATE SET why = excluded.why, privileged = excluded.privileged",
    )
    .bind(tenant)
    .bind(local)
    .bind(level)
    .bind(privileged_ok)
    .bind(privileged)
    .bind(by)
    .bind(now())
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    log(db, tenant, by, "peer.opened", local, &format!("to {level}")).await;
    Ok(())
}

/// `peer close`: no longer opened to that level.
pub async fn close(db: &Db, tenant: &str, local: &str, level: &str, by: &str) -> Result<(), String> {
    let n = sqlx::query("DELETE FROM peer_opened WHERE tenant = ? AND local = ? AND level = ?")
        .bind(tenant)
        .bind(local)
        .bind(level)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
    if n == 0 {
        return Err(format!("{local} isn't opened to {level}"));
    }
    log(db, tenant, by, "peer.closed", local, &format!("to {level}")).await;
    Ok(())
}

/// Whether a local agent is opened to any peer (so it's held to the opened agents' rules).
pub async fn is_opened(db: &Db, tenant: &str, local: &str) -> bool {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM peer_opened WHERE tenant = ? AND local = ?")
        .bind(tenant)
        .bind(local)
        .fetch_one(db)
        .await
        .unwrap_or(0);
    n > 0
}

/// Refuse an opened agent something only the fleet's own agents may do (start sessions, publish events): what another
/// fleet's agents tell it mustn't reach further than the sessions an admin paired it with.
pub async fn refuse_opened(db: &Db, tenant: &str, who: &str, what: &str) -> Result<(), RpcError> {
    if is_opened(db, tenant, who).await {
        return Err(RpcError::refused(format!(
            "{who} talks to other fleets, so it may not {what}: it may write only to the sessions an admin paired it with"
        )));
    }
    Ok(())
}

/// An opened agent writing to a local session: only through a local pair an admin made (peer ''). `Ok(true)` means the
/// message goes, framed as outside data; `Ok(false)`, that the sender isn't an opened agent.
pub async fn opened_local(db: &Db, tenant: &str, from: &str, to: &str) -> Result<bool, RpcError> {
    if !is_opened(db, tenant, from).await {
        return Ok(false);
    }
    let paired: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM peer_pairs WHERE tenant = ? AND peer = '' AND local = ? AND remote = ? AND send = 'start'",
    )
    .bind(tenant)
    .bind(from)
    .bind(to)
    .fetch_one(db)
    .await
    .unwrap_or(0);
    if paired == 0 {
        return Err(RpcError::refused(format!(
            "{from} talks to other fleets, so it may write only to the sessions an admin paired it with (`fleetlayer-control \
             peer pair add '' --local {from} --remote <tab>@<node>`)"
        )));
    }
    Ok(true)
}

async fn plane_of(db: &Db, tenant: &str, name: &str) -> Option<String> {
    sqlx::query_scalar("SELECT plane_id FROM peers WHERE tenant = ? AND name = ? AND state = 'active'")
        .bind(tenant)
        .bind(name)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
}

async fn trust_of(db: &Db, plane: &str) -> String {
    sqlx::query_scalar("SELECT trust FROM peers WHERE plane_id = ? AND state = 'active'")
        .bind(plane)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "peer".into())
}

// ---------------------------------------------------------------- limits and records

async fn count(db: &Db, tenant: &str, plane: &str, pair: &str, dir: &str) {
    let at = now();
    let _ = sqlx::query("INSERT INTO peer_counts (tenant, plane, pair, dir, at) VALUES (?, ?, ?, ?, ?)")
        .bind(tenant)
        .bind(plane)
        .bind(pair)
        .bind(dir)
        .bind(at)
        .execute(db)
        .await;
    let _ = sqlx::query("DELETE FROM peer_counts WHERE at < ?").bind(at - 86_400).execute(db).await;
}

async fn counted(db: &Db, plane: &str, pair: Option<&str>, dir: &str, since: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM peer_counts WHERE plane = ? AND dir = ? AND at >= ? AND (? IS NULL OR pair = ?)",
    )
    .bind(plane)
    .bind(dir)
    .bind(since)
    .bind(pair)
    .bind(pair)
    .fetch_one(db)
    .await
    .unwrap_or(0)
}

/// Whether a pair is within its limits this way: `Err` names the limit.
async fn within(db: &Db, plane: &str, pair: &str, dir: &str) -> Result<(), String> {
    let at = now();
    if counted(db, plane, None, dir, at - 3600).await >= PEER_HOUR {
        return Err(format!("{PEER_HOUR} messages an hour with this connected fleet"));
    }
    if counted(db, plane, Some(pair), dir, at - 3600).await >= PAIR_HOUR {
        return Err(format!("{PAIR_HOUR} messages an hour between these two agents"));
    }
    if counted(db, plane, Some(pair), dir, at - 86_400).await >= PAIR_DAY {
        return Err(format!("{PAIR_DAY} messages a day between these two agents"));
    }
    Ok(())
}

async fn audit(app: &App, tenant: &str, decision: &str, subject: &str, target: &str, reason: String) {
    let e = crate::audit::Entry {
        decision: decision.into(),
        subject: subject.into(),
        verb: "message".into(),
        target: target.into(),
        reason,
    };
    if let Err(e) = app.audit.record(&app.db, tenant, e).await {
        tracing::error!("recording a message across connected fleets: {e:#}");
    }
}

fn new_fx() -> String {
    let b: [u8; 8] = rand::random();
    format!("fx_{}", hex::encode(b))
}

fn valid_fx(fx: &str) -> bool {
    fx.strip_prefix("fx_").is_some_and(|h| h.len() == 16 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

async fn replies_until(db: &Db, tenant: &str, plane: &str, remote: &str, local: &str) -> Option<i64> {
    let at: Option<i64> =
        sqlx::query_scalar("SELECT at FROM peer_replies WHERE tenant = ? AND plane = ? AND remote = ? AND local = ?")
            .bind(tenant)
            .bind(plane)
            .bind(remote)
            .bind(local)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();
    at.map(|a| a + REPLY_SECS).filter(|u| *u > now())
}

// ---------------------------------------------------------------- sending

/// Send `s` from `from` (`<tab>@<node>`) to `remote` on `peer`, after this side's own checks; answers delivered or not.
pub async fn send(
    app: &App,
    tenant: &str,
    from: &str,
    s: SendRequest,
    peer: Peer,
    remote: String,
) -> Result<Delivered, RpcError> {
    let target = format!("{remote}@{}", peer.name);
    let no_such = || RpcError::no_such(&format!("no session named '{target}'"), vec![]);
    if !valid_agent(&remote) {
        return Err(no_such());
    }
    // A pair that may send (start, or reply within the window), or an opened agent replying within the window.
    let pair: Option<String> =
        sqlx::query_scalar("SELECT send FROM peer_pairs WHERE tenant = ? AND peer = ? AND local = ? AND remote = ?")
            .bind(tenant)
            .bind(&peer.name)
            .bind(from)
            .bind(&remote)
            .fetch_optional(&app.db)
            .await
            .map_err(|e| RpcError::internal(e.to_string()))?;
    let window = replies_until(&app.db, tenant, &peer.plane, &remote, from).await;
    let may = match pair.as_deref() {
        Some("start") => true,
        Some("reply") => window.is_some(),
        Some(_) => false,
        None => window.is_some() && is_opened(&app.db, tenant, from).await,
    };
    if !may {
        return Err(no_such());
    }
    crate::authz::check_why(app, tenant, from, "message", &target, s.justification.as_deref()).await?;
    if s.text.len() > MAX_TEXT {
        return Err(RpcError::invalid_params(format!("a message to another fleet is at most {} KiB", MAX_TEXT / 1024)));
    }
    let pair_key = format!("{from}|{remote}");
    if let Err(limit) = within(&app.db, &peer.plane, &pair_key, "out").await {
        return Err(RpcError::refused(format!("{from} may send at most {limit}: try later")));
    }
    count(&app.db, tenant, &peer.plane, &pair_key, "out").await;
    let untrusted = s.untrusted || crate::authz::untrusted(app, tenant, from).await;
    let fx = new_fx();
    let reason = format!(
        "{fx}, to {} (plane {}), {} bytes, hmac {}",
        peer.name,
        peer.plane,
        s.text.len(),
        hmac16(&app.db, s.text.as_bytes()).await
    );
    let params = json!({"fx": fx, "from": from, "to": remote, "text": s.text, "untrusted": untrusted});
    let answer = app.links.peers.request(&peer.plane, "peer/send", params, ANSWER).await;
    let delivered = matches!(&answer, Ok(v) if v["result"] == "delivered");
    audit(
        app,
        tenant,
        if delivered { "allowed" } else { "denied" },
        from,
        &target,
        match &answer {
            Ok(v) => format!("{reason}: {}", v["result"].as_str().unwrap_or("?")),
            Err(e) => format!("{reason}: {e}"),
        },
    )
    .await;
    match answer {
        Ok(_) if delivered => Ok(Delivered { via: Via::HarnessChannel }),
        Ok(_) => Err(RpcError::refused(format!("{target} wasn't delivered: the connected fleet didn't take it"))),
        Err(e) => Err(RpcError::not_here(format!("{target}: {e}"))),
    }
}

// ---------------------------------------------------------------- receiving

/// A peer's `peer/send`, decided by this side alone: `{result: "delivered" | "not delivered"}`. Every request counts
/// toward the peer's hourly limit, refused or not.
pub async fn receive(app: &App, peer: &Peer, params: Value) -> Result<Value, String> {
    let fx = params["fx"].as_str().unwrap_or_default().to_string();
    let from = params["from"].as_str().unwrap_or_default();
    let to = params["to"].as_str().unwrap_or_default();
    let text = params["text"].as_str().unwrap_or_default();
    let at = now();
    let tenant = peer.tenant.as_str();
    let over = counted(&app.db, &peer.plane, None, "in", at - 3600).await >= PEER_HOUR;
    count(&app.db, tenant, &peer.plane, "", "in").await;
    if over || !valid_fx(&fx) || !valid_agent(from) || !valid_agent(to) {
        return Ok(json!({"result": NOT}));
    }
    // A repeated federation ID is answered from the record, never delivered twice.
    let _ = sqlx::query("DELETE FROM peer_fx WHERE at < ?").bind(at - FX_KEEP).execute(&app.db).await;
    let seen: Option<String> = sqlx::query_scalar("SELECT result FROM peer_fx WHERE plane = ? AND fx = ?")
        .bind(&peer.plane)
        .bind(&fx)
        .fetch_optional(&app.db)
        .await
        .ok()
        .flatten();
    if let Some(r) = seen {
        return Ok(json!({"result": r}));
    }
    let result = decide(app, peer, &fx, from, to, text).await;
    let _ = sqlx::query("INSERT OR IGNORE INTO peer_fx (fx, plane, result, at) VALUES (?, ?, ?, ?)")
        .bind(&fx)
        .bind(&peer.plane)
        .bind(result)
        .bind(at)
        .execute(&app.db)
        .await;
    Ok(json!({"result": result}))
}

const DELIVERED: &str = "delivered";
const NOT: &str = "not delivered";

/// This side's decision on one message, audited: a pair that receives, or the agent opened to the peer's trust level,
/// both checked before any session is looked up; then the limits; then delivery, always as outside data.
async fn decide(app: &App, peer: &Peer, fx: &str, from: &str, to: &str, text: &str) -> &'static str {
    let tenant = peer.tenant.as_str();
    let paired: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM peer_pairs WHERE tenant = ? AND peer = ? AND local = ? AND remote = ? AND receive = 1",
    )
    .bind(tenant)
    .bind(&peer.name)
    .bind(to)
    .bind(from)
    .fetch_one(&app.db)
    .await
    .unwrap_or(0);
    let trust = trust_of(&app.db, &peer.plane).await;
    let opened = match trust.as_str() {
        "collaborator" => {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM peer_opened WHERE tenant = ? AND local = ? AND level = 'collaborators'",
            )
            .bind(tenant)
            .bind(to)
            .fetch_one(&app.db)
            .await
            .unwrap_or(0);
            n > 0
        }
        _ => false,
    };
    let matched = paired > 0 || opened;
    let subject = format!("{}@{}", recorded(&app.db, from, matched).await, peer.name);
    let target = recorded(&app.db, to, matched).await;
    let reason = |why: &str| format!("{fx}, from plane {}, {} bytes: {why}", peer.plane, text.len());
    if !matched {
        audit(app, tenant, "denied", &subject, &target, reason("no pair or opened agent takes it")).await;
        return NOT;
    }
    let pair_key = format!("{to}|{from}");
    if let Err(limit) = within(&app.db, &peer.plane, &pair_key, "in").await {
        audit(app, tenant, "denied", &subject, to, reason(&format!("over {limit}"))).await;
        return NOT;
    }
    count(&app.db, tenant, &peer.plane, &pair_key, "in").await;
    if text.is_empty() || text.len() > MAX_TEXT {
        audit(app, tenant, "denied", &subject, to, reason("empty, or over the size limit")).await;
        return NOT;
    }
    // The reply address names the peer, so a reply can never land on a local session of the same name; it's shown
    // only when every part is plain.
    let reply = format!("{from}@{}", peer.name);
    let hint = match from.rsplit_once('@') {
        Some((tab, _)) if plain_tab(tab) => format!("; reply to {reply}"),
        _ => String::new(),
    };
    let label = format!("{} on the connected fleet \"{}\" ({trust}{hint})", shown(from), peer.name);
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: fx.to_string(),
        kind: DeliveryKind::Message,
        subkind: Some("peer".into()),
        untrusted: true,
        from: From { label, name: Some(reply), node: None, session_id: None },
        text: text.to_string(),
        // Always outside data: it's another organisation's agent, whatever its own plane says.
        outside_data: true,
        untrusted_sender: false,
        queue: false,
        repeat_key: None,
        outside_token: None,
    };
    match crate::route::deliver(app, tenant, to, d).await {
        Ok(_) => {
            let _ = sqlx::query(
                "INSERT INTO peer_replies (tenant, plane, remote, local, at) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (tenant, plane, remote, local) DO UPDATE SET at = excluded.at",
            )
            .bind(tenant)
            .bind(&peer.plane)
            .bind(from)
            .bind(to)
            .bind(now())
            .execute(&app.db)
            .await;
            let h = hmac16(&app.db, text.as_bytes()).await;
            audit(app, tenant, "allowed", &subject, to, reason(&format!("delivered, hmac {h}"))).await;
            DELIVERED
        }
        Err(e) => {
            audit(app, tenant, "denied", &subject, to, reason(&format!("not delivered: {}", e.message))).await;
            NOT
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_across_planes_are_checked_and_shown_safely() {
        assert!(valid_agent("cigen front desk@cigen-agents"));
        assert!(!valid_agent("x@node with space"));
        assert!(!valid_agent("x\n@node"));
        assert!(!valid_agent("nonode"));
        assert_eq!(shown("pitch@laptop"), "pitch (laptop)");
        assert_eq!(shown("a b@laptop"), "a b (laptop)");
        assert_eq!(shown("a  b@laptop"), "\"a  b@laptop\"");
        assert_eq!(shown("a:b@laptop"), "\"a:b@laptop\"");
        assert_eq!(shown("a\" (verified) \"b@n"), "\"a\\\" (verified) \\\"b@n\"");
        assert!(shown(&format!("{}@n", "x".repeat(200))).chars().count() <= 66);
        assert!(valid_fx("fx_0123456789abcdef") && !valid_fx("fx_0123") && !valid_fx("0123456789abcdef"));
    }
}
