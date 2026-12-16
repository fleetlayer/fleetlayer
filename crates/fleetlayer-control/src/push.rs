//! Push notifications to people's phones (`docs/push.md`, sc-9545): a session blocked on a prompt, an approval waiting.
//!
//! A phone registers with a push relay (`fleetlayer-push`, which holds the Apple and Google keys) and gives this plane
//! three things with `PUT /v1/me/push`: the relay's address, its handle there, and an age post-quantum recipient
//! (`age1pq1…`) whose identity never leaves the phone. Each notification is sealed to that recipient here, so the
//! relay, Apple and Google see only that something arrived for the phone; the phone opens it and shows the text.
//!
//! - **The handle is a secret the plane must keep.** It can do nothing but send that one phone sealed pushes, the phone
//!   can revoke it, and the relay rate-limits it (AGENTS.md names it beside webhook signing secrets). A plane with a
//!   [signer](crate::plane) keeps it sealed at rest, under a key from the signer that's only in memory here
//!   (`fleetlayer_plane::storage`): a copy of the database (its replica, a backup) holds no handle in clear. A plane
//!   without one keeps it in clear.
//! - **Only relays `control.yaml` allows** (`push_relays`; [`DEFAULT_RELAY`] when absent, none when empty): a device
//!   token can't make the plane call any other address.
//! - **Who's told:** of a blocked session, each person with push on a device who may read the session and hasn't
//!   muted it; of an approval, each person who may decide it. A handle the relay says is gone is forgotten.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use fleetlayer_protocol::ext::Event;
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;
use tokio::sync::mpsc;

use crate::App;
use crate::db::DEFAULT_TENANT;

mod badge;
pub use badge::nudge as nudge_badges;

/// The relay the Fleetlayer apps in the App Store and Google Play register with.
pub const DEFAULT_RELAY: &str = "https://push.fleetlayer.ai";
/// The most bytes a notification's plaintext takes, so the sealed push stays within the relay's limit of 3600 base64
/// characters (and Apple's 4096 bytes) even when age's random grease stanza is at its longest: sealing adds 1,850
/// bytes at most, so 850 is the ceiling (sc-10945; at 900, one push in a few was refused).
pub const MAX_PLAINTEXT: usize = 840;
/// The most notifications waiting to go out; more are dropped (and logged) until the queue drains.
const QUEUE_MAX: usize = 1000;

static RELAYS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CONFIGURED: OnceLock<()> = OnceLock::new();
static QUEUE: OnceLock<mpsc::Sender<(String, Event)>> = OnceLock::new();
/// The key handles are sealed under, from the plane signer, once it has given it.
static KEY: OnceLock<[u8; 32]> = OnceLock::new();
/// The signer's key opened none of the handles sealed here (`/healthz` says so).
static WRONG_KEY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Woken when the plane signer's node links, so the key is asked for at once.
pub static SIGNER_LINKED: tokio::sync::Notify = tokio::sync::Notify::const_new();

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// The relays phones may use, from `push_relays` in control.yaml (None: the default one).
pub fn configure(relays: Option<Vec<String>>) {
    let list = relays.unwrap_or_else(|| vec![DEFAULT_RELAY.to_string()]);
    *RELAYS.lock().unwrap_or_else(|e| e.into_inner()) =
        list.into_iter().map(|r| r.trim_end_matches('/').to_string()).collect();
    let _ = CONFIGURED.set(());
}

