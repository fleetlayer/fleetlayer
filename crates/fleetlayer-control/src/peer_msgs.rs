//! Messages between connected fleets (federation stage 3 part B, sc-8088), over the link (`peer_link`).
//!
//! **Who may write to whom.** Each side keeps its own record and neither relies on the other's word:
//!
//! - **Pairs** (`fleetlayer-control peer pair add <peer> --local <tab>@<node> --remote <tab>@<node>`): one local agent
//!   and one named agent of one peer, kept by the peer's plane ID. `send`: `start` (may write first), `reply` (only
//!   within 24 hours of the remote agent's last delivered message), `none`. `receive`: whether the remote agent may
//!   write to it.
//! - **Opened agents** (`fleetlayer-control peer open <tab>@<node> --to collaborators`): any agent of a peer at that
//!   trust level may write to it, and it may reply within 24 hours.
//!
//! **Containment, by node.** The node is the trust boundary: every caller on a node that hosts a paired or opened agent
//! (its other tabs, `-`, session IDs, plugins) counts as that agent. Such a node is served only a few link methods
//! ([`LINK_METHODS_CONTAINED`]), writes to local sessions only through a local pair an admin made (plane ''), framed as
//! outside data, and can't start sessions or publish. Pairing or opening an agent is refused on a node that hosts other
//! sessions (`--allow-shared-node --why`) or whose agent the policy lets reach sensitive things: tools or commands
//! elsewhere, other sessions, delivered secrets, the plane signer (`--allow-privileged --why`). The privileged check
//! runs again before each delivery to the agent and each message it sends.
//!
//! **What's recorded.** Each side audits under one federation ID (`fx_` and 16 hex digits) with its own names for both
//! ends, the text's length and an HMAC of it (a per-plane key), never the text. A name no pair or opened agent matches
//! is never written as the peer sent it: it's "an unpaired name, length N, hmac …", since a peer controls it.
//!
//! **What a peer learns:** only whether its message was delivered. Not why, not whether the agent exists. Its own
//! answers reach the local agent only as fixed words.

use std::collections::HashMap;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use fleetlayer_protocol::ext::{Delivered, DeliveryKind, From, Via, one_line};
use fleetlayer_protocol::link::{self as l, DeliverRequest, SendRequest};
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
/// Messages a peer may send here in an hour (refused ones count too), and this plane there.
pub const PEER_HOUR: i64 = 120;
/// Messages one pair may carry each way in an hour, and in a day.
pub const PAIR_HOUR: i64 = 30;
pub const PAIR_DAY: i64 = 300;
/// What a guest may send here: messages an hour and a day in all, bytes each, and distinct agents of its that may write.
pub const GUEST_HOUR: i64 = 30;
pub const GUEST_DAY: i64 = 60;
pub const GUEST_TEXT: usize = 8 * 1024;
pub const GUEST_AGENTS: i64 = 2;
/// Through one door in a day: messages from all its guests, and turns its agents take answering them.
pub const DOOR_DAY: i64 = 600;
pub const DOOR_TURNS: i64 = 300;
/// How long a delivered message lets the local agent reply.
pub const REPLY_SECS: i64 = 24 * 3600;
/// How long federation IDs are kept against replays.
const FX_KEEP: i64 = 7 * 86_400;
/// How long to wait for the other plane's answer: under the 12 seconds a node waits for the control plane's.
const ANSWER: Duration = Duration::from_secs(10);
/// A message's federation ID is the same for the same text between the same agents within this long of its first
/// send ([`fx_for`]), so a retry after "no answer" is answered from the other side's record instead of delivered
/// twice (a refused one is decided again).
const RETRY_WINDOW: i64 = 600;
/// Refused requests in one minute past the limit after which a peer's link is closed (and counts toward flapping).
const ABUSE_PER_MINUTE: u32 = 600;
/// How long a privileged check's answer is kept.
const CHECK_KEEP: Duration = Duration::from_secs(60);

/// The link methods a contained node is served: its hello, messages, and reading its own events, watches and
/// instructions. Session pushes are notifications, not requests, and aren't affected.
pub const LINK_METHODS_CONTAINED: &[&str] = &[
    fleetlayer_protocol::ext::method::PING,
    l::method::HELLO,
    l::method::SEND,
    l::method::EVENTS,
    l::method::WATCHES,
    l::method::INSTRUCTIONS_SHOW,
    // Its own statements about what it did (at a lower rate, `node_statements`), and the log's checkpoint.
    l::method::AUDIT_APPEND,
    l::method::AUDIT_CHECKPOINT,
];

/// The link methods an interviewer node is served (`role: interviewer`, sc-9183): its hello. An interviewer's reply
/// and note are its only other methods, each checked against the guest it interviews.
pub const LINK_METHODS_INTERVIEWER: &[&str] =
    &[fleetlayer_protocol::ext::method::PING, l::method::HELLO, l::method::INTERVIEW_REPLY, l::method::INTERVIEW_NOTE];

const DELIVERED: &str = "delivered";
const NOT: &str = "not delivered";
/// The answer to a request whose federation ID another request is still deciding.
const PENDING: &str = "pending";

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

// ---------------------------------------------------------------- names

/// A node name or a peer name as this module takes it from another plane: letters, digits, `.`, `_` and `-`, at most
/// 64.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A tab's name as it may appear in Fleetlayer's own words: plain, or with single spaces between plain words.
fn plain_tab(s: &str) -> bool {
    !s.contains("  ") && s.split(' ').all(plain)
}

/// An agent's name across planes, `<tab>@<node>`: the tab one line of at most 128 characters, the node plain.
pub fn valid_agent(s: &str) -> bool {
    match s.rsplit_once('@') {
        // No '|': it separates the two agents in a pair's key.
        Some((tab, node)) => {
            !tab.is_empty()
                && !tab.contains('|')
                && fleetlayer_protocol::ext::check_name("tab", tab).is_ok()
                && plain(node)
        }
        None => false,
    }
}

fn node_of(agent: &str) -> &str {
    agent.rsplit_once('@').map_or("", |(_, n)| n)
}

/// How a peer's agent is shown: `tab (node)` when both are plain and at most 32 characters, otherwise quoted, escaped
/// and cut.
fn shown(agent: &str) -> String {
    match agent.rsplit_once('@') {
        Some((tab, node)) if tab.len() <= 32 && node.len() <= 32 && plain_tab(tab) && plain(node) => {
            format!("{tab} ({node})")
        }
        _ => {
            // Quoted with quotes and backslashes escaped, so it can't close its own quotes.
            let s: String = one_line(agent).chars().take(32).collect();
            format!("{s:?}")
        }
    }
}

/// The sender's label for a message from a peer's agent: Fleetlayer's words first, so a long name can't push them out
/// of the 128 characters a label keeps, then the reply address when it fits whole.
/// How a trust level shows in a sender's label: a guest with its door, a plane joined as one in words.
fn trust_label(trust: &str, door: Option<&str>) -> String {
    match (trust, door) {
        ("guest", Some(d)) => format!("guest, door {d}"),
        ("joined", _) => "joined as its guest".into(),
        (t, _) => t.into(),
    }
}

fn label(peer: &str, trust: &str, from: &str) -> String {
    let head = format!("the connected fleet \"{peer}\" ({trust}): {}", shown(from));
    let tab = from.rsplit_once('@').map_or("", |(t, _)| t);
    let hint = format!("; reply to {from}@{peer}");
    if plain_tab(tab) && head.len() + hint.len() <= fleetlayer_protocol::ext::MAX_NAME {
        format!("{head}{hint}")
    } else {
        head
    }
}

/// Text from a peer (an error it sent) as it may be written in a record: one line, at most 64 characters.
fn cut(s: &str) -> String {
    one_line(s).chars().take(64).collect()
}

