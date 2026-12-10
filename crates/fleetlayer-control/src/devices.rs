//! A person's own devices (a phone app) and what that person has marked on sessions.
//!
//! A device token (`fld_…`) acts as one person and nobody else: unlike a delegate token, it can't name another
//! member. It is added after the person signs in (the sign-in service asks, `POST /v1/signin/device`) or from the
//! command line, kept only as a hash, and removed one device at a time, all of a person's at once when they sign out
//! everywhere ([`signed_out`]), or by itself after [`IDLE_EXPIRY_MS`] unused ([`run`]). A device's approver keys go
//! with it ([`delete`]). Every route it reaches decides with the
//! access policy as `person:<handle>`; routes that don't know device tokens refuse them like any unknown token.
//!
//! Marks are per person, so they follow them to every device: read, unread (each compared with the session's last
//! status change, [`Mark::of`]) and muted.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{self, DEFAULT_TENANT, Db, now_ms};

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

/// A device token's prefix.
pub const PREFIX: &str = "fld_";
/// The most devices one person keeps.
const MAX_DEVICES: i64 = 20;
/// `last_used_at` is written at most this often.
const TOUCH_EVERY_MS: i64 = 60_000;
/// A device unused this long (since it was added, or since its last use) is signed out: its token stops working and
/// it's removed. Each use starts the time again.
pub const IDLE_EXPIRY_MS: i64 = 90 * 24 * 3600 * 1000;

/// The oldest last use (or, never used, addition) a device may have at `now` and still work.
fn live_since(now: i64) -> i64 {
    now - IDLE_EXPIRY_MS
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// A device's label: one line of 1 to 60 characters.
pub fn valid_label(label: &str) -> bool {
    let n = label.chars().count();
    (1..=60).contains(&n) && !label.chars().any(char::is_control) && label.trim() == label
}

/// Whether a device with this label could be added for `person` now.
pub async fn addable(db: &Db, tenant: &str, person: &str, label: &str) -> anyhow::Result<()> {
    anyhow::ensure!(valid_label(label), "a device's label is one line of 1 to 60 characters");
    let have: i64 = sqlx::query(
        "SELECT COUNT(*) FROM devices WHERE tenant = ? AND person = ? AND COALESCE(last_used_at, created_at) >= ?",
    )
    .bind(tenant)
    .bind(person)
    .bind(live_since(now_ms()))
    .fetch_one(db)
    .await?
    .get(0);
    anyhow::ensure!(have < MAX_DEVICES, "that person already has {MAX_DEVICES} devices: remove one first");
    Ok(())
}

/// Add a device for `person` (a person ID), issued from the sign-in session `sid` (None from the command line):
/// returns its ID and its token, shown once.
pub async fn add(
    db: &Db,
    tenant: &str,
    person: &str,
    label: &str,
    sid: Option<&str>,
    by: &str,
) -> anyhow::Result<(String, String)> {
    insert(db, tenant, person, label, sid, by, None).await
}

/// Add a device that signed in with a key on its person's device chain (`crate::chains`): its token works only while
/// that key is live on the chain ([`of`] checks it at every use). Returns its ID and its token, shown once.
pub async fn add_chained(
    db: &Db,
    tenant: &str,
    person: &str,
    label: &str,
    (chain, kid): (&str, &str),
) -> anyhow::Result<(String, String)> {
    insert(db, tenant, person, label, None, &format!("chain:{chain}"), Some((chain, kid))).await
}

async fn insert(
    db: &Db,
    tenant: &str,
    person: &str,
    label: &str,
    sid: Option<&str>,
    by: &str,
    chain: Option<(&str, &str)>,
) -> anyhow::Result<(String, String)> {
    anyhow::ensure!(valid_label(label), "a device's label is one line of 1 to 60 characters");
    let id = format!("dev_{}", db::new_id());
    let token = format!("{PREFIX}{}", db::new_secret());
    let now = now_ms();
    // The limit in the same statement as the insert, so two at once can't both pass it. Expired devices (the sweep
    // removes them, [`run`]) don't count.
    let added = sqlx::query(
        "INSERT INTO devices (id, tenant, person, label, token_hash, created_at, added_by, sid, chain, chain_kid)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?9, ?11, ?12
         WHERE (SELECT COUNT(*) FROM devices WHERE tenant = ?2 AND person = ?3
                AND COALESCE(last_used_at, created_at) >= ?10) < ?8",
    )
    .bind(&id)
    .bind(tenant)
    .bind(person)
    .bind(label)
    .bind(db::hash(&token))
    .bind(now)
    .bind(by)
    .bind(MAX_DEVICES)
    .bind(sid)
    .bind(live_since(now))
    .bind(chain.map(|c| c.0))
    .bind(chain.map(|c| c.1))
    .execute(db)
    .await?
    .rows_affected();
    anyhow::ensure!(added == 1, "that person already has {MAX_DEVICES} devices: remove one first");
    Ok((id, token))
}

/// A person's devices that still work, oldest first: `{id, label, createdAt, lastUsedAt}`.
pub async fn list(db: &Db, tenant: &str, person: &str) -> anyhow::Result<Vec<Value>> {
    let rows = sqlx::query(
        "SELECT id, label, created_at, last_used_at FROM devices WHERE tenant = ? AND person = ? \
         AND COALESCE(last_used_at, created_at) >= ? ORDER BY created_at, id",
    )
    .bind(tenant)
    .bind(person)
    .bind(live_since(now_ms()))
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get::<String, _>(0),
                "label": r.get::<String, _>(1),
                "createdAt": r.get::<i64, _>(2),
                "lastUsedAt": r.get::<Option<i64>, _>(3),
            })
        })
        .collect())
}

/// Whether device `id` is still signed in.
pub async fn exists(db: &Db, id: &str) -> anyhow::Result<bool> {
    Ok(sqlx::query("SELECT 1 FROM devices WHERE id = ?").bind(id).fetch_optional(db).await?.is_some())
}

/// Remove a device: its token stops working at once. `person`: only when it's theirs.
pub async fn remove(db: &Db, tenant: &str, id: &str, person: Option<&str>) -> anyhow::Result<Option<String>> {
    let row = sqlx::query("SELECT person FROM devices WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(id)
        .fetch_optional(db)
        .await?;
    let Some(owner) = row.map(|r| r.get::<String, _>(0)) else { return Ok(None) };
    if person.is_some_and(|p| p != owner) {
        return Ok(None);
    }
    delete(db, tenant, &[id.to_string()]).await?;
    Ok(Some(owner))
}

/// Woken whenever a device is removed, so the browser views it has open end at once, not at the next round of
/// `streams::recheck`.
pub static GONE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Remove these devices, and the approver keys each enrolled (a lost device must stop reading and deciding requests
/// too), in one transaction. Every removal of a device goes through here. Answers how many devices went.
pub async fn delete(db: &Db, tenant: &str, ids: &[String]) -> anyhow::Result<u64> {
    let mut tx = db.begin().await?;
    let gone = delete_in(&mut tx, tenant, ids).await?;
    tx.commit().await?;
    if gone > 0 {
        GONE.notify_one();
    }
    Ok(gone)
}

/// [`delete`], inside a transaction of the caller's, which notifies [`GONE`] after committing.
pub async fn delete_in(tx: &mut sqlx::SqliteConnection, tenant: &str, ids: &[String]) -> anyhow::Result<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    let ids = serde_json::to_string(ids)?;
    // A key enrolled before keys recorded their device (migration 0096) is matched as its enrolment named it: by the
    // device's label (`device <label>`), for the same person.
    sqlx::query(
        "UPDATE approver_keys SET status = 'removed', removed_at = ?1 WHERE tenant = ?2 AND status != 'removed'
         AND (device IN (SELECT value FROM json_each(?3))
              OR (device IS NULL AND EXISTS (SELECT 1 FROM devices d WHERE d.tenant = ?2
                  AND d.id IN (SELECT value FROM json_each(?3))
                  AND approver_keys.node = 'device ' || d.label AND approver_keys.person = d.person)))",
    )
    .bind(now_ms())
    .bind(tenant)
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    let gone = sqlx::query("DELETE FROM devices WHERE tenant = ? AND id IN (SELECT value FROM json_each(?))")
        .bind(tenant)
        .bind(&ids)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    Ok(gone)
}

/// The devices of `person` (a person ID) that signing out everywhere at `before` (milliseconds) removes: every one
/// added from one of the sign-in sessions it ended (`sids`), whenever that was, and every one added at or before
/// `before` (those added from the command line have no session). A device from a sign-in since stays.
pub async fn signed_out(
    db: &Db,
    tenant: &str,
    person: &str,
    before: i64,
    sids: &[String],
) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query(
        "SELECT id FROM devices WHERE tenant = ? AND person = ?
         AND (created_at <= ? OR sid IN (SELECT value FROM json_each(?))) ORDER BY id",
    )
    .bind(tenant)
    .bind(person)
    .bind(before)
    .bind(serde_json::to_string(sids)?)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|r| r.get(0))
    .collect())
}

/// Remove every device unused for [`IDLE_EXPIRY_MS`], each on record. Answers how many went.
pub async fn expire_idle(app: &App) -> anyhow::Result<u64> {
    let rows = sqlx::query("SELECT tenant, id, person FROM devices WHERE COALESCE(last_used_at, created_at) < ?")
        .bind(live_since(now_ms()))
        .fetch_all(&app.db)
        .await?;
    let mut gone = 0;
    for r in rows {
        let (tenant, id, person): (String, String, String) = (r.get(0), r.get(1), r.get(2));
        gone += expire(app, &tenant, &id, &person).await?;
    }
    Ok(gone)
}

/// Remove one expired device, and record it.
async fn expire(app: &App, tenant: &str, id: &str, person: &str) -> anyhow::Result<u64> {
    if delete(&app.db, tenant, &[id.to_string()]).await? == 0 {
        return Ok(0);
    }
    let fleet = app.authz.fleet(&app.db).await.ok();
    let who = fleet
        .and_then(|f| f.tenant(tenant).and_then(|t| t.handles.get(person).cloned()))
        .map_or_else(|| person.to_string(), |h| format!("person:{h}"));
    let days = IDLE_EXPIRY_MS / (24 * 3600 * 1000);
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: who,
        verb: "device.expire".into(),
        target: format!("device:{id}"),
        reason: format!("signed out: unused for {days} days"),
    };
    if let Err(e) = app.audit.record(&app.db, tenant, entry).await {
        tracing::warn!(device = %id, "an expired device's removal couldn't be recorded: {e}");
    }
    Ok(1)
}

const SWEEP_EVERY: Duration = Duration::from_secs(600);

/// Removes expired devices every ten minutes, so one that's never presented again (a lost phone) is gone too, with
/// its approver keys and push. [`problems`] says when it stops.
pub async fn run(app: Arc<App>) {
    loop {
        match expire_idle(&app).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(devices = n, "signed out devices unused for 90 days"),
            Err(e) => tracing::warn!("removing expired devices: {e}"),
        }
        match crate::browser_keys::expire_idle(&app.db).await {
            Ok(0) => {}
            Ok(n) => tracing::info!(browser_keys = n, "revoked browser keys unused for 90 days"),
            Err(e) => tracing::warn!("revoking expired browser keys: {e}"),
        }
        tokio::time::sleep(SWEEP_EVERY).await;
    }
}

/// For `/healthz`: devices expired more than an hour ago and still there, which [`run`] should have removed.
pub async fn problems(db: &Db) -> Vec<String> {
    let stuck: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE COALESCE(last_used_at, created_at) < ?")
        .bind(live_since(now_ms()) - 3_600_000)
        .fetch_one(db)
        .await
        .unwrap_or(0);
    let keys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM browser_keys WHERE status = 'active' AND COALESCE(last_used_at, created_at) < ?",
    )
    .bind(now_ms() - crate::browser_keys::IDLE_EXPIRY_MS - 3_600_000)
    .fetch_one(db)
    .await
    .unwrap_or(0);
    let mut out = vec![];
    if stuck > 0 {
        out.push(format!(
            "{stuck} device(s) unused for more than 90 days haven't been signed out: is the device sweep running?"
        ));
    }
    if keys > 0 {
        out.push(format!(
            "{keys} browser key(s) unused for more than 90 days haven't been revoked: is the device sweep running?"
        ));
    }
    out
}

/// The person a request acts as, with their own device's token.
pub struct Device {
    pub id: String,
    pub label: String,
    /// The person's ID.
    pub person: String,
    pub handle: String,
    /// The sign-in session it was issued from (its verified ID token's `sid`), whose passkey uses its requests count
    /// (`people::passkey_fresh`); None for one added from the command line. Never anything the device presents.
    pub sid: Option<String>,
}

impl Device {
    /// The policy's name for them: `person:<handle>`.
    pub fn who(&self) -> String {
        format!("person:{}", self.handle)
    }
}

/// The device whose token the request carries. `Ok(None)`: not a device token at all, so the caller's other tokens
/// apply. A device token that's unknown or removed, unused for [`IDLE_EXPIRY_MS`] (removed now), or whose person is no
/// longer a member, is refused here.
pub async fn of(app: &App, headers: &HeaderMap) -> Result<Option<Device>, (StatusCode, String)> {
    let Some(token) =
        headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
    else {
        return Ok(None);
    };
    if !token.starts_with(PREFIX) {
        return Ok(None);
    }
    let gone = || (StatusCode::UNAUTHORIZED, "this device isn't signed in any more: sign in again".to_string());
    let row = sqlx::query(
        // A device that signed in with a chain key works only while that key is live on its chain: revoking or
        // rotating it ends the token in the same transaction (`crate::chains`), even before the row is deleted.
        "SELECT d.id, d.tenant, d.person, d.label, d.last_used_at, d.sid, d.created_at FROM devices d
         WHERE d.token_hash = ? AND (d.chain IS NULL OR EXISTS (SELECT 1 FROM chain_keys k
           WHERE k.chain = d.chain AND k.kid = d.chain_kid AND k.login = 1))",
    )
    .bind(db::hash(token))
    .fetch_optional(&app.db)
    .await
    .map_err(internal)?
    .ok_or_else(gone)?;
    let (id, tenant, person, label): (String, String, String, String) =
        (row.get(0), row.get(1), row.get(2), row.get(3));
    if tenant != DEFAULT_TENANT {
        return Err(gone());
    }
    let now = now_ms();
    let last_used: Option<i64> = row.get(4);
    if last_used.unwrap_or(row.get::<i64, _>(6)) < live_since(now) {
        // Gone for good, on record; a failure to remove it still refuses it (the same check refuses it next time).
        if let Err(e) = expire(app, &tenant, &id, &person).await {
            tracing::warn!(device = %id, "an expired device couldn't be removed: {e}");
        }
        return Err((
            StatusCode::UNAUTHORIZED,
            "this device wasn't used for a long time, so it was signed out: sign in again".to_string(),
        ));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let Some(handle) = fleet.tenant(DEFAULT_TENANT).and_then(|t| t.handles.get(&person).cloned()) else {
        return Err((StatusCode::FORBIDDEN, "this device's person isn't a member any more".into()));
    };
    if last_used.is_none_or(|at| now - at > TOUCH_EVERY_MS) {
        let touched = sqlx::query("UPDATE devices SET last_used_at = ? WHERE id = ?").bind(now).bind(&id);
        if let Err(e) = touched.execute(&app.db).await {
            tracing::warn!(device = %id, "a device's last use couldn't be written: {e}");
        }
    }
    Ok(Some(Device { id, label, person, handle, sid: row.get(5) }))
}

/// Like [`of`], for a route only a device reaches.
/// Who reads a session's transcript (its timeline, a record, its subagents, an image): the person whose device's
/// token the request carries, or the person a delegate token names in Fleetlayer-Person (the dashboard, for whoever is
/// signed in). Never a token's own rights: a transcript is read only as a person, whose `read` the policy decides.
/// The person a transcript is read as, and how: their device, or a delegate or view token naming them.
async fn transcript_reader(
    app: &App,
    headers: &HeaderMap,
) -> Result<(String, crate::route::PersonVia<'static>), (StatusCode, String)> {
    if let Some(d) = of(app, headers).await? {
        return Ok((d.who(), crate::route::PersonVia::Device));
    }
    let who = crate::api::reading_person(app, headers).await?.ok_or((
        StatusCode::UNAUTHORIZED,
        "a transcript is read as a person: a device's token, or a delegate or view token naming them in \
         Fleetlayer-Person"
            .to_string(),
    ))?;
    Ok((who, crate::route::PersonVia::Delegate))
}

pub(crate) async fn needed(app: &App, headers: &HeaderMap) -> Result<Device, (StatusCode, String)> {
    of(app, headers).await?.ok_or((StatusCode::UNAUTHORIZED, "a device's token is needed".to_string()))
}

// ---------------------------------------------------------------- marks

/// What one person has marked on one session, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    /// The session's `statusChangedAt` when they marked it read or unread (-1: never). Compared only with the
    /// session's own later `statusChangedAt`: both are the node's clock.
    pub marked_changed: i64,
    pub unread: bool,
    pub muted: bool,
}