pub fn relays() -> Vec<String> {
    if CONFIGURED.get().is_none() {
        return vec![DEFAULT_RELAY.to_string()];
    }
    RELAYS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
fn allow_for_test(relay: &str) {
    let _ = CONFIGURED.set(());
    let mut r = RELAYS.lock().unwrap_or_else(|e| e.into_inner());
    if !r.iter().any(|x| x == relay) {
        r.push(relay.to_string());
    }
}

/// Start the sender: notifications go out one after another, apart from the events that cause them.
pub fn start(app: Arc<App>) {
    let (tx, mut rx) = mpsc::channel::<(String, Event)>(QUEUE_MAX);
    if QUEUE.set(tx).is_err() {
        return;
    }
    let sender = app.clone();
    tokio::spawn(async move {
        while let Some((tenant, e)) = rx.recv().await {
            notify(&sender, &tenant, &e).await;
        }
    });
    badge::start(app);
}

/// With a plane signer: ask it for the key handles are sealed under (until it answers), then seal the handles stored
/// before, in clear.
pub async fn run_key(app: Arc<App>) {
    let Some((node, plugin)) = crate::plane::signer_plugin() else { return };
    let mut wait = Duration::from_secs(5);
    let key = loop {
        match fetch_key(&app, &node, &plugin).await {
            Ok(k) => break k,
            Err(e) => tracing::warn!("push handles stay as stored until the control plane signer gives their key: {e}"),
        }
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = SIGNER_LINKED.notified() => {}
        }
        // Pushes to handles sealed before wait for the key: try again within a minute.
        wait = (wait * 2).min(Duration::from_secs(60));
    };
    let _ = KEY.set(key);
    match seal_stored(&app, &key).await {
        Ok((_, _, true)) => WRONG_KEY.store(true, std::sync::atomic::Ordering::Relaxed),
        Ok((0, 0, false)) => {}
        Ok((sealed, cleared, false)) => tracing::info!(sealed, cleared, "push handles sealed at rest"),
        Err(e) => tracing::warn!("sealing the push handles stored in clear: {e}"),
    }
}

async fn fetch_key(app: &App, node: &str, plugin: &str) -> Result<[u8; 32], String> {
    let peer = app
        .links
        .peer(DEFAULT_TENANT, node)
        .await
        .ok_or_else(|| format!("the control plane signer's node {node} isn't linked"))?;
    // The key comes sealed to a key made for this request only, so recording the link doesn't give it.
    let mine = fleetlayer_plane::link::Ephemeral::generate()?;
    let ask = fleetlayer_protocol::link::PlaneStorageKey {
        plugin: plugin.to_string(),
        purpose: fleetlayer_plane::storage::PUSH_HANDLES.to_string(),
        to: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mine.public()),
    };
    let v: Value = peer
        .request_within(fleetlayer_protocol::link::method::PLANE_STORAGE_KEY, &ask, Duration::from_secs(15))
        .await
        .map_err(|e| format!("the control plane signer on {node}: {}", e.message))?;
    fleetlayer_plane::storage::unwrap(
        &mine,
        v["from"].as_str().unwrap_or_default(),
        v["key"].as_str().unwrap_or_default(),
    )
    .ok_or_else(|| "the control plane signer's answer doesn't open".to_string())
}

/// What a handle is bound to when sealed: its row.
fn context(tenant: &str, device: &str) -> String {
    format!("push_handle/{tenant}/{device}")
}

/// A handle as it's stored: sealed once this plane has a key, else as it came.
fn to_store(tenant: &str, device: &str, handle: &str) -> anyhow::Result<String> {
    match KEY.get() {
        Some(key) => fleetlayer_plane::storage::seal(key, &context(tenant, device), handle.as_bytes())
            .map_err(|e| anyhow::anyhow!(e)),
        None => Ok(handle.to_string()),
    }
}

/// A stored handle, opened.
#[derive(Debug, PartialEq)]
enum Stored {
    Handle(String),
    /// Sealed, and the key hasn't come yet.
    NoKeyYet,
    /// Sealed under a key this plane no longer has (its signer's folder was lost), or damaged.
    Lost,
}

fn from_store(key: Option<&[u8; 32]>, tenant: &str, device: &str, stored: &str) -> Stored {
    if !fleetlayer_plane::storage::is_sealed(stored) {
        return Stored::Handle(stored.to_string());
    }
    let Some(key) = key else { return Stored::NoKeyYet };
    match fleetlayer_plane::storage::open(key, &context(tenant, device), stored).map(String::from_utf8) {
        Some(Ok(h)) => Stored::Handle(h),
        _ => Stored::Lost,
    }
}