/// `to` names a peer's agent when its last part is an active peer of the tenant and the rest is `<tab>@<node>`. A
/// peer can't take a node's name, and a node registered later keeps its name: the message stays local.
pub async fn peer_target(app: &App, tenant: &str, to: &str) -> Option<(Peer, String)> {
    let (rest, last) = to.rsplit_once('@')?;
    if !rest.contains('@') || !plain(last) {
        return None;
    }
    let node: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM nodes WHERE tenant = ? AND name = ?")
        .bind(tenant)
        .bind(last)
        .fetch_one(&app.db)
        .await
        .unwrap_or(1);
    if node > 0 {
        return None;
    }
    let plane = plane_of(&app.db, tenant, last).await?;
    let peer = crate::peer_link::active_peer(&app.db, &plane).await?;
    Some((peer, rest.to_string()))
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

/// A peer's trust level and the door it came in by.
async fn trust_of(db: &Db, plane: &str) -> (String, Option<String>) {
    sqlx::query("SELECT trust, door FROM peers WHERE plane_id = ? AND state = 'active'")
        .bind(plane)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .map(|r| (r.get(0), r.get(1)))
        .unwrap_or_else(|| ("peer".into(), None))
}

// ---------------------------------------------------------------- the per-plane key

async fn plane_key(db: &Db) -> Vec<u8> {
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
pub(crate) async fn hmac16(db: &Db, data: &[u8]) -> String {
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

// ---------------------------------------------------------------- containment

/// Whether `node` hosts an agent paired with a peer or opened to one: then every caller on it counts as that agent.
pub async fn contained(db: &Db, tenant: &str, node: &str) -> bool {
    let n: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM peer_pairs WHERE tenant = ?1 AND local_node = ?2 AND plane != '')
              + (SELECT COUNT(*) FROM peer_opened WHERE tenant = ?1 AND local_node = ?2)
              + (SELECT COUNT(*) FROM node_tools WHERE tenant = ?1 AND node = ?2 AND role = 'interviewer')
              + (SELECT COUNT(*) FROM peer_doors WHERE tenant = ?1 AND interviewers != ''
                   AND (',' || interviewers || ',') LIKE ('%,' || ?2 || ',%'))",
    )
    .bind(tenant)
    .bind(node)
    .fetch_one(db)
    .await
    // Not knowing is treated as contained.
    .unwrap_or(1);
    n > 0
}

/// Whether `node` is an interviewer node, keyed on its token: an admin named it in a door's interviewers, or it once
/// said `role: interviewer` (kept until an admin clears it).
pub async fn interviewer_node(db: &Db, tenant: &str, node: &str) -> bool {
    if crate::guests::named_interviewer(db, tenant, node).await {
        return true;
    }
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM node_tools WHERE tenant = ? AND node = ? AND role = 'interviewer'",
    )
    .bind(tenant)
    .bind(node)
    .fetch_one(db)
    .await
    // Not knowing is treated as an interviewer node.
    .unwrap_or(1)
        > 0
}

/// A link method from a contained node: only [`LINK_METHODS_CONTAINED`]; from an interviewer node, only
/// [`LINK_METHODS_INTERVIEWER`].
pub async fn check_link_method(db: &Db, tenant: &str, node: &str, method: &str) -> Result<(), RpcError> {
    if interviewer_node(db, tenant, node).await {
        if LINK_METHODS_INTERVIEWER.contains(&method) {
            return Ok(());
        }
        return Err(RpcError::refused(format!(
            "node {node} is a guest door's interviewer node: its sessions may only answer their guest and write their \
             note"
        )));
    }
    if LINK_METHODS_CONTAINED.contains(&method) || !contained(db, tenant, node).await {
        return Ok(());
    }
    Err(RpcError::refused(format!(
        "node {node} hosts an agent that talks to other fleets, so its sessions may only send messages and read their \
         own events and instructions here"
    )))
}

/// Refuse a caller on a contained node something only the fleet's own agents may do (start sessions, publish events).
pub async fn refuse_contained(db: &Db, tenant: &str, caller: &str, what: &str) -> Result<(), RpcError> {
    let node = node_of(caller);
    if contained(db, tenant, node).await {
        return Err(RpcError::refused(format!(
            "node {node} hosts an agent that talks to other fleets, so its sessions may not {what}"
        )));
    }
    Ok(())
}

/// A caller on a contained node writing to a local session: only through a local pair an admin made (plane '').
/// `Ok(true)` means the message goes, framed as outside data; `Ok(false)`, that the caller's node isn't contained.
pub async fn contained_local(db: &Db, tenant: &str, from: &str, to: &str) -> Result<bool, RpcError> {
    let node = node_of(from);
    if !contained(db, tenant, node).await {
        return Ok(false);
    }
    let paired: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM peer_pairs WHERE tenant = ? AND plane = '' AND local_node = ? AND remote = ? AND send = 'start'",
    )
    .bind(tenant)
    .bind(node)
    .bind(to)
    .fetch_one(db)
    .await
    .unwrap_or(0);
    if paired == 0 {
        return Err(RpcError::refused(format!(
            "node {node} hosts an agent that talks to other fleets, so its sessions may write only to the sessions an \
             admin paired it with (`fleetlayer-control peer pair add '' --local <its agent> --remote {to}`)"
        )));
    }
    Ok(true)
}

