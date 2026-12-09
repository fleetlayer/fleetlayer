//! Support access windows (sc-10773; `docs/cells.md`, "Support access windows"): a hosted plane's support staff read
//! its metadata only in a window one of its owners' devices approved, and every read is in the audit log.
//!
//! - **Off unless `support.windows` is on.** Every route answers 404 "support windows are off" until then.
//! - **The CA is the owners', not the settings'.** `support.ca` only proposes a support CA: the plane files an
//!   approval for it (`trust support-ca:<key>`), and only an owner's device approving it pins it. A different CA in the
//!   settings later is a new request; the settings alone never change whom the plane believes.
//! - **An ask** (`{certificate, ask}`, relayed by the cell provisioner) is checked (the pinned CA, the certificate's
//!   dates, a staff key not revoked, the ask's signature, this plane, the limits), then filed as an approval of the
//!   window's own ID (`open support-window:<id>`), strong, with a detail built here from what was checked: the staff
//!   member, their key's fingerprint, the minutes, the ticket, what a window may read, and their reason marked as their
//!   words. Only a signed decision from an owner's device approves it ([`approval_refusal`]).
//! - **The window** is open from that decision for the minutes asked, and never past the certificate. One per plane at
//!   a time. It closes early by an owner, by the staff member (signed), or through the provisioner (unsigned).
//! - **Reads** are `GET /v1/support/read/<what>`, a fixed list ([`READS`]), each request signed by the staff key for that
//!   window, path and moment, with a nonce good once. No other route knows a support signature, so none can write.
//!
//! The window's ID isn't a secret: its GET and its unsigned close answer only the provisioner's relay token (its hash in
//! the settings file the provisioner writes, `support.file`) or the staff member's signature.
//!
//! On a hosted cell the section is one line, `support: { file: … }`: the provisioner writes the file (into the cell's
//! `plane-settings` Secret, `support.json`), and the plane reads it again at each use, so a revoked key or a new relay token counts at once,
//! without a restart. A file that isn't there means off; one that doesn't parse means off, with a warning.

use std::sync::{Arc, OnceLock};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, body::Bytes};
use fleetlayer_plane::support::{self as fs, Asking, ClosedBy, Closing, State as WState, Window};
use serde_json::{Value, json};
use sqlx::Row;
use subtle::ConstantTimeEq;

use crate::App;
use crate::db::{DEFAULT_TENANT, Db, now_ms};

/// The header carrying a signed read (or a signed status check): base64url of the JSON [`fleetlayer_plane::Signed`].
pub const READ_HEADER: &str = "fleetlayer-support-signature";
/// How long an ask waits for an owner before it expires.
const ASK_LIFE_MS: i64 = 60 * 60_000;
/// How long nonces are kept: longer than a signature's allowed skew either way.
const NONCE_LIFE_MS: i64 = 4 * fs::SKEW_SECS * 1000;
/// Signed reads per window per minute.
const READS_PER_MINUTE: i64 = 120;
/// Asks one staff key may make in a day: a loop of asks and closes can't pile prompts on an owner's phone.
const ASKS_PER_DAY: i64 = 6;

/// What may be read in a window, and nothing else: each is a curated view built in [`read`].
pub const READS: &[&str] = &["nodes", "sessions", "people", "approvals", "health"];

/// The `support:` section of the settings.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub windows: bool,
    /// The proposed support CA (Ed25519, base64url): pinned only by an owner's approval.
    pub ca: Option<String>,
    /// Revoked staff key fingerprints (`SHA256:…`).
    pub revoked: Vec<String>,
    /// The SHA-256 (hex) of the cell provisioner's relay token: only in the settings file.
    pub relay_token_hash: Option<String>,
    /// `support.file`: the settings, read again at each use; the fields above are then unused.
    pub file: Option<std::path::PathBuf>,
}

/// The settings file the provisioner writes: the section's own fields, and the relay token's hash.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile {
    #[serde(default)]
    windows: bool,
    ca: Option<String>,
    #[serde(default)]
    revoked: Vec<String>,
    relay_token_hash: Option<String>,
}

/// Checks the section's values: a CA that is a key, fingerprints that look like ones, a hash that is one.
pub fn checked(
    windows: bool,
    ca: Option<String>,
    revoked: &[String],
    relay_token_hash: Option<String>,
) -> anyhow::Result<Settings> {
    if let Some(ca) = &ca {
        fleetlayer_plane::public_from_b64(ca.trim()).map_err(|e| anyhow::anyhow!("support.ca: {e}"))?;
    }
    let revoked = revoked
        .iter()
        .map(|r| {
            fs::normal_fingerprint(r).ok_or_else(|| {
                anyhow::anyhow!("support.revoked: {r:?} isn't a key fingerprint (SHA256: and 64 hex digits)")
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let relay_token_hash = relay_token_hash.map(|h| h.trim().to_ascii_lowercase());
    if let Some(h) = &relay_token_hash {
        anyhow::ensure!(
            h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()),
            "support.relay_token_hash isn't a SHA-256 (64 hex digits)"
        );
    }
    Ok(Settings { windows, ca: ca.map(|c| c.trim().to_string()), revoked, relay_token_hash, file: None })
}

/// The settings file's text, checked.
pub fn parse_file(text: &str) -> anyhow::Result<Settings> {
    let f: SettingsFile = serde_json::from_str(text)?;
    checked(f.windows, f.ca, &f.revoked, f.relay_token_hash)
}

static SETTINGS: std::sync::RwLock<Option<Settings>> = std::sync::RwLock::new(None);

pub fn configure(s: Settings) {
    *SETTINGS.write().unwrap_or_else(|e| e.into_inner()) = Some(s);
}

fn settings() -> Settings {
    let s = SETTINGS.read().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    let Some(path) = &s.file else { return s };
    match std::fs::read_to_string(path) {
        Ok(text) => parse_file(&text).unwrap_or_else(|e| {
            tracing::warn!(file = %path.display(), error = %e, "the support settings file doesn't parse, so support windows are off");
            Settings::default()
        }),
        // Not written yet (or support windows never turned on for this cell): off.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => {
            tracing::warn!(file = %path.display(), error = %e, "reading the support settings file failed, so support windows are off");
            Settings::default()
        }
    }
}

/// A refusal: its status and its words.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub status: StatusCode,
    pub error: String,
    pub window: Option<Box<Window>>,
}

impl Refusal {
    fn new(status: StatusCode, error: impl Into<String>) -> Refusal {
        Refusal { status, error: error.into(), window: None }
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.error });
        if let Some(w) = self.window {
            body["window"] = serde_json::to_value(w).unwrap_or_default();
        }
        (self.status, Json(body)).into_response()
    }
}

fn internal(e: impl std::fmt::Display) -> Refusal {
    tracing::error!("support windows: {e}");
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, "the control plane couldn't do that now")
}

fn bad(e: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, e)
}

fn off() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "support windows are off")
}

pub fn target(id: &str) -> String {
    format!("support-window:{id}")
}

pub fn ca_target(key: &str) -> String {
    format!("support-ca:{key}")
}

/// Whether a request is one only an owner's signed device decision approves: a support window or a support CA.
pub fn is_support(verb: &str, target: &str) -> bool {
    (verb == "open" && target.starts_with("support-window:")) || (verb == "trust" && target.starts_with("support-ca:"))
}