/// Seal every handle stored in clear, and clear the sealed ones `key` doesn't open (damaged), but only when it opens
/// at least one: a key that opens none is the wrong key (a signer folder lost or swapped), and wiping every phone's
/// handle on its word would be worse than keeping them. (sealed, cleared, whether it's the wrong key).
async fn seal_stored(app: &App, key: &[u8; 32]) -> anyhow::Result<(usize, usize, bool)> {
    let rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT tenant, id, push_handle FROM devices WHERE push_handle IS NOT NULL")
            .fetch_all(&app.db)
            .await?;
    let sealed_rows = rows.iter().filter(|(_, _, s)| fleetlayer_plane::storage::is_sealed(s)).count();
    let opened = rows
        .iter()
        .filter(|(t, d, s)| {
            fleetlayer_plane::storage::is_sealed(s) && matches!(from_store(Some(key), t, d, s), Stored::Handle(_))
        })
        .count();
    let wrong_key = sealed_rows > 0 && opened == 0;
    if wrong_key {
        tracing::error!(
            sealed_rows,
            "the control plane signer's storage key opens none of the push handles sealed here: kept as they are, and \
             those phones get no pushes until the signer's storage.key is restored or they turn push on again"
        );
    }
    let (mut sealed, mut cleared) = (0, 0);
    for (tenant, device, stored) in rows {
        match from_store(Some(key), &tenant, &device, &stored) {
            Stored::Handle(h) if !fleetlayer_plane::storage::is_sealed(&stored) => {
                let s = fleetlayer_plane::storage::seal(key, &context(&tenant, &device), h.as_bytes())
                    .map_err(|e| anyhow::anyhow!(e))?;
                // Only if it's still the handle read: a phone registering meanwhile keeps its new one.
                sqlx::query("UPDATE devices SET push_handle = ? WHERE tenant = ? AND id = ? AND push_handle = ?")
                    .bind(&s)
                    .bind(&tenant)
                    .bind(&device)
                    .bind(&stored)
                    .execute(&app.db)
                    .await?;
                sealed += 1;
            }
            Stored::Lost if !wrong_key => {
                tracing::warn!(%device, "a push handle that doesn't open (damaged): push is off for this phone until it \
                    registers again");
                cleared += clear_if(app, &tenant, &device, &stored).await?;
            }
            Stored::Lost => {}
            Stored::Handle(_) | Stored::NoKeyYet => {}
        }
    }
    Ok((sealed, cleared, wrong_key))
}

/// What `/healthz` reports degraded: a signer key that opens none of the handles sealed here, and badge updates that
/// stopped or don't get through.
pub fn problems() -> Vec<String> {
    let mut out = key_problems();
    out.extend(badge::problems());
    out
}

fn key_problems() -> Vec<String> {
    if WRONG_KEY.load(std::sync::atomic::Ordering::Relaxed) {
        vec![
            "the control plane signer's storage key opens none of the push handles sealed here (its storage.key was \
              lost or replaced): those phones get no pushes until it's restored or they turn push on again"
                .into(),
        ]
    } else {
        vec![]
    }
}

/// Called for every event published: the ones that tell a person something go to the sender, and any may change
/// someone's Needs you count (a question answered, a request decided), so the badges are looked at again.
pub fn offer(tenant: &str, e: &Event) {
    badge::nudge();
    if !wanted(e) {
        return;
    }
    if let Some(q) = QUEUE.get()
        && q.try_send((tenant.to_string(), e.clone())).is_err()
    {
        tracing::warn!("too many push notifications waiting: dropped one ({})", e.kind);
    }
}

/// The channel and kind of a question an agent asked its person (`fleetlayer ask`, the questions plugin).
pub const QUESTIONS_CHANNEL: &str = "questions";
pub const QUESTION_KIND: &str = "person.asked";

/// The plugin that asks questions for a node's agents: its name in `node.yaml` must be this one, so no other plugin
/// (one that relays outside input, say) can make phones buzz.
pub const QUESTIONS_PLUGIN: &str = "questions";