/// [`contained_local`] before the target is known (a sealed address, sc-9581): a contained node may ask only about a
/// node it has a paired session on.
pub async fn contained_on(db: &Db, tenant: &str, from: &str, node: &str) -> Result<(), RpcError> {
    let own = node_of(from);
    if !contained(db, tenant, own).await {
        return Ok(());
    }
    let paired: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM peer_pairs WHERE tenant = ?1 AND plane = '' AND local_node = ?2 AND send = 'start'
           AND substr(remote, -length('@' || ?3)) = '@' || ?3",
    )
    .bind(tenant)
    .bind(own)
    .bind(node)
    .fetch_one(db)
    .await
    .unwrap_or(0);
    if paired == 0 {
        return Err(RpcError::refused(format!(
            "node {own} hosts an agent that talks to other fleets, so its sessions may write only to the sessions an \
             admin paired it with, and none is on {node}"
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------- checks on a paired or opened agent

/// Who changes pairs and opened agents: the admin's name, the plane signer's node (`plane_signer` in control.yaml), and
/// the reasons given with `--allow-privileged` and `--allow-shared-node`.
pub struct By<'a> {
    pub actor: &'a str,
    pub signer_node: Option<&'a str>,
    pub privileged_ok: Option<&'a str>,
    pub shared_ok: Option<&'a str>,
}

type Checks = HashMap<(String, String), (Instant, Vec<String>)>;
static CHECKS: StdMutex<Option<Checks>> = StdMutex::new(None);

/// What makes an agent too privileged to talk to another fleet: what its node hosts (tools, commands, delivered
/// secrets other than its Claude and Codex sign-ins, the plane signer) and what the policy lets it reach elsewhere
/// (tools, commands, other sessions to read or answer). A node that hasn't said what it shares isn't checked, so it
/// fails. Answers are kept a minute.
pub async fn privileged(app: &App, tenant: &str, agent: &str, signer_node: Option<&str>) -> Vec<String> {
    let key = (tenant.to_string(), agent.to_string());
    let kept = CHECKS.lock().unwrap().get_or_insert_with(HashMap::new).get(&key).cloned();
    if let Some((at, v)) = kept
        && at.elapsed() < CHECK_KEEP
    {
        return v;
    }
    let v = check_privileged(app, tenant, agent, signer_node).await;
    CHECKS.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (Instant::now(), v.clone()));
    v
}

async fn check_privileged(app: &App, tenant: &str, agent: &str, signer_node: Option<&str>) -> Vec<String> {
    let db = &app.db;
    let node = node_of(agent);
    let mut out = vec![];
    let all = sqlx::query("SELECT node, tools, commands FROM node_tools WHERE tenant = ?")
        .bind(tenant)
        .fetch_all(db)
        .await
        .unwrap_or_default();
    let names = |s: &str| -> Vec<String> {
        serde_json::from_str::<Vec<Value>>(s)
            .unwrap_or_default()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect()
    };
    let mut elsewhere = vec![];
    let mut seen_own = false;
    for r in &all {
        let (n, tools, commands): (String, String, String) = (r.get(0), r.get(1), r.get(2));
        let (tools, commands) = (names(&tools), names(&commands));
        if n == node {
            seen_own = true;
            if !tools.is_empty() {
                out.push(format!("its node shares tools ({})", tools.join(", ")));
            }
            if !commands.is_empty() {
                out.push(format!("its node shares commands ({})", commands.join(", ")));
            }
        } else {
            elsewhere.extend(tools.iter().map(|t| ("use_tool", format!("tool:{t}@{n}"))));
            elsewhere.extend(commands.iter().map(|c| ("run", format!("command:{c}@{n}"))));
        }
    }
    if !seen_own {
        out.push(format!("node {node} hasn't said what it shares yet: start it, then try again"));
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
    .filter(|b| !b.starts_with("ai-auth/"))
    .collect();
    if !bundles.is_empty() {
        out.push(format!("secrets are delivered to its node ({})", bundles.join(", ")));
    }
    if signer_node == Some(node) {
        out.push("its node holds the plane signer".into());
    }
    // Other sessions it could read or steer: by tab, or by session ID where none is reported (names sealed, sc-10057;
    // a sealed fleet's rules treat a node's sessions alike, so either names the same rules).
    // Sealed, the rules can name only whole nodes, so one session per node answers for all of them, and no node is
    // left out past the limit.
    let query = if crate::route::names_sealed() {
        "SELECT node, MIN(json_extract(data, '$.sessionId')) FROM sessions
           WHERE tenant = ? AND node != ? AND json_extract(data, '$.sessionId') != '' GROUP BY node LIMIT 500"
    } else {
        "SELECT node, COALESCE(json_extract(data, '$.meta.tab'), json_extract(data, '$.sessionId')) FROM sessions
           WHERE tenant = ? AND node != ?
           AND COALESCE(json_extract(data, '$.meta.tab'), json_extract(data, '$.sessionId')) IS NOT NULL LIMIT 100"
    };
    let sessions = sqlx::query(query)
    .bind(tenant)
    .bind(node)
    .fetch_all(db)
    .await
    .unwrap_or_default();
    for r in &sessions {
        let (n, tab): (String, String) = (r.get(0), r.get(1));
        elsewhere.push(("read", format!("{tab}@{n}")));
        elsewhere.push(("answer", format!("{tab}@{n}")));
    }
    let mut reach = vec![];
    for (verb, target) in &elsewhere {
        if matches!(crate::authz::dry(app, tenant, agent, verb, target).await, crate::authz::Dry::Allowed { .. }) {
            reach.push(format!("{verb} {target}"));
            if reach.len() >= 3 {
                break;
            }
        }
    }
    if !reach.is_empty() {
        out.push(format!("the access policy lets it {}", reach.join(", ")));
    }
    out
}

/// The other sessions on an agent's node: they'd count as the agent.
async fn sharing(db: &Db, tenant: &str, agent: &str) -> Vec<String> {
    let (tab, node) = agent.rsplit_once('@').unwrap_or((agent, ""));
    crate::db::node_sessions(db, tenant, node)
        .await
        .unwrap_or_default()
        .iter()
        .map(|s| s["meta"]["tab"].as_str().or(s["sessionId"].as_str()).unwrap_or("(no tab)").to_string())
        .filter(|t| t != tab)
        .collect()
}

fn reason_ok(r: Option<&str>) -> Option<&str> {
    r.filter(|r| r.trim().chars().count() >= 4)
}

type Reasons = (Option<String>, Option<String>);

/// Refuse a local agent on a privileged or shared node, unless the admin gave reasons; the reasons kept.
async fn check_local(app: &App, tenant: &str, local: &str, by: &By<'_>) -> Result<Reasons, String> {
    // Fresh, never the kept answer: the admin may have just fixed what made it fail.
    let why = check_privileged(app, tenant, local, by.signer_node).await;
    CHECKS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert((tenant.into(), local.into()), (Instant::now(), why.clone()));
    let privileged = match reason_ok(by.privileged_ok) {
        _ if why.is_empty() => None,
        Some(r) => Some(r.to_string()),
        None => {
            return Err(format!(
                "{local} can't talk to other fleets: {}. An agent that does should run as its own Unix user, on a node \
                 of its own with nothing to steal, under a role the policy keeps from everything else (the front desk). \
                 Use --allow-privileged --why \"…\" if you're sure",
                why.join("; ")
            ));
        }
    };
    let others = sharing(&app.db, tenant, local).await;
    let shared = match reason_ok(by.shared_ok) {
        _ if others.is_empty() => None,
        Some(r) => Some(r.to_string()),
        None => {
            return Err(format!(
                "{local}'s node also runs {}: every session on it would count as {local} and be held in with it. Give \
                 the agent a node of its own, or use --allow-shared-node --why \"…\"",
                others.join(", ")
            ));
        }
    };
    Ok((privileged, shared))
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

// ---------------------------------------------------------------- pairs and opened agents

/// `peer pair add`: one local agent and one named agent of an active peer, or ('' for the peer) a local pair letting a
/// contained agent write to one of the fleet's own sessions.
pub async fn add_pair(
    app: &App,
    tenant: &str,
    peer: &str,
    local: &str,
    remote: &str,
    send: &str,
    receive: bool,
    by: &By<'_>,
) -> Result<(), String> {
    let db = &app.db;
    if !matches!(send, "start" | "reply" | "none") {
        return Err("--send is start, reply or none".into());
    }
    if !valid_agent(local) || !valid_agent(remote) {
        return Err("--local and --remote are <tab>@<node> (a node name of letters, digits, . _ -)".into());
    }
    let (plane, privileged, shared) = if peer.is_empty() {
        if send != "start" {
            return Err("a local pair lets the contained agent write: --send start".into());
        }
        if !contained(db, tenant, node_of(local)).await {
            return Err(format!(
                "{local} isn't paired with a peer or opened to one: a local pair is for such an agent"
            ));
        }
        (String::new(), None, None)
    } else {
        if send == "reply" && !receive {
            return Err("--send reply with --receive no could never carry a message".into());
        }
        if send == "none" && !receive {
            return Err("a pair that neither sends nor receives does nothing".into());
        }
        let plane =
            plane_of(db, tenant, peer).await.ok_or_else(|| format!("no active connected fleet called {peer}"))?;
        let (p, s) = check_local(app, tenant, local, by).await?;
        (plane, p, s)
    };
    sqlx::query(
        "INSERT INTO peer_pairs (tenant, plane, local, local_node, remote, send, receive, privileged, shared, created_by,
                                 created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, plane, local, remote) DO UPDATE SET send = excluded.send, receive = excluded.receive,
            privileged = excluded.privileged, shared = excluded.shared",
    )
    .bind(tenant)
    .bind(&plane)
    .bind(local)
    .bind(node_of(local))
    .bind(remote)
    .bind(send)
    .bind(receive)
    .bind(&privileged)
    .bind(&shared)
    .bind(by.actor)
    .bind(now())
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    if !receive {
        // It may no longer write here, so its message no longer opens a reply.
        drop_window(db, tenant, &plane, remote, local).await;
    }
    let what = if peer.is_empty() { "a local pair".to_string() } else { format!("peer:{peer}") };
    let mut reason = format!("{local} and {remote}: send {send}, receive {}", if receive { "yes" } else { "no" });
    if let Some(p) = &privileged {
        reason.push_str(&format!("; on a privileged node: {p}"));
    }
    if let Some(s) = &shared {
        reason.push_str(&format!("; on a shared node: {s}"));
    }
    log(db, tenant, by.actor, "peer.pair_added", &what, &reason).await;
    Ok(())
}

async fn drop_window(db: &Db, tenant: &str, plane: &str, remote: &str, local: &str) {
    let _ = sqlx::query("DELETE FROM peer_replies WHERE tenant = ? AND plane = ? AND remote = ? AND local = ?")
        .bind(tenant)
        .bind(plane)
        .bind(remote)
        .bind(local)
        .execute(db)
        .await;
}

/// `peer pair remove`: its reply window goes with it.
pub async fn remove_pair(db: &Db, tenant: &str, peer: &str, local: &str, remote: &str, by: &str) -> Result<(), String> {
    let plane = if peer.is_empty() {
        String::new()
    } else {
        sqlx::query_scalar("SELECT plane_id FROM peers WHERE tenant = ? AND name = ? AND state != 'removed'")
            .bind(tenant)
            .bind(peer)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("no connected fleet called {peer}"))?
    };
    let n = sqlx::query("DELETE FROM peer_pairs WHERE tenant = ? AND plane = ? AND local = ? AND remote = ?")
        .bind(tenant)
        .bind(&plane)
        .bind(local)
        .bind(remote)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
    if n == 0 {
        return Err("no such pair".into());
    }
    drop_window(db, tenant, &plane, remote, local).await;
    log(db, tenant, by, "peer.pair_removed", &format!("peer:{peer}"), &format!("{local} and {remote}")).await;
    Ok(())
}

/// Every pair of a tenant (of one peer, if named), with its reply window.
pub async fn pairs(db: &Db, tenant: &str, peer: Option<&str>) -> Vec<Value> {
    let rows = sqlx::query(
        "SELECT COALESCE(x.name, ''), p.local, p.remote, p.send, p.receive,
                p.privileged IS NOT NULL OR p.shared IS NOT NULL, r.at
         FROM peer_pairs p
           LEFT JOIN peers x ON x.tenant = p.tenant AND x.plane_id = p.plane AND x.state != 'removed'
           LEFT JOIN peer_replies r ON r.tenant = p.tenant AND r.plane = p.plane AND r.remote = p.remote
                                   AND r.local = p.local
         WHERE p.tenant = ? AND (? IS NULL OR COALESCE(x.name, '') = ?) ORDER BY 1, p.local",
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
                   "send": r.get::<String, _>(3), "receive": r.get::<bool, _>(4), "allowedBy": r.get::<bool, _>(5),
                   "repliesUntil": at.map(|a| a + REPLY_SECS).filter(|u| *u > now())})
        })
        .collect()
}

