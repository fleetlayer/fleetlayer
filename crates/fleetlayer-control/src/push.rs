//! Push notifications to people's phones (`docs/push.md`, sc-9545): a session blocked on a prompt, an approval waiting.
//!
//! A phone registers with a push relay (`fleetlayer-push`, which holds the Apple and Google keys) and gives this plane
//! three things with `PUT /v1/me/push`: the relay's address, its handle there, and an age post-quantum recipient
//! (`age1pq1…`) whose identity never leaves the phone. Each notification is sealed to that recipient here, so the
//! relay, Apple and Google see only that something arrived for the phone; the phone opens it and shows the text.
//!
//! - **The handle is the one secret kept in clear.** It can do nothing but send that one phone sealed pushes, the phone
//!   can revoke it, and the relay rate-limits it (AGENTS.md names it beside webhook signing secrets).
//! - **Only relays `control.yaml` allows** (`push_relays`; [`DEFAULT_RELAY`] when absent, none when empty): a device
//!   token can't make the plane call any other address.
//! - **Who's told:** of a blocked session, each person with push on a device who may read the session and hasn't
//!   muted it; of an approval, each person who may decide it. A handle the relay says is gone is forgotten.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use fleetlayer_protocol::ext::Event;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;
use tokio::sync::mpsc;

use crate::App;
use crate::db::DEFAULT_TENANT;

/// The relay the Fleetlayer apps in the App Store and Google Play register with.
pub const DEFAULT_RELAY: &str = "https://push.fleetlayer.ai";
/// The most bytes a notification's plaintext takes, so the sealed push stays within the relay's limit (and Apple's
/// 4096 bytes).
pub const MAX_PLAINTEXT: usize = 900;
/// The most notifications waiting to go out; more are dropped (and logged) until the queue drains.
const QUEUE_MAX: usize = 1000;

static RELAYS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CONFIGURED: OnceLock<()> = OnceLock::new();
static QUEUE: OnceLock<mpsc::Sender<(String, Event)>> = OnceLock::new();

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
    tokio::spawn(async move {
        while let Some((tenant, e)) = rx.recv().await {
            notify(&app, &tenant, &e).await;
        }
    });
}

/// Called for every event published: the ones that tell a person something go to the sender.
pub fn offer(tenant: &str, e: &Event) {
    if !wanted(e) {
        return;
    }
    if let Some(q) = QUEUE.get()
        && q.try_send((tenant.to_string(), e.clone())).is_err()
    {
        tracing::warn!("too many push notifications waiting: dropped one ({})", e.kind);
    }
}

fn wanted(e: &Event) -> bool {
    (e.channel == crate::status::CHANNEL && e.kind == "session.blocked")
        || (e.channel == "access" && e.kind == "access.ask")
}

/// One notification, before it's sealed.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub kind: &'static str,
    pub title: String,
    pub body: String,
    /// What the phone opens when it's tapped: the session (`node`, `sessionId`) or the approval (`approval`).
    pub open: Value,
    /// Replaces the phone's earlier notification with the same value (a session's newer prompt).
    pub collapse: Option<String>,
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
                open: json!({"node": node, "sessionId": id}),
                collapse: Some(format!("s{collapse}")),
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
                open: json!({"approval": id}),
                collapse: None,
            })
        }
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
        let v = json!({"v": 1, "kind": n.kind, "title": n.title, "body": body, "open": n.open, "at": at_ms});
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
            let muted: Option<i64> = sqlx::query_scalar(
                "SELECT muted FROM session_marks WHERE tenant = ? AND person = ? AND node = ? AND session_id = ?",
            )
            .bind(tenant)
            .bind(person)
            .bind(node)
            .bind(id)
            .fetch_optional(&app.db)
            .await
            .unwrap_or(None);
            muted != Some(1)
        }
        "access.ask" => crate::api::decides_approval(app, person, b["owner"].as_str()).await,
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
        return Sent::No(format!("{relay} isn't one of this plane's push_relays"));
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
    let text = plaintext(&note, e.at.as_millisecond());
    for (device, person, relay, handle, recipient) in list {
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
        let sealed = match seal(&recipient, &text) {
            Ok(s) => s,
            Err(err) => {
                tracing::warn!(%device, "sealing a push: {err}");
                continue;
            }
        };
        match post(&relay, &handle, sealed, note.collapse.as_deref()).await {
            Sent::Yes => {}
            Sent::Gone => {
                tracing::info!(%device, "the push relay forgot this phone's handle: push is off for it until it registers again");
                if let Err(err) = clear(app, tenant, &device).await {
                    tracing::warn!(%device, "forgetting a gone push handle: {err}");
                }
            }
            Sent::No(why) => tracing::warn!(%device, "a push wasn't delivered: {why}"),
        }
    }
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
}

/// `PUT /v1/me/push` `{relay, handle, recipient}`: this device's phone gets push notifications. Only a device's own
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
    sqlx::query("UPDATE devices SET push_relay = ?, push_handle = ?, push_recipient = ? WHERE tenant = ? AND id = ?")
        .bind(&relay)
        .bind(&p.handle)
        .bind(&p.recipient)
        .bind(DEFAULT_TENANT)
        .bind(&d.id)
        .execute(&app.db)
        .await
        .map_err(internal)?;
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