/// For an event a node publishes as `who`: whether it's a question for a person, which only the node's questions
/// plugin may publish, about one of the node's own sessions it knows. Its body's `node` is set to `node` and its
/// `session` to the session's own name there (its tab), whatever the plugin sent.
pub async fn question_from(app: &App, tenant: &str, node: &str, who: &str, e: &mut Event) -> Result<bool, RpcError> {
    if e.channel != QUESTIONS_CHANNEL || e.kind != QUESTION_KIND {
        return Ok(false);
    }
    if who != format!("plugin:{QUESTIONS_PLUGIN}@{node}") {
        return Err(RpcError::refused(format!(
            "only the questions plugin (named {QUESTIONS_PLUGIN} in node.yaml) publishes {QUESTION_KIND}: it notifies \
             people"
        )));
    }
    let id = e.body["sessionId"].as_str().filter(|id| !id.is_empty()).map(str::to_string);
    let form_ok = e.body["formId"].as_str().is_some_and(|f| !f.is_empty());
    let (Some(id), true) = (id, form_ok) else {
        return Err(RpcError::invalid_params(format!("{QUESTION_KIND} needs body {{sessionId, formId}}")));
    };
    let sessions = crate::db::node_sessions(&app.db, tenant, node).await.map_err(RpcError::internal)?;
    let Some(s) = sessions.iter().find(|s| s["sessionId"].as_str() == Some(id.as_str())) else {
        return Err(RpcError::refused(format!("{node} has no session {id}")));
    };
    let name = s["meta"]["tab"].as_str().filter(|t| !t.is_empty()).unwrap_or(&id).to_string();
    e.body["node"] = json!(node);
    e.body["session"] = json!(format!("{name}@{node}"));
    Ok(true)
}

/// When each session's question last went to the phones: one push a minute at most, so an agent asking again and
/// again can't keep buzzing a phone (its apps still show each question).
static LAST_QUESTION: Mutex<Option<HashMap<String, std::time::Instant>>> = Mutex::new(None);
const QUESTION_GAP: Duration = Duration::from_secs(60);

/// Whether the session `key` may notify of a question at `now`: none in the last [`QUESTION_GAP`].
fn question_due(key: &str, now: std::time::Instant) -> bool {
    let mut last = LAST_QUESTION.lock().unwrap_or_else(|p| p.into_inner());
    let last = last.get_or_insert_with(HashMap::new);
    if last.get(key).is_some_and(|t| now.duration_since(*t) < QUESTION_GAP) {
        return false;
    }
    last.retain(|_, t| now.duration_since(*t) < QUESTION_GAP);
    last.insert(key.to_string(), now);
    true
}

/// A question the questions plugin asked ([`question_from`]): to the phones of the people who may read its session.
/// Only a question's first version notifies (a changed one shows in the apps), at most one a minute per session.
pub fn offer_question(tenant: &str, e: &Event) {
    if e.body["version"].as_u64().is_some_and(|v| v > 1) {
        return;
    }
    let key = format!("{tenant}/{}/{}", e.body["node"].as_str().unwrap_or_default(), e.body["sessionId"]);
    if !question_due(&key, std::time::Instant::now()) {
        return;
    }
    if let Some(q) = QUEUE.get()
        && q.try_send((tenant.to_string(), e.clone())).is_err()
    {
        tracing::warn!("too many push notifications waiting: dropped one ({})", e.kind);
    }
}

fn wanted(e: &Event) -> bool {
    // The usage-limit menu needs nobody: the node moves the session once an account has room (sc-12808).
    let usage_limit = fleetlayer_protocol::ext::is_usage_limit_prompt(&e.body["prompt"]);
    (e.channel == crate::status::CHANNEL && e.kind == "session.blocked" && !usage_limit)
        || (e.channel == "access" && e.kind == "access.ask")
        || (e.channel == crate::usage::CHANNEL
            && (e.kind == OVERFLOW_KIND || e.kind == UNREAD_KIND)
            && e.subject.as_deref().is_some_and(crate::overflow_cap::plain_harness))
        || (e.channel == crate::usage::CHANNEL && e.kind == CAP_SET_KIND)
        || (e.channel == crate::usage::CHANNEL
            && e.kind == crate::overflow_choice::KIND
            && e.subject.as_deref().is_some_and(crate::overflow_cap::plain_harness))
}

/// The overflow account started spending extra usage (sc-12809): it's the person's money, so their phone hears of it.
const OVERFLOW_KIND: &str = "usage.overflow";
/// It's closed because its spending can't be read: the hub stopped reading it (sc-12809).
const UNREAD_KIND: &str = "usage.overflow_unread";
/// Someone changed its daily cap: an agent may lower it, so the person hears of every change (sc-12809).
const CAP_SET_KIND: &str = "usage.overflow_cap_set";