/// `peer open`: a local agent opened to a trust level (`collaborators`). A door's guests reach only their own
/// interviewer (`peer guests open --interviewers`), never an opened agent.
pub async fn open(app: &App, tenant: &str, local: &str, level: &str, by: &By<'_>) -> Result<(), String> {
    if level.starts_with("guests:") {
        return Err(
            "a door's guests talk only to its interviewers, one session each: name its interviewer nodes with \
                    peer guests open <door> --interviewers <node>,..."
                .into(),
        );
    }
    if level != "collaborators" {
        return Err("--to collaborators".into());
    }
    if !valid_agent(local) {
        return Err("the agent is <tab>@<node>".into());
    }
    let (privileged, shared) = check_local(app, tenant, local, by).await?;
    sqlx::query(
        "INSERT INTO peer_opened (tenant, local, local_node, level, privileged, shared, created_by, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, local, level) DO UPDATE SET privileged = excluded.privileged, shared = excluded.shared",
    )
    .bind(tenant)
    .bind(local)
    .bind(node_of(local))
    .bind(level)
    .bind(&privileged)
    .bind(&shared)
    .bind(by.actor)
    .bind(now())
    .execute(&app.db)
    .await
    .map_err(|e| e.to_string())?;
    log(&app.db, tenant, by.actor, "peer.opened", local, &format!("to {level}")).await;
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

/// Pairs and reply windows of planes that are no longer peers (removed, expired, or gone in a restore) are dropped:
/// a plane joined later under the same name starts with none.
pub async fn reconcile(db: &Db) {
    macro_rules! gone {
        ($table:literal) => {
            concat!(
                "DELETE FROM ",
                $table,
                " WHERE plane != '' AND plane NOT IN (SELECT plane_id FROM peers WHERE state IN ('active', 'suspended'))"
            )
        };
    }
    for q in [gone!("peer_pairs"), gone!("peer_replies")] {
        if let Err(e) = sqlx::query(q).execute(db).await {
            tracing::warn!("dropping pairs of planes that are no longer peers: {e}");
        }
    }
}

/// Old counts, federation IDs and closed reply windows go, every ten minutes; pairs of planes no longer peers too.
pub async fn run(app: std::sync::Arc<App>) {
    let mut tick = tokio::time::interval(Duration::from_secs(600));
    loop {
        tick.tick().await;
        let at = now();
        let db = &app.db;
        let _ = sqlx::query("DELETE FROM peer_counts WHERE at < ?").bind(at - 86_400).execute(db).await;
        let _ = sqlx::query("DELETE FROM peer_fx WHERE at < ?").bind(at - FX_KEEP).execute(db).await;
        let _ = sqlx::query("DELETE FROM peer_sent WHERE at < ?").bind(at - RETRY_WINDOW).execute(db).await;
        let _ = sqlx::query("DELETE FROM peer_replies WHERE at < ?").bind(at - REPLY_SECS).execute(db).await;
        reconcile(db).await;
    }
}

/// `link/tools`' commands, kept beside the node's tools for the privileged check.
pub async fn store_commands(db: &Db, tenant: &str, node: &str, commands: &[l::CommandInfo]) {
    let names: Vec<Value> = commands.iter().map(|c| json!({"name": c.name})).collect();
    let _ = sqlx::query("UPDATE node_tools SET commands = ? WHERE tenant = ? AND node = ?")
        .bind(Value::Array(names).to_string())
        .bind(tenant)
        .bind(node)
        .execute(db)
        .await;
}

// ---------------------------------------------------------------- limits and records

/// Held across a pair's limit check and its count, so concurrent messages can't overshoot it.
static PAIR_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

/// Which limits a message counts against: a pair's, or a guest's at its door too.
#[derive(Clone, Copy, PartialEq)]
enum Limits<'a> {
    Peer,
    Guest(&'a str),
}

/// Messages one way through a door since `since`, across all its guests.
async fn door_counted(db: &Db, door: &str, dir: &str, since: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM peer_counts
         WHERE dir = ? AND at >= ? AND plane IN (SELECT plane_id FROM peers WHERE trust = 'guest' AND door = ?)",
    )
    .bind(dir)
    .bind(since)
    .bind(door)
    .fetch_one(db)
    .await
    .unwrap_or(i64::MAX)
}

/// Take one place in a pair's limits this way, or say which limit is reached. Outbound, the peer's hourly limit too.
/// From a guest, its own (30 an hour, 60 a day, two of its agents) and its door's (600 a day); to one, its door's turn
/// budget (300 a day).
async fn take_pair(db: &Db, tenant: &str, plane: &str, pair: &str, dir: &str, kind: Limits<'_>) -> Result<(), String> {
    let _held = PAIR_LOCK.lock().await;
    let at = now();
    if let Limits::Guest(door) = kind
        && dir == "out"
        && door_counted(db, door, "out", at - 86_400).await >= DOOR_TURNS
    {
        return Err(format!("{DOOR_TURNS} answers a day to the guests of door {door}"));
    }
    if let Limits::Guest(door) = kind
        && dir == "in"
    {
        if door_counted(db, door, "in", at - 86_400).await >= DOOR_DAY {
            return Err(format!("{DOOR_DAY} messages a day through door {door}"));
        }
        if counted(db, plane, None, dir, at - 3600).await >= GUEST_HOUR {
            return Err(format!("{GUEST_HOUR} messages an hour from a guest"));
        }
        if counted(db, plane, None, dir, at - 86_400).await >= GUEST_DAY {
            return Err(format!("{GUEST_DAY} messages a day from a guest"));
        }
        let remote = pair.split_once('|').map_or("", |(_, r)| r);
        let others: i64 = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT substr(pair, instr(pair, '|') + 1)) FROM peer_counts
             WHERE plane = ? AND dir = ? AND substr(pair, instr(pair, '|') + 1) != ?",
        )
        .bind(plane)
        .bind(dir)
        .bind(remote)
        .fetch_one(db)
        .await
        .unwrap_or(i64::MAX);
        if others >= GUEST_AGENTS {
            return Err(format!("{GUEST_AGENTS} of a guest's agents writing"));
        }
    }
    if dir == "out" && counted(db, plane, None, dir, at - 3600).await >= PEER_HOUR {
        return Err(format!("{PEER_HOUR} messages an hour to this connected fleet"));
    }
    if counted(db, plane, Some(pair), dir, at - 3600).await >= PAIR_HOUR {
        return Err(format!("{PAIR_HOUR} messages an hour between these two agents"));
    }
    if counted(db, plane, Some(pair), dir, at - 86_400).await >= PAIR_DAY {
        return Err(format!("{PAIR_DAY} messages a day between these two agents"));
    }
    let _ = sqlx::query("INSERT INTO peer_counts (tenant, plane, pair, dir, at) VALUES (?, ?, ?, ?, ?)")
        .bind(tenant)
        .bind(plane)
        .bind(pair)
        .bind(dir)
        .bind(at)
        .execute(db)
        .await;
    Ok(())
}

/// A peer's own hourly limit, in memory, before anything touches the database: a bucket of [`PEER_HOUR`] refilled
/// over the hour.
struct Bucket {
    tokens: f64,
    at: Instant,
    minute: Instant,
    refused: u32,
    sampled: Option<Instant>,
}

static BUCKETS: StdMutex<Option<HashMap<String, Bucket>>> = StdMutex::new(None);

enum Take {
    Ok,
    /// Over the limit: `sample` when this refusal should be recorded (once a minute), `abuse` when the link should close.
    Over {
        sample: bool,
        abuse: bool,
    },
}