/// Why approving `verb target` this way isn't allowed: a support window or CA is approved only by a signed decision of
/// an owner's device, never by a token (the admin token is the cluster operator's, the very party a window limits).
pub fn approval_refusal(verb: &str, target: &str, approve: bool, device_signed: bool) -> Option<String> {
    (approve && is_support(verb, target) && !device_signed)
        .then(|| "only an owner's device approves support access (Face ID or Touch ID in the app, or a device on the owner's chain)".to_string())
}

/// Who a window's staff member is in the plane's names: `support:<staff>`, which no node, tab or caller may name
/// itself (`ext::reserved_name`).
pub fn who(staff: &str) -> String {
    format!("support:{staff}")
}

fn rfc3339(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).unwrap_or_default()
}

fn new_id() -> String {
    let b: [u8; 16] = rand::random();
    format!("sw_{}", fleetlayer_plane::base32(&b))
}

/// The settings' revocations, added to every one seen before (never removed). Both sides compare in the one form
/// [`fs::normal_fingerprint`] writes; a fingerprint that isn't one counts as revoked.
async fn revoked(db: &Db, fingerprint: &str) -> anyhow::Result<bool> {
    let now = now_ms();
    let Some(fingerprint) = fs::normal_fingerprint(fingerprint) else { return Ok(true) };
    for f in settings().revoked.iter().filter_map(|f| fs::normal_fingerprint(f)) {
        sqlx::query("INSERT OR IGNORE INTO support_revoked (fingerprint, seen_at) VALUES (?, ?)")
            .bind(f)
            .bind(now)
            .execute(db)
            .await?;
    }
    Ok(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM support_revoked WHERE fingerprint = ?")
        .bind(&fingerprint)
        .fetch_one(db)
        .await?
        > 0)
}

/// What a support CA's approval says once another CA was pinned: it no longer counts.
const SUPERSEDED: &str = "superseded: another support CA was pinned";

/// How long after an owner refuses a support CA the plane may ask them about it again.
const CA_ASK_AGAIN_MS: i64 = 24 * 60 * 60_000;

/// The support CA the plane believes: the settings' CA once an owner's device approved it. One at a time: pinning a
/// CA unpins any other, so a CA the settings go back to needs a new approval. Asks an owner when no request for this
/// key is waiting, and again a day after one was refused.
async fn pinned_ca(app: &App, tenant: &str) -> Result<[u8; 32], Refusal> {
    let Some(ca) = settings().ca else {
        return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "this control plane has no support CA"));
    };
    let key = fleetlayer_plane::public_from_b64(ca.trim()).map_err(|e| internal(format!("support.ca: {e}")))?;
    let key_b64 = fleetlayer_plane::public_b64(&key);
    let pinned: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM support_cas WHERE tenant = ? AND key = ?")
        .bind(tenant)
        .bind(&key_b64)
        .fetch_one(&app.db)
        .await
        .map_err(internal)?;
    if pinned > 0 {
        return Ok(key);
    }
    // The newest request for exactly this key: found by its target, never by an ID made from part of the key.
    let now = now_ms();
    // Its ID, status, decided_at, expires_at and decided_by.
    type Request = (String, String, Option<i64>, Option<i64>, Option<String>);
    let latest: Option<Request> = sqlx::query_as(
        "SELECT id, status, decided_at, expires_at, decided_by FROM approvals
         WHERE tenant = ? AND subject = 'support' AND verb = 'trust' AND target = ?
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(ca_target(&key_b64))
    .fetch_optional(&app.db)
    .await
    .map_err(internal)?;
    let waiting = |id: &str| {
        Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("the support CA is waiting for an owner's device to approve it (request {id})"),
        )
    };
    match latest {
        Some((id, status, _, _, _)) if status == "approved" => {
            // Recorded first: a pin the audit log doesn't show never happens.
            app.audit
                .record(
                    &app.db,
                    tenant,
                    crate::audit::Entry {
                        decision: "allowed".into(),
                        subject: "support".into(),
                        verb: "trust".into(),
                        target: ca_target(&key_b64),
                        reason: format!(
                            "the support CA {} is trusted, as approved in request {id}",
                            fs::fingerprint(&key)
                        ),
                    },
                )
                .await
                .map_err(internal)?;
            let mut tx = app.db.begin().await.map_err(internal)?;
            sqlx::query("DELETE FROM support_cas WHERE tenant = ?")
                .bind(tenant)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            // Every other CA's approval stops counting, so going back to one needs a new approval.
            sqlx::query(
                "UPDATE approvals SET status = 'denied', decided_by = ?
                 WHERE tenant = ? AND subject = 'support' AND verb = 'trust' AND target != ?
                 AND status IN ('approved', 'pending')",
            )
            .bind(SUPERSEDED)
            .bind(tenant)
            .bind(ca_target(&key_b64))
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            sqlx::query("INSERT INTO support_cas (tenant, key, approval, pinned_at) VALUES (?, ?, ?, ?)")
                .bind(tenant)
                .bind(&key_b64)
                .bind(&id)
                .bind(now)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            tx.commit().await.map_err(internal)?;
            Ok(key)
        }
        Some((id, status, _, expires, _)) if status == "pending" && expires.is_none_or(|e| e > now) => {
            Err(waiting(&id))
        }
        // Refused by an owner (not superseded by another CA's pin): asked about again only after a day.
        Some((_, status, decided, _, by))
            if status == "denied"
                && by.as_deref() != Some(SUPERSEDED)
                && decided.is_some_and(|d| now - d < CA_ASK_AGAIN_MS) =>
        {
            Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "an owner refused this control plane's support CA"))
        }
        _ => {
            let id = format!("sca_{}", &new_id()[3..]);
            let detail = json!({
                "kind": "support_ca",
                "key_fingerprint": fs::fingerprint(&key),
                "means": "Fleetlayer's support staff with a certificate from this key may ask you for a support window. \
                          Each window still needs your approval.",
            });
            crate::approvals::file_strong(
                app,
                tenant,
                &id,
                "support",
                "trust",
                &ca_target(&key_b64),
                crate::policy::ONCE,
                &detail.to_string(),
                None,
            )
            .await
            .map_err(internal)?;
            Err(waiting(&id))
        }
    }
}

/// A window as stored, with its approval's state.
#[derive(Debug, Clone)]
struct Stored {
    id: String,
    staff: String,
    staff_name: String,
    agent: bool,
    key: String,
    fingerprint: String,
    cert_not_after: i64,
    ticket: String,
    reason: String,
    minutes: i64,
    asked_at: i64,
    closed_at: Option<i64>,
    closed_by: Option<String>,
    status: String,
    decided_at: Option<i64>,
}

/// The stored window with its approval's state; a macro so each query is one static string.
macro_rules! select {
    () => {
        "SELECT w.id, w.staff, w.staff_name, w.agent, w.key, w.fingerprint, w.cert_not_after, w.ticket,
    w.reason, w.minutes, w.asked_at, w.closed_at, w.closed_by, a.status, a.decided_at
    FROM support_windows w JOIN approvals a ON a.tenant = w.tenant AND a.id = w.id"
    };
}