impl Default for Mark {
    fn default() -> Self {
        Mark { marked_changed: -1, unread: false, muted: false }
    }
}

impl Mark {
    /// How the session shows to that person: `{unread, muted}`.
    ///
    /// - Unread: what they last marked it, while its status hasn't changed since. Otherwise (never marked, or it has
    ///   moved on) it is unread when it has a finished turn nobody has looked at (`done`).
    /// - Muted (a long-running background session), until they unmute it: never unread, and nothing notifies.
    pub fn of(self, status: &str, changed: i64) -> Value {
        let unread = if self.marked_changed >= changed { self.unread } else { status == "done" };
        json!({"unread": unread && !self.muted, "muted": self.muted})
    }
}

/// When a session's status last changed, in milliseconds (0 when it never said).
fn changed_at(session: &Value) -> i64 {
    session["meta"]["statusChangedAt"]
        .as_str()
        .and_then(|t| t.parse::<jiff::Timestamp>().ok())
        .map(|t| t.as_millisecond())
        .unwrap_or(0)
}

/// Every mark of one person, by `(node, session ID)`.
async fn marks(db: &Db, tenant: &str, person: &str) -> anyhow::Result<HashMap<(String, String), Mark>> {
    let rows = sqlx::query(
        "SELECT node, session_id, marked_changed, unread, muted FROM session_marks WHERE tenant = ? AND person = ?",
    )
    .bind(tenant)
    .bind(person)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mark =
                Mark { marked_changed: r.get(2), unread: r.get::<i64, _>(3) != 0, muted: r.get::<i64, _>(4) != 0 };
            ((r.get(0), r.get(1)), mark)
        })
        .collect())
}

/// One person's mark on one session.
async fn mark(db: &Db, tenant: &str, person: &str, node: &str, session_id: &str) -> anyhow::Result<Mark> {
    let row = sqlx::query(
        "SELECT marked_changed, unread, muted FROM session_marks
         WHERE tenant = ? AND person = ? AND node = ? AND session_id = ?",
    )
    .bind(tenant)
    .bind(person)
    .bind(node)
    .bind(session_id)
    .fetch_optional(db)
    .await?;
    Ok(row
        .map(|r| Mark { marked_changed: r.get(0), unread: r.get::<i64, _>(1) != 0, muted: r.get::<i64, _>(2) != 0 })
        .unwrap_or_default())
}

/// Whether `who` may read a session, under every name it goes by (its tab now and before, its ID), as acting on it
/// checks.
async fn may_read(app: &App, who: &str, session: &Value, node: &str) -> bool {
    let about = format!("{}@{node}", name_of(session));
    crate::route::may_read_session(app, DEFAULT_TENANT, who, &about, session["sessionId"].as_str(), node).await
}

/// Whether `who` may read the session `target` names (`<tab or ID>@<node>`): a parent, or a handoff's other end.
async fn may_read_named(app: &App, who: &str, target: &str, id: Option<&str>) -> bool {
    let node = crate::route::split_target(target).map(|(_, n)| n).unwrap_or_default();
    crate::route::may_read_session(app, DEFAULT_TENANT, who, target, id, node).await
}

/// The name the policy knows a session by: its tab, or its ID.
fn name_of(session: &Value) -> &str {
    session["meta"]["tab"].as_str().or(session["sessionId"].as_str()).unwrap_or_default()
}

/// The fleet as one person may see it: the sessions and nodes the policy lets them read, each session with their
/// `mark`. A session's parent, and the other end of a handoff, are named only when they may read those too.
pub async fn fleet_for(app: &App, device: &Device, reader: Option<&str>) -> anyhow::Result<Value> {
    let marks = marks(&app.db, DEFAULT_TENANT, &device.person).await?;
    let mut fleet = fleet_as(app, &device.who(), Some(&marks)).await?;
    // What reaches them from each session, all their notification settings applied (`notify.rs`).
    let notify = crate::notify::Settings::of(&app.db, DEFAULT_TENANT, &device.person).await?;
    // A sealed directory entry (sc-9581, 2b) goes to a device only when the device named its sealing key and the entry
    // is sealed to it (sc-10403): each is a kilobyte or more per reader, and one it can't open is no use to it. Which
    // key a device names only trims what it's sent: it can open none it isn't sealed to.
    for s in fleet.get_mut("sessions").and_then(Value::as_array_mut).into_iter().flatten() {
        let (node, id) = (s["node"].as_str().unwrap_or_default(), s["sessionId"].as_str().unwrap_or_default());
        let e = notify.effective(node, id, s["mark"]["muted"] == json!(true));
        if let Some(o) = s.as_object_mut() {
            if !reader.is_some_and(|r| sealed_to(o.get("directory"), r)) {
                o.remove("directory");
            }
            o.insert("notify".into(), e.json());
        }
    }
    // Their own view rides along, so every device of theirs follows a change through the fleet's etag.
    let (rev, view) = view(&app.db, DEFAULT_TENANT, &device.person).await?;
    if rev > 0 {
        fleet["view"] = view;
        fleet["viewRev"] = json!(rev);
    }
    Ok(fleet)
}

/// Whether a sealed envelope names `kid` among its readers.
fn sealed_to(entry: Option<&Value>, kid: &str) -> bool {
    entry.and_then(|e| e["to"].as_array()).is_some_and(|to| to.iter().any(|k| k.as_str() == Some(kid)))
}

/// The fleet as `who` (`person:<handle>`) may read it: what a device of theirs gets without their marks and view, and
/// what a read token scoped to them, or a delegate token naming them, reads at `GET /v1/fleet` (sc-7961).
///
/// A session they may read on a node they may not (one shared with them, sc-9038) is listed with `sharedBy` when a
/// share reaches them, and its node with its name only, `{name, shared: true}`: a client can group the session, and
/// The fleet a token other than a device's may read.
pub(crate) async fn fleet_of(app: &App, headers: &HeaderMap) -> Result<Value, (StatusCode, String)> {
    use crate::api::{Reader, Scope, internal};
    // A speak token reads the sessions too: a page's chat shows whether its agent is idle, working or gone.
    if crate::api::scope_of(app, headers).await != Some(Scope::Speak) {
        crate::api::guard_reader(app, headers).await?;
    }
    match crate::api::reader(app, headers).await? {
        Reader::All => crate::api::fleet(app, DEFAULT_TENANT).await.map_err(internal),
        Reader::As { who, .. } => fleet_as(app, &who, None).await.map_err(internal),
    }
}

/// nothing else about the node (its machine, user, version, keys, whether it's online) is told (sc-9065).
pub async fn fleet_as(app: &App, who: &str, marks: Option<&HashMap<(String, String), Mark>>) -> anyhow::Result<Value> {
    // A few hundred decisions, on one view of the policy and directory (sc-11652).
    crate::authz::consistently(fleet_as_now(app, who, marks)).await
}

async fn fleet_as_now(app: &App, who: &str, marks: Option<&HashMap<(String, String), Mark>>) -> anyhow::Result<Value> {
    let who = who.to_string();
    let mut fleet = crate::api::fleet(app, DEFAULT_TENANT).await?;
    let mut nodes_ok: HashMap<String, bool> = HashMap::new();
    // The nodes of sessions they read but whose node they may not.
    let mut hidden = std::collections::BTreeSet::new();
    if let Some(nodes) = fleet["nodes"].as_array_mut() {
        let all = std::mem::take(nodes);
        for n in all {
            let name = n["name"].as_str().unwrap_or_default().to_string();
            let ok = crate::authz::may_read(app, DEFAULT_TENANT, &who, &format!("-@{name}")).await;
            nodes_ok.insert(name, ok);
            if ok {
                nodes.push(n);
            }
        }
    }
    if let Some(list) = fleet["sessions"].as_array_mut() {
        let all = std::mem::take(list);
        for mut s in all {
            let node = s["node"].as_str().unwrap_or_default().to_string();
            if !may_read(app, &who, &s, &node).await {
                continue;
            }
            if let Some(parent) = s["parent"]["subject"].as_str().map(str::to_string)
                && !may_read_named(app, &who, &parent, None).await
            {
                s.as_object_mut().map(|o| o.remove("parent"));
            }
            for (link, end, end_id) in [("handoffFrom", "from", "fromSessionId"), ("handoffTo", "to", "toSessionId")] {
                let Some(other) = s[link][end].as_str().map(str::to_string) else { continue };
                let id = s[link][end_id].as_str().map(str::to_string);
                if !may_read_named(app, &who, &other, id.as_deref()).await {
                    s.as_object_mut().map(|o| o.remove(link));
                }
            }
            if nodes_ok.get(&node) != Some(&true) {
                let id = s["sessionId"].as_str().unwrap_or_default();
                if let Some(by) = crate::shares::shared_by(app, DEFAULT_TENANT, &who, &node, id).await {
                    s["sharedBy"] = json!(by);
                }
                hidden.insert(node.clone());
            }
            if let Some(marks) = marks {
                let id = s["sessionId"].as_str().unwrap_or_default().to_string();
                let mark = marks.get(&(node, id)).copied().unwrap_or_default();
                s["mark"] = mark.of(s["meta"]["status"].as_str().unwrap_or_default(), changed_at(&s));
            }
            list.push(s);
        }
    }
    if !hidden.is_empty()
        && let Some(nodes) = fleet["nodes"].as_array_mut()
    {
        nodes.extend(hidden.into_iter().map(|name| json!({"name": name, "shared": true})));
        nodes.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    }
    crate::rolling::only_seen(&mut fleet);
    crate::rolling::mark_yours(&mut fleet, DEFAULT_TENANT, &who);
    Ok(fleet)
}

/// Names what a device's fleet shows: the same while nothing in it changed. A node's `lastSeenAt` moves with every
/// heartbeat, so it's left out.
fn fleet_etag(fleet: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut shown = fleet.clone();
    for n in shown["nodes"].as_array_mut().into_iter().flatten() {
        n.as_object_mut().map(|o| o.remove("lastSeenAt"));
    }
    hex::encode(&Sha256::digest(shown.to_string().as_bytes())[..8])
}

/// How long changes are gathered before a waiting device's fleet is made again: sessions change in bursts.
const FLEET_SETTLE: Duration = Duration::from_millis(200);
/// How often a waiting device's fleet is made again with no change signalled (the policy, a handoff, a parent).
const FLEET_RECHECK: Duration = Duration::from_secs(15);