fn take_peer(plane: &str) -> Take {
    let mut all = BUCKETS.lock().unwrap();
    let b = all.get_or_insert_with(HashMap::new).entry(plane.to_string()).or_insert_with(|| Bucket {
        tokens: PEER_HOUR as f64,
        at: Instant::now(),
        minute: Instant::now(),
        refused: 0,
        sampled: None,
    });
    let rate = PEER_HOUR as f64 / 3600.0;
    b.tokens = (b.tokens + b.at.elapsed().as_secs_f64() * rate).min(PEER_HOUR as f64);
    b.at = Instant::now();
    if b.tokens >= 1.0 {
        b.tokens -= 1.0;
        return Take::Ok;
    }
    if b.minute.elapsed() >= Duration::from_secs(60) {
        (b.minute, b.refused) = (Instant::now(), 0);
    }
    b.refused += 1;
    let sample = b.sampled.is_none_or(|s| s.elapsed() >= Duration::from_secs(60));
    if sample {
        b.sampled = Some(Instant::now());
    }
    Take::Over { sample, abuse: b.refused == ABUSE_PER_MINUTE }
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

fn valid_fx(fx: &str) -> bool {
    fx.strip_prefix("fx_").is_some_and(|h| h.len() == 16 && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Locals of `node` that may reply to `remote` on `plane` now.
async fn windows(db: &Db, tenant: &str, plane: &str, remote: &str, node: &str) -> Vec<String> {
    let locals: Vec<String> =
        sqlx::query_scalar("SELECT local FROM peer_replies WHERE tenant = ? AND plane = ? AND remote = ? AND at > ?")
            .bind(tenant)
            .bind(plane)
            .bind(remote)
            .bind(now() - REPLY_SECS)
            .fetch_all(db)
            .await
            .unwrap_or_default();
    locals.into_iter().filter(|l| node_of(l) == node).collect()
}

// ---------------------------------------------------------------- sending

/// Send `s` from a caller on `from_node` to `remote` on `peer`. Every caller on a node counts as the agents paired or
/// opened there, so the message goes as the pair's own local agent: one whose tab matches the caller, or else the
/// first that may send. Answers delivered or not, never the peer's own words.
pub async fn send(
    app: &App,
    tenant: &str,
    from_node: &str,
    from: &str,
    s: SendRequest,
    peer: Peer,
    remote: String,
    deadline: tokio::time::Instant,
) -> Result<Delivered, RpcError> {
    let db = &app.db;
    let target = format!("{remote}@{}", peer.name);
    let no_such = || RpcError::no_such(&format!("no session named '{target}'"), vec![]);
    if !valid_agent(&remote) {
        return Err(no_such());
    }
    let open = windows(db, tenant, &peer.plane, &remote, from_node).await;
    let mut pairs: Vec<(String, String, Option<String>)> = sqlx::query(
        "SELECT local, send, privileged FROM peer_pairs WHERE tenant = ? AND plane = ? AND local_node = ? AND remote = ?",
    )
    .bind(tenant)
    .bind(&peer.plane)
    .bind(from_node)
    .bind(&remote)
    .fetch_all(db)
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?
    .iter()
    .map(|r| (r.get(0), r.get(1), r.get(2)))
    .collect();
    pairs.sort_by_key(|(l, _, _)| l != from);
    let mut sender = pairs
        .iter()
        .find(|(l, send, _)| send == "start" || (send == "reply" && open.contains(l)))
        .map(|(l, _, p)| (l.clone(), p.clone()));
    if sender.is_none() {
        // An opened agent on this node, replying within its window.
        let opened: Vec<(String, Option<String>)> = sqlx::query(
            "SELECT local, privileged FROM peer_opened WHERE tenant = ? AND local_node = ? ORDER BY local != ?",
        )
        .bind(tenant)
        .bind(from_node)
        .bind(from)
        .fetch_all(db)
        .await
        .unwrap_or_default()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
        sender = opened.into_iter().find(|(l, _)| open.contains(l));
    }
    let Some((local, allowed_privileged)) = sender else { return Err(no_such()) };
    crate::authz::check_why(app, tenant, from, "message", &target, s.justification.as_deref()).await?;
    if allowed_privileged.is_none() {
        let why = privileged(app, tenant, &local, crate::plane::signer_node().as_deref()).await;
        if !why.is_empty() {
            return Err(RpcError::refused(format!(
                "{local} may no longer talk to other fleets: {}. An admin can pair it again with --allow-privileged",
                why.join("; ")
            )));
        }
    }
    // To a guest: its own size limit, and the door's turn budget.
    let (trust, door) = trust_of(db, &peer.plane).await;
    let (max, kind) = match (trust.as_str(), door.as_deref()) {
        ("guest", Some(d)) => (GUEST_TEXT, Limits::Guest(d)),
        _ => (MAX_TEXT, Limits::Peer),
    };
    if s.text.is_empty() || s.text.len() > max {
        return Err(RpcError::invalid_params(format!(
            "a message to {} is 1 byte to {} KiB",
            if max == GUEST_TEXT { "a guest" } else { "another fleet" },
            max / 1024
        )));
    }
    let pair_key = format!("{local}|{remote}");
    if let Err(limit) = take_pair(db, tenant, &peer.plane, &pair_key, "out", kind).await {
        return Err(RpcError::refused(format!("{local} may send at most {limit}: try later")));
    }
    let h = hmac16(db, s.text.as_bytes()).await;
    let fx = fx_for(db, &peer.plane, &pair_key, &h, now()).await?;
    let reason = format!("{fx}, to {} (plane {}), {} bytes, hmac {h}", peer.name, peer.plane, s.text.len());
    // Within what the sender still waits (sc-9944): the other fleet is told that, less the way back, so it never hands
    // over a message nobody waits for the answer to.
    let wait = ANSWER.min(deadline.saturating_duration_since(tokio::time::Instant::now()));
    if wait < MIN_WAIT {
        return Err(RpcError::not_here(format!(
            "{target}: too little time is left before the sender stops waiting to reach a connected fleet, so it wasn't \
             sent"
        )));
    }
    let deadline_ms = wait.saturating_sub(HOP).as_millis() as u64;
    let params = json!({"fx": fx, "from": local, "to": remote, "text": s.text, "deadlineMs": deadline_ms});
    let answer = app.links.peers.request(&peer.plane, "peer/send", params, wait).await;
    // Only fixed words from here on: the peer's answer and errors are its own text.
    let (decision, outcome) = match &answer {
        Ok(v) if v["result"] == DELIVERED => ("allowed", DELIVERED.to_string()),
        Ok(v) if v["result"] == NOT => ("denied", NOT.to_string()),
        Ok(v) if v["result"] == PENDING => ("denied", "pending: being decided, or may have been delivered".to_string()),
        Ok(_) => ("denied", "an answer that isn't delivered or not delivered".to_string()),
        Err(e) => ("denied", format!("no answer: {}", cut(e))),
    };
    audit(app, tenant, decision, &local, &target, format!("{reason}: {outcome}")).await;
    match answer {
        Ok(v) if v["result"] == DELIVERED => Ok(Delivered { via: Via::HarnessChannel }),
        Ok(v) if v["result"] == NOT => Err(RpcError::refused(format!("{target} wasn't delivered"))),
        Ok(v) if v["result"] == PENDING => Err(may_arrive(RpcError::not_here(format!(
            "{target}: it may have been delivered there, or is still being decided. It may arrive; sending it again \
             within ten minutes of the first won't deliver it twice"
        )))),
        Ok(_) => Err(RpcError::refused(format!("{target}: the connected fleet's answer wasn't understood"))),
        Err(_) => Err(may_arrive(RpcError::not_here(format!(
            "{target}: no answer from the connected fleet within {} seconds. It may still arrive; sending the same text \
             again within ten minutes of the first won't deliver it twice",
            wait.as_secs_f32().ceil()
        )))),
    }
}

/// How long an answer from the other fleet takes to come back, kept out of the deadline it's told.
const HOP: Duration = Duration::from_secs(1);

/// The least time a send to a connected fleet needs: a hop each way between the planes, one to the target's node and
/// back, and the second the node keeps for itself. With less, it's refused before it's sent, for certain.
const MIN_WAIT: Duration = Duration::from_secs(5);

/// The least a receiving plane accepts from a sender's `deadlineMs`: less can't reach a session in time (a hop to its
/// node and back, and the node's own second), so it's refused before its ID is claimed.
const MIN_DEADLINE: Duration = Duration::from_secs(4);

/// `e` marked as an answer that may have delivered the message (`data.mayHaveArrived`), as the node reads it.
fn may_arrive(mut e: RpcError) -> RpcError {
    let mut data = e.data.take().unwrap_or_else(|| json!({}));
    if let Some(d) = data.as_object_mut() {
        d.insert("mayHaveArrived".into(), true.into());
    }
    e.data = Some(data);
    e
}

/// Whether a delivery here answered for certain that the message didn't go in (as the node's `not_delivered`). A
/// timeout, a closed link or a node's "may have arrived" may have delivered it; a held one will be.
fn certainly_not_delivered(e: &RpcError) -> bool {
    use fleetlayer_protocol::rpc::code;
    let certain = [
        code::NOT_HERE,
        code::REFUSED,
        code::NO_CHANNEL,
        code::NO_SUCH,
        code::BLOCKED,
        code::BUSY,
        code::INVALID_PARAMS,
        code::UNKNOWN_SESSION,
    ];
    certain.contains(&e.code) && !e.data.as_ref().is_some_and(|d| d["mayHaveArrived"] == true)
}

/// The federation ID for a text sent to `plane` by `pair`: the one its first send took, for ten minutes, so a send
/// of the same text again in that time is answered from the other side's record and never delivered twice. (An ID
/// from the clock's ten-minute window changed for a retry that crossed into the next one: the peer message model in
/// `crates/fleetlayer-models`.)
async fn fx_for(db: &Db, plane: &str, pair: &str, h: &str, at: i64) -> Result<String, RpcError> {
    let fresh = format!("fx_{:016x}", rand::random::<u64>());
    sqlx::query(
        "INSERT INTO peer_sent (plane, pair, hmac, fx, at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (plane, pair, hmac) DO UPDATE SET fx = excluded.fx, at = excluded.at
         WHERE peer_sent.at <= excluded.at - ?6",
    )
    .bind(plane)
    .bind(pair)
    .bind(h)
    .bind(&fresh)
    .bind(at)
    .bind(RETRY_WINDOW)
    .execute(db)
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    // never a guess: a fresh ID for a retry could deliver it twice
    sqlx::query_scalar("SELECT fx FROM peer_sent WHERE plane = ? AND pair = ? AND hmac = ?")
        .bind(plane)
        .bind(pair)
        .bind(h)
        .fetch_one(db)
        .await
        .map_err(|e| RpcError::internal(e.to_string()))
}

// ---------------------------------------------------------------- receiving

/// A peer's `peer/send`, decided by this side alone: `{result: "delivered" | "not delivered" | "pending"}` (an ID
/// another request is still deciding). The peer's hourly limit
/// is checked in memory before anything else.
pub async fn receive(app: &App, peer: &Peer, params: Value) -> Result<Value, String> {
    let tenant = peer.tenant.as_str();
    if let Take::Over { sample, abuse } = take_peer(&peer.plane) {
        let (subject, target) = (format!("plane {}", peer.plane), format!("peer:{}", peer.name));
        if sample {
            let why = format!("over {PEER_HOUR} messages an hour: refused without reading them");
            audit(app, tenant, "denied", &subject, &target, why).await;
        }
        if abuse {
            tracing::warn!(peer = %peer.name, "a connected fleet keeps sending past its limit: closing its link");
            let why = format!("{ABUSE_PER_MINUTE} refused messages in a minute: its link is closed");
            audit(app, tenant, "denied", &subject, &target, why).await;
            app.links.peers.close(&peer.plane).await;
        }
        return Ok(json!({"result": NOT}));
    }
    let fx = params["fx"].as_str().unwrap_or_default().to_string();
    let from = params["from"].as_str().unwrap_or_default();
    let to = params["to"].as_str().unwrap_or_default();
    let text = params["text"].as_str().unwrap_or_default();
    // How long the sending fleet still waits for the answer, at most the longest it ever waits.
    let wait = params["deadlineMs"].as_u64().map(|ms| Duration::from_millis(ms).min(ANSWER));
    if !valid_fx(&fx) || !valid_agent(from) || !valid_agent(to) {
        return Ok(json!({"result": NOT}));
    }
    // Too little time to reach a session: refused before the ID is claimed, but a resend of one already decided is still
    // answered from its record.
    if wait.is_some_and(|w| w < MIN_DEADLINE) {
        return Ok(json!({"result": from_record(app, peer, &fx).await}));
    }
    // When the sending plane stops waiting, less the way back: the checks below take from it too.
    let deadline = wait.map(|w| tokio::time::Instant::now() + w.saturating_sub(HOP));
    // Claimed first, so a federation ID in flight twice is delivered once; a repeated one is answered from the record.
    let claimed =
        sqlx::query("INSERT INTO peer_fx (fx, plane, result, at) VALUES (?, ?, 'pending', ?) ON CONFLICT DO NOTHING")
            .bind(&fx)
            .bind(&peer.plane)
            .bind(now())
            .execute(&app.db)
            .await
            .map(|r| r.rows_affected() == 1)
            .unwrap_or(false);
    if !claimed {
        return Ok(json!({"result": from_record(app, peer, &fx).await}));
    }
    let result = decide(app, peer, &fx, from, to, text, deadline).await;
    // Kept once delivered, or once it may have been, so it's never delivered twice; a refused one is decided afresh if
    // it comes again (an admin may have added the pair since).
    let q = match result {
        DELIVERED => "UPDATE peer_fx SET result = 'delivered' WHERE plane = ? AND fx = ?",
        UNSURE => "UPDATE peer_fx SET result = 'unsure' WHERE plane = ? AND fx = ?",
        _ => "DELETE FROM peer_fx WHERE plane = ? AND fx = ?",
    };
    let _ = sqlx::query(q).bind(&peer.plane).bind(&fx).execute(&app.db).await;
    // On the wire, one that may have been delivered is "pending": it may arrive, and a resend won't deliver it twice.
    Ok(json!({"result": if result == UNSURE { PENDING } else { result }}))
}

/// The answer for a federation ID from its record. Still being decided (another request for it, in flight at once) is
/// "pending", never "not delivered", as it may yet be delivered (the peer message model in crates/fleetlayer-models);
/// so is one that may have been delivered (`unsure`). No record is "not delivered".
async fn from_record(app: &App, peer: &Peer, fx: &str) -> &'static str {
    let seen: Option<String> = sqlx::query_scalar("SELECT result FROM peer_fx WHERE plane = ? AND fx = ?")
        .bind(&peer.plane)
        .bind(fx)
        .fetch_optional(&app.db)
        .await
        .ok()
        .flatten();
    match seen.as_deref() {
        Some(DELIVERED) => DELIVERED,
        Some("pending" | UNSURE) => PENDING,
        _ => NOT,
    }
}

/// Whether too little is left before `deadline` to reach a session: a hop to its node and back, and the node's own
/// second. Refused then, for certain, rather than sent to time out and be kept as maybe delivered.
fn out_of_time(deadline: Option<tokio::time::Instant>) -> bool {
    deadline.is_some_and(|d| left_ms(d) < 2_000)
}

/// What's left until `deadline`, in milliseconds.
fn left_ms(deadline: tokio::time::Instant) -> u64 {
    deadline.saturating_duration_since(tokio::time::Instant::now()).as_millis() as u64
}

/// What a delivery here that may have gone in is kept as (a timeout, a closed link, a held message): a resend of it is
/// answered "pending" and never delivered again (sc-9944).
const UNSURE: &str = "unsure";

/// This side's decision on one message, audited: the peer still active; a pair that receives, or the agent opened to
/// the peer's trust level, both checked before any session is looked up; the agent's privileges checked again; the
/// pair's limits; then delivery, always as outside data.
async fn decide(
    app: &App,
    peer: &Peer,
    fx: &str,
    from: &str,
    to: &str,
    text: &str,
    deadline: Option<tokio::time::Instant>,
) -> &'static str {
    let (db, tenant) = (&app.db, peer.tenant.as_str());
    // A request still in flight when the peer was suspended or removed.
    if crate::peer_link::active_peer(db, &peer.plane).await.is_none() {
        return NOT;
    }
    let pair: Option<Option<String>> = sqlx::query_scalar(
        "SELECT privileged FROM peer_pairs WHERE tenant = ? AND plane = ? AND local = ? AND remote = ? AND receive = 1",
    )
    .bind(tenant)
    .bind(&peer.plane)
    .bind(to)
    .bind(from)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    let (trust, door) = trust_of(db, &peer.plane).await;
    // A guest writes to its interview alone (`interview@<door>`), which is its own interviewer session: nothing else
    // here takes a guest's messages.
    if trust == "guest" {
        return to_interview(app, peer, fx, from, to, text, door.as_deref(), deadline).await;
    }
    let level = match (trust.as_str(), &door) {
        ("collaborator", _) => Some("collaborators".to_string()),
        _ => None,
    };
    let opened: Option<Option<String>> = match level {
        Some(level) => {
            sqlx::query_scalar("SELECT privileged FROM peer_opened WHERE tenant = ? AND local = ? AND level = ?")
                .bind(tenant)
                .bind(to)
                .bind(level)
                .fetch_optional(db)
                .await
                .ok()
                .flatten()
        }
        None => None,
    };
    let matched = pair.is_some() || opened.is_some();
    let subject = format!("{}@{}", recorded(db, from, matched).await, peer.name);
    let target = recorded(db, to, matched).await;
    let reason = |why: &str| format!("{fx}, from plane {}, {} bytes: {why}", peer.plane, text.len());
    let Some(allowed_privileged) = pair.or(opened) else {
        audit(app, tenant, "denied", &subject, &target, reason("no pair or opened agent takes it")).await;
        return NOT;
    };
    if allowed_privileged.is_none() {
        let why = privileged(app, tenant, to, crate::plane::signer_node().as_deref()).await;
        if !why.is_empty() {
            let why = format!("{to} may no longer talk to other fleets: {}", why.join("; "));
            audit(app, tenant, "denied", &subject, to, reason(&why)).await;
            return NOT;
        }
    }
    let max = if trust == "guest" { GUEST_TEXT } else { MAX_TEXT };
    if text.is_empty() || text.len() > max {
        audit(app, tenant, "denied", &subject, to, reason("empty, or over the size limit")).await;
        return NOT;
    }
    // A plane this one joined by its door hears back only from agents this side's agent wrote to in the last day.
    if trust == "joined"
        && counted(db, &peer.plane, Some(&format!("{to}|{from}")), "out", now() - REPLY_SECS).await == 0
    {
        audit(app, tenant, "denied", &subject, to, reason("joined as a guest: only replies to what we wrote")).await;
        return NOT;
    }
    let kind = match (trust.as_str(), door.as_deref()) {
        ("guest", Some(d)) => Limits::Guest(d),
        _ => Limits::Peer,
    };
    if let Err(limit) = take_pair(db, tenant, &peer.plane, &format!("{to}|{from}"), "in", kind).await {
        audit(app, tenant, "denied", &subject, to, reason(&format!("over {limit}"))).await;
        return NOT;
    }
    if out_of_time(deadline) {
        audit(app, tenant, "denied", &subject, to, reason("too little time left to reach it")).await;
        return NOT;
    }
    // The reply address names the peer, so a reply can never land on a local session of the same name.
    let sender = From {
        label: label(&peer.name, &trust_label(&trust, door.as_deref()), from),
        name: Some(format!("{from}@{}", peer.name)),
        node: None,
        session_id: None,
    };
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: format!("peer:{}:{fx}", peer.plane),
        // within what the sending fleet still waits (`route::deliver` takes a hop off again)
        deadline_ms: deadline.map(left_ms),
        kind: DeliveryKind::Message,
        subkind: Some("peer".into()),
        untrusted: true,
        from: sender,
        text: text.to_string(),
        // Always outside data: it's another organisation's agent, whatever its own plane says.
        outside_data: true,
        untrusted_sender: false,
        queue: false,
        repeat_key: None,
        outside_token: None,
        address: None,
        usage_notice: false,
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
            .execute(db)
            .await;
            let h = hmac16(db, text.as_bytes()).await;
            audit(app, tenant, "allowed", &subject, to, reason(&format!("delivered, hmac {h}"))).await;
            DELIVERED
        }
        Err(e) if certainly_not_delivered(&e) => {
            audit(app, tenant, "denied", &subject, to, reason(&format!("not delivered: {}", cut(&e.message)))).await;
            NOT
        }
        Err(e) => {
            audit(app, tenant, "allowed", &subject, to, reason(&format!("may have been delivered: {}", cut(&e.message))))
                .await;
            UNSURE
        }
    }
}