fn from_row(r: &sqlx::sqlite::SqliteRow) -> Stored {
    Stored {
        id: r.get(0),
        staff: r.get(1),
        staff_name: r.get(2),
        agent: r.get::<i64, _>(3) != 0,
        key: r.get(4),
        fingerprint: r.get(5),
        cert_not_after: r.get(6),
        ticket: r.get(7),
        reason: r.get(8),
        minutes: r.get(9),
        asked_at: r.get(10),
        closed_at: r.get(11),
        closed_by: r.get(12),
        status: r.get(13),
        decided_at: r.get(14),
    }
}

impl Stored {
    /// When it ends once open: the minutes asked from the decision, and never past the certificate.
    fn ends(&self) -> Option<i64> {
        self.decided_at.map(|d| (d + self.minutes * 60_000).min(self.cert_not_after * 1000))
    }

    fn state(&self, now: i64) -> WState {
        if self.closed_at.is_some() {
            return WState::Closed;
        }
        match self.status.as_str() {
            "pending" if now - self.asked_at < ASK_LIFE_MS => WState::Waiting,
            "pending" => WState::Expired,
            "approved" if self.decided_at.is_some_and(|d| d - self.asked_at > ASK_LIFE_MS) => WState::Expired,
            "approved" if self.ends().is_some_and(|e| now < e) => WState::Open,
            "approved" => WState::Expired,
            _ => WState::Denied,
        }
    }

    fn window(&self, now: i64, decides: Option<String>) -> Window {
        let state = self.state(now);
        let opened = (self.status == "approved").then_some(self.decided_at).flatten();
        Window {
            id: self.id.clone(),
            state,
            decides: (state == WState::Waiting).then_some(decides).flatten(),
            staff: self.staff.clone(),
            staff_name: self.staff_name.clone(),
            agent: self.agent,
            key_fingerprint: self.fingerprint.clone(),
            ticket: self.ticket.clone(),
            reason: self.reason.clone(),
            minutes: self.minutes,
            asked_at: rfc3339(self.asked_at),
            decided_at: self.decided_at.map(rfc3339),
            opened_at: opened.map(rfc3339),
            ends_at: opened.and(self.ends()).map(rfc3339),
            closed_at: self.closed_at.map(rfc3339),
            closed_by: self.closed_by.as_deref().map(|b| match b {
                "owner" => ClosedBy::Owner,
                "staff" => ClosedBy::Staff,
                _ => ClosedBy::Unsigned,
            }),
        }
    }

    fn key(&self) -> Result<[u8; 32], Refusal> {
        fleetlayer_plane::public_from_b64(&self.key).map_err(internal)
    }
}

async fn get_row(db: &Db, tenant: &str, id: &str) -> Result<Option<Stored>, Refusal> {
    let row = sqlx::query(concat!(select!(), " WHERE w.tenant = ? AND w.id = ?"))
        .bind(tenant)
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(internal)?;
    Ok(row.as_ref().map(from_row))
}

async fn rows(db: &Db, tenant: &str, limit: i64) -> Result<Vec<Stored>, Refusal> {
    let rows = sqlx::query(concat!(select!(), " WHERE w.tenant = ? ORDER BY w.asked_at DESC LIMIT ?"))
        .bind(tenant)
        .bind(limit)
        .fetch_all(db)
        .await
        .map_err(internal)?;
    Ok(rows.iter().map(from_row).collect())
}

async fn window_of(app: &App, tenant: &str, r: &Stored, now: i64) -> Window {
    let decides = if r.state(now) == WState::Waiting { Some(decides(&app.db, tenant).await) } else { None };
    r.window(now, decides)
}

pub(crate) use fs::{DECIDES, NOBODY_DECIDES};

/// Whether an owner has a device that decides: an approver key, or on a plane whose approvals come only from chains
/// (sc-10981), a device on an admin's own chain.
pub(crate) async fn decides(db: &Db, tenant: &str) -> String {
    let sql = if crate::chain_approvals::on(db).await.unwrap_or(true) {
        "SELECT COUNT(*) FROM chain_keys k JOIN chain_owners o ON o.chain = k.chain
         JOIN members m ON o.owner = 'person:' || m.person
         WHERE m.tenant = ? AND m.role = 'admin' AND m.removed_at IS NULL AND k.kind IN ('phone', 'mac', 'cli')"
    } else {
        "SELECT COUNT(*) FROM approver_keys k JOIN members m ON m.tenant = k.tenant AND m.handle = k.handle
         WHERE k.tenant = ? AND k.status = 'active' AND m.role = 'admin' AND m.removed_at IS NULL"
    };
    let devices: i64 = sqlx::query_scalar(sql).bind(tenant).fetch_one(db).await.unwrap_or(0);
    if devices > 0 { DECIDES } else { NOBODY_DECIDES }.to_string()
}

/// The window open or waiting now, if any.
async fn current(db: &Db, tenant: &str, now: i64) -> Result<Option<Stored>, Refusal> {
    Ok(rows(db, tenant, 20).await?.into_iter().find(|r| matches!(r.state(now), WState::Waiting | WState::Open)))
}

/// Ask for a window: check everything the staff member signed, then file the owners' approval.
pub async fn ask(app: &App, tenant: &str, plane_id: &str, asking: &Asking, now: i64) -> Result<Window, Refusal> {
    let ca = pinned_ca(app, tenant).await?;
    let secs = now / 1000;
    let (cert, key) = fs::check_cert(&asking.certificate, &ca, secs).map_err(bad)?;
    let fingerprint = fs::fingerprint(&key);
    if revoked(&app.db, &fingerprint).await.map_err(internal)? {
        return Err(Refusal::new(StatusCode::FORBIDDEN, "this staff key is revoked"));
    }
    let a = fs::check_ask(&asking.ask, &key, plane_id, secs).map_err(bad)?;
    let (asker, asker_key) = (&cert.staff, &fingerprint);
    let busy = |r: Option<Stored>| async move {
        let mut refusal = Refusal::new(StatusCode::CONFLICT, "a window is already open or waiting for this cell");
        // Only the asker's own window (a retried ask finds it): never another staff member's ticket or reason.
        if let Some(r) = r.filter(|r| &r.staff == asker && &r.fingerprint == asker_key) {
            refusal.window = Some(Box::new(window_of(app, tenant, &r, now).await));
        }
        refusal
    };
    if let Some(r) = current(&app.db, tenant, now).await? {
        return Err(busy(Some(r)).await);
    }
    let asked: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM support_windows WHERE fingerprint = ? AND asked_at > ?")
        .bind(&fingerprint)
        .bind(now - 24 * 60 * 60_000)
        .fetch_one(&app.db)
        .await
        .map_err(internal)?;
    if asked >= ASKS_PER_DAY {
        return Err(Refusal::new(
            StatusCode::TOO_MANY_REQUESTS,
            format!("this staff key has asked {ASKS_PER_DAY} times in the last day: ask again tomorrow"),
        ));
    }
    // The window marked active before, once it has ended, stops counting for the one-at-a-time index.
    let active: Option<String> = sqlx::query_scalar("SELECT id FROM support_windows WHERE tenant = ? AND active = 1")
        .bind(tenant)
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?;
    if let Some(old) = active
        && get_row(&app.db, tenant, &old).await?.is_none_or(|r| !matches!(r.state(now), WState::Waiting | WState::Open))
    {
        sqlx::query("UPDATE support_windows SET active = NULL WHERE tenant = ? AND id = ?")
            .bind(tenant)
            .bind(&old)
            .execute(&app.db)
            .await
            .map_err(internal)?;
    }
    let id = new_id();
    let inserted = sqlx::query(
        "INSERT INTO support_windows (tenant, id, staff, staff_name, agent, key, fingerprint, cert_not_after,
         ticket, reason, minutes, ask_nonce, asked_at, active) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1)",
    )
    .bind(tenant)
    .bind(&id)
    .bind(&cert.staff)
    .bind(&cert.staff_name)
    .bind(cert.agent)
    .bind(fleetlayer_plane::public_b64(&key))
    .bind(&fingerprint)
    .bind(cert.not_after)
    .bind(&a.ticket)
    .bind(&a.reason)
    .bind(a.minutes)
    .bind(&a.nonce)
    .bind(now)
    .execute(&app.db)
    .await;
    if let Err(e) = inserted {
        let unique = e.as_database_error().is_some_and(|d| d.is_unique_violation());
        if !unique {
            return Err(internal(e));
        }
        let replay: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM support_windows WHERE ask_nonce = ?")
            .bind(&a.nonce)
            .fetch_one(&app.db)
            .await
            .map_err(internal)?;
        if replay > 0 {
            return Err(bad("this ask was made already: sign a new one"));
        }
        // Another ask won the race.
        return Err(busy(current(&app.db, tenant, now).await?).await);
    }
    let row = get_row_unjoined(&app.db, tenant, &id).await?;
    let mut w = row.window(now, None);
    let detail = fs::approval_detail(plane_id, &w, &a.nonce);
    crate::approvals::file_support(
        app,
        tenant,
        &id,
        &who(&cert.staff),
        &target(&id),
        a.minutes * 60_000,
        &detail,
        &a.reason,
    )
    .await
    .map_err(internal)?;
    app.audit
        .record(
            &app.db,
            tenant,
            crate::audit::Entry {
                decision: "asked".into(),
                subject: who(&cert.staff),
                verb: "open".into(),
                target: target(&id),
                reason: format!(
                    "{} asked for a {}-minute support window, ticket {}, key {fingerprint}",
                    cert.staff_name, a.minutes, a.ticket
                ),
            },
        )
        .await
        .map_err(internal)?;
    w.decides = Some(decides(&app.db, tenant).await);
    Ok(w)
}