/// A device's fleet with its `etag`. With `unless=<etag>&wait=<seconds>`, the answer waits until the fleet differs
/// from the one that etag named; if it never does, `{unchanged: true, etag}`.
/// The request's device must still be signed in after each wait (`headers`, checked every
/// [`RECHECK_WAIT`](crate::revocation::RECHECK_WAIT)): one removed meanwhile is refused (sc-9906).
pub async fn fleet_when_changed(
    app: &App,
    device: &Device,
    headers: &HeaderMap,
    q: &crate::api::FleetQuery,
) -> Result<Value, (StatusCode, String)> {
    // Subscribed before the first read, so a change in between still wakes the wait.
    let mut changed = app.links.fleet_changed.subscribe();
    let deadline =
        tokio::time::Instant::now() + Duration::from_secs(q.wait.unwrap_or(0).min(crate::api::MAX_EVENTS_WAIT_S));
    let signed_in = || async {
        match of(app, headers).await? {
            Some(d) if d.id == device.id => Ok(()),
            _ => Err((StatusCode::UNAUTHORIZED, "this device was signed out while the request waited".to_string())),
        }
    };
    let mut first = true;
    loop {
        if !std::mem::take(&mut first) {
            signed_in().await?;
        }
        changed.borrow_and_update();
        let mut fleet = fleet_for(app, device, q.reader.as_deref()).await.map_err(crate::api::internal)?;
        let etag = fleet_etag(&fleet);
        if q.unless.as_deref() != Some(etag.as_str()) {
            fleet["etag"] = json!(etag);
            return Ok(fleet);
        }
        // The fleet is made again on a change or every FLEET_RECHECK; in between, only the device is checked.
        let remake = (tokio::time::Instant::now() + FLEET_RECHECK).min(deadline);
        let woken = loop {
            let recheck = (tokio::time::Instant::now() + crate::revocation::RECHECK_WAIT).min(remake);
            if tokio::time::timeout_at(recheck, changed.changed()).await.is_ok() {
                break true;
            }
            if recheck >= remake {
                break false;
            }
            signed_in().await?;
        };
        if tokio::time::Instant::now() >= deadline {
            signed_in().await?;
            return Ok(json!({"unchanged": true, "etag": etag}));
        }
        if woken {
            tokio::time::sleep(FLEET_SETTLE.min(deadline - tokio::time::Instant::now())).await;
        }
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostMark {
    node: String,
    session_id: String,
    /// True: read. False: unread. Either holds until the session next changes status.
    #[serde(default)]
    read: Option<bool>,
    #[serde(default)]
    muted: Option<bool>,
}

/// `POST /v1/sessions/mark` `{node, sessionId, read?, muted?}`: the person marks a session they may read.
/// Answers its `mark` as it shows now. Only they see it; nothing is typed into the session.
pub async fn post_mark(State(app): State<Arc<App>>, headers: HeaderMap, Json(m): Json<PostMark>) -> ApiResult {
    let device = needed(&app, &headers).await?;
    let no_such = || (StatusCode::NOT_FOUND, format!("no session {} on {}", m.session_id, m.node));
    let session = db::sessions(&app.db, DEFAULT_TENANT)
        .await
        .map_err(internal)?
        .into_iter()
        .find(|(node, s)| *node == m.node && s["sessionId"].as_str() == Some(m.session_id.as_str()))
        .map(|(_, s)| s)
        .ok_or_else(no_such)?;
    // A session they may not read answers like one that isn't there.
    if !may_read(&app, &device.who(), &session, &m.node).await {
        return Err(no_such());
    }
    let changed = changed_at(&session);
    let mut new = mark(&app.db, DEFAULT_TENANT, &device.person, &m.node, &m.session_id).await.map_err(internal)?;
    if let Some(read) = m.read {
        new.marked_changed = changed;
        new.unread = !read;
    }
    if let Some(muted) = m.muted {
        new.muted = muted;
    }
    sqlx::query(
        "INSERT INTO session_marks (tenant, person, node, session_id, marked_changed, unread, muted, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, person, node, session_id) DO UPDATE SET marked_changed = excluded.marked_changed,
         unread = excluded.unread, muted = excluded.muted, updated_at = excluded.updated_at",
    )
    .bind(DEFAULT_TENANT)
    .bind(&device.person)
    .bind(&m.node)
    .bind(&m.session_id)
    .bind(new.marked_changed)
    .bind(i64::from(new.unread))
    .bind(i64::from(new.muted))
    .bind(now_ms())
    .execute(&app.db)
    .await
    .map_err(internal)?;
    if m.muted.is_some() {
        // Their own choice now, not an agent's (`notify.rs`).
        crate::notify::person_muted(&app.db, DEFAULT_TENANT, &device.person, &m.node, &m.session_id)
            .await
            .map_err(internal)?;
    }
    // Their other devices show it at once.
    app.links.fleet_touched();
    Ok(Json(json!({"mark": new.of(session["meta"]["status"].as_str().unwrap_or_default(), changed)})))
}

// ---------------------------------------------------------------- a person's view

/// The most a person's view may hold.
const VIEW_ICONS: usize = 500;
const VIEW_GROUPS: usize = 100;
const VIEW_GROUP_SESSIONS: usize = 500;
const VIEW_BYTES: usize = 128 * 1024;

/// A session's or a group's icon, kept only in a shape every client can draw: one or two characters (`text`) or the
/// name of an icon from the set the clients share (`icon`), and a background `colour` (`#rrggbb`).
fn view_icon(v: &Value) -> Result<Value, String> {
    let mut out = serde_json::Map::new();
    match (v["text"].as_str(), v["icon"].as_str()) {
        (Some(text), None) => {
            // Two characters as a person counts them can be several code points (an emoji with its modifiers), so
            // eight are let through. Nothing hidden, apart from the two an emoji is written with: the joiner and
            // the selector that asks for its colour form.
            let hidden = |c: char| fleetlayer_protocol::plain::is_hidden(c) && !matches!(c as u32, 0x200D | 0xFE0F);
            let shown = text.chars().filter(|c| !matches!(*c as u32, 0x200D | 0xFE0F)).count();
            let ok = (1..=8).contains(&text.chars().count())
                && shown > 0
                && !text.chars().all(char::is_whitespace)
                && !text.chars().any(|c| hidden(c) || c == '\n' || c == '\t');
            if !ok {
                return Err("an icon's text is one or two characters".into());
            }
            out.insert("text".into(), json!(text));
        }
        (None, Some(name)) => {
            let ok = (1..=40).contains(&name.len())
                && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !ok {
                return Err(format!("{name} isn't an icon's name"));
            }
            out.insert("icon".into(), json!(name));
        }
        _ => return Err("an icon is either text or the name of an icon".into()),
    }
    if let Some(c) = v.get("colour").filter(|c| !c.is_null()) {
        let c = c.as_str().unwrap_or_default();
        let ok = c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit());
        if !ok {
            return Err(format!("{c} isn't a colour (#rrggbb)"));
        }
        out.insert("colour".into(), json!(c.to_ascii_lowercase()));
    }
    Ok(Value::Object(out))
}

/// A session as a view names it: `<tab or session ID>@<node>`, nothing a path or a control character could hide in.
/// A tab may be named with an emoji, so the joiner and the variation selector that emoji are built from are let
/// through, as in an icon's text; characters that reorder or hide text aren't.
fn view_session(name: &str) -> Result<(), String> {
    let hidden =
        |c: char| c.is_control() || (fleetlayer_protocol::plain::is_hidden(c) && !matches!(c as u32, 0x200D | 0xFE0F));
    let ok = crate::route::split_target(name).is_some() && name.len() <= 300 && !name.chars().any(hidden);
    if ok { Ok(()) } else { Err(format!("{name:?} isn't <session>@<node>")) }
}

/// A view as it's kept: `{icons: {<session>@<node>: icon}, groups: [{id, label, icon?, sessions}]}` with nothing
/// else in it, or why it can't be kept. A session is in one group at most.
pub fn clean_view(v: &Value) -> Result<Value, String> {
    let mut icons = serde_json::Map::new();
    if let Some(given) = v.get("icons").filter(|i| !i.is_null()) {
        let given = given.as_object().ok_or("icons is an object")?;
        if given.len() > VIEW_ICONS {
            return Err(format!("at most {VIEW_ICONS} icons"));
        }
        for (session, icon) in given {
            view_session(session)?;
            icons.insert(session.clone(), view_icon(icon)?);
        }
    }
    let mut groups = vec![];
    let mut ids = std::collections::HashSet::new();
    let mut placed = std::collections::HashSet::new();
    if let Some(given) = v.get("groups").filter(|g| !g.is_null()) {
        let given = given.as_array().ok_or("groups is a list")?;
        if given.len() > VIEW_GROUPS {
            return Err(format!("at most {VIEW_GROUPS} groups"));
        }
        for g in given {
            let id = g["id"].as_str().unwrap_or_default();
            let id_ok =
                (1..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !id_ok || !ids.insert(id.to_string()) {
                return Err("each group has an id of its own (letters, digits, - and _)".into());
            }
            let label = g["label"].as_str().unwrap_or_default().trim();
            let hidden = |c: char| fleetlayer_protocol::plain::is_hidden(c) || c == '\n' || c == '\t';
            if label.is_empty() || label.chars().count() > 60 || label.chars().any(hidden) {
                return Err("a group's label is 1 to 60 characters, none of them hidden".into());
            }
            let mut sessions = vec![];
            for s in g["sessions"].as_array().map(Vec::as_slice).unwrap_or_default() {
                let name = s.as_str().ok_or("a group's sessions are names")?;
                view_session(name)?;
                if !placed.insert(name.to_string()) {
                    return Err(format!("{name} is in two groups"));
                }
                sessions.push(json!(name));
            }
            if sessions.len() > VIEW_GROUP_SESSIONS {
                return Err(format!("at most {VIEW_GROUP_SESSIONS} sessions in a group"));
            }
            let mut out = json!({"id": id, "label": label, "sessions": sessions});
            if let Some(icon) = g.get("icon").filter(|i| !i.is_null()) {
                out["icon"] = view_icon(icon)?;
            }
            groups.push(out);
        }
    }
    let view = json!({"icons": icons, "groups": groups});
    if view.to_string().len() > VIEW_BYTES {
        return Err("that's more than a view may hold".into());
    }
    Ok(view)
}

/// A person's view and its `rev` (0 and an empty view before they've ever saved one).
async fn view(db: &Db, tenant: &str, person: &str) -> anyhow::Result<(i64, Value)> {
    let row: Option<(i64, String)> =
        sqlx::query_as("SELECT rev, doc FROM person_views WHERE tenant = ? AND person = ?")
            .bind(tenant)
            .bind(person)
            .fetch_optional(db)
            .await?;
    Ok(match row {
        Some((rev, doc)) => (rev, serde_json::from_str(&doc).unwrap_or_else(|_| json!({"icons": {}, "groups": []}))),
        None => (0, json!({"icons": {}, "groups": []})),
    })
}

/// `GET /v1/me/view`: how this person likes their fleet shown, the same on all their devices: `{rev, view: {icons,
/// groups}}`. Theirs alone: nobody else reads it, and it changes nothing about what they may see.
pub async fn get_view(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let device = needed(&app, &headers).await?;
    let (rev, view) = view(&app.db, DEFAULT_TENANT, &device.person).await.map_err(internal)?;
    Ok(Json(json!({"rev": rev, "view": view})))
}

#[derive(Debug, serde::Deserialize)]
pub struct PutView {
    view: Value,
    /// The `rev` this change was made from. When theirs has moved on since (another device changed it), nothing is
    /// saved and the answer is 409: the device reads the view again and makes its change on top of it.
    #[serde(default)]
    rev: Option<i64>,
}

/// `PUT /v1/me/view` `{view, rev?}`: replaces the person's view whole. `{rev, view}` as kept.
pub async fn put_view(State(app): State<Arc<App>>, headers: HeaderMap, Json(p): Json<PutView>) -> ApiResult {
    let device = needed(&app, &headers).await?;
    let new = clean_view(&p.view).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    // One statement, so two saves at once can't both read the same `rev`: the second finds it moved on and changes
    // nothing. A view never saved has `rev` 0.
    let moved = || (StatusCode::CONFLICT, "the view changed on another device: read it again".to_string());
    let doc = new.to_string();
    let rev: Option<i64> = match p.rev {
        None => sqlx::query_scalar(
            "INSERT INTO person_views (tenant, person, rev, doc, updated_at) VALUES (?, ?, 1, ?, ?)
             ON CONFLICT (tenant, person) DO UPDATE SET rev = person_views.rev + 1, doc = excluded.doc,
             updated_at = excluded.updated_at RETURNING rev",
        )
        .bind(DEFAULT_TENANT)
        .bind(&device.person)
        .bind(&doc)
        .bind(now_ms())
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?,
        Some(0) => sqlx::query_scalar(
            "INSERT INTO person_views (tenant, person, rev, doc, updated_at) VALUES (?, ?, 1, ?, ?)
             ON CONFLICT (tenant, person) DO NOTHING RETURNING rev",
        )
        .bind(DEFAULT_TENANT)
        .bind(&device.person)
        .bind(&doc)
        .bind(now_ms())
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?,
        Some(from) => sqlx::query_scalar(
            "UPDATE person_views SET rev = rev + 1, doc = ?, updated_at = ?
             WHERE tenant = ? AND person = ? AND rev = ? RETURNING rev",
        )
        .bind(&doc)
        .bind(now_ms())
        .bind(DEFAULT_TENANT)
        .bind(&device.person)
        .bind(from)
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?,
    };
    let rev = rev.ok_or_else(moved)?;
    // Their other devices show it at once.
    app.links.fleet_touched();
    Ok(Json(json!({"rev": rev, "view": new})))
}

// ---------------------------------------------------------------- routes

/// `GET /v1/me`: who this device acts as: `{person: {id, handle}, tenant, device: {id, label}}`.
pub async fn get_me(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let d = needed(&app, &headers).await?;
    Ok(Json(json!({
        "person": {"id": d.person, "handle": d.handle},
        "tenant": DEFAULT_TENANT,
        "device": {"id": d.id, "label": d.label},
        // The push relays a phone may register with here, and whether this one has (`crate::push`).
        "push": {"relays": crate::push::relays(), "on": crate::push::is_on(&app, DEFAULT_TENANT, &d.id).await},
    })))
}

/// `GET /v1/devices`: the person's devices, with `current` on the one asking.
pub async fn get_devices(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let d = needed(&app, &headers).await?;
    let mut devices = list(&app.db, DEFAULT_TENANT, &d.person).await.map_err(internal)?;
    for v in &mut devices {
        v["current"] = json!(v["id"].as_str() == Some(d.id.as_str()));
    }
    Ok(Json(json!({"devices": devices})))
}

/// `DELETE /v1/devices/{id}`: the person removes one of their devices (this one signs it out).
pub async fn delete_device(State(app): State<Arc<App>>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult {
    let d = needed(&app, &headers).await?;
    let theirs = list(&app.db, DEFAULT_TENANT, &d.person).await.map_err(internal)?;
    if !theirs.iter().any(|v| v["id"].as_str() == Some(id.as_str())) {
        return Err((StatusCode::NOT_FOUND, format!("no device {id}")));
    }
    // On record first: a removal that can't be recorded doesn't happen.
    audit(&app, &d.who(), "device.remove", &id, format!("removing, from device {}", d.id)).await?;
    remove(&app.db, DEFAULT_TENANT, &id, Some(&d.person)).await.map_err(internal)?;
    Ok(Json(json!({})))
}

/// Record a change to someone's devices; a change that can't be recorded is an error.
pub async fn audit(
    app: &App,
    subject: &str,
    verb: &str,
    device: &str,
    reason: String,
) -> Result<(), (StatusCode, String)> {
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: subject.into(),
        verb: verb.into(),
        target: format!("device:{device}"),
        reason,
    };
    app.audit.record(&app.db, DEFAULT_TENANT, entry).await.map_err(internal)
}

#[derive(Debug, serde::Deserialize)]
pub struct PostAnswer {
    /// `<tab>@<node>`.
    to: String,
    /// The blocked prompt's ID, as the fleet shows it.
    prompt: String,
    answers: Vec<fleetlayer_protocol::ext::PromptAnswer>,
}

/// `POST /v1/sessions/answer` `{to, prompt, answers}`: the person answers a session's blocked prompt, from their own
/// device or through a service they signed in to (a delegate token naming them in `Fleetlayer-Person`: the dashboard's
/// session page, sc-9814). Checked as their `answer` on it and audited as them with what they picked. The pages
/// service's speak token never answers a prompt: a page's chat only talks. A prompt that's gone answers 409.
pub async fn post_answer(State(app): State<Arc<App>>, headers: HeaderMap, Json(a): Json<PostAnswer>) -> ApiResult {
    let page = crate::api::Speak::Refused("a page's chat doesn't answer prompts: answer it in the session");
    let (tenant, who, person) =
        crate::api::acting_person_by(&app, &headers, "answers a session's prompt", &a.to, page).await?;
    // The prompt as the person saw it, for their history (sc-11953).
    let history = crate::todo_done::prompt_done(&app, &tenant, &a.to, &a.prompt, &a.answers).await;
    let done = crate::route::answer_as_person(&app, &tenant, &who, &a.to, a.prompt, a.answers)
        .await
        .map_err(crate::api::rpc_status)?;
    if let Some(d) = history {
        let via = crate::todo_done::via(&app, &headers).await;
        crate::todo_done::record(&app, &tenant, crate::todo_done::Done { person, via, ..d }).await;
    }
    Ok(Json(serde_json::to_value(done).unwrap_or_default()))
}

/// The most of a transcript one timeline page looks back through, in bytes of the file, and what it looks through
/// when the app doesn't say.
const TIMELINE_TAIL_MAX: u64 = 16 << 20;
const TIMELINE_TAIL: u64 = 2 << 20;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineQuery {
    /// `<tab or session ID>@<node>`.
    to: String,
    /// What came after: the `next` of the page the app has. Without it, the newest items.
    after: Option<u64>,
    /// With no `after`: the items before this offset (an earlier page's `offset`), for older history.
    before: Option<u64>,
    /// With no `after`: how far back to look, in bytes of the transcript.
    tail: Option<u64>,
    /// Only these kinds, separated by commas.
    kinds: Option<String>,
    /// One of the session's subagents' transcripts instead.
    agent_id: Option<String>,
    /// A fresh random value for this read ([`fleetlayer_protocol::link::TranscriptRange::nonce`]).
    nonce: Option<String>,
}

/// A page a node sealed to the person's devices (sc-10323), passed on as it came: `{sessionId, format, sealed}`. The
/// app opens it and finds the answer the route would have given inside.
fn sealed_answer(chunk: &fleetlayer_protocol::link::TranscriptChunk) -> Option<Json<Value>> {
    let sealed = chunk.sealed.as_ref()?;
    Some(Json(json!({"sessionId": chunk.session_id, "format": chunk.format, "sealed": sealed})))
}

/// The items in a timeline chunk's `data`.
fn chunk_items(chunk: &fleetlayer_protocol::link::TranscriptChunk) -> Result<Vec<Value>, (StatusCode, String)> {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.decode(&chunk.data).map_err(internal)?;
    Ok(data.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice::<Value>(line).ok()).collect())
}

/// `GET /v1/sessions/timeline?to=<tab>@<node>`: a page of a session's conversation as items, the same shape for every
/// harness (as a person, `transcript_reader`: checked as their `read`). `{sessionId, epoch, size, offset, next, items}`: with
/// no `after`, the newest items (ending at `before`, for the page before one the app has, whose `offset` it passes);
/// with `after`, what came since. `next` is the `after` of the following read, and an answer with no items changes
/// nothing. `epoch` names the transcript: when it differs from the one the app's items came with, they're dropped.
pub async fn get_timeline(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<TimelineQuery>,
) -> ApiResult {
    let (who, via) = transcript_reader(&app, &headers).await?;
    let kinds: Option<Vec<String>> = q
        .kinds
        .as_deref()
        .map(|k| k.split(',').map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned).collect())
        .filter(|k: &Vec<String>| !k.is_empty());
    let range = fleetlayer_protocol::link::TranscriptRange {
        offset: q.after,
        tail: q.after.is_none().then(|| q.tail.unwrap_or(TIMELINE_TAIL).clamp(1, TIMELINE_TAIL_MAX)),
        before: q.before.filter(|_| q.after.is_none()),
        agent_id: q.agent_id,
        timeline: Some(true),
        kinds,
        nonce: q.nonce,
        ..Default::default()
    };
    let chunk = crate::route::read_transcript_for(&app, DEFAULT_TENANT, &who, &q.to, range, via)
        .await
        .map_err(crate::api::rpc_status)?;
    // Sealed: the app opens it, and no speaker is named (the control plane can't read the items).
    if let Some(sealed) = sealed_answer(&chunk) {
        return Ok(sealed);
    }
    let mut items = chunk_items(&chunk)?;
    // Who said a person's message, when the control plane named them in front of it (`route::speaker_of`), where the
    // session's node didn't (an older node; sc-10441).
    if let Some((_, node)) = crate::route::split_target(&q.to) {
        for item in items.iter_mut().filter(|i| i["kind"] == "user" && i.get("speaker").is_none()) {
            if let Some(text) = item["text"].as_str()
                && let Some(speaker) = crate::route::speaker_of(&app, DEFAULT_TENANT, node, text).await
            {
                item["speaker"] = speaker;
            }
        }
    }
    Ok(Json(json!({
        "sessionId": chunk.session_id,
        "epoch": chunk.epoch,
        "size": chunk.size,
        "offset": chunk.offset,
        "next": chunk.next,
        "items": items,
    })))
}

#[derive(Debug, serde::Deserialize)]
pub struct SubagentsQuery {
    /// `<tab or session ID>@<node>`.
    to: String,
    nonce: Option<String>,
}

/// `GET /v1/sessions/subagents?to=<tab>@<node>`: the agents a session started that have conversations of their own (a
/// person, checked as their `read`, like its timeline). `{sessionId, subagents: [{agentId,
/// description?, kind?, startedAt?, updatedAt?, finished}]}`, newest first; each one's conversation is the session's
/// timeline with its `agentId`. None for a harness that has no subagents.
pub async fn get_subagents(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<SubagentsQuery>,
) -> ApiResult {
    let (who, via) = transcript_reader(&app, &headers).await?;
    let range =
        fleetlayer_protocol::link::TranscriptRange { subagents: Some(true), nonce: q.nonce, ..Default::default() };
    let chunk = crate::route::read_transcript_for(&app, DEFAULT_TENANT, &who, &q.to, range, via)
        .await
        .map_err(crate::api::rpc_status)?;
    if let Some(sealed) = sealed_answer(&chunk) {
        return Ok(sealed);
    }
    subagents_answer(&q.to, &chunk)
}