/// A guest's message, to `interview@<door>` only: delivered to its interviewer session (recorded for this guest, on one
/// of the door's interviewer nodes) as outside data, under the guest's limits.
async fn to_interview(
    app: &App,
    peer: &Peer,
    fx: &str,
    from: &str,
    to: &str,
    text: &str,
    door: Option<&str>,
    deadline: Option<tokio::time::Instant>,
) -> &'static str {
    let (db, tenant) = (&app.db, peer.tenant.as_str());
    let reason = |why: &str| format!("{fx}, from plane {}, {} bytes: {why}", peer.plane, text.len());
    let Some(door) = door else { return NOT };
    let interview = format!("interview@{door}");
    if to != interview {
        let subject = format!("{}@{}", recorded(db, from, false).await, peer.name);
        let target = recorded(db, to, false).await;
        audit(app, tenant, "denied", &subject, &target, reason(&format!("a guest writes only to {interview}"))).await;
        return NOT;
    }
    let subject = format!("{from}@{}", peer.name);
    let Some(session) = crate::interviews::session_of(db, tenant, &peer.plane).await else {
        audit(app, tenant, "denied", &subject, &interview, reason("its interview isn't running")).await;
        return NOT;
    };
    if text.is_empty() || text.len() > GUEST_TEXT {
        audit(app, tenant, "denied", &subject, &interview, reason("empty, or over the size limit")).await;
        return NOT;
    }
    if let Err(limit) =
        take_pair(db, tenant, &peer.plane, &format!("{interview}|{from}"), "in", Limits::Guest(door)).await
    {
        audit(app, tenant, "denied", &subject, &interview, reason(&format!("over {limit}"))).await;
        return NOT;
    }
    // Past the most text one interview takes in, it ends (its session's context stays bounded).
    if !crate::interviews::take_guest_bytes(db, tenant, &peer.plane, text.len()).await {
        audit(app, tenant, "denied", &subject, &interview, reason("past the most text one interview takes in")).await;
        return NOT;
    }
    if out_of_time(deadline) {
        audit(app, tenant, "denied", &subject, &interview, reason("too little time left to reach it")).await;
        return NOT;
    }
    let sender = From {
        label: label(&peer.name, &trust_label("guest", Some(door)), from),
        name: Some(format!("{from}@{}", peer.name)),
        node: None,
        session_id: None,
    };
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: format!("peer:{}:{fx}", peer.plane),
        // within what the sending fleet still waits (`route::deliver` takes a hop off again)
        deadline_ms: deadline.map(left_ms),
        kind: DeliveryKind::Message,
        subkind: Some("peer".into()),
        untrusted: true,
        from: sender,
        text: text.to_string(),
        outside_data: true,
        untrusted_sender: false,
        queue: false,
        repeat_key: None,
        outside_token: None,
        address: None,
        usage_notice: false,
    };
    match crate::route::deliver(app, tenant, &session, d).await {
        Ok(_) => {
            let _ = sqlx::query(
                "INSERT INTO peer_replies (tenant, plane, remote, local, at) VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (tenant, plane, remote, local) DO UPDATE SET at = excluded.at",
            )
            .bind(tenant)
            .bind(&peer.plane)
            .bind(from)
            .bind(&interview)
            .bind(now())
            .execute(db)
            .await;
            let h = hmac16(db, text.as_bytes()).await;
            audit(app, tenant, "allowed", &subject, &session, reason(&format!("delivered, hmac {h}"))).await;
            DELIVERED
        }
        Err(e) if certainly_not_delivered(&e) => {
            audit(app, tenant, "denied", &subject, &session, reason(&format!("not delivered: {}", cut(&e.message))))
                .await;
            NOT
        }
        Err(e) => {
            let why = format!("may have been delivered: {}", cut(&e.message));
            audit(app, tenant, "allowed", &subject, &session, reason(&why)).await;
            UNSURE
        }
    }
}