/// A window just asked, before its approval row exists.
async fn get_row_unjoined(db: &Db, tenant: &str, id: &str) -> Result<Stored, Refusal> {
    let r = sqlx::query(
        "SELECT id, staff, staff_name, agent, key, fingerprint, cert_not_after, ticket, reason, minutes, asked_at,
         closed_at, closed_by, 'pending', NULL FROM support_windows WHERE tenant = ? AND id = ?",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(internal)?;
    Ok(from_row(&r))
}

/// Remember a signed request's nonce for its window: false when it was used already.
async fn spend_nonce(db: &Db, window: &str, nonce: &str, now: i64) -> Result<bool, Refusal> {
    sqlx::query("DELETE FROM support_nonces WHERE at < ?")
        .bind(now - NONCE_LIFE_MS)
        .execute(db)
        .await
        .map_err(internal)?;
    let r = sqlx::query("INSERT OR IGNORE INTO support_nonces (window, nonce, at) VALUES (?, ?, ?)")
        .bind(window)
        .bind(nonce)
        .bind(now)
        .execute(db)
        .await
        .map_err(internal)?;
    Ok(r.rows_affected() == 1)
}

/// Close a window early. `by` is who closed it, as checked by the caller.
pub async fn close(
    app: &App,
    tenant: &str,
    id: &str,
    by: ClosedBy,
    who_closed: &str,
    now: i64,
) -> Result<Window, Refusal> {
    let Some(r) = get_row(&app.db, tenant, id).await? else {
        return Err(Refusal::new(StatusCode::NOT_FOUND, "no such window"));
    };
    if matches!(r.state(now), WState::Waiting | WState::Open) {
        let by_word = match by {
            ClosedBy::Owner => "owner",
            ClosedBy::Staff => "staff",
            ClosedBy::Unsigned => "unsigned",
        };
        sqlx::query(
            "UPDATE support_windows SET closed_at = ?, closed_by = ?, active = NULL
             WHERE tenant = ? AND id = ? AND closed_at IS NULL",
        )
        .bind(now)
        .bind(by_word)
        .bind(tenant)
        .bind(id)
        .execute(&app.db)
        .await
        .map_err(internal)?;
        // A window closed before anyone decided it: its prompt comes off the owners' phones.
        sqlx::query(
            "UPDATE approvals SET status = 'denied', decided_by = 'withdrawn: the window was closed', expires_at = ?
             WHERE tenant = ? AND id = ? AND status = 'pending'",
        )
        .bind(now)
        .bind(tenant)
        .bind(id)
        .execute(&app.db)
        .await
        .map_err(internal)?;
        app.audit
            .record(
                &app.db,
                tenant,
                crate::audit::Entry {
                    decision: "allowed".into(),
                    subject: who_closed.into(),
                    verb: "close".into(),
                    target: target(id),
                    reason: match by {
                        ClosedBy::Unsigned => "closed through the provisioner (unsigned)".into(),
                        _ => format!("closed by {who_closed}"),
                    },
                },
            )
            .await
            .map_err(internal)?;
    }
    let r = get_row(&app.db, tenant, id).await?.ok_or_else(|| internal("the window went"))?;
    Ok(window_of(app, tenant, &r, now).await)
}

/// A signed request (a read or a status check) in window `id`: the window, once it's checked and the nonce spent.
async fn check_signed(
    app: &App,
    tenant: &str,
    plane_id: &str,
    header: &str,
    (method, path, body): (&str, &str, &[u8]),
    must_be_open: bool,
    now: i64,
) -> Result<Stored, Refusal> {
    use base64::Engine;
    let forbidden = |e: &str| Refusal::new(StatusCode::FORBIDDEN, e.to_string());
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(header.trim())
        .map_err(|_| forbidden("the support signature isn't base64url"))?;
    let signed: fleetlayer_plane::Signed =
        serde_json::from_slice(&raw).map_err(|_| forbidden("the support signature isn't one"))?;
    let window = signed.payload["window"].as_str().unwrap_or_default().to_string();
    let Some(r) = get_row(&app.db, tenant, &window).await? else {
        return Err(forbidden("no such window"));
    };
    let read = fs::check_read(&signed, &r.key()?, plane_id, &r.id, (method, path, body), now / 1000)
        .map_err(|e| forbidden(&e))?;
    if revoked(&app.db, &r.fingerprint).await.map_err(internal)? {
        return Err(forbidden("this staff key is revoked"));
    }
    if now / 1000 > r.cert_not_after {
        return Err(forbidden("the staff member's certificate has run out"));
    }
    if !under_rate(&r.id, now) {
        return Err(Refusal::new(StatusCode::TOO_MANY_REQUESTS, "too many signed requests in this window: slow down"));
    }
    if must_be_open && r.state(now) != WState::Open {
        return Err(forbidden("the window isn't open"));
    }
    if !spend_nonce(&app.db, &r.id, &read.nonce, now).await? {
        return Err(forbidden("this signed request was used already"));
    }
    Ok(r)
}

/// Count a signed request (a read or a status check) against its window's rate: false when it's over. A sliding
/// minute, so no burst across a minute's edge goes past the limit. It's counted in this process's memory: a plane runs
/// as one process, and a restart starting the count again lets through at most one more minute's worth.
fn under_rate(id: &str, now: i64) -> bool {
    type Seen = std::collections::HashMap<String, std::collections::VecDeque<i64>>;
    static RATES: OnceLock<std::sync::Mutex<Seen>> = OnceLock::new();
    let mut m = RATES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|_, q| q.back().is_some_and(|t| now - t < 60_000));
    let q = m.entry(id.to_string()).or_default();
    while q.front().is_some_and(|t| now - t >= 60_000) {
        q.pop_front();
    }
    if q.len() as i64 >= READS_PER_MINUTE {
        return false;
    }
    q.push_back(now);
    true
}