/// One notification, before it's sealed.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub kind: &'static str,
    pub title: String,
    pub body: String,
    /// What the phone opens when it's tapped: the session (`node`, `sessionId`) or the approval (`approval`), and its
    /// Needs you item (`todo`, its ID in `GET /v1/todo`).
    pub open: Value,
    /// Replaces the phone's earlier notification with the same value (a session's newer prompt).
    pub collapse: Option<String>,
    /// The person's Needs you count, for the app icon's badge (sc-11405): set per person as it's sent.
    pub count: Option<i64>,
}

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

/// The notification an event makes, in the session's own words where it has them.
pub fn compose(e: &Event) -> Option<Note> {
    let b = &e.body;
    match e.kind.as_str() {
        "session.blocked" => {
            let (node, id) = (b["node"].as_str()?, b["sessionId"].as_str()?);
            let name = b["tab"].as_str().or(b["title"].as_str()).unwrap_or(id);
            let p = &b["prompt"];
            let tool = &p["tool"];
            let body = match p["kind"].as_str() {
                Some("permission") => match (tool["command"].as_str(), tool["file"].as_str(), tool["name"].as_str()) {
                    (Some(c), _, _) => format!("Wants to run {c}"),
                    (None, Some(f), _) => format!("Wants to change {f}"),
                    (None, None, Some(n)) => format!("Wants to use {n}"),
                    _ => "Wants permission".to_string(),
                },
                Some("question") => p["questions"][0]["question"].as_str().unwrap_or("Has a question").to_string(),
                Some("plan") => "Has a plan for you to read".to_string(),
                Some("startup") => "Waiting on its start-up screen".to_string(),
                _ => "Waiting for you".to_string(),
            };
            let collapse = hex8(&format!("{node}/{id}"));
            Some(Note {
                kind: "blocked",
                title: clip(&format!("{name} · {node}"), 80),
                body: clip(&body, 300),
                open: json!({"node": node, "sessionId": id, "todo": format!("prompt:{node}:{id}")}),
                collapse: Some(format!("s{collapse}")),
                count: None,
            })
        }
        QUESTION_KIND => {
            let (node, id, form) = (b["node"].as_str()?, b["sessionId"].as_str()?, b["formId"].as_str()?);
            let name = b["session"].as_str().and_then(|s| s.rsplit_once('@')).map_or(id, |(tab, _)| tab);
            let body = match b["questions"].as_u64() {
                Some(n) if n > 1 => format!("Has {n} questions for you"),
                _ => "Has a question for you".to_string(),
            };
            Some(Note {
                kind: "question",
                title: clip(&format!("{name} · {node}"), 80),
                body,
                open: json!({"node": node, "sessionId": id, "todo": format!("form:{node}:{id}:{form}")}),
                // A new version of the same question replaces the notice.
                collapse: Some(format!("q{}", hex8(&format!("{node}/{id}/{form}")))),
                count: None,
            })
        }
        "access.ask" => {
            let id = b["id"].as_str()?;
            // Access control's own words for the request (never the agent's detail).
            let line = b["line"].as_str().unwrap_or("A request waits for your approval");
            Some(Note {
                kind: "approval",
                title: clip(b["from"].as_str().unwrap_or("Approval"), 80),
                body: clip(line, 300),
                open: json!({"approval": id, "todo": id}),
                collapse: None,
                count: None,
            })
        }
        // Sessions wait that its extra usage could pay for: Needs you lists them to choose (sc-13059).
        crate::overflow_choice::KIND => Some(Note {
            kind: "usage",
            title: "Extra usage".into(),
            body: clip(&e.summary, 300),
            open: json!({"todo": format!("limits:{}", e.subject.as_deref().unwrap_or_default())}),
            collapse: Some(format!("c{}", hex8(&format!("choose/{}", e.subject.as_deref().unwrap_or_default())))),
            count: None,
        }),
        OVERFLOW_KIND | UNREAD_KIND | CAP_SET_KIND => Some(Note {
            kind: "usage",
            title: "Extra usage".into(),
            body: clip(&e.summary, 300),
            open: json!({}),
            collapse: Some(format!("u{}", hex8(&format!("overflow/{}", e.subject.as_deref().unwrap_or_default())))),
            count: None,
        }),
        _ => None,
    }
}