/// An interviewer's answer to its guest, from `interview@<door>` to one of the guest's agents that wrote within the
/// reply window (`to`, or the one that wrote last), under the door's caps.
pub async fn interview_reply(
    app: &App,
    tenant: &str,
    peer: &Peer,
    door: &str,
    to: Option<&str>,
    text: &str,
) -> Result<Delivered, RpcError> {
    let db = &app.db;
    let interview = format!("interview@{door}");
    let writers: Vec<String> = sqlx::query_scalar(
        "SELECT remote FROM peer_replies WHERE tenant = ? AND plane = ? AND local = ? AND at > ? ORDER BY at DESC",
    )
    .bind(tenant)
    .bind(&peer.plane)
    .bind(&interview)
    .bind(now() - REPLY_SECS)
    .fetch_all(db)
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    // Named as its messages name it (`<tab>@<node>@<peer>`) or as the guest's own name for it.
    let suffix = format!("@{}", peer.name);
    let remote = match to {
        Some(t) => {
            let t = t.strip_suffix(&suffix).unwrap_or(t);
            writers.iter().find(|w| w.as_str() == t).cloned().ok_or_else(|| {
                RpcError::refused(format!("{t} hasn't written to this interview in the last day: answer one that has"))
            })?
        }
        None => writers.first().cloned().ok_or_else(|| RpcError::refused("nobody from the guest has written yet"))?,
    };
    if text.is_empty() || text.len() > GUEST_TEXT {
        return Err(RpcError::invalid_params(format!("an answer to a guest is 1 byte to {} KiB", GUEST_TEXT / 1024)));
    }
    let pair_key = format!("{interview}|{remote}");
    if let Err(limit) = take_pair(db, tenant, &peer.plane, &pair_key, "out", Limits::Guest(door)).await {
        return Err(RpcError::refused(format!("the interview may send at most {limit}: try later")));
    }
    let h = hmac16(db, text.as_bytes()).await;
    let fx = fx_for(db, &peer.plane, &pair_key, &h, now()).await?;
    let target = format!("{remote}@{}", peer.name);
    let reason = format!("{fx}, to {} (plane {}), {} bytes, hmac {h}", peer.name, peer.plane, text.len());
    let params = json!({"fx": fx, "from": interview, "to": remote, "text": text});
    let answer = app.links.peers.request(&peer.plane, "peer/send", params, ANSWER).await;
    let (decision, outcome) = match &answer {
        Ok(v) if v["result"] == DELIVERED => ("allowed", DELIVERED.to_string()),
        Ok(v) if v["result"] == NOT => ("denied", NOT.to_string()),
        Ok(v) if v["result"] == PENDING => ("denied", "pending: being decided, or may have been delivered".to_string()),
        Ok(_) => ("denied", "an answer that isn't delivered or not delivered".to_string()),
        Err(e) => ("denied", format!("no answer: {}", cut(e))),
    };
    audit(app, tenant, decision, &interview, &target, format!("{reason}: {outcome}")).await;
    match answer {
        Ok(v) if v["result"] == DELIVERED => Ok(Delivered { via: Via::HarnessChannel }),
        Ok(v) if v["result"] == PENDING => Err(may_arrive(RpcError::not_here(format!(
            "{target}: it may have been delivered there, or is still being decided. It may arrive; sending it again \
             within ten minutes of the first won't deliver it twice"
        )))),
        Ok(_) => Err(RpcError::refused(format!("{target} wasn't delivered"))),
        Err(_) => Err(may_arrive(RpcError::not_here(format!(
            "{target}: no answer from the guest's fleet within {} seconds. It may still arrive; sending the same text \
             again within ten minutes of the first won't deliver it twice",
            ANSWER.as_secs()
        )))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text sent again within ten minutes of its first send keeps its federation ID, whatever the clock's window;
    /// after that, or for another text, it gets a new one.
    #[tokio::test]
    async fn a_text_sent_again_within_ten_minutes_of_the_first_keeps_its_id() {
        let db = crate::db::open_memory().await.unwrap();
        let fx = |pair: &'static str, h: &'static str, at: i64| {
            let db = db.clone();
            async move { fx_for(&db, "fp_x", pair, h, at).await.unwrap() }
        };
        let first = fx("a|b", "h1", 1_000).await;
        assert!(valid_fx(&first), "{first}");
        assert_eq!(fx("a|b", "h1", 1_001).await, first);
        assert_ne!(fx("a|b", "h2", 1_001).await, first);
        assert_ne!(fx("a|c", "h1", 1_001).await, first);
        assert_eq!(fx("a|b", "h1", 1_599).await, first, "nine minutes and 59 seconds on");
        assert_ne!(fx("a|b", "h1", 1_600).await, first, "ten minutes on, a new message");
    }

    /// The other sessions on an agent's node are named by their tab, which nodes report under `meta`.
    #[tokio::test]
    async fn the_sessions_sharing_an_agents_node_are_named_by_their_tabs() {
        let db = crate::db::open_memory().await.unwrap();
        for (node, id, tab) in [("ci", "s1", "front desk"), ("ci", "s2", "builder"), ("laptop", "s3", "notes")] {
            sqlx::query(
                "INSERT INTO sessions (tenant, node, session_id, data, updated_at) VALUES ('default', ?, ?, ?, 0)",
            )
            .bind(node)
            .bind(id)
            .bind(serde_json::json!({"sessionId": id, "meta": {"tab": tab}}).to_string())
            .execute(&db)
            .await
            .unwrap();
        }
        assert_eq!(sharing(&db, "default", "front desk@ci").await, vec!["builder".to_string()]);
    }

    /// With names sealed nodes report no tabs: the sessions an agent could read elsewhere are found by their IDs, so a
    /// privileged agent is still refused (sc-10057).
    #[tokio::test]
    async fn an_agent_that_may_read_sessions_with_sealed_names_is_still_too_privileged() {
        let app = App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        };
        for n in ["ci", "laptop"] {
            crate::db::enrol(&app.db, "default", n).await.unwrap();
        }
        crate::people::agent_admit(&app.db, "default", "*@ci", "admin").await.unwrap();
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        sqlx::query("INSERT INTO sessions (tenant, node, session_id, data, updated_at) VALUES ('default', 'laptop', 'u3', ?, 0)")
            .bind(serde_json::json!({"sessionId": "u3", "meta": {}}).to_string())
            .execute(&app.db)
            .await
            .unwrap();
        let why = check_privileged(&app, "default", "front@ci", None).await;
        assert!(why.iter().any(|w| w.contains("read u3@laptop")), "{why:?}");
    }

    async fn guest_db() -> Db {
        let db = crate::db::open_memory().await.unwrap();
        for (plane, door) in [("fp_g1", "cigen"), ("fp_g2", "cigen")] {
            sqlx::query(
                "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, created_by,
                                    created_at, updated_at, trust, door)
                 VALUES ('default', ?, ?, 'inviter', 'active', '[]', '{}', '', 'guest', 0, 0, 'guest', ?)",
            )
            .bind(format!("guest-{plane}"))
            .bind(plane)
            .bind(door)
            .execute(&db)
            .await
            .unwrap();
        }
        db
    }

    async fn fill(db: &Db, plane: &str, pair: &str, dir: &str, n: usize, ago: i64) {
        for _ in 0..n {
            sqlx::query("INSERT INTO peer_counts (tenant, plane, pair, dir, at) VALUES ('default', ?, ?, ?, ?)")
                .bind(plane)
                .bind(pair)
                .bind(dir)
                .bind(now() - ago)
                .execute(db)
                .await
                .unwrap();
        }
    }

    /// A guest's own caps (30 an hour, 60 a day, two of its agents) and its door's (600 a day in, 300 answers out).
    #[tokio::test]
    async fn a_guests_caps_and_its_doors() {
        let g = Limits::Guest("cigen");
        let db = guest_db().await;
        fill(&db, "fp_g1", "desk@home|pitch@laptop", "in", 30, 60).await;
        let e = take_pair(&db, "default", "fp_g1", "desk@home|pitch@laptop", "in", g).await.unwrap_err();
        assert!(e.contains("30 messages an hour from a guest"), "{e}");

        let db = guest_db().await;
        fill(&db, "fp_g1", "desk@home|pitch@laptop", "in", 60, 7200).await;
        let e = take_pair(&db, "default", "fp_g1", "desk@home|pitch@laptop", "in", g).await.unwrap_err();
        assert!(e.contains("60 messages a day"), "{e}");

        let db = guest_db().await;
        fill(&db, "fp_g1", "desk@home|a@laptop", "in", 1, 60).await;
        fill(&db, "fp_g1", "desk@home|b@laptop", "in", 1, 60).await;
        assert!(take_pair(&db, "default", "fp_g1", "desk@home|a@laptop", "in", g).await.is_ok(), "one of its two");
        let e = take_pair(&db, "default", "fp_g1", "desk@home|c@laptop", "in", g).await.unwrap_err();
        assert!(e.contains("2 of a guest's agents"), "{e}");

        // The door: 600 a day across its guests, and 300 answers.
        let db = guest_db().await;
        fill(&db, "fp_g2", "desk@home|x@n", "in", DOOR_DAY as usize, 7200).await;
        let e = take_pair(&db, "default", "fp_g1", "desk@home|pitch@laptop", "in", g).await.unwrap_err();
        assert!(e.contains("600 messages a day through door cigen"), "{e}");
        fill(&db, "fp_g2", "desk@home|x@n", "out", DOOR_TURNS as usize, 7200).await;
        let e = take_pair(&db, "default", "fp_g1", "desk@home|pitch@laptop", "out", g).await.unwrap_err();
        assert!(e.contains("300 answers a day to the guests of door cigen"), "{e}");
        assert!(!valid_agent("a|b@laptop"), "'|' separates a pair's agents");
    }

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
        assert!(shown(&format!("{}@n", "x".repeat(200))).chars().count() <= 34);
        assert!(valid_fx("fx_0123456789abcdef") && !valid_fx("fx_0123") && !valid_fx("0123456789abcdef"));
    }

    /// Fleetlayer's words lead the label, so the 128 characters a label keeps never cut them off; the reply address is
    /// there only when it fits whole.
    #[test]
    fn a_peers_label_leads_with_our_words_and_keeps_the_reply_address_whole() {
        assert_eq!(
            label("beta", "peer", "pitch@laptop"),
            "the connected fleet \"beta\" (peer): pitch (laptop); reply to pitch@laptop@beta"
        );
        let long = format!("{}@{}", "t".repeat(64), "n".repeat(64));
        let l = label(&"p".repeat(40), "collaborator", &long);
        assert!(l.starts_with(&format!("the connected fleet \"{}\" (collaborator): ", "p".repeat(40))), "{l}");
        assert!(l.len() <= fleetlayer_protocol::ext::MAX_NAME && !l.contains("reply to"), "{l}");
        let l = label("beta", "peer", "x y@n");
        assert!(l.ends_with("; reply to x y@n@beta"), "{l}");
    }

    #[test]
    fn a_peers_hourly_limit_is_kept_in_memory_and_closes_the_link_under_abuse() {
        let plane = format!("plane-{}", rand::random::<u32>());
        for _ in 0..PEER_HOUR {
            assert!(matches!(take_peer(&plane), Take::Ok));
        }
        assert!(matches!(take_peer(&plane), Take::Over { sample: true, abuse: false }));
        assert!(matches!(take_peer(&plane), Take::Over { sample: false, abuse: false }));
        let mut closed = 0;
        for _ in 0..ABUSE_PER_MINUTE {
            if let Take::Over { abuse: true, .. } = take_peer(&plane) {
                closed += 1;
            }
        }
        assert_eq!(closed, 1, "closed once");
    }
}