/// One curated read: what a window shows, never secrets, tokens, keys or anything sealed.
pub async fn read(db: &Db, tenant: &str, what: &str) -> anyhow::Result<Vec<Value>> {
    Ok(match what {
        "nodes" => sqlx::query(
            "SELECT name, machine, version, created_at, last_seen_at FROM nodes WHERE tenant = ? ORDER BY name",
        )
        .bind(tenant)
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| {
            json!({"name": r.get::<String, _>(0), "machine": r.get::<Option<String>, _>(1),
                "version": r.get::<Option<String>, _>(2), "createdAt": r.get::<i64, _>(3),
                "lastSeenAt": r.get::<Option<i64>, _>(4)})
        })
        .collect(),
        // A session's state and times, never what was said: only these fields of what its node reported.
        "sessions" => {
            sqlx::query("SELECT node, session_id, data, updated_at FROM sessions WHERE tenant = ? ORDER BY node")
                .bind(tenant)
                .fetch_all(db)
                .await?
                .iter()
                .map(|r| {
                    let data: Value = serde_json::from_str(&r.get::<String, _>(2)).unwrap_or_default();
                    let mut v = json!({"node": r.get::<String, _>(0), "id": r.get::<String, _>(1),
                    "updatedAt": r.get::<i64, _>(3)});
                    for k in ["state", "harness", "startedAt", "lastActivityAt", "model"] {
                        if let Some(x) = data.get(k).filter(|x| !x.is_object() && !x.is_array()) {
                            v[k] = x.clone();
                        }
                    }
                    v
                })
                .collect()
        }
        "people" => {
            sqlx::query("SELECT handle, role FROM members WHERE tenant = ? AND removed_at IS NULL ORDER BY handle")
                .bind(tenant)
                .fetch_all(db)
                .await?
                .iter()
                .map(|r| json!({"handle": r.get::<String, _>(0), "role": r.get::<String, _>(1)}))
                .collect()
        }
        "approvals" => sqlx::query(
            "SELECT id, subject, verb, target, status, created_at, decided_at FROM approvals WHERE tenant = ?
             ORDER BY created_at DESC LIMIT 200",
        )
        .bind(tenant)
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| {
            json!({"id": r.get::<String, _>(0), "from": r.get::<String, _>(1), "verb": r.get::<String, _>(2),
                "to": r.get::<String, _>(3), "status": r.get::<String, _>(4), "createdAt": r.get::<i64, _>(5),
                "decidedAt": r.get::<Option<i64>, _>(6)})
        })
        .collect(),
        "health" => vec![json!({"ok": true, "migrations": sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM _sqlx_migrations").fetch_one(db).await.unwrap_or(0)})],
        _ => anyhow::bail!("there's no such read"),
    })
}

/// The plane's ID, which every signature names.
async fn plane_id(db: &Db) -> Result<String, Refusal> {
    crate::plane_root::state(db)
        .await
        .map_err(internal)?
        .map(|s| s.plane)
        .ok_or_else(|| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "this control plane has no fleet key yet"))
}

/// Whether the request carries the provisioner's relay token.
fn relayed(headers: &HeaderMap) -> bool {
    let Some(expected) = settings().relay_token_hash else { return false };
    let Some(token) =
        headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "))
    else {
        return false;
    };
    bool::from(crate::db::hash(token).as_bytes().ct_eq(expected.trim().to_ascii_lowercase().as_bytes()))
}

/// A signature covers its method: axum's GET routes also answer HEAD, which no staff member signed.
fn only_get(method: &axum::http::Method) -> Result<(), Refusal> {
    if method == axum::http::Method::GET {
        Ok(())
    } else {
        Err(Refusal::new(StatusCode::METHOD_NOT_ALLOWED, "only GET"))
    }
}

fn on() -> Result<(), Refusal> {
    if settings().windows { Ok(()) } else { Err(off()) }
}

/// `POST /v1/support/windows` `{certificate, ask}`: the provisioner relays a staff member's ask. 202 with the window.
pub async fn post_window(State(app): State<Arc<App>>, headers: HeaderMap, body: Bytes) -> Result<Response, Refusal> {
    on()?;
    if !relayed(&headers) {
        return Err(Refusal::new(StatusCode::UNAUTHORIZED, "only the cell provisioner relays an ask"));
    }
    let asking: Asking = serde_json::from_slice(&body).map_err(|e| bad(format!("not an ask: {e}")))?;
    let plane = plane_id(&app.db).await?;
    let w = ask(&app, DEFAULT_TENANT, &plane, &asking, now_ms()).await?;
    Ok((StatusCode::ACCEPTED, Json(w)).into_response())
}

/// `GET /v1/support/windows/<id>`: for the provisioner (relay token) or the staff member (signed status check).
pub async fn get_window(
    State(app): State<Arc<App>>,
    method: axum::http::Method,
    headers: HeaderMap,
    uri: axum::http::Uri,
    Path(id): Path<String>,
) -> Result<Json<Window>, Refusal> {
    on()?;
    only_get(&method)?;
    let now = now_ms();
    let r = if relayed(&headers) {
        get_row(&app.db, DEFAULT_TENANT, &id)
            .await?
            .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "no such window"))?
    } else {
        let sig = headers.get(READ_HEADER).and_then(|v| v.to_str().ok()).ok_or_else(|| {
            Refusal::new(
                StatusCode::UNAUTHORIZED,
                "a window is read by the provisioner or with the staff member's signature",
            )
        })?;
        let plane = plane_id(&app.db).await?;
        let path = uri.path_and_query().map(|p| p.as_str()).unwrap_or(uri.path());
        let r = check_signed(&app, DEFAULT_TENANT, &plane, sig, ("GET", path, b""), false, now).await?;
        if r.id != id {
            return Err(Refusal::new(StatusCode::FORBIDDEN, "signed for another window"));
        }
        r
    };
    Ok(Json(window_of(&app, DEFAULT_TENANT, &r, now).await))
}

/// `POST /v1/support/windows/<id>/close` `{close}` or `{}`: the provisioner relays a close, signed or not.
pub async fn post_close(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<Json<Window>, Refusal> {
    on()?;
    if !relayed(&headers) {
        return Err(Refusal::new(StatusCode::UNAUTHORIZED, "only the cell provisioner relays a close"));
    }
    let closing: Closing = serde_json::from_slice(&body).map_err(|e| bad(format!("not a close: {e}")))?;
    let now = now_ms();
    let (by, who_closed) = match &closing.close {
        None => (ClosedBy::Unsigned, "the cell provisioner".to_string()),
        Some(signed) => {
            let r = get_row(&app.db, DEFAULT_TENANT, &id)
                .await?
                .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "no such window"))?;
            let plane = plane_id(&app.db).await?;
            let c = fs::check_close(signed, &r.key()?, &plane, &id, now / 1000).map_err(bad)?;
            if !spend_nonce(&app.db, &id, &c.nonce, now).await? {
                return Err(bad("this close was used already"));
            }
            (ClosedBy::Staff, who(&r.staff))
        }
    };
    Ok(Json(close(&app, DEFAULT_TENANT, &id, by, &who_closed, now).await?))
}