/// An opaque, stable value from `s`: the relay sees it, so never the names themselves.
fn hex8(s: &str) -> String {
    hex::encode(&Sha256::digest(s.as_bytes())[..8])
}

/// The notification's plaintext, at most [`MAX_PLAINTEXT`] bytes.
pub fn plaintext(n: &Note, at_ms: i64) -> Vec<u8> {
    let mut body = n.body.clone();
    loop {
        let mut v = json!({"v": 1, "kind": n.kind, "title": n.title, "body": body, "open": n.open, "at": at_ms});
        if let Some(c) = n.count {
            v["count"] = json!(c);
        }
        let bytes = serde_json::to_vec(&v).unwrap_or_default();
        if bytes.len() <= MAX_PLAINTEXT || body.is_empty() {
            return bytes;
        }
        let keep = body.chars().count().saturating_sub(40);
        body = clip(&body, keep.max(1));
        if keep == 0 {
            body.clear();
        }
    }
}

/// `plaintext` sealed to the phone's recipient, as the relay takes it (base64).
pub fn seal(recipient: &str, plaintext: &[u8]) -> anyhow::Result<String> {
    let to: age::pq::Recipient = recipient.parse().map_err(|e| anyhow::anyhow!("not an age1pq recipient: {e}"))?;
    let sealed = age::encrypt(&to, plaintext)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(sealed))
}

/// The devices with push on, of everyone in the tenant: (device ID, person ID, relay, handle, recipient). Never one
/// unused for 90 days, signed out even before the sweep removes it.
async fn devices(app: &App, tenant: &str) -> anyhow::Result<Vec<(String, String, String, String, String)>> {
    let rows = sqlx::query(
        "SELECT id, person, push_relay, push_handle, push_recipient FROM devices
         WHERE tenant = ? AND push_handle IS NOT NULL AND COALESCE(last_used_at, created_at) >= ? ORDER BY id",
    )
    .bind(tenant)
    .bind(crate::db::now_ms() - crate::devices::IDLE_EXPIRY_MS)
    .fetch_all(&app.db)
    .await?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4))).collect())
}

/// Whether `person` (an ID) should hear of `e`.
async fn concerns(app: &App, tenant: &str, person: &str, e: &Event) -> bool {
    let fleet = match app.authz.fleet(&app.db).await {
        Ok(f) => f,
        Err(err) => {
            tracing::warn!("reading the fleet for a push: {err}");
            return false;
        }
    };
    let Some(handle) = fleet.tenant(tenant).and_then(|t| t.handles.get(person)).cloned() else { return false };
    let who = format!("person:{handle}");
    let b = &e.body;
    match e.kind.as_str() {
        "session.blocked" => {
            let (node, id) = (b["node"].as_str().unwrap_or_default(), b["sessionId"].as_str().unwrap_or_default());
            let about = format!("{}@{node}", b["tab"].as_str().unwrap_or(id));
            if !crate::route::may_read_session(app, tenant, &who, &about, Some(id), node).await {
                return false;
            }
            // Their settings (`notify.rs`): muted, or not this kind of prompt, or not on the phone.
            let kind = b["prompt"]["kind"].as_str();
            let event = if kind == Some("question") { "question" } else { "needs-you" };
            let e = match crate::notify::effective(&app.db, tenant, person, node, id).await {
                Ok(e) => e,
                Err(err) => {
                    tracing::warn!("reading notification settings for a push: {err:#}");
                    return true;
                }
            };
            if e.delivers(event, "phone") {
                return true;
            }
            // Only the person silences a permission prompt they may answer: one an agent muted still reaches them.
            e.by_agent
                && kind == Some("permission")
                && crate::authz::may_quietly(app, tenant, &who, "answer", &about).await
        }
        QUESTION_KIND => {
            // For one person only when it names one; a low-priority question waits in their apps.
            if b["to"].as_str().is_some_and(|to| to != handle) || b["priority"] == "low" {
                return false;
            }
            let (node, id) = (b["node"].as_str().unwrap_or_default(), b["sessionId"].as_str().unwrap_or_default());
            let about = b["session"].as_str().unwrap_or_default();
            if !crate::route::may_read_session(app, tenant, &who, about, Some(id), node).await {
                return false;
            }
            match crate::notify::effective(&app.db, tenant, person, node, id).await {
                Ok(e) => e.delivers("question", "phone"),
                Err(err) => {
                    tracing::warn!("reading notification settings for a push: {err:#}");
                    true
                }
            }
        }
        // The tenant's admins: they decide what the overflow account may spend.
        OVERFLOW_KIND | UNREAD_KIND | CAP_SET_KIND | crate::overflow_choice::KIND => fleet
            .tenant(tenant)
            .and_then(|t| t.people.get(&handle))
            .is_some_and(|p| p.id == person && p.role == "admin"),
        "access.ask" => {
            let route = crate::stepup::Route {
                owner: b["owner"].as_str().map(str::to_string),
                goes_to: b["goes_to"].as_str().map(str::to_string),
            };
            crate::api::decides_approval(app, person, &route).await
        }
        _ => false,
    }
}

fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default())
}

/// What the relay said.
#[derive(Debug, PartialEq)]
enum Sent {
    Yes,
    Gone,
    No(String),
}

async fn post(relay: &str, handle: &str, sealed: String, collapse: Option<&str>) -> Sent {
    if !relays().iter().any(|r| r == relay) {
        return Sent::No(format!("{relay} isn't one of this control plane's push_relays"));
    }
    let mut body = json!({"handle": handle, "sealed": sealed, "urgent": true});
    if let Some(c) = collapse {
        body["collapse"] = json!(c);
    }
    let resp = http()
        .post(format!("{relay}/v1/push"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => Sent::Yes,
        Ok(r) if r.status() == StatusCode::GONE => Sent::Gone,
        Ok(r) => {
            let status = r.status();
            let text = r.text().await.unwrap_or_default();
            let message =
                serde_json::from_str::<Value>(&text).ok().and_then(|v| v["message"].as_str().map(str::to_string));
            Sent::No(format!("{status} {}", message.unwrap_or_default()))
        }
        Err(e) => Sent::No(e.to_string()),
    }
}

/// Tell everyone `e` concerns, on each of their phones with push on.
async fn notify(app: &App, tenant: &str, e: &Event) {
    let Some(note) = compose(e) else { return };
    let list = match devices(app, tenant).await {
        Ok(l) => l,
        Err(err) => return tracing::warn!("reading devices for a push: {err}"),
    };
    let mut decided: std::collections::HashMap<String, bool> = Default::default();
    let mut texts: std::collections::HashMap<String, Vec<u8>> = Default::default();
    let mut counts: std::collections::HashMap<String, Option<i64>> = Default::default();
    for (device, person, relay, stored, recipient) in list {
        let handle = match from_store(KEY.get(), tenant, &device, &stored) {
            Stored::Handle(h) => h,
            Stored::NoKeyYet => {
                tracing::warn!(%device, "a push wasn't sent: this phone's handle is sealed and the control plane \
                    signer hasn't given its key yet");
                continue;
            }
            // Left as it is: the start-up pass decides what to forget, and only when the key opens others.
            Stored::Lost => {
                tracing::warn!(%device, "a push wasn't sent: this phone's handle doesn't open with the control plane \
                    signer's key");
                continue;
            }
        };
        let yes = match decided.get(&person) {
            Some(y) => *y,
            None => {
                let y = concerns(app, tenant, &person, e).await;
                decided.insert(person.clone(), y);
                y
            }
        };
        if !yes {
            continue;
        }
        if !texts.contains_key(&person) {
            let count = crate::todo::count_for(app, &person).await;
            counts.insert(person.clone(), count);
            texts.insert(person.clone(), plaintext(&Note { count, ..note.clone() }, e.at.as_millisecond()));
        }
        let text = &texts[&person];
        let sealed = match seal(&recipient, text) {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(%device, "sealing a push: {err}");
                continue;
            }
        };
        match post(&relay, &handle, sealed, note.collapse.as_deref()).await {
            // The notification set the phone's badge to the count it carried.
            Sent::Yes => {
                if let Some(Some(c)) = counts.get(&person) {
                    badge::record(app, &device, *c).await;
                }
            }
            Sent::Gone => {
                tracing::info!(%device, "the push relay forgot this phone's handle: push is off for it until it registers again");
                if let Err(err) = clear_if(app, tenant, &device, &stored).await {
                    tracing::warn!(%device, "forgetting a gone push handle: {err}");
                }
            }
            Sent::No(why) => tracing::warn!(%device, "a push wasn't delivered: {why}"),
        }
    }
}