/// A node's answer about a session's subagents as the device gets it: the newest first, by when each began or, for
/// one whose start isn't known, when it last grew. 502 for a node that answered with something else.
fn subagents_answer(to: &str, chunk: &fleetlayer_protocol::link::TranscriptChunk) -> ApiResult {
    if chunk.format != fleetlayer_protocol::link::TRANSCRIPT_SUBAGENTS {
        return Err((StatusCode::BAD_GATEWAY, format!("{to}'s node sent something other than its subagents")));
    }
    let mut subagents = chunk_items(chunk)?;
    // Times as instants: two ways of writing the same moment sort as one.
    let at = |v: &Value| {
        let time = |key: &str| v[key].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
        time("startedAt").or_else(|| time("updatedAt"))
    };
    subagents.sort_by_key(|a| std::cmp::Reverse(at(a)));
    Ok(Json(json!({"sessionId": chunk.session_id, "subagents": subagents})))
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordQuery {
    /// `<tab or session ID>@<node>`.
    to: String,
    /// The record's offset: the part of an item's `id` before the dot.
    at: u64,
    agent_id: Option<String>,
    nonce: Option<String>,
}

/// `GET /v1/sessions/record?to=<tab>@<node>&at=<offset>`: the whole record an item came from, as its harness wrote it
/// (a tool call's input, a result's output, text an item cut), with secrets redacted and anything past 1 MiB cut.
/// `{sessionId, format, record}`; 404 when no record starts there.
pub async fn get_record(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<RecordQuery>) -> ApiResult {
    use base64::Engine;
    let (who, via) = transcript_reader(&app, &headers).await?;
    let range = fleetlayer_protocol::link::TranscriptRange {
        offset: Some(q.at),
        lines: Some(1),
        agent_id: q.agent_id,
        nonce: q.nonce,
        ..Default::default()
    };
    let chunk = crate::route::read_transcript_for(&app, DEFAULT_TENANT, &who, &q.to, range, via)
        .await
        .map_err(crate::api::rpc_status)?;
    // Sealed: the app opens it and checks the record starts at `at` itself.
    if let Some(sealed) = sealed_answer(&chunk) {
        return Ok(sealed);
    }
    let data = base64::engine::general_purpose::STANDARD.decode(&chunk.data).map_err(internal)?;
    // A read from inside a record starts at the next one: only a record that starts at `at` is the one asked for.
    let line = data.split(|b| *b == b'\n').next().filter(|l| !l.is_empty() && chunk.offset == q.at);
    let record = line
        .and_then(|l| serde_json::from_slice::<Value>(l).ok())
        .ok_or((StatusCode::NOT_FOUND, format!("no record starts at {} in {}", q.at, q.to)))?;
    Ok(Json(json!({"sessionId": chunk.session_id, "format": chunk.format, "record": record})))
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageQuery {
    /// `<tab or session ID>@<node>`.
    to: String,
    /// The offset of the record whose message shows the image: the part of the item's `id` before the dot.
    at: u64,
    /// The path as the message's image line gives it.
    path: String,
    agent_id: Option<String>,
    /// Where in the image to read from (0: its start).
    offset: Option<u64>,
    nonce: Option<String>,
}

/// The most image bytes one person's devices are sent a minute: a conversation full of images can't be used to keep
/// a node reading. A call that fails costs a whole piece ([`IMAGE_MISS_COST`]): the node read a record to find that
/// out, so misses are held to 512 a minute. High enough that a person opening a long conversation full of screenshots
/// never meets it (the app keeps what it has read, and waits and tries again if it ever does).
const IMAGE_BYTES_A_MINUTE: u64 = 512 << 20;
const IMAGE_MISS_COST: u64 = 1 << 20;

fn image_used() -> std::sync::MutexGuard<'static, std::collections::HashMap<String, (i64, u64)>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static USED: OnceLock<Mutex<HashMap<String, (i64, u64)>>> = OnceLock::new();
    USED.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets aside `bytes` of a person's allowance for this minute, before the node is asked. False when they don't fit.
fn image_reserve(person: &str, bytes: u64, now_ms: i64) -> bool {
    let mut used = image_used();
    let minute = now_ms.div_euclid(60_000);
    used.retain(|_, (m, _)| *m == minute);
    let entry = used.entry(person.to_string()).or_insert((minute, 0));
    if entry.1 + bytes > IMAGE_BYTES_A_MINUTE {
        return false;
    }
    entry.1 += bytes;
    true
}

/// Gives back the part of what a call set aside at `reserved_ms` that it didn't use. Nothing when the minute has
/// turned since: that minute's count is gone, and this one's isn't the call's to lower.
fn image_refund(person: &str, bytes: u64, reserved_ms: i64) {
    if let Some(entry) = image_used().get_mut(person)
        && entry.0 == reserved_ms.div_euclid(60_000)
    {
        entry.1 = entry.1.saturating_sub(bytes);
    }
}

/// `GET /v1/sessions/image?to=<tab>@<node>&at=<offset>&path=<path>[&agentId=…][&offset=N]`: an image an assistant's
/// message shows on a line of its own (`![caption](path)`), a piece at a time. `{sessionId, type, size, offset, next,
/// data}` with `data` in base64; read on while `next < size`. Checked as the person's `read`, as the timeline is.
/// 404 when no message at `at` shows that path or it isn't an image the node will show; 429 past the person's
/// allowance for the minute.
pub async fn get_image(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<ImageQuery>) -> ApiResult {
    use fleetlayer_protocol::link as l;
    let (who, via) = transcript_reader(&app, &headers).await?;
    if l::image_line(&format!("![]({})", q.path)).is_none() {
        return Err((StatusCode::BAD_REQUEST, "path is absolute or under ~/".to_string()));
    }
    // A whole piece is set aside before the node reads anything; what isn't used comes back.
    let reserved = now_ms();
    if !image_reserve(&who, l::IMAGE_CHUNK_MAX, reserved) {
        return Err((StatusCode::TOO_MANY_REQUESTS, "too many images this minute: try again shortly".to_string()));
    }
    let range = l::TranscriptRange {
        image: Some(l::ImageAsk { at: q.at, path: q.path.clone() }),
        offset: q.offset,
        agent_id: q.agent_id,
        nonce: q.nonce,
        ..Default::default()
    };
    let answer = match crate::route::read_transcript_for(&app, DEFAULT_TENANT, &who, &q.to, range, via).await {
        // Sealed: counted by its size, and the app checks the piece itself.
        Ok(chunk) if chunk.sealed.is_some() => {
            let bytes = chunk.sealed.as_ref().map_or(0, |v| v.to_string().len() as u64);
            Ok((bytes, sealed_answer(&chunk).unwrap_or_else(|| Json(Value::Null))))
        }
        Ok(chunk) => image_answer(&q.to, q.offset.unwrap_or(0), &chunk),
        Err(e) => Err(match crate::api::rpc_status(e) {
            // The same words whatever is or isn't there.
            (StatusCode::NOT_FOUND, _) => (StatusCode::NOT_FOUND, format!("{} shows no such image", q.to)),
            other => other,
        }),
    };
    let cost = match &answer {
        Ok((bytes, _)) => (*bytes).max(IMAGE_MISS_COST),
        Err(_) => IMAGE_MISS_COST,
    };
    image_refund(&who, l::IMAGE_CHUNK_MAX.saturating_sub(cost), reserved);
    answer.map(|(_, json)| json)
}

/// A node's answer about an image as the device gets it, with how many bytes it carries. 502 for a node that
/// answered with something else; a first piece whose bytes aren't the type it claims is refused.
fn image_answer(
    to: &str,
    asked: u64,
    chunk: &fleetlayer_protocol::link::TranscriptChunk,
) -> Result<(u64, Json<Value>), (StatusCode, String)> {
    use base64::Engine;
    use fleetlayer_protocol::link as l;
    let Some(kind) = chunk.format.strip_prefix(l::TRANSCRIPT_IMAGE) else {
        return Err((StatusCode::BAD_GATEWAY, format!("{to}'s node sent something other than an image")));
    };
    let bad = |why: &str| (StatusCode::BAD_GATEWAY, format!("{to}'s node sent {why}"));
    let bytes = base64::engine::general_purpose::STANDARD.decode(&chunk.data).map_err(internal)?;
    if bytes.len() as u64 > l::IMAGE_CHUNK_MAX || chunk.size > l::IMAGE_MAX || chunk.offset != asked.min(chunk.size) {
        return Err(bad("a piece of an image that wasn't asked for"));
    }
    if !["png", "jpeg", "gif", "webp"].contains(&kind) || (chunk.offset == 0 && l::image_type(&bytes) != Some(kind)) {
        return Err(bad("an image of a type that isn't shown"));
    }
    let json = json!({
        "sessionId": chunk.session_id,
        "type": kind,
        "size": chunk.size,
        "offset": chunk.offset,
        "next": chunk.next,
        "data": chunk.data,
    });
    Ok((bytes.len() as u64, Json(json)))
}

#[cfg(test)]
#[path = "approvals_route_tests.rs"]
mod approvals_route_tests;

#[cfg(test)]
mod tests {
    use super::*;

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: crate::revocation::AdminToken::fixed(Some(db::hash("admin-token"))),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    pub(super) fn bearer(token: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {token}").parse().unwrap());
        h
    }

    async fn person(db: &Db, handle: &'static str) -> String {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(db, DEFAULT_TENANT, i, "admin").await.unwrap();
        crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle })
            .await
            .unwrap()
            .person
    }

    /// A device gets a session's sealed directory entry only when it names its sealing key and the entry is sealed to
    /// that key (sc-10403); without a key, none.
    #[tokio::test]
    async fn a_device_gets_the_directory_entries_sealed_to_it() {
        let (app, sam, _) = crate::notify::tests::family().await;
        let live = |id: &str, to: &str| {
            json!({"sessionId": id, "meta": {"running": true}, "ended": null,
                   "directory": {"v": 1, "kind": "session.directory", "to": [to], "sealed": "x"}})
        };
        db::replace_sessions(
            &app.db,
            DEFAULT_TENANT,
            "laptop",
            &[live("s1", "SAMSPHONEKID0000"), live("s2", "SOMEONEELSE00000")],
        )
        .await
        .unwrap();
        let (_, token) = add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        let device = of(&app, &bearer(&token)).await.unwrap().unwrap();
        let with = |fleet: &Value| -> Vec<String> {
            let list = fleet["sessions"].as_array().unwrap().iter();
            list.filter(|s| s.get("directory").is_some())
                .map(|s| s["sessionId"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(with(&fleet_for(&app, &device, Some("SAMSPHONEKID0000")).await.unwrap()), ["s1"]);
        assert!(with(&fleet_for(&app, &device, None).await.unwrap()).is_empty());
        assert!(with(&fleet_for(&app, &device, Some("UNKNOWN000000000")).await.unwrap()).is_empty());
    }

    /// Signing out everywhere at the sign-in service removes every device the person had by then, and only theirs;
    /// one added afterwards (they signed in again) stays, and only the sign-in service's token may ask (sc-9587).
    #[tokio::test]
    async fn signing_out_everywhere_signs_out_the_persons_devices() {
        let app = app().await;
        let sam = person(&app.db, "sam").await;
        let lee = person(&app.db, "lee").await;
        let (_, phone) = add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        let (_, mac) = add(&app.db, DEFAULT_TENANT, &sam, "Sam's Mac", None, "test").await.unwrap();
        let (_, lees) = add(&app.db, DEFAULT_TENANT, &lee, "Lee's phone", None, "test").await.unwrap();
        assert!(of(&app, &bearer(&phone)).await.unwrap().is_some());
        let signin = crate::signin::token_add(&app.db, "signin").await.unwrap();
        let ask_with = |token: &str, before: i64, sids: Vec<String>| {
            let body = crate::signin::SignedOutRequest { person: sam.clone(), before, sids };
            crate::signin::post_signed_out(State(app.clone()), bearer(token), Json(body))
        };
        let ask = |token: &str, before: i64| ask_with(token, before, vec![]);
        assert!(ask(&phone, now_ms()).await.is_err(), "a device can't ask");
        assert!(ask("admin-token", now_ms()).await.is_err(), "only the sign-in service does");
        assert!(of(&app, &bearer(&phone)).await.unwrap().is_some());

        let at = now_ms();
        tokio::time::sleep(Duration::from_millis(5)).await;
        let (_, later) = add(&app.db, DEFAULT_TENANT, &sam, "Sam's new phone", None, "test").await.unwrap();
        assert_eq!(ask(&signin, at).await.unwrap().0["removed"], 2);
        for t in [&phone, &mac] {
            let e = of(&app, &bearer(t)).await.err().expect("signed out");
            assert_eq!(e.0, StatusCode::UNAUTHORIZED);
        }
        assert!(of(&app, &bearer(&later)).await.unwrap().is_some(), "signed in since");
        assert!(of(&app, &bearer(&lees)).await.unwrap().is_some(), "someone else's");
        // Again (the sign-in service retrying): nothing more to do.
        assert_eq!(ask(&signin, at).await.unwrap().0["removed"], 0);
        let logged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'device.remove_all'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(logged, 1);
        // A time in the future is taken as now.
        assert_eq!(ask(&signin, i64::MAX).await.unwrap().0["removed"], 1);
        assert!(of(&app, &bearer(&later)).await.is_err());

        // A device from a sign-in session that ended goes whenever it was added (a sign-in finished just after, or
        // a control plane whose clock runs ahead); one from another session stays. Its approver keys go with it.
        let (sid_a, sid_b) = ("a".repeat(32), "b".repeat(32));
        let (from_a, from_a_token) = add(&app.db, DEFAULT_TENANT, &sam, "phone A", Some(&sid_a), "test").await.unwrap();
        let (_, from_b_token) = add(&app.db, DEFAULT_TENANT, &sam, "phone B", Some(&sid_b), "test").await.unwrap();
        sqlx::query(
            "INSERT INTO approver_keys (tenant, id, handle, person, name, node, sign_key, read_key, status, request, created_at, device)
             VALUES ('default', 'ak_1', 'sam', ?2, 'phone A', 'device phone A', 's', 'r', 'active', 'ap_1', 0, ?1),
                    ('default', 'ak_2', 'sam', ?2, 'laptop', 'laptop', 's2', 'r2', 'active', 'ap_2', 0, NULL),
                    ('default', 'ak_3', 'sam', ?2, 'old', 'device phone A', 's3', 'r3', 'active', 'ap_3', 0, NULL),
                    ('default', 'ak_4', 'sam', ?2, 'B', 'device phone B', 's4', 'r4', 'active', 'ap_4', 0, NULL)",
        )
        .bind(&from_a)
        .bind(&sam)
        .execute(&app.db)
        .await
        .unwrap();
        assert!(ask_with(&signin, 0, vec!["not a sid".into()]).await.is_err());
        assert_eq!(ask_with(&signin, 0, vec![sid_a.clone()]).await.unwrap().0["removed"], 1);
        assert!(of(&app, &bearer(&from_a_token)).await.is_err());
        assert!(of(&app, &bearer(&from_b_token)).await.unwrap().is_some());
        let status = |id: &'static str| {
            sqlx::query_scalar::<_, String>("SELECT status FROM approver_keys WHERE id = ?").bind(id).fetch_one(&app.db)
        };
        assert_eq!(status("ak_1").await.unwrap(), "removed", "the device's key goes with it");
        assert_eq!(status("ak_2").await.unwrap(), "active", "a key no device enrolled stays");
        assert_eq!(
            status("ak_3").await.unwrap(),
            "removed",
            "one enrolled before keys named their device, by its label"
        );
        assert_eq!(status("ak_4").await.unwrap(), "active", "another device's");
    }

    /// A device unused for 90 days is signed out: refused and removed, and no longer listed or counted; each use
    /// starts the time again (sc-9587).
    #[tokio::test]
    async fn an_idle_device_expires_and_use_keeps_one_alive() {
        let app = app().await;
        let sam = person(&app.db, "sam").await;
        let (idle, idle_token) = add(&app.db, DEFAULT_TENANT, &sam, "old phone", None, "test").await.unwrap();
        let (used, used_token) = add(&app.db, DEFAULT_TENANT, &sam, "phone", None, "test").await.unwrap();
        let (fresh, fresh_token) = add(&app.db, DEFAULT_TENANT, &sam, "new phone", None, "test").await.unwrap();
        // Past the hour /healthz allows the sweep before it reports one.
        let long_ago = now_ms() - IDLE_EXPIRY_MS - 2 * 3_600_000;
        let set = |id: &str, created: i64, used: Option<i64>| {
            sqlx::query("UPDATE devices SET created_at = ?, last_used_at = ? WHERE id = ?")
                .bind(created)
                .bind(used)
                .bind(id.to_string())
                .execute(&app.db)
        };
        set(&idle, long_ago, Some(long_ago)).await.unwrap();
        set(&used, long_ago, Some(now_ms() - IDLE_EXPIRY_MS + 60_000)).await.unwrap();
        set(&fresh, long_ago, None).await.unwrap();

        let listed: Vec<String> = list(&app.db, DEFAULT_TENANT, &sam)
            .await
            .unwrap()
            .iter()
            .map(|d| d["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(listed, std::slice::from_ref(&used), "only the one used within the time");
        assert_eq!(problems(&app.db).await.len(), 1, "expired devices the sweep hasn't removed show on /healthz");

        let e = of(&app, &bearer(&idle_token)).await.err().expect("expired");
        assert_eq!(e.0, StatusCode::UNAUTHORIZED);
        assert!(e.1.contains("sign in again"), "{}", e.1);
        assert!(of(&app, &bearer(&fresh_token)).await.is_err(), "added long ago and never used");
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE id IN (?, ?)")
            .bind(&idle)
            .bind(&fresh)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(left, 0, "removed when presented");
        let logged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'device.expire'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(logged, 2);

        // The sweep removes one that's never presented again (a lost phone).
        let (lost, lost_token) = add(&app.db, DEFAULT_TENANT, &sam, "lost phone", None, "test").await.unwrap();
        set(&lost, long_ago, Some(long_ago)).await.unwrap();
        assert_eq!(expire_idle(&app).await.unwrap(), 1);
        assert!(problems(&app.db).await.is_empty());
        assert!(of(&app, &bearer(&lost_token)).await.is_err());
        // Used now, it carries on, and its time starts again.
        assert!(of(&app, &bearer(&used_token)).await.unwrap().is_some());
        let last: i64 = sqlx::query_scalar("SELECT last_used_at FROM devices WHERE id = ?")
            .bind(&used)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert!(now_ms() - last < 60_000);
    }

    pub(super) async fn node(db: &Db, name: &str, owner: Option<&str>) {
        sqlx::query("INSERT INTO nodes (tenant, name, token_hash, created_at, owner) VALUES ('default', ?, ?, 0, ?)")
            .bind(name)
            .bind(format!("h-{name}"))
            .bind(owner)
            .execute(db)
            .await
            .unwrap();
    }

    async fn session(db: &Db, node: &str, id: &str, tab: &str, status: &str, changed: &str) {
        let data = json!({"sessionId": id, "meta": {"tab": tab, "status": status, "statusChangedAt": changed}});
        sqlx::query(
            "INSERT INTO sessions (tenant, node, session_id, data, updated_at) VALUES ('default', ?, ?, ?, 0)
             ON CONFLICT (tenant, node, session_id) DO UPDATE SET data = excluded.data",
        )
        .bind(node)
        .bind(id)
        .bind(data.to_string())
        .execute(db)
        .await
        .unwrap();
    }

    fn names(fleet: &Value, of: &str, key: &str) -> Vec<String> {
        fleet[of].as_array().unwrap().iter().map(|v| v[key].as_str().unwrap().to_string()).collect()
    }

    /// Sam with a laptop of their own and a device, beside a billing node that's nobody's.
    pub(super) async fn sam() -> (Arc<App>, String, String) {
        let app = app().await;
        let sam = person(&app.db, "sam").await;
        node(&app.db, "laptop", Some(&sam)).await;
        node(&app.db, "billing", None).await;
        crate::authz::store(&app.db, DEFAULT_TENANT, "version: 2\ndefault: allow\n").await.unwrap();
        session(&app.db, "laptop", "s1", "api", "done", "2026-11-29T10:00:00Z").await;
        session(&app.db, "billing", "s2", "invoices", "idle", "2026-11-29T10:00:00Z").await;
        let (_, token) = add(&app.db, DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        (app, sam, token)
    }

    #[test]
    fn a_mark_holds_until_the_session_moves_on() {
        let none = Mark::default();
        assert_eq!(none.of("done", 100)["unread"], true, "with no mark, a finished turn nobody looked at is unread");
        assert_eq!(none.of("idle", 100)["unread"], false);
        assert_eq!(none.of("done", 0)["unread"], true, "a session that never said when it changed");
        let read = Mark { marked_changed: 100, ..none };
        assert_eq!(read.of("done", 100)["unread"], false);
        assert_eq!(read.of("done", 200)["unread"], true, "it finished another turn since");
        assert_eq!(Mark { marked_changed: 0, ..none }.of("done", 0)["unread"], false, "read, with no time to go by");
        let unread = Mark { marked_changed: 100, unread: true, ..none };
        assert_eq!(unread.of("idle", 100)["unread"], true, "marked unread");
        assert_eq!(unread.of("working", 300)["unread"], false, "it started working since: the mark is spent");
        let muted = Mark { muted: true, ..unread };
        assert_eq!(muted.of("done", 500), json!({"unread": false, "muted": true}), "a muted session is never unread");
    }

    #[tokio::test]
    async fn a_waiting_device_hears_when_its_fleet_changes() {
        let (app, _sam, token) = sam().await;
        let fleet = |unless: Option<String>, wait: u64| {
            let (app, token) = (app.clone(), token.clone());
            async move {
                let q = crate::api::FleetQuery { unless, wait: Some(wait), reader: None, forms: None };
                crate::api::get_fleet(State(app), bearer(&token), Query(q)).await.unwrap().0
            }
        };
        let first = fleet(None, 0).await;
        let etag = first["etag"].as_str().unwrap().to_string();
        assert_eq!(names(&first, "sessions", "sessionId"), ["s1"], "billing's session isn't theirs to read");
        // Nothing changed: the same etag, however often it's asked, and nothing but the etag after the wait.
        assert_eq!(fleet(None, 0).await["etag"], etag.as_str());
        assert_eq!(fleet(Some(etag.clone()), 0).await, json!({"unchanged": true, "etag": etag}));
        // A session takes a turn while the device waits: the answer comes then, not at the end of the wait.
        let started = std::time::Instant::now();
        let waiting = tokio::spawn(fleet(Some(etag.clone()), 30));
        tokio::time::sleep(Duration::from_millis(100)).await;
        session(&app.db, "laptop", "s1", "api", "working", "2026-11-29T10:05:00Z").await;
        app.links.fleet_touched();
        let next = waiting.await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(10), "answered when it changed");
        assert_ne!(next["etag"], etag.as_str());
        assert_eq!(next["sessions"][0]["meta"]["status"], "working");
        // A mark from another of their devices wakes it too.
        let etag = next["etag"].as_str().unwrap().to_string();
        let waiting = tokio::spawn(fleet(Some(etag.clone()), 30));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let m = serde_json::from_value(json!({"node": "laptop", "sessionId": "s1", "muted": true})).unwrap();
        let _ = post_mark(State(app.clone()), bearer(&token), Json(m)).await.unwrap();
        let next = waiting.await.unwrap();
        assert_eq!(next["sessions"][0]["mark"]["muted"], true);
        // A change to something they can't read doesn't answer them: their fleet is the same.
        let etag = next["etag"].as_str().unwrap().to_string();
        let waiting = tokio::spawn(fleet(Some(etag.clone()), 1));
        tokio::time::sleep(Duration::from_millis(100)).await;
        session(&app.db, "billing", "s2", "invoices", "working", "2026-11-29T10:06:00Z").await;
        app.links.fleet_touched();
        assert_eq!(waiting.await.unwrap(), json!({"unchanged": true, "etag": etag}));
    }

    async fn event(app: &App, channel: &str, subject: &str, body: Value) -> i64 {
        let e = fleetlayer_protocol::ext::Event {
            channel: channel.into(),
            kind: "k".into(),
            subject: Some(subject.into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: format!("about {subject}"),
            body,
        };
        let id = db::add_event(&app.db, DEFAULT_TENANT, &e, "test").await.unwrap().unwrap();
        app.links.new_events.send_modify(|n| *n = (*n).max(id));
        id
    }

    fn events_q(q: Value) -> Query<crate::api::EventsQuery> {
        Query(serde_json::from_value(q).unwrap())
    }

    fn subjects(v: &Value) -> Vec<String> {
        v["events"].as_array().unwrap().iter().map(|e| e["subject"].as_str().unwrap().to_string()).collect()
    }

    /// Approvals, windows and approver keys per person (sc-8671): an admin reads every request and may decide it; a
    /// member reads only their own (about them, or from an agent or node they may read), read-only, on the API and on
    /// the `access` channel; their windows; their keys, and deletes only those.
    #[tokio::test]
    async fn a_member_reads_only_their_own_requests_windows_and_keys() {
        use base64::Engine;
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        let (app, sam, device) = sam().await;
        let i = crate::people::NewInvite { handle: "ada", role: "admin", teams: &[], person: None };
        let code = crate::people::invite(&app.db, DEFAULT_TENANT, i, "admin").await.unwrap();
        let ada = crate::people::invite_redeem(&app.db, &code, crate::people::Redeemer::New { display_name: "ada" })
            .await
            .unwrap()
            .person;
        let policy = "version: 2\ndefault: allow\nroles:\n  infra: { who: \"*@infra\", activation: window, longest: 1h, asked_by: \"person:sam\" }\n  admin: { who: \"*@vault\", activation: window, longest: 1h }\n";
        crate::authz::store(&app.db, DEFAULT_TENANT, policy).await.unwrap();
        let file = |who: &'static str, id: &'static str| {
            let app = app.clone();
            async move {
                crate::approvals::file_as(&app, DEFAULT_TENANT, id, who, "call", "tool:deploy", 0, "deploy it", None)
                    .await
                    .unwrap();
            }
        };
        file("api@laptop", "ap_sam_node").await;
        file("invoices@billing", "ap_billing").await;
        file("-@laptop", "ap_sam_node_itself").await;
        file("person:sam", "ap_about_sam").await;
        let rng = SystemRandom::new();
        let key = || {
            let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap();
            base64::engine::general_purpose::STANDARD.encode(pair.public_key().as_ref())
        };
        let adas_key = crate::approvers::enroll(
            &app,
            DEFAULT_TENANT,
            "person:ada",
            "device y",
            "ada",
            "Ada's phone",
            &key(),
            &key(),
            None,
        )
        .await
        .unwrap();
        let delegate = db::add_token(&app.db, DEFAULT_TENANT, "dash", "delegate").await.unwrap();
        let as_person = |p: &str| {
            let mut h = bearer(&delegate);
            h.insert(crate::api::PERSON_HEADER, p.parse().unwrap());
            h
        };
        let ids = |v: &Value| -> Vec<String> {
            let mut v: Vec<String> =
                v["approvals"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_string()).collect();
            v.sort();
            v
        };
        let approvals = async |h: HeaderMap| {
            crate::api::get_approvals(State(app.clone()), h, axum::extract::Query(Default::default())).await.unwrap().0
        };

        // Ada, an admin: every request, and she may decide them.
        let v = approvals(as_person(&ada)).await;
        assert_eq!(ids(&v).len(), 5, "{v}");
        assert!(v["approvals"].as_array().unwrap().iter().all(|a| a["mayDecide"] == true));
        // Sam, a member: his node's agent and the node itself, and his own key's enrolment; never billing's.
        let v = approvals(as_person(&sam)).await;
        let mine = ids(&v);
        assert!(mine.contains(&"ap_sam_node".to_string()) && mine.contains(&"ap_sam_node_itself".to_string()), "{v}");
        assert!(mine.contains(&"ap_about_sam".to_string()) && !mine.contains(&adas_key.request), "{v}");
        assert!(!mine.contains(&"ap_billing".to_string()), "{v}");
        assert!(v["approvals"].as_array().unwrap().iter().all(|a| a["mayDecide"] == false));
        assert_eq!(ids(&approvals(bearer(&device)).await), mine, "his device reads the same");
        // One request by ID: his, or not found.
        let one = |h: HeaderMap, id: &str| {
            let (app, id) = (app.clone(), id.to_string());
            async move { crate::api::get_approval(State(app), h, axum::extract::Path(id)).await }
        };
        assert_eq!(one(as_person(&sam), "ap_sam_node").await.unwrap().0["mayDecide"], false);
        assert_eq!(one(as_person(&sam), "ap_billing").await.unwrap_err().0, StatusCode::NOT_FOUND);
        assert_eq!(one(as_person(&ada), "ap_billing").await.unwrap().0["mayDecide"], true);

        // The access channel: his requests and nobody else's.
        let feed = async |h: HeaderMap| {
            let q = events_q(json!({"after": "0", "channel": "access"}));
            crate::api::get_events(State(app.clone()), h, q).await.unwrap().0
        };
        let seen: Vec<String> = feed(as_person(&sam)).await["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["body"]["id"].as_str().map(str::to_string))
            .collect();
        assert!(seen.contains(&"ap_sam_node".to_string()) && !seen.contains(&"ap_billing".to_string()), "{seen:?}");
        assert!(!seen.contains(&adas_key.request), "{seen:?}");
        assert!(feed(as_person(&ada)).await["events"].as_array().unwrap().len() >= 5);

        // Windows: the roles whose asked_by names him, closing for admins only.
        let windows = async |h: HeaderMap| crate::api::get_windows(State(app.clone()), h).await.unwrap().0;
        let v = windows(as_person(&sam)).await;
        let roles: Vec<&str> = v["roles"].as_array().unwrap().iter().map(|r| r["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["infra"], "{v}");
        assert_eq!(v["roles"][0]["mayClose"], false);
        let v = windows(as_person(&ada)).await;
        assert_eq!(v["roles"].as_array().unwrap().len(), 2, "{v}");
        assert_eq!(v["roles"][0]["mayClose"], true);

        // Keys: only admins enrol them, so Sam has none, and never sees or removes Ada's.
        let keys = async |h: HeaderMap| crate::api::get_approver_keys(State(app.clone()), h).await.unwrap().0;
        assert_eq!(keys(as_person(&sam)).await["keys"], json!([]));
        assert_eq!(keys(as_person(&ada)).await["keys"].as_array().unwrap().len(), 1);
        let delete = |h: HeaderMap, id: String| {
            let app = app.clone();
            async move { crate::api::delete_approver_key(State(app), h, axum::extract::Path(id)).await }
        };
        assert_eq!(delete(as_person(&sam), adas_key.id.clone()).await.unwrap_err().0, StatusCode::NOT_FOUND);
        assert!(delete(as_person(&ada), adas_key.id.clone()).await.is_ok(), "an admin removes any");
    }

    /// A read token scoped to a person reads the fleet and events as that person may (the rule a device's fleet and
    /// event delivery use), on its channels, and nothing else; a delegate token naming a person reads the same; an
    /// unscoped read token and a delegate token naming nobody read everything, as before (sc-7961).
    #[tokio::test]
    async fn a_read_token_scoped_to_a_person_reads_only_what_they_may() {
        let (app, sam, _device) = sam().await;
        let scoped = db::add_scoped_token(&app.db, DEFAULT_TENANT, "deck", "read", Some(&sam), None).await.unwrap();
        let rooms_only =
            db::add_scoped_token(&app.db, DEFAULT_TENANT, "rooms", "read", Some(&sam), Some(&["rooms.*".into()]))
                .await
                .unwrap();
        let all = db::add_token(&app.db, DEFAULT_TENANT, "full", "read").await.unwrap();
        let delegate = db::add_token(&app.db, DEFAULT_TENANT, "dash", "delegate").await.unwrap();
        let as_sam = |token: &str| {
            let mut h = bearer(token);
            h.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
            h
        };
        let fleet_of = async |h: HeaderMap| {
            let Json(f) = crate::api::get_fleet(State(app.clone()), h, Query(Default::default())).await.unwrap();
            names(&f, "sessions", "sessionId")
        };
        assert_eq!(fleet_of(bearer(&scoped)).await, ["s1"], "only Sam's node's session");
        assert_eq!(fleet_of(as_sam(&delegate)).await, ["s1"]);
        assert_eq!(fleet_of(bearer(&all)).await.len(), 2);
        assert_eq!(fleet_of(bearer(&delegate)).await.len(), 2, "a delegate token naming nobody: as before");

        let mine = event(&app, "session.status", "api@laptop", json!({"sessionId": "s1", "node": "laptop"})).await;
        event(&app, "session.status", "invoices@billing", json!({"sessionId": "s2", "node": "billing"})).await;
        let room = event(&app, "rooms.ops", "!ops", json!({"text": "deploy done"})).await;
        let feed = async |h: HeaderMap, q: Value| {
            let Json(v) = crate::api::get_events(State(app.clone()), h, events_q(q)).await.unwrap();
            v
        };
        let v = feed(bearer(&scoped), json!({"after": "0"})).await;
        assert_eq!(subjects(&v), ["api@laptop"], "not the billing session's status, nor a room: Sam is a member");
        assert_eq!(v["next"], room, "past the events it may not see");
        // A rule that lets Sam hear the rooms shows them; so does being an admin.
        let rooms_rule = "version: 2\ndefault: allow\nallow:\n  - { who: \"person:sam\", can: subscribe, to: [\"channel:rooms.*\"] }\n";
        crate::authz::store(&app.db, DEFAULT_TENANT, rooms_rule).await.unwrap();
        let v = feed(bearer(&scoped), json!({"after": "0"})).await;
        assert_eq!(subjects(&v), ["api@laptop", "!ops"], "{v}");
        assert_eq!(subjects(&feed(as_sam(&delegate), json!({"after": "0"})).await), ["api@laptop", "!ops"]);
        assert_eq!(subjects(&feed(bearer(&rooms_only), json!({"after": "0"})).await), ["!ops"], "its channels only");
        assert_eq!(subjects(&feed(bearer(&all), json!({"after": "0"})).await).len(), 3);
        let recent = feed(bearer(&scoped), json!({})).await;
        assert_eq!(subjects(&recent), ["!ops", "api@laptop"], "the recent list, newest first");
        assert!(recent["events"][0].get("deliveries").is_none() && recent["events"][0].get("body").is_none());
        let _ = mine;

        // Waiting: an event it may not see doesn't answer it at once; it waits to the deadline, past that event.
        let started = std::time::Instant::now();
        let waiting = tokio::spawn({
            let (app, h) = (app.clone(), bearer(&scoped));
            async move {
                let q = events_q(json!({"after": room.to_string(), "wait": 1}));
                crate::api::get_events(State(app), h, q).await.unwrap().0
            }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let hidden =
            event(&app, "session.status", "invoices@billing", json!({"sessionId": "s2", "node": "billing"})).await;
        let v = waiting.await.unwrap();
        assert!(started.elapsed() >= Duration::from_millis(900), "it waited: {:?}", started.elapsed());
        assert_eq!((v["events"].as_array().unwrap().len(), v["next"].as_i64()), (0, Some(hidden)), "{v}");

        // Every other read route refuses a scoped read token, and only it.
        let refused = crate::api::get_subscriptions(State(app.clone()), bearer(&scoped)).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::FORBIDDEN);
        assert!(refused.1.contains("reads only /v1/fleet, /v1/events, /v1/summaries"), "{}", refused.1);
        assert!(
            crate::api::get_handoffs(
                State(app.clone()),
                as_sam(&delegate),
                axum::extract::Query(serde_json::from_value(json!({})).unwrap())
            )
            .await
            .is_ok()
        );
        assert!(
            crate::api::get_handoffs(
                State(app.clone()),
                bearer(&all),
                axum::extract::Query(serde_json::from_value(json!({})).unwrap())
            )
            .await
            .is_ok()
        );

        // Channel lists that scope nothing are refused when the token is made.
        for bad in [vec![], vec!["*".to_string()], vec!["a*b".to_string()]] {
            assert!(
                db::add_scoped_token(&app.db, DEFAULT_TENANT, "x", "read", Some(&sam), Some(&bad)).await.is_err(),
                "{bad:?}"
            );
        }
        assert!(
            db::add_scoped_token(&app.db, DEFAULT_TENANT, "x", "read", None, Some(&["rooms.*".into()])).await.is_err()
        );
    }

    /// One request reads a bounded number of pages Sam may see nothing of, then answers with the cursor moved; a
    /// child's notice and a turn name only sessions Sam may read (sc-7961 review).
    #[tokio::test]
    async fn a_scoped_feed_is_bounded_and_names_only_what_the_reader_may_read() {
        let (app, sam, _device) = sam().await;
        let scoped = db::add_scoped_token(&app.db, DEFAULT_TENANT, "deck", "read", Some(&sam), None).await.unwrap();
        let billing = json!({"sessionId": "s2", "node": "billing"});
        let mut ids = vec![];
        for _ in 0..30 {
            ids.push(event(&app, "session.status", "invoices@billing", billing.clone()).await);
        }
        let visible = event(
            &app,
            "session.status",
            "api@laptop",
            json!({"sessionId": "s1", "node": "laptop",
            "turn": {"cause": "message", "from": "invoices@billing"}}),
        )
        .await;
        let feed = async |after: i64| {
            let q = events_q(json!({"after": after.to_string(), "limit": 2}));
            crate::api::get_events(State(app.clone()), bearer(&scoped), q).await.unwrap().0
        };
        // Five pages of two hidden events, then the answer: nothing yet, the cursor ten events on.
        let v = feed(0).await;
        assert_eq!((v["events"].as_array().unwrap().len(), v["next"].as_i64()), (0, Some(ids[9])), "{v}");
        let mut next = ids[9];
        let mut rounds = 1;
        let v = loop {
            let v = feed(next).await;
            rounds += 1;
            if !v["events"].as_array().unwrap().is_empty() {
                break v;
            }
            next = v["next"].as_i64().unwrap();
        };
        assert_eq!(rounds, 4, "30 hidden events at 10 a request, then the visible one");
        assert_eq!(v["events"][0]["id"], visible);
        assert!(v["events"][0]["body"]["turn"]["from"].is_null(), "a sender Sam can't read is left out: {v}");
        assert_eq!(v["events"][0]["body"]["turn"]["cause"], "message");

        // A child's notice whose parent Sam can't read: shown, without the parent.
        let child = json!({"sessionId": "s1", "node": "laptop", "status": "done", "parent": "invoices@billing", "via": "start"});
        let id = event(&app, "session.status", "api@laptop", child).await;
        sqlx::query(
            "UPDATE events SET summary = 'api@laptop, the session invoices@billing started, is done' WHERE id = ?",
        )
        .bind(id)
        .execute(&app.db)
        .await
        .unwrap();
        let v = feed(visible).await;
        let e = &v["events"][0];
        assert!(e["body"].get("parent").is_none() && e["body"].get("via").is_none(), "{e}");
        assert_eq!(e["summary"], "api@laptop, started by a session you can't read, is done");
        // A person who sent a turn stays named.
        event(
            &app,
            "session.status",
            "api@laptop",
            json!({"sessionId": "s1", "node": "laptop",
            "turn": {"cause": "person", "from": "person:kim"}}),
        )
        .await;
        let v = feed(id).await;
        assert_eq!(v["events"][0]["body"]["turn"]["from"], "person:kim");
    }

    /// A read token scoped to a person also reads summaries, handoffs, readings and catch-ups, each only for what
    /// that person may read: a summary by its own session ID (not a tab another session shares), a handoff with an
    /// end they may read (the other blanked), never a note (sc-8668).
    #[tokio::test]
    async fn a_scoped_token_reads_summaries_handoffs_and_readings_as_its_person() {
        use fleetlayer_protocol::summary::{AgentKind, RecordOrigin, SummaryEvent, SummaryPeriod, SummaryRecord};
        let (app, sam, _device) = sam().await;
        let scoped = db::add_scoped_token(&app.db, DEFAULT_TENANT, "deck", "read", Some(&sam), None).await.unwrap();
        let full = db::add_token(&app.db, DEFAULT_TENANT, "full", "read").await.unwrap();
        let rec = |id: &str, tab: &str, sentence: &str| {
            let t: jiff::Timestamp = "2026-11-29T10:00:00Z".parse().unwrap();
            SummaryEvent::Summary(SummaryRecord {
                session_id: id.into(),
                agent: AgentKind::Claude,
                period: SummaryPeriod::Hour("2026-11-29T10".into()),
                activity_from: t,
                activity_to: t,
                written_at: t,
                sentence: sentence.into(),
                paragraph: String::new(),
                page: String::new(),
                tab: Some(tab.into()),
                dir: None,
                origin: RecordOrigin::Node,
                sealed: None,
            })
        };
        crate::summaries::store(&app.db, DEFAULT_TENANT, "laptop", &rec("s1", "api", "Deployed the api."))
            .await
            .unwrap();
        // On billing, under a tab named like Sam's: still not his.
        crate::summaries::store(&app.db, DEFAULT_TENANT, "billing", &rec("s2", "api", "Deployed the invoices."))
            .await
            .unwrap();
        let summaries = async |token: &str, q: Value| {
            let q = axum::extract::Query(serde_json::from_value(q).unwrap());
            let Json(v) = crate::api::get_summaries(State(app.clone()), bearer(token), q).await.unwrap();
            v["summaries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["sessionId"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(summaries(&scoped, json!({"q": "Deployed"})).await, ["s1"], "by session ID, not the shared tab");
        assert_eq!(summaries(&scoped, json!({"since": "0"})).await, ["s1"]);
        assert_eq!(summaries(&full, json!({"q": "Deployed"})).await.len(), 2);

        for (id, from, to) in [
            ("h0000000000000001", "api@laptop", "invoices@billing"),
            ("h0000000000000002", "invoices@billing", "old@billing"),
        ] {
            sqlx::query(
                "INSERT INTO handoffs (tenant, id, from_address, to_address, note, by_address, created_at)
                 VALUES ('default', ?, ?, ?, 'secret note', ?, ?)",
            )
            .bind(id)
            .bind(from)
            .bind(to)
            .bind(from)
            .bind(db::now_ms())
            .execute(&app.db)
            .await
            .unwrap();
        }
        let q = || axum::extract::Query(serde_json::from_value(json!({"since": ""})).unwrap());
        let Json(v) = crate::api::get_handoffs(State(app.clone()), bearer(&scoped), q()).await.unwrap();
        let list = v["handoffs"].as_array().unwrap();
        assert_eq!(list.len(), 1, "never one with both ends hidden: {v}");
        assert_eq!((list[0]["from"].as_str(), list[0]["to"].as_str()), (Some("api@laptop"), Some("")), "{v}");
        assert!(list[0].get("note").is_none(), "{v}");
        let Json(v) = crate::api::get_handoffs(State(app.clone()), bearer(&full), q()).await.unwrap();
        assert_eq!(v["handoffs"].as_array().unwrap().len(), 2);
        // The dashboard's delegate token: filtered for the person it names, as the scoped token is; naming nobody, the
        // whole list as before.
        let delegate = db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let mut as_sam = bearer(&delegate);
        as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        let Json(v) = crate::api::get_handoffs(State(app.clone()), as_sam, q()).await.unwrap();
        let list = v["handoffs"].as_array().unwrap();
        assert_eq!((list.len(), list[0]["to"].as_str()), (1, Some("")), "{v}");
        let Json(v) = crate::api::get_handoffs(State(app.clone()), bearer(&delegate), q()).await.unwrap();
        assert_eq!(v["handoffs"].as_array().unwrap().len(), 2);

        // Readings: from the nodes Sam may read, as a delegate request naming him gets them.
        for node in ["laptop", "billing"] {
            sqlx::query("INSERT INTO readings (tenant, kind, key, node, at, data) VALUES ('default', 'capacity.host', ?, ?, ?, '{}')")
                .bind(node)
                .bind(node)
                .bind(db::now_ms())
                .execute(&app.db)
                .await
                .unwrap();
        }
        let q = axum::extract::Query(serde_json::from_value(json!({"kind": "capacity.host"})).unwrap());
        let Json(v) = crate::api::get_readings(State(app.clone()), bearer(&scoped), q).await.unwrap();
        let nodes: Vec<&str> = v["readings"].as_array().unwrap().iter().map(|r| r["node"].as_str().unwrap()).collect();
        assert_eq!(nodes, ["laptop"], "{v}");

        // A catch-up of a session Sam can't read is refused like an unknown one.
        let e = crate::api::post_catchup(State(app.clone()), bearer(&scoped), axum::extract::Path("s2".to_string()))
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::NOT_FOUND, "{}", e.1);
        // One he may read gets past the check (here to a node that isn't linked).
        let e = crate::api::post_catchup(State(app.clone()), bearer(&scoped), axum::extract::Path("s1".to_string()))
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "{}", e.1);
    }

    /// `POST /v1/search` runs as a person: a token that reads everything is refused, a scoped one and a device search
    /// as theirs; nodes that aren't linked are named, not skipped (sc-8150).
    #[tokio::test]
    async fn a_fleet_search_runs_as_a_person() {
        let (app, sam, device) = sam().await;
        let scoped = db::add_scoped_token(&app.db, DEFAULT_TENANT, "deck", "read", Some(&sam), None).await.unwrap();
        let full = db::add_token(&app.db, DEFAULT_TENANT, "full", "read").await.unwrap();
        let body = || Json(serde_json::from_value(json!({"q": "deploy"})).unwrap());
        let e = crate::api::post_search(State(app.clone()), bearer(&full), body()).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        assert!(e.1.contains("runs as a person"), "{}", e.1);
        for token in [&scoped, &device] {
            let Json(v) = crate::api::post_search(State(app.clone()), bearer(token), body()).await.unwrap();
            let missing: Vec<&str> =
                v["missing"].as_array().unwrap().iter().map(|m| m["node"].as_str().unwrap()).collect();
            assert_eq!(missing, ["laptop"], "only the nodes Sam may read are asked or named, not billing: {v}");
        }
        let short = Json(serde_json::from_value(json!({"q": "ab"})).unwrap());
        assert_eq!(
            crate::api::post_search(State(app.clone()), bearer(&scoped), short).await.unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        // Too long a text, or too many words, never reaches a node.
        for q in ["x".repeat(513), vec!["ab"; 33].join(" ")] {
            let b = Json(serde_json::from_value(json!({"q": q})).unwrap());
            let e = crate::api::post_search(State(app.clone()), bearer(&scoped), b).await.unwrap_err();
            assert_eq!(e.0, StatusCode::BAD_REQUEST, "{}", e.1);
        }
        // A token limited to channels reads events, not transcripts.
        let rooms =
            db::add_scoped_token(&app.db, DEFAULT_TENANT, "rooms", "read", Some(&sam), Some(&["rooms.*".into()]))
                .await
                .unwrap();
        let e = crate::api::post_search(State(app.clone()), bearer(&rooms), body()).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);
    }

    #[tokio::test]
    async fn a_device_sees_the_fleet_as_its_person_does() {
        let (app, sam, token) = sam().await;
        let Json(me) = get_me(State(app.clone()), bearer(&token)).await.unwrap();
        assert_eq!(me["person"], json!({"id": sam, "handle": "sam"}));
        assert_eq!(me["device"]["label"], "Sam's phone");
        let Json(fleet) =
            crate::api::get_fleet(State(app.clone()), bearer(&token), Query(Default::default())).await.unwrap();
        assert_eq!(names(&fleet, "nodes", "name"), ["laptop"], "nobody's node isn't Sam's to read");
        assert_eq!(names(&fleet, "sessions", "sessionId"), ["s1"]);
        assert_eq!(fleet["sessions"][0]["mark"], json!({"unread": true, "muted": false}));
        // A rule that shares the billing node shows it and its sessions.
        let shared =
            "version: 2\ndefault: allow\nallow:\n  - who: person:sam\n    can: [read]\n    to: [\"*@billing\"]\n";
        crate::authz::store(&app.db, DEFAULT_TENANT, shared).await.unwrap();
        let Json(fleet) =
            crate::api::get_fleet(State(app.clone()), bearer(&token), Query(Default::default())).await.unwrap();
        assert_eq!(names(&fleet, "sessions", "sessionId"), ["s2", "s1"]);
        // The whole fleet stays what an admin token reads.
        let Json(all) =
            crate::api::get_fleet(State(app.clone()), bearer("admin-token"), Query(Default::default())).await.unwrap();
        assert_eq!(names(&all, "nodes", "name").len(), 2);
        assert!(all["sessions"][0].get("mark").is_none(), "marks are a person's");
    }

    /// Starting a session (sc-9591): from a device as its person, or from the dashboard as the person signed in (its
    /// delegate token naming them); never as the dashboard's token itself, nor as anyone the tenant doesn't have.
    #[tokio::test]
    async fn a_session_is_started_by_a_device_or_the_dashboard_for_its_person() {
        let (app, sam, token) = sam().await;
        let Json(options) = crate::new_session::get(State(app.clone()), bearer(&token)).await.unwrap();
        assert_eq!(options["nodes"], json!([]), "{options}");
        let delegate = db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        let mut as_sam = bearer(&delegate);
        as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        assert!(crate::new_session::get(State(app.clone()), as_sam.clone()).await.is_ok());
        let e = crate::new_session::get(State(app.clone()), bearer(&delegate)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED, "the dashboard's token on its own: {e:?}");
        let mut as_nobody = bearer(&delegate);
        as_nobody.insert(crate::api::PERSON_HEADER, "p_nobody".parse().unwrap());
        let e = crate::new_session::get(State(app.clone()), as_nobody).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        let e = crate::new_session::get(State(app.clone()), bearer("admin-token")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED, "an admin token isn't a person: {e:?}");
        let read = db::add_token(&app.db, DEFAULT_TENANT, "reader", "read").await.unwrap();
        let mut read_sam = bearer(&read);
        read_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        let e = crate::new_session::get(State(app.clone()), read_sam).await.unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED, "only a delegate token acts for a person: {e:?}");
        // A start as Sam goes through the same checks as from his phone: no node may take it here.
        let start = |v: Value| Json(serde_json::from_value::<crate::new_session::PostStart>(v).unwrap());
        let e = crate::new_session::post(State(app.clone()), as_sam, start(json!({"tab": "docs", "cwd": "~/code"})))
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::CONFLICT, "{e:?}");
    }

    #[tokio::test]
    async fn a_device_token_is_nothing_but_its_person() {
        let (app, sam, token) = sam().await;
        let h = bearer(&token);
        // Routes that don't know devices refuse it like any unknown token.
        let q = axum::extract::Query(crate::api::EventsQuery::default());
        assert_eq!(
            crate::api::get_events(State(app.clone()), h.clone(), q).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            crate::api::get_people(State(app.clone()), h.clone()).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        // Approvals are in the phone's Needs you tab: a device of someone who isn't one of the tenant's admins (Sam is a
        // member) reads only their own requests (none here), read-only (sc-8671).
        assert_eq!(
            crate::api::get_approvals(State(app.clone()), h.clone(), axum::extract::Query(Default::default()))
                .await
                .unwrap()
                .0,
            json!({"approvals": []})
        );
        // Naming someone else changes nothing: the device is Sam's.
        let alex = person(&app.db, "alex").await;
        let mut named = h.clone();
        named.insert(crate::api::PERSON_HEADER, alex.parse().unwrap());
        let Json(me) = get_me(State(app.clone()), named).await.unwrap();
        assert_eq!(me["person"]["id"], sam);
        // Other tokens aren't devices.
        let delegate = db::add_token(&app.db, DEFAULT_TENANT, "dashboard", "delegate").await.unwrap();
        assert_eq!(get_me(State(app.clone()), bearer(&delegate)).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(get_me(State(app.clone()), bearer("fld_made-up")).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        // An unknown device token never falls through to a route's other tokens.
        let e = crate::api::get_fleet(State(app.clone()), bearer("fld_made-up"), Query(Default::default()))
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED);
        // Answering and saying get past the token to the session's node, which isn't linked.
        let say: crate::api::PostSay = serde_json::from_value(json!({"to": "api@laptop", "text": "hi"})).unwrap();
        let e = crate::api::say_posted(app.clone(), h.clone(), say).await.unwrap_err();
        assert_ne!(e.0, StatusCode::UNAUTHORIZED);
        assert_ne!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        // A say's body: nobody unknown gets it read; a device, the dashboard's delegate token acting for a person
        // (sc-9814) or the pages service's speak token (a page's chat, sc-10554) may send its pictures' worth, anything
        // else the usual 2 MB and no pictures.
        let post =
            |h: HeaderMap, body: Vec<u8>| crate::api::post_say(State(app.clone()), h, axum::body::Body::from(body));
        let words =
            |pad: usize| json!({"to": "api@laptop", "text": "hi", "from": "x".repeat(pad)}).to_string().into_bytes();
        assert_eq!(post(bearer("nobody"), words(0)).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(post(HeaderMap::new(), words(0)).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_ne!(post(h.clone(), words(3 << 20)).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(post(h.clone(), words(14 << 20)).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
        let speak = db::add_token(&app.db, DEFAULT_TENANT, "pages", "speak").await.unwrap();
        let mut page_as_sam = bearer(&speak);
        page_as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        let mut dash_as_sam = bearer(&delegate);
        dash_as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        assert_ne!(post(dash_as_sam.clone(), words(3 << 20)).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(post(dash_as_sam.clone(), words(14 << 20)).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_ne!(post(page_as_sam.clone(), words(3 << 20)).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(post(page_as_sam.clone(), words(14 << 20)).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
        let pictured =
            json!({"to": "api@laptop", "text": "hi", "images": [{"mediaType": "image/png", "data": "iVBORw0KGgo="}]});
        // The pages service's pictures go only from a page's chat: named page or not, they're checked as Sam's.
        let e = post(page_as_sam.clone(), pictured.to_string().into_bytes()).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("page's chat"), "no page named: {e:?}");
        let send = db::add_scoped_token(&app.db, DEFAULT_TENANT, "x-send-say", "send", None, None).await.unwrap();
        let mut send_as_sam = bearer(&send);
        send_as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        let e = post(send_as_sam, pictured.to_string().into_bytes()).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("own device, the dashboard or a page's chat"), "{e:?}");
        let e = post(dash_as_sam, pictured.to_string().into_bytes()).await.unwrap_err();
        // Past the token as Sam: what stops these is only that the session takes no pictures.
        assert!(e.1.contains("doesn't take pictures"), "the dashboard's pictures go as Sam: {e:?}");
        let e = post(bearer(&delegate), pictured.to_string().into_bytes()).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("Fleetlayer-Person"), "naming nobody: {e:?}");
        let answer: PostAnswer =
            serde_json::from_value(json!({"to": "api@laptop", "prompt": "p1", "answers": [{"pick": 1}]})).unwrap();
        let e = post_answer(State(app.clone()), h.clone(), Json(answer)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "allowed on their own node, which isn't linked: {e:?}");
        let answer: PostAnswer =
            serde_json::from_value(json!({"to": "invoices@billing", "prompt": "p1", "answers": [{"pick": 1}]}))
                .unwrap();
        let e = post_answer(State(app.clone()), h.clone(), Json(answer)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        // Through the dashboard (sc-9814): a delegate token naming Sam is checked as Sam, the same way; one naming
        // nobody, or the pages service's speak token, never answers.
        let answer_to = |to: &str| -> PostAnswer {
            serde_json::from_value(json!({"to": to, "prompt": "p1", "answers": [{"pick": 1}]})).unwrap()
        };
        let mut as_sam = bearer(&delegate);
        as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        let e = post_answer(State(app.clone()), as_sam.clone(), Json(answer_to("api@laptop"))).await.unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "allowed as Sam, the node isn't linked: {e:?}");
        let e = post_answer(State(app.clone()), as_sam, Json(answer_to("invoices@billing"))).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        let e = post_answer(State(app.clone()), bearer(&delegate), Json(answer_to("api@laptop"))).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "no person named: {e:?}");
        let mut page_as_sam = bearer(&speak);
        page_as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        let e = post_answer(State(app.clone()), page_as_sam, Json(answer_to("api@laptop"))).await.unwrap_err();
        assert!(e.0 == StatusCode::FORBIDDEN && e.1.contains("page's chat"), "{e:?}");
        for scope in ["read", "send", "approve"] {
            let owner = (scope == "approve").then_some(sam.as_str());
            let t =
                db::add_scoped_token(&app.db, DEFAULT_TENANT, &format!("x-{scope}"), scope, owner, None).await.unwrap();
            let mut h = bearer(&t);
            h.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
            let e = post_answer(State(app.clone()), h, Json(answer_to("api@laptop"))).await.unwrap_err();
            assert_eq!(e.0, StatusCode::FORBIDDEN, "a {scope} token never answers: {e:?}");
        }
        assert_eq!(
            post_answer(State(app.clone()), bearer("fld_made-up"), Json(answer_to("api@laptop"))).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        // Their own session's timeline and records: allowed, and the node isn't linked. Someone else's: refused.
        let page = |to: &str| Query(serde_json::from_value::<TimelineQuery>(json!({"to": to})).unwrap());
        let e = get_timeline(State(app.clone()), h.clone(), page("api@laptop")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "{e:?}");
        let e = get_timeline(State(app.clone()), h.clone(), page("invoices@billing")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        let record = |to: &str| Query(serde_json::from_value::<RecordQuery>(json!({"to": to, "at": 0})).unwrap());
        let e = get_record(State(app.clone()), h.clone(), record("invoices@billing")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        let e = get_record(State(app.clone()), h.clone(), record("api@laptop")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "{e:?}");
        let e = get_timeline(State(app.clone()), bearer("flt_nothing"), page("api@laptop")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED, "not a device's token: {e:?}");
        // The dashboard reads as the person signed in: its delegate token naming them reads what they may, and only
        // that; naming nobody reads nothing, whatever the token itself may do.
        let e = get_timeline(State(app.clone()), bearer(&delegate), page("api@laptop")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED, "a delegate token naming nobody: {e:?}");
        let mut as_sam = bearer(&delegate);
        as_sam.insert(crate::api::PERSON_HEADER, sam.parse().unwrap());
        let e = get_timeline(State(app.clone()), as_sam.clone(), page("api@laptop")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "their own session, its node not linked: {e:?}");
        let e = get_timeline(State(app.clone()), as_sam.clone(), page("invoices@billing")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        let e = get_record(State(app.clone()), as_sam.clone(), record("invoices@billing")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
        let mut as_nobody = bearer(&delegate);
        as_nobody.insert(crate::api::PERSON_HEADER, "p_nobody".parse().unwrap());
        let e = get_timeline(State(app.clone()), as_nobody, page("api@laptop")).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "not one of the tenant's people: {e:?}");
        // A message with an ID: refused with nothing typed (the node is offline), so the same ID may be tried again.
        let say = |extra: Value| {
            let mut v = json!({"to": "api@laptop", "text": "hi"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            Json(serde_json::from_value::<crate::api::PostSay>(v).unwrap())
        };
        for _ in 0..2 {
            let e = crate::api::say_posted(app.clone(), h.clone(), say(json!({"messageId": "message-0001"})).0)
                .await
                .unwrap_err();
            assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "{e:?}");
        }
        let e = crate::api::say_posted(app.clone(), h.clone(), say(json!({"messageId": "no"})).0).await.unwrap_err();
        assert_eq!(e.0, StatusCode::BAD_REQUEST);
        // Written before the session moved on: not said, and the ID stays free.
        let stale = json!({"messageId": "message-0002", "ifStatusChangedAt": "2020-01-01T00:00:00Z"});
        let e = crate::api::say_posted(app.clone(), h.clone(), say(stale).0).await.unwrap_err();
        assert!(e.0 == StatusCode::CONFLICT && e.1.contains("moved_on"), "{e:?}");
        let e = crate::api::say_posted(app.clone(), h.clone(), say(json!({"messageId": "message-0002"})).0)
            .await
            .unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE, "{e:?}");
        // Someone else's session is refused as that person's.
        let say: crate::api::PostSay = serde_json::from_value(json!({"to": "invoices@billing", "text": "hi"})).unwrap();
        let e = crate::api::say_posted(app.clone(), h.clone(), say).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{e:?}");
    }

    #[test]
    fn a_timeline_chunks_items_are_read_a_line_each() {
        use base64::Engine;
        let data = "{\"id\":\"0.0\",\"kind\":\"user\",\"text\":\"hi\"}\n\n{\"id\":\"40.0\",\"kind\":\"assistant\"}\n";
        let chunk = fleetlayer_protocol::link::TranscriptChunk {
            session_id: "s".into(),
            format: fleetlayer_protocol::link::TRANSCRIPT_TIMELINE.into(),
            size: 80,
            offset: 0,
            next: 80,
            data: base64::engine::general_purpose::STANDARD.encode(data),
            cut: 0,
            skipped: 0,
            epoch: Some("e".into()),
            sealed: None,
        };
        let items = chunk_items(&chunk).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!((items[0]["text"].as_str(), items[1]["id"].as_str()), (Some("hi"), Some("40.0")));
    }

    #[tokio::test]
    async fn devices_are_listed_and_removed_by_their_person_only() {
        let (app, sam, token) = sam().await;
        let alex = person(&app.db, "alex").await;
        let (alexs, alex_token) = add(&app.db, DEFAULT_TENANT, &alex, "Alex's phone", None, "test").await.unwrap();
        let Json(mine) = get_devices(State(app.clone()), bearer(&token)).await.unwrap();
        assert_eq!(names(&mine, "devices", "label"), ["Sam's phone"]);
        assert_eq!(mine["devices"][0]["current"], true);
        let id = mine["devices"][0]["id"].as_str().unwrap().to_string();
        let e = delete_device(State(app.clone()), bearer(&token), Path(alexs.clone())).await.unwrap_err();
        assert_eq!(e.0, StatusCode::NOT_FOUND, "someone else's device isn't there to remove");
        assert!(get_me(State(app.clone()), bearer(&alex_token)).await.is_ok());
        let _ = delete_device(State(app.clone()), bearer(&token), Path(id)).await.unwrap();
        assert_eq!(get_me(State(app.clone()), bearer(&token)).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert!(list(&app.db, DEFAULT_TENANT, &sam).await.unwrap().is_empty());
        assert!(add(&app.db, DEFAULT_TENANT, &sam, "two\nlines", None, "test").await.is_err());
        for n in 0..MAX_DEVICES {
            add(&app.db, DEFAULT_TENANT, &sam, &format!("phone {n}"), None, "test").await.unwrap();
        }
        assert!(add(&app.db, DEFAULT_TENANT, &sam, "one too many", None, "test").await.is_err());
        // Removed from the tenant, their devices are gone for good: invited again, the old tokens stay dead.
        crate::people::member_remove(&app.db, DEFAULT_TENANT, "alex", "admin").await.unwrap();
        assert_ne!(get_me(State(app.clone()), bearer(&alex_token)).await.unwrap_err().0, StatusCode::OK);
        assert!(list(&app.db, DEFAULT_TENANT, &alex).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_sign_in_service_adds_a_device_only_for_this_tenant() {
        let (app, sam, _) = sam().await;
        let signin = crate::signin::token_add(&app.db, "signin").await.unwrap();
        let ask = |v: Value| {
            let app = app.clone();
            let h = bearer(&signin);
            async move { crate::signin::post_device(State(app), h, Json(serde_json::from_value(v).unwrap())).await }
        };
        let before = list(&app.db, DEFAULT_TENANT, &sam).await.unwrap().len();
        // Asking whether one could be added adds nothing.
        let dry = json!({"tenant": DEFAULT_TENANT, "person": sam, "label": "Phone", "dry": true});
        assert_eq!(ask(dry).await.unwrap().0, json!({}));
        assert_eq!(list(&app.db, DEFAULT_TENANT, &sam).await.unwrap().len(), before);
        // A sign-in for another tenant never yields a device here.
        let other = json!({"tenant": "t_other", "person": sam, "label": "Phone"});
        assert_eq!(ask(other).await.unwrap_err().0, StatusCode::FORBIDDEN);
        let stranger = json!({"tenant": DEFAULT_TENANT, "person": "p_stranger", "label": "Phone"});
        assert_eq!(ask(stranger).await.unwrap_err().0, StatusCode::FORBIDDEN);
        let Json(added) = ask(json!({"tenant": DEFAULT_TENANT, "person": sam, "label": "Sam's iPad"})).await.unwrap();
        let token = added["token"].as_str().unwrap();
        let Json(me) = get_me(State(app.clone()), bearer(token)).await.unwrap();
        assert_eq!(me["device"], json!({"id": added["id"], "label": "Sam's iPad"}));
        // Only the sign-in service's own token adds one.
        let h = bearer("admin-token");
        let v = json!({"tenant": DEFAULT_TENANT, "person": sam, "label": "Phone"});
        let e = crate::signin::post_device(State(app.clone()), h, Json(serde_json::from_value(v).unwrap())).await;
        assert_eq!(e.unwrap_err().0, StatusCode::UNAUTHORIZED);
    }

    /// The sign-in service names the session a device was approved in (sc-9087): stored with it, and the device's
    /// requests count only that session's passkey uses. One added without a session counts none; a malformed one is
    /// refused.
    #[tokio::test]
    async fn a_device_keeps_the_sign_in_session_it_was_added_in() {
        let (app, sam, _) = sam().await;
        let signin = crate::signin::token_add(&app.db, "signin").await.unwrap();
        let ask = |v: Value| {
            let app = app.clone();
            let h = bearer(&signin);
            async move { crate::signin::post_device(State(app), h, Json(serde_json::from_value(v).unwrap())).await }
        };
        let sid = "0123456789abcdef0123456789abcdef";
        let with = json!({"tenant": DEFAULT_TENANT, "person": sam, "label": "Sam's iPad", "sid": sid});
        let with = ask(with).await.unwrap().0["token"].as_str().unwrap().to_string();
        let without = json!({"tenant": DEFAULT_TENANT, "person": sam, "label": "Sam's phone"});
        let without = ask(without).await.unwrap().0["token"].as_str().unwrap().to_string();
        let bad = json!({"tenant": DEFAULT_TENANT, "person": sam, "label": "Odd", "sid": "nope"});
        assert_eq!(ask(bad).await.unwrap_err().0, StatusCode::BAD_REQUEST);
        assert_eq!(crate::api::acting_sid(&app, &bearer(&with)).await.unwrap().as_deref(), Some(sid));
        assert_eq!(crate::api::acting_sid(&app, &bearer(&without)).await.unwrap(), None);
        // A sid the device sends itself is ignored.
        let mut h = bearer(&without);
        h.insert(crate::api::SID_HEADER, sid.parse().unwrap());
        assert_eq!(crate::api::acting_sid(&app, &h).await.unwrap(), None);
        // A fresh passkey in that session counts for the device that has it, and for no other.
        let r = crate::people::PasskeyReport { person: &sam, sid, held: false, passkey: None };
        crate::people::passkey_used(&app.db, &r).await.unwrap();
        let fresh = |t: String| {
            let app = app.clone();
            let sam = sam.clone();
            async move {
                let sid = crate::api::acting_sid(&app, &bearer(&t)).await.unwrap();
                crate::people::passkey_fresh(&app.db, &sam, sid.as_deref()).await.unwrap()
            }
        };
        assert_eq!(fresh(with).await, crate::people::PasskeyUse::Fresh);
        assert_eq!(fresh(without).await, crate::people::PasskeyUse::NotInSession);
    }

    #[test]
    fn an_image_is_passed_on_only_as_an_image_and_within_a_persons_allowance() {
        use base64::Engine;
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2];
        let chunk = |format: &str, offset: u64, bytes: &[u8]| fleetlayer_protocol::link::TranscriptChunk {
            session_id: "s1".into(),
            format: format.into(),
            size: 5000,
            offset,
            next: offset + bytes.len() as u64,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            cut: 0,
            skipped: 0,
            epoch: None,
            sealed: None,
        };
        let (bytes, Json(v)) = image_answer("api@laptop", 0, &chunk("fleetlayer-image/png", 0, &png)).unwrap();
        assert_eq!(
            (bytes, v["type"].as_str(), v["size"].as_u64(), v["next"].as_u64()),
            (10, Some("png"), Some(5000), Some(10))
        );
        // A later piece has no first bytes to check.
        assert!(image_answer("api@laptop", 10, &chunk("fleetlayer-image/png", 10, &[1, 2, 3])).is_ok());
        // An answer in another format: none of it is passed on.
        let other = image_answer("api@laptop", 0, &chunk("claude-jsonl", 0, b"{\"type\":\"user\"}")).unwrap_err();
        assert!(other.0 == StatusCode::BAD_GATEWAY && !other.1.contains("user"), "{}", other.1);
        // Not a type that's shown, bytes that aren't the type claimed, a piece from somewhere else.
        for (format, asked, offset, bytes) in [
            ("fleetlayer-image/svg", 0, 0, &b"<svg/>"[..]),
            ("fleetlayer-image/png", 0, 0, &b"II*\0 a TIFF"[..]),
            ("fleetlayer-image/jpeg", 0, 0, &png[..]),
            ("fleetlayer-image/png", 0, 10, &png[..]),
        ] {
            let e = image_answer("api@laptop", asked, &chunk(format, offset, bytes)).unwrap_err();
            assert_eq!(e.0, StatusCode::BAD_GATEWAY, "{format} {offset}");
        }
        // One person's minute runs out, whichever device asks; another's, and the next minute, don't. What a call
        // didn't use comes back.
        let minute = 7 * 60_000;
        assert!(image_reserve("person:b", IMAGE_BYTES_A_MINUTE - 10, minute));
        assert!(!image_reserve("person:b", 11, minute + 5));
        assert!(image_reserve("person:c", 11, minute + 5));
        image_refund("person:b", 100, minute + 60_000);
        assert!(!image_reserve("person:b", 11, minute + 8), "a refund from another minute changes nothing");
        image_refund("person:b", 100, minute + 2);
        assert!(image_reserve("person:b", 11, minute + 9));
        assert!(image_reserve("person:b", IMAGE_BYTES_A_MINUTE, minute + 60_000));
    }

    #[test]
    fn subagents_come_newest_first_and_an_old_nodes_answer_is_refused() {
        use base64::Engine;
        let chunk = |format: &str, lines: &str| fleetlayer_protocol::link::TranscriptChunk {
            session_id: "s1".into(),
            format: format.into(),
            size: 0,
            offset: 0,
            next: 0,
            data: base64::engine::general_purpose::STANDARD.encode(lines),
            cut: 0,
            skipped: 0,
            epoch: None,
            sealed: None,
        };
        let lines = concat!(
            r#"{"agentId":"a1","startedAt":"2026-11-28T10:00:00Z","finished":true}"#,
            "\n",
            r#"{"agentId":"a2","updatedAt":"2026-11-28T12:00:00Z","finished":false}"#,
            "\n",
            r#"{"agentId":"a3","startedAt":"2026-11-28T13:00:00+02:00","finished":false}"#,
            "\n",
            r#"{"agentId":"a4","finished":false}"#,
            "\n",
        );
        let Json(v) =
            subagents_answer("api@laptop", &chunk(fleetlayer_protocol::link::TRANSCRIPT_SUBAGENTS, lines)).unwrap();
        let ids: Vec<&str> =
            v["subagents"].as_array().unwrap().iter().map(|a| a["agentId"].as_str().unwrap()).collect();
        // One with no start sorts by when it last grew; one with no time at all comes last.
        assert_eq!(ids, ["a2", "a3", "a1", "a4"]);
        assert_eq!(v["sessionId"], "s1");
        // An answer in another format: none of it is passed on.
        let e = subagents_answer("api@laptop", &chunk("claude-jsonl", "{\"type\":\"user\"}\n")).unwrap_err();
        assert_eq!(e.0, StatusCode::BAD_GATEWAY);
        assert!(e.1.contains("something other") && !e.1.contains("user"), "{}", e.1);
    }

    #[test]
    fn a_view_is_kept_only_in_a_shape_every_client_can_draw() {
        let good = json!({
            "icons": {"finances@laptop": {"text": "$", "colour": "#2DD4BF", "onclick": "x"}, "api@laptop": {"icon": "rocket"}},
            "groups": [{"id": "g1", "label": " Work ", "icon": {"text": "W"}, "sessions": ["api@laptop"], "extra": 1}],
            "more": true,
        });
        assert_eq!(
            clean_view(&good).unwrap(),
            json!({
                "icons": {"api@laptop": {"icon": "rocket"}, "finances@laptop": {"text": "$", "colour": "#2dd4bf"}},
                "groups": [{"id": "g1", "label": "Work", "icon": {"text": "W"}, "sessions": ["api@laptop"]}],
            })
        );
        assert_eq!(clean_view(&json!({})).unwrap(), json!({"icons": {}, "groups": []}));
        // An emoji written with a joiner and a colour selector is one character to a person.
        let heart = json!({"icons": {"a@b": {"text": "\u{2764}\u{fe0f}\u{200d}\u{1f525}"}}});
        assert!(clean_view(&heart).is_ok());
        let groups = |n: usize| json!({"groups": (0..n).map(|i| json!({"id": format!("g{i}"), "label": "x"})).collect::<Vec<_>>()});
        assert!(clean_view(&groups(VIEW_GROUPS)).is_ok());
        assert!(clean_view(&groups(VIEW_GROUPS + 1)).unwrap_err().contains("groups"));
        // More than a view may hold, though every part of it is well formed.
        let many: Vec<String> = (0..VIEW_GROUP_SESSIONS).map(|i| format!("{}{i}@node", "s".repeat(280))).collect();
        let big = json!({"groups": [{"id": "g1", "label": "x", "sessions": many}]});
        assert!(clean_view(&big).unwrap_err().contains("more than a view may hold"));
        let over: Vec<String> = (0..=VIEW_GROUP_SESSIONS).map(|i| format!("s{i}@node")).collect();
        assert!(clean_view(&json!({"groups": [{"id": "g1", "label": "x", "sessions": over}]})).is_err());
        // A tab named with an emoji (a variation selector, a joiner) is a session like any other.
        let emoji = json!({
            "icons": {"\u{2699}\u{fe0f} ops@laptop": {"text": "O"}},
            "groups": [{"id": "g1", "label": "x", "sessions": ["\u{1f9d1}\u{200d}\u{1f4bb}@laptop"]}],
        });
        assert_eq!(clean_view(&emoji).unwrap(), emoji);
        for bad in [
            json!({"icons": {"fin\u{202e}ances@laptop": {"text": "$"}}}),
            json!({"icons": {"fin\u{200b}ances@laptop": {"text": "$"}}}),
            json!({"icons": {"finances": {"text": "$"}}}),
            json!({"icons": {"a@b": {"text": "$", "icon": "x"}}}),
            json!({"icons": {"a@b": {"icon": "../x"}}}),
            json!({"icons": {"a@b": {"icon": "<svg>"}}}),
            json!({"icons": {"a@b": {"text": "a\u{1b}"}}}),
            json!({"icons": {"a@b": {"text": "a\u{202e}b"}}}),
            json!({"icons": {"a@b": {"text": "\u{200d}\u{fe0f}"}}}),
            json!({"icons": {"a@b": {"text": "123456789"}}}),
            json!({"groups": [{"id": "g1", "label": "Wo\u{200b}rk"}]}),
            json!({"groups": [{"id": "g1", "label": "a\nb"}]}),
            json!({"icons": {"a@b": {"text": "$", "colour": "red"}}}),
            json!({"groups": [{"id": "g 1", "label": "x"}]}),
            json!({"groups": [{"id": "g1", "label": ""}]}),
            json!({"groups": [{"id": "g1", "label": "a"}, {"id": "g1", "label": "b"}]}),
            json!({"groups": [{"id": "g1", "label": "a", "sessions": ["x@n"]}, {"id": "g2", "label": "b", "sessions": ["x@n"]}]}),
        ] {
            assert!(clean_view(&bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_view_is_one_persons_on_all_their_devices() {
        let (app, _, token) = sam().await;
        let h = bearer(&token);
        let put = |h: HeaderMap, v: Value| {
            let app = app.clone();
            async move { put_view(State(app), h, Json(serde_json::from_value::<PutView>(v).unwrap())).await }
        };
        let Json(none) = get_view(State(app.clone()), h.clone()).await.unwrap();
        assert_eq!(none, json!({"rev": 0, "view": {"icons": {}, "groups": []}}));
        let Json(fleet) =
            crate::api::get_fleet(State(app.clone()), h.clone(), Query(Default::default())).await.unwrap();
        assert!(fleet.get("view").is_none());
        let before = fleet["etag"].clone();

        let view = json!({"icons": {"api@laptop": {"text": "$"}}, "groups": [{"id": "g1", "label": "Work", "sessions": ["api@laptop"]}]});
        let Json(saved) = put(h.clone(), json!({"view": view, "rev": 0})).await.unwrap();
        assert_eq!((saved["rev"].as_i64(), &saved["view"]["icons"]["api@laptop"]["text"]), (Some(1), &json!("$")));
        let Json(fleet) =
            crate::api::get_fleet(State(app.clone()), h.clone(), Query(Default::default())).await.unwrap();
        assert_eq!((&fleet["view"], &fleet["viewRev"]), (&saved["view"], &json!(1)));
        assert_ne!(fleet["etag"], before, "their other devices hear of it");
        // Two devices save at once from the same view: one is kept, the other is told to read it again.
        let (a, b) = tokio::join!(
            put(h.clone(), json!({"view": {"icons": {"api@laptop": {"text": "A"}}}, "rev": 1})),
            put(h.clone(), json!({"view": {"icons": {"api@laptop": {"text": "B"}}}, "rev": 1})),
        );
        let (kept, refused): (Vec<_>, Vec<_>) = [a, b].into_iter().partition(Result::is_ok);
        assert_eq!((kept.len(), refused.len()), (1, 1));
        assert_eq!(refused[0].as_ref().unwrap_err().0, StatusCode::CONFLICT);
        let Json(saved) = kept.into_iter().next().unwrap().unwrap();
        assert_eq!(saved["rev"], 2);
        // One that names no `rev` replaces whatever is there.
        let Json(saved) = put(h.clone(), json!({"view": view})).await.unwrap();
        assert_eq!(saved["rev"], 3);
        // A change made from a view that has moved on isn't saved.
        let e = put(h.clone(), json!({"view": {}, "rev": 0})).await.unwrap_err();
        assert_eq!(e.0, StatusCode::CONFLICT);
        assert_eq!(put(h.clone(), json!({"view": {"icons": {"x": {}}}})).await.unwrap_err().0, StatusCode::BAD_REQUEST);
        let Json(kept) = get_view(State(app.clone()), h.clone()).await.unwrap();
        assert_eq!(kept, saved);
        // Another person has their own, and never sees Sam's.
        let alex = person(&app.db, "alex").await;
        let (_, alex_token) = add(&app.db, DEFAULT_TENANT, &alex, "Alex's phone", None, "test").await.unwrap();
        let Json(theirs) = get_view(State(app.clone()), bearer(&alex_token)).await.unwrap();
        assert_eq!(theirs["rev"], 0);
        let Json(fleet) =
            crate::api::get_fleet(State(app.clone()), bearer(&alex_token), Query(Default::default())).await.unwrap();
        assert!(fleet.get("view").is_none());
        // Only a person's own device reads or writes it: never the admin token, a node's or anything else.
        for other in ["nope", "admin-token", "fln_node", ""] {
            assert_eq!(get_view(State(app.clone()), bearer(other)).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
            let e = put(bearer(other), json!({"view": {}})).await.unwrap_err();
            assert_eq!(e.0, StatusCode::UNAUTHORIZED, "{other}");
        }
        assert_eq!(get_view(State(app.clone()), HeaderMap::new()).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        let Json(kept) = get_view(State(app.clone()), h.clone()).await.unwrap();
        assert_eq!(kept, saved);
    }

    #[tokio::test]
    async fn marks_are_one_persons_and_only_on_sessions_they_may_read() {
        let (app, _, token) = sam().await;
        let mark = |v: Value| Json(serde_json::from_value::<PostMark>(v).unwrap());
        let h = bearer(&token);
        let mine = json!({"node": "laptop", "sessionId": "s1"});
        let with = |extra: Value| {
            let mut v = mine.clone();
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            v
        };
        let Json(v) = post_mark(State(app.clone()), h.clone(), mark(with(json!({"read": true})))).await.unwrap();
        assert_eq!(v["mark"]["unread"], false);
        let Json(v) = post_mark(State(app.clone()), h.clone(), mark(with(json!({"read": false})))).await.unwrap();
        assert_eq!(v["mark"]["unread"], true);
        // The session works and finishes again, later than every mark: unread again.
        let Json(v) = post_mark(State(app.clone()), h.clone(), mark(with(json!({"read": true})))).await.unwrap();
        assert_eq!(v["mark"]["unread"], false);
        session(&app.db, "laptop", "s1", "api", "done", "2099-01-01T00:00:00Z").await;
        let Json(fleet) =
            crate::api::get_fleet(State(app.clone()), h.clone(), Query(Default::default())).await.unwrap();
        assert_eq!(fleet["sessions"][0]["mark"], json!({"unread": true, "muted": false}));
        // Muted: never unread, until it's unmuted.
        let Json(v) = post_mark(State(app.clone()), h.clone(), mark(with(json!({"muted": true})))).await.unwrap();
        assert_eq!(v["mark"], json!({"unread": false, "muted": true}));
        let Json(v) = post_mark(State(app.clone()), h.clone(), mark(with(json!({"muted": false})))).await.unwrap();
        assert_eq!(v["mark"], json!({"unread": true, "muted": false}));
        // A session Sam may not read answers like one that isn't there.
        let theirs = json!({"node": "billing", "sessionId": "s2", "read": true});
        assert_eq!(post_mark(State(app.clone()), h.clone(), mark(theirs)).await.unwrap_err().0, StatusCode::NOT_FOUND);
        let none = json!({"node": "laptop", "sessionId": "nope", "read": true});
        assert_eq!(post_mark(State(app.clone()), h.clone(), mark(none)).await.unwrap_err().0, StatusCode::NOT_FOUND);
        // Another person's marks are their own.
        let alex = person(&app.db, "alex").await;
        let shared =
            "version: 2\ndefault: allow\nallow:\n  - who: person:alex\n    can: [read]\n    to: [\"*@laptop\"]\n";
        crate::authz::store(&app.db, DEFAULT_TENANT, shared).await.unwrap();
        let (_, alex_token) = add(&app.db, DEFAULT_TENANT, &alex, "Alex's phone", None, "test").await.unwrap();
        let Json(fleet) =
            crate::api::get_fleet(State(app.clone()), bearer(&alex_token), Query(Default::default())).await.unwrap();
        assert_eq!(fleet["sessions"][0]["mark"], json!({"unread": true, "muted": false}));
    }
}