/// `GET /v1/support/windows` (an owner: the admin, read or approve token, or an admin's device): every window, newest
/// first.
pub async fn get_windows(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Value>, Refusal> {
    on()?;
    crate::api::owner_reads(&app, &headers).await.map_err(|(s, e)| Refusal::new(s, e))?;
    let now = now_ms();
    let mut out = vec![];
    for r in rows(&app.db, DEFAULT_TENANT, 100).await? {
        out.push(window_of(&app, DEFAULT_TENANT, &r, now).await);
    }
    Ok(Json(json!({ "windows": out })))
}

/// `DELETE /v1/support/windows/<id>` (an owner: the admin or approve token, or an admin's device): close it now.
pub async fn delete_window(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Window>, Refusal> {
    on()?;
    let by = crate::api::owner_decides(&app, &headers, &target(&id)).await.map_err(|(s, e)| Refusal::new(s, e))?;
    Ok(Json(close(&app, DEFAULT_TENANT, &id, ClosedBy::Owner, &by, now_ms()).await?))
}

/// `GET /v1/support/read/<what>`, signed by the staff key for an open window: one of [`READS`].
pub async fn get_read(
    State(app): State<Arc<App>>,
    method: axum::http::Method,
    headers: HeaderMap,
    uri: axum::http::Uri,
    Path(what): Path<String>,
) -> Result<Json<Value>, Refusal> {
    on()?;
    only_get(&method)?;
    if !READS.contains(&what.as_str()) {
        return Err(Refusal::new(StatusCode::NOT_FOUND, format!("a window reads only {}", READS.join(", "))));
    }
    let sig = headers
        .get(READ_HEADER)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| Refusal::new(StatusCode::UNAUTHORIZED, "a support read is signed by the staff key"))?;
    let now = now_ms();
    let plane = plane_id(&app.db).await?;
    let path = uri.path_and_query().map(|p| p.as_str()).unwrap_or(uri.path());
    let r = check_signed(&app, DEFAULT_TENANT, &plane, sig, ("GET", path, b""), true, now).await?;
    let items = read(&app.db, DEFAULT_TENANT, &what).await.map_err(internal)?;
    app.audit
        .record(
            &app.db,
            DEFAULT_TENANT,
            crate::audit::Entry {
                decision: "allowed".into(),
                subject: who(&r.staff),
                verb: "read".into(),
                target: target(&r.id),
                reason: format!("{what} ({} items)", items.len()),
            },
        )
        .await
        .map_err(|e| {
            tracing::error!("the audit log can't be written, so refusing a support read: {e}");
            Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "the control plane's audit log can't be written now")
        })?;
    Ok(Json(json!({ "window": r.id, "items": items })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::Key;
    use fleetlayer_plane::support::{Ask, Cert, Read};

    const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
    const T: &str = DEFAULT_TENANT;

    fn ca() -> Key {
        Key::from_seed(&[1; 32])
    }

    /// Every test shares these settings (they're the process's): windows on, the CA above proposed, one key revoked.
    fn settings_on() {
        configure(Settings {
            windows: true,
            ca: Some(fleetlayer_plane::public_b64(&ca().public())),
            revoked: vec![fs::fingerprint(&Key::from_seed(&[9; 32]).public())],
            relay_token_hash: Some(crate::db::hash("relay")),
            file: None,
        });
    }

    async fn app() -> Arc<App> {
        settings_on();
        let db = crate::db::open_memory().await.unwrap();
        Arc::new(App {
            db,
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    async fn approve(app: &App, id: &str) {
        crate::approvals::decide(&app.db, T, id, true, None, "person:owner").await.unwrap().unwrap();
    }

    fn asking(staff: &Key, minutes: i64, not_after: i64, nonce: &str) -> Asking {
        let now = now_ms() / 1000;
        let cert = Cert {
            staff: "6f1c2d3e-5a4b-4c3d-8e2f-1a2b3c4d5e6f".into(),
            staff_name: "Sam Lee".into(),
            agent: false,
            key: fleetlayer_plane::public_b64(&staff.public()),
            issued_at: now - 60,
            not_after,
        };
        let ask = Ask {
            plane_id: PLANE.into(),
            cell: "acme".into(),
            nonce: nonce.into(),
            ticket: "sc-1".into(),
            reason: "the owner asked why a node won't link".into(),
            minutes,
            at: now,
        };
        Asking { certificate: fs::certify(&ca(), &cert), ask: fs::sign_ask(staff, &ask) }
    }

    fn week() -> i64 {
        now_ms() / 1000 + 7 * 86_400
    }

    /// Pin the CA as an owner would: the first ask files its approval; approving it pins it.
    async fn pinned(app: &App) {
        let staff = Key::from_seed(&[2; 32]);
        let r = ask(app, T, PLANE, &asking(&staff, 30, week(), "pin-nonce-00000000000"), now_ms()).await.unwrap_err();
        assert!(r.error.contains("waiting for an owner's device"), "{r:?}");
        approve(app, &ca_request(app).await).await;
    }

    /// The newest request to trust the CA.
    async fn ca_request(app: &App) -> String {
        sqlx::query_scalar("SELECT id FROM approvals WHERE verb = 'trust' ORDER BY created_at DESC, rowid DESC LIMIT 1")
            .fetch_one(&app.db)
            .await
            .unwrap()
    }

    fn read_sig(staff: &Key, window: &str, path: &str, nonce: &str) -> String {
        use base64::Engine;
        let r = Read {
            plane_id: PLANE.into(),
            window: window.into(),
            nonce: nonce.into(),
            at: now_ms() / 1000,
            method: "GET".into(),
            path: path.into(),
            body_sha256: fs::body_sha256(b""),
        };
        let s = fs::sign_read(staff, &r);
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&s).unwrap())
    }

    #[tokio::test]
    async fn the_ca_counts_only_once_an_owner_approved_it() {
        let app = app().await;
        let staff = Key::from_seed(&[2; 32]);
        // The settings alone don't make a CA trusted: the first ask files its approval and is refused.
        let r = ask(&app, T, PLANE, &asking(&staff, 30, week(), "a-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
        let id = ca_request(&app).await;
        let st: String =
            sqlx::query_scalar("SELECT status FROM approvals WHERE id = ?").bind(&id).fetch_one(&app.db).await.unwrap();
        assert_eq!(st, "pending");
        // Only a device approves it, never a token.
        assert!(approval_refusal("trust", &ca_target("k"), true, false).is_some());
        assert!(approval_refusal("trust", &ca_target("k"), true, true).is_none());
        assert!(approval_refusal("trust", &ca_target("k"), false, false).is_none(), "anyone may refuse");
        approve(&app, &id).await;
        let w = ask(&app, T, PLANE, &asking(&staff, 30, week(), "b-nonce-0000000000000"), now_ms()).await.unwrap();
        assert_eq!(w.state, WState::Waiting);
    }

    #[tokio::test]
    async fn a_window_opens_on_an_owners_approval_for_the_minutes_asked_and_never_past_the_certificate() {
        let app = app().await;
        pinned(&app).await;
        let staff = Key::from_seed(&[2; 32]);
        let w = ask(&app, T, PLANE, &asking(&staff, 30, week(), "c-nonce-0000000000000"), now_ms()).await.unwrap();
        assert!(w.id.starts_with("sw_") && w.id.len() == 29, "{}", w.id);
        assert_eq!(w.decides.as_deref(), Some(NOBODY_DECIDES), "no owner has a device in this test");
        // The approval it filed is strong, from the staff member's reserved name, with Fleetlayer's detail and the
        // reason kept apart as their words.
        let (subject, verb, target_, strong, detail, words): (String, String, String, i64, String, String) =
            sqlx::query_as("SELECT subject, verb, target, strong, detail, agent_detail FROM approvals WHERE id = ?")
                .bind(&w.id)
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(
            (subject.as_str(), verb.as_str(), strong),
            ("support:6f1c2d3e-5a4b-4c3d-8e2f-1a2b3c4d5e6f", "open", 1)
        );
        assert_eq!(target_, target(&w.id));
        assert!(fleetlayer_protocol::ext::reserved_name(&subject));
        let detail: Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["key_fingerprint"], fs::fingerprint(&staff.public()));
        assert_eq!(detail["window"], w.id.as_str());
        assert_eq!(words, "the owner asked why a node won't link");
        // Strong from the start: the operator's `approvals approve` refuses it, as post_approval refuses any token.
        let operator = crate::approvals::operator_refusal(&app.db, T, &w.id).await.unwrap();
        assert!(operator.is_some_and(|why| why.contains("Touch ID or Face ID")));
        approve(&app, &w.id).await;
        let r = get_row(&app.db, T, &w.id).await.unwrap().unwrap();
        let now = now_ms();
        assert_eq!(r.state(now), WState::Open);
        let open = r.window(now, None);
        assert!(open.opened_at.is_some() && open.decided_at == open.opened_at);
        assert_eq!(r.ends().unwrap() - r.decided_at.unwrap(), 30 * 60_000);
        assert_eq!(r.state(now + 31 * 60_000), WState::Expired);
        // A certificate that runs out first ends the window then.
        let short = Stored { cert_not_after: r.decided_at.unwrap() / 1000 + 600, ..r.clone() };
        assert_eq!(short.state(now + 11 * 60_000), WState::Expired);
    }

    #[tokio::test]
    async fn one_window_at_a_time_and_an_ask_counts_once() {
        let app = app().await;
        pinned(&app).await;
        let staff = Key::from_seed(&[2; 32]);
        let first = asking(&staff, 30, week(), "d-nonce-0000000000000");
        let w = ask(&app, T, PLANE, &first, now_ms()).await.unwrap();
        let busy =
            ask(&app, T, PLANE, &asking(&staff, 30, week(), "e-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert_eq!(busy.status, StatusCode::CONFLICT);
        assert_eq!(busy.window.unwrap().id, w.id);
        close(&app, T, &w.id, ClosedBy::Unsigned, "the cell provisioner", now_ms()).await.unwrap();
        let again = ask(&app, T, PLANE, &first, now_ms()).await.unwrap_err();
        assert!(again.error.contains("made already"), "{again:?}");
        // A later window isn't opened by approving an earlier one.
        let second = ask(&app, T, PLANE, &asking(&staff, 30, week(), "f-nonce-0000000000000"), now_ms()).await.unwrap();
        let _ = crate::approvals::decide(&app.db, T, &w.id, true, None, "person:owner").await;
        let r = get_row(&app.db, T, &w.id).await.unwrap().unwrap();
        assert_eq!(r.state(now_ms()), WState::Closed, "a closed window stays closed");
        assert_eq!(get_row(&app.db, T, &second.id).await.unwrap().unwrap().state(now_ms()), WState::Waiting);
    }

    #[tokio::test]
    async fn a_revoked_key_or_a_bad_ask_is_refused() {
        let app = app().await;
        pinned(&app).await;
        let revoked_key = Key::from_seed(&[9; 32]);
        let r = ask(&app, T, PLANE, &asking(&revoked_key, 30, week(), "g-nonce-0000000000000"), now_ms())
            .await
            .unwrap_err();
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        let staff = Key::from_seed(&[2; 32]);
        let other_plane = ask(
            &app,
            T,
            "fp_zzzzzzzzzzzzzzzzzzzzzzzzzz",
            &asking(&staff, 30, week(), "h-nonce-0000000000000"),
            now_ms(),
        )
        .await
        .unwrap_err();
        assert_eq!(other_plane.status, StatusCode::BAD_REQUEST);
        let mut forged = asking(&staff, 30, week(), "i-nonce-0000000000000");
        forged.certificate = fs::certify(
            &Key::from_seed(&[7; 32]),
            &serde_json::from_value(forged.certificate.payload.clone()).unwrap(),
        );
        assert_eq!(ask(&app, T, PLANE, &forged, now_ms()).await.unwrap_err().status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_signed_read_counts_once_in_its_own_open_window() {
        let app = app().await;
        pinned(&app).await;
        let staff = Key::from_seed(&[2; 32]);
        let w = ask(&app, T, PLANE, &asking(&staff, 30, week(), "j-nonce-0000000000000"), now_ms()).await.unwrap();
        let path = "/v1/support/read/nodes";
        let sig = read_sig(&staff, &w.id, path, "read-nonce-1111111111");
        // Not open yet.
        let waiting = check_signed(&app, T, PLANE, &sig, ("GET", path, b""), true, now_ms()).await.unwrap_err();
        assert!(waiting.error.contains("isn't open"), "{waiting:?}");
        approve(&app, &w.id).await;
        let sig = read_sig(&staff, &w.id, path, "read-nonce-2222222222");
        assert!(check_signed(&app, T, PLANE, &sig, ("GET", path, b""), true, now_ms()).await.is_ok());
        let replay = check_signed(&app, T, PLANE, &sig, ("GET", path, b""), true, now_ms()).await.unwrap_err();
        assert!(replay.error.contains("used already"));
        // Signed for another path, or by another key: refused.
        let other = read_sig(&staff, &w.id, "/v1/support/read/people", "read-nonce-3333333333");
        assert!(check_signed(&app, T, PLANE, &other, ("GET", path, b""), true, now_ms()).await.is_err());
        let stranger = read_sig(&Key::from_seed(&[5; 32]), &w.id, path, "read-nonce-4444444444");
        assert!(check_signed(&app, T, PLANE, &stranger, ("GET", path, b""), true, now_ms()).await.is_err());
        // Closed by an owner: no more reads.
        let closed = close(&app, T, &w.id, ClosedBy::Owner, "person:owner", now_ms()).await.unwrap();
        assert_eq!((closed.state, closed.closed_by), (WState::Closed, Some(ClosedBy::Owner)));
        let after = read_sig(&staff, &w.id, path, "read-nonce-5555555555");
        assert!(check_signed(&app, T, PLANE, &after, ("GET", path, b""), true, now_ms()).await.is_err());
    }

    #[tokio::test]
    async fn reads_show_metadata_only() {
        let app = app().await;
        crate::db::enrol(&app.db, T, "build").await.unwrap();
        let nodes = read(&app.db, T, "nodes").await.unwrap();
        assert_eq!(nodes[0]["name"], "build");
        let keys: Vec<&String> = nodes[0].as_object().unwrap().keys().collect();
        assert!(!keys.iter().any(|k| k.contains("token") || k.contains("key")), "{keys:?}");
        for what in READS {
            assert!(read(&app.db, T, what).await.is_ok(), "{what}");
        }
        assert!(read(&app.db, T, "tokens").await.is_err());
    }

    #[tokio::test]
    async fn a_refused_ca_is_asked_about_again_only_after_a_day() {
        let app = app().await;
        let staff = Key::from_seed(&[2; 32]);
        let r = ask(&app, T, PLANE, &asking(&staff, 30, week(), "k-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert!(r.error.contains("waiting"), "{r:?}");
        let first = ca_request(&app).await;
        crate::approvals::decide(&app.db, T, &first, false, None, "person:owner").await.unwrap().unwrap();
        let r = ask(&app, T, PLANE, &asking(&staff, 30, week(), "l-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert!(r.error.contains("refused"), "{r:?}");
        assert_eq!(ca_request(&app).await, first, "no new prompt within the day");
        sqlx::query("UPDATE approvals SET decided_at = decided_at - ?, created_at = created_at - ? WHERE id = ?")
            .bind(CA_ASK_AGAIN_MS + 1)
            .bind(CA_ASK_AGAIN_MS + 1)
            .bind(&first)
            .execute(&app.db)
            .await
            .unwrap();
        let r = ask(&app, T, PLANE, &asking(&staff, 30, week(), "m-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert!(r.error.contains("waiting"), "{r:?}");
        let second = ca_request(&app).await;
        assert_ne!(second, first);
        // A request is found by the key it's for: one for another target never pins this CA.
        sqlx::query("UPDATE approvals SET target = 'support-ca:another' WHERE id = ?")
            .bind(&second)
            .execute(&app.db)
            .await
            .unwrap();
        approve(&app, &second).await;
        let r = ask(&app, T, PLANE, &asking(&staff, 30, week(), "n-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert!(r.error.contains("waiting"), "{r:?}");
        assert_ne!(ca_request(&app).await, second);
    }

    #[tokio::test]
    async fn pinning_a_ca_supersedes_every_other_cas_approval() {
        let app = app().await;
        // An earlier CA's approval, approved before this one was pinned.
        crate::approvals::file_strong(
            &app,
            T,
            "sca_old",
            "support",
            "trust",
            &ca_target("A"),
            crate::policy::ONCE,
            "{}",
            None,
        )
        .await
        .unwrap();
        approve(&app, "sca_old").await;
        pinned(&app).await;
        let staff = Key::from_seed(&[2; 32]);
        ask(&app, T, PLANE, &asking(&staff, 30, week(), "t-nonce-0000000000000"), now_ms()).await.unwrap();
        let (st, by): (String, String) =
            sqlx::query_as("SELECT status, decided_by FROM approvals WHERE id = 'sca_old'")
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!((st.as_str(), by.as_str()), ("denied", SUPERSEDED), "going back to it needs a new approval");
    }

    #[tokio::test]
    async fn the_busy_answer_shows_only_the_askers_own_window_and_closing_withdraws_the_prompt() {
        let app = app().await;
        pinned(&app).await;
        let staff = Key::from_seed(&[2; 32]);
        let w = ask(&app, T, PLANE, &asking(&staff, 30, week(), "o-nonce-0000000000000"), now_ms()).await.unwrap();
        let other = Key::from_seed(&[3; 32]);
        let busy =
            ask(&app, T, PLANE, &asking(&other, 30, week(), "p-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert_eq!(busy.status, StatusCode::CONFLICT);
        assert!(busy.window.is_none(), "another staff member's ticket and reason stay hidden");
        close(&app, T, &w.id, ClosedBy::Staff, "support:sam", now_ms()).await.unwrap();
        let st: String = sqlx::query_scalar("SELECT status FROM approvals WHERE id = ?")
            .bind(&w.id)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(st, "denied", "a window closed while waiting comes off the owners' phones");
        let after = get_row(&app.db, T, &w.id).await.unwrap().unwrap().window(now_ms(), None);
        assert_eq!((after.state, after.decided_at), (WState::Closed, None));
    }

    #[tokio::test]
    async fn a_staff_key_asks_at_most_six_times_a_day() {
        let app = app().await;
        pinned(&app).await;
        let staff = Key::from_seed(&[4; 32]);
        for i in 0..ASKS_PER_DAY {
            let w =
                ask(&app, T, PLANE, &asking(&staff, 30, week(), &format!("q-nonce-{i:013}")), now_ms()).await.unwrap();
            close(&app, T, &w.id, ClosedBy::Unsigned, "the cell provisioner", now_ms()).await.unwrap();
        }
        let r = ask(&app, T, PLANE, &asking(&staff, 30, week(), "r-nonce-0000000000000"), now_ms()).await.unwrap_err();
        assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn a_status_check_stops_with_the_certificate_and_a_revocation_in_any_form_counts() {
        let app = app().await;
        pinned(&app).await;
        let staff = Key::from_seed(&[6; 32]);
        let soon = now_ms() / 1000 + 2;
        let w = ask(&app, T, PLANE, &asking(&staff, 30, soon, "s-nonce-0000000000000"), now_ms()).await.unwrap();
        let path = format!("/v1/support/windows/{}", w.id);
        let sig = read_sig(&staff, &w.id, &path, "read-nonce-6666666666");
        let late = check_signed(&app, T, PLANE, &sig, ("GET", &path, b""), false, now_ms() + 5_000).await.unwrap_err();
        assert!(late.error.contains("certificate"), "{late:?}");
        // The settings name the revoked key with no spaces, in capitals: still the same key.
        let fp = fs::fingerprint(&Key::from_seed(&[9; 32]).public()).replace(' ', "").to_uppercase();
        assert_eq!(fs::normal_fingerprint(&fp), Some(fs::fingerprint(&Key::from_seed(&[9; 32]).public())));
        assert!(revoked(&app.db, &fp).await.unwrap());
        assert!(revoked(&app.db, "SHA256:nonsense").await.unwrap(), "a fingerprint that isn't one never passes");
        assert!(checked(true, None, &["SHA256:abc".into()], None).is_err());
        assert!(only_get(&axum::http::Method::HEAD).is_err() && only_get(&axum::http::Method::GET).is_ok());
        // The file the provisioner writes.
        let f = parse_file(&format!(
            r#"{{"windows":true,"ca":"{}","revoked":["{fp}"],"relay_token_hash":"{}"}}"#,
            fleetlayer_plane::public_b64(&ca().public()),
            "AB".repeat(32)
        ))
        .unwrap();
        assert_eq!(f.relay_token_hash, Some("ab".repeat(32)));
        assert!(parse_file(r#"{"windows":true,"admin":true}"#).is_err(), "nothing else in it");
    }

    #[test]
    fn the_staff_name_is_reserved_and_only_devices_approve_a_window() {
        assert!(fleetlayer_protocol::ext::reserved_name("support:sam"));
        assert!(fleetlayer_protocol::ext::reserved_tab("Support:sam"));
        assert!(approval_refusal("open", &target("sw_x"), true, false).is_some());
        assert!(approval_refusal("open", &target("sw_x"), true, true).is_none());
        assert!(approval_refusal("open", "window:admin", true, false).is_none());
    }
}