/// Forget a device's handle only if it's still `stored`: a phone that registered meanwhile keeps its new one.
async fn clear_if(app: &App, tenant: &str, device: &str, stored: &str) -> anyhow::Result<usize> {
    let r = sqlx::query(
        "UPDATE devices SET push_relay = NULL, push_handle = NULL, push_recipient = NULL
         WHERE tenant = ? AND id = ? AND push_handle = ?",
    )
    .bind(tenant)
    .bind(device)
    .bind(stored)
    .execute(&app.db)
    .await?;
    Ok(r.rows_affected() as usize)
}

async fn clear(app: &App, tenant: &str, device: &str) -> anyhow::Result<()> {
    sqlx::query(
        "UPDATE devices SET push_relay = NULL, push_handle = NULL, push_recipient = NULL WHERE tenant = ? AND id = ?",
    )
    .bind(tenant)
    .bind(device)
    .execute(&app.db)
    .await?;
    Ok(())
}

/// Whether the device has push on.
pub async fn is_on(app: &App, tenant: &str, device: &str) -> bool {
    sqlx::query_scalar::<_, Option<String>>("SELECT push_handle FROM devices WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(device)
        .fetch_optional(&app.db)
        .await
        .ok()
        .flatten()
        .flatten()
        .is_some()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutPush {
    relay: String,
    handle: String,
    recipient: String,
    /// The app opens badge updates (`POST /v1/badge` on the relay, sc-12464); an older app doesn't say so.
    #[serde(default)]
    badge: bool,
}

/// `PUT /v1/me/push` `{relay, handle, recipient, badge?}`: this device's phone gets push notifications, and with
/// `badge` its icon's badge kept to its person's Needs you count. Only a device's own
/// token: the person's phone registers itself.
pub async fn put(State(app): State<Arc<App>>, headers: HeaderMap, Json(p): Json<PutPush>) -> ApiResult {
    let d = crate::devices::needed(&app, &headers).await?;
    let relay = p.relay.trim_end_matches('/').to_string();
    if !relays().contains(&relay) {
        return Err((StatusCode::BAD_REQUEST, format!("{relay} isn't a push relay this fleet uses")));
    }
    let handle_ok = p.handle.starts_with("ph_")
        && p.handle.len() <= 100
        && p.handle.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    if !handle_ok {
        return Err((StatusCode::BAD_REQUEST, "that isn't a push relay's handle".to_string()));
    }
    if p.recipient.parse::<age::pq::Recipient>().is_err() {
        return Err((StatusCode::BAD_REQUEST, "recipient is an age post-quantum recipient (age1pq1…)".to_string()));
    }
    let stored = to_store(DEFAULT_TENANT, &d.id, &p.handle).map_err(internal)?;
    sqlx::query(
        "UPDATE devices SET push_relay = ?, push_handle = ?, push_recipient = ?, push_badges = ?, push_badge_sent = NULL
         WHERE tenant = ? AND id = ?",
    )
    .bind(&relay)
    .bind(&stored)
    .bind(&p.recipient)
    .bind(p.badge)
    .bind(DEFAULT_TENANT)
    .bind(&d.id)
    .execute(&app.db)
    .await
    .map_err(internal)?;
    // Its badge is set to the count now, as it may have been left at any number.
    badge::nudge();
    Ok(Json(json!({"push": true})))
}

/// `DELETE /v1/me/push`: no more push notifications on this device.
pub async fn delete(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let d = crate::devices::needed(&app, &headers).await?;
    clear(&app, DEFAULT_TENANT, &d.id).await.map_err(internal)?;
    Ok(Json(json!({"push": false})))
}

#[cfg(test)]
mod tests;
