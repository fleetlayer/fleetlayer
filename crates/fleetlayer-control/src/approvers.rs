//! Approver keys: deciding a request with a device's own key, such as a Mac's Touch ID through the Fleetlayer Approve
//! app (`docs/approvals.md`).
//!
//! A key has two P-256 halves kept in the device's Secure Enclave. The **sign key** works only after a fingerprint and
//! signs one decision about one request: the canonical bytes of [`decision_bytes`], built from the request as the
//! control plane stored it (its ID, who asked, the verb, the target with its arguments' hash, a hash of the detail the
//! person was shown, the hold). A signature over anything else, another request, another hold, edited text, doesn't
//! verify. The **read key** needs no fingerprint and signs only reads of a request's details ([`read_bytes`]) and
//! refusals, which narrow what an agent may do.
//!
//! Neither key can be used by a program other than the signed app (its keychain access group), so an agent running as
//! the person can't make the device sign behind a prompt of its own. And the app shows what it fetched from here by
//! the request's ID, never text handed to it, so what the person reads is what they sign.
//!
//! A device enrols its key itself, over HTTPS with its own device token (`POST /v1/approver_keys`), never through a
//! node: every process of a node's Unix user could otherwise enrol a key of its own. That files an `enroll` request
//! on `approver:<handle>/<key>`, which only that person can approve, and only on the sign-in service's page: their
//! passkey on that very request, then an explicit "These match" once the page and the device show the same
//! fingerprints. No token, not even the admin token, approves an enrolment. A pending key that isn't approved within
//! 15 minutes lapses.

use base64::Engine;
use sqlx::Row;

use crate::App;
use crate::db::{Db, new_id, now_ms};

/// A key's prefix.
pub const PREFIX: &str = "apk_";
/// The most keys one person keeps (pending and active).
const MAX_KEYS: i64 = 10;
/// How long a key may wait for its person to approve it.
pub const PENDING_MS: i64 = 15 * 60_000;
/// How far a read's clock may be from ours.
const READ_SKEW_MS: i64 = 5 * 60_000;

/// The headers a device sends: its key's ID, the signature (base64 of ASN.1 DER), and for a read the time it signed
/// (milliseconds).
pub const KEY_HEADER: &str = "fleetlayer-approver-key";
pub const SIGNATURE_HEADER: &str = "fleetlayer-approver-signature";
pub const TIME_HEADER: &str = "fleetlayer-approver-time";

/// One approver key, as stored.
#[derive(Debug, Clone)]
pub struct Key {
    pub id: String,
    pub handle: String,
    /// The person's ID, once active.
    pub person: Option<String>,
    pub name: String,
    pub node: String,
    pub sign_key: Vec<u8>,
    pub read_key: Vec<u8>,
    pub status: String,
    pub request: String,
}

impl Key {
    /// As decisions are recorded: `person:<handle> (Touch ID key <name>)`.
    pub fn by(&self) -> String {
        format!("person:{} (approver key {}, {})", self.handle, self.name, self.id)
    }
}

/// A public key as sent: base64 of the uncompressed X9.63 point (65 bytes, starting 0x04), as Apple's
/// `SecKeyCopyExternalRepresentation` gives it.
pub fn parse_public(b64: &str) -> Result<Vec<u8>, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| "a public key is base64 of an uncompressed P-256 point".to_string())?;
    if bytes.len() != 65 || bytes[0] != 4 {
        return Err("a public key is an uncompressed P-256 point: 65 bytes, starting 0x04".into());
    }
    Ok(bytes)
}

/// A key's fingerprint for people to compare (`fleetlayer_secrets::workload::approver_fingerprint`, which the sign-in
/// service uses too): the first 32 hex digits (128 bits) of its SHA-256, in groups of four.
pub fn fingerprint(key: &[u8]) -> String {
    fleetlayer_secrets::workload::approver_fingerprint(key)
}

/// Whether `sig` (ASN.1 DER) is `key`'s ECDSA P-256 SHA-256 signature over `msg`.
pub fn verify(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, key).verify(msg, sig).is_ok()
}

/// One request as a device sees and signs it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: String,
    pub from: String,
    pub verb: String,
    pub to: String,
    pub detail: Option<String>,
    pub hold_ms: i64,
    pub created_at: i64,
    pub status: String,
    /// Who wrote `detail`: None for the agent that asked (its own words); `fleetlayer` when the control plane built it
    /// from what it stored (a proposal's diff and text). Apps title the detail by it. Not signed: it changes how the
    /// text is labelled, never what's approved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_by: Option<String>,
    /// For a sensitive tool's request (sc-9039): the tool's owner, who may approve it besides the tenant's admins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// For a sensitive tool's request: what the agent wrote (its tool call or reason), apart from `detail`, which
    /// Fleetlayer wrote. Outside data, shown as the agent's words; not signed (what's approved is in the signed fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_detail: Option<String>,
    /// Who decides it (sc-10116): `person:<handle>` or `team:<name>`; None for the tenant's admins. Not signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goes_to: Option<String>,
}

/// The bytes a device signs to decide `r` (v2, sc-8761). Every field on a line of its own, each a length and the
/// value, so no value can pass for another field; the detail by its SHA-256 (the app hashes the very text it showed);
/// bound to the fleet by the tenant and the sign-in service's issuer, which the device takes from its own pairing
/// record. None when a field has a line break, which a stored request never has (targets and subjects are checked on
/// the way in). One definition, shared with the sign-in service, which checks these signatures itself.
pub fn decision_bytes_v2(tenant: &str, issuer: Option<&str>, r: &Request, approve: bool) -> Option<Vec<u8>> {
    fleetlayer_secrets::workload::decision_bytes_v2(
        tenant,
        issuer,
        &r.id,
        approve,
        &r.from,
        &r.verb,
        &r.to,
        r.detail.as_deref(),
        r.hold_ms,
        r.created_at,
    )
}

/// The bytes a device signs to read request `id` at `at` (milliseconds).
pub fn read_bytes(key: &str, id: &str, at: i64) -> Vec<u8> {
    format!("fleetlayer approver read v1\nkey {key}\nrequest {id}\nat {at}\n").into_bytes()
}

fn row_key(r: &sqlx::sqlite::SqliteRow) -> Key {
    let b = |s: String| base64::engine::general_purpose::STANDARD.decode(s).unwrap_or_default();
    Key {
        id: r.get(0),
        handle: r.get(1),
        person: r.get(2),
        name: r.get(3),
        node: r.get(4),
        sign_key: b(r.get(5)),
        read_key: b(r.get(6)),
        status: r.get(7),
        request: r.get(8),
    }
}

pub async fn get(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<Key>> {
    let row = sqlx::query(
        "SELECT id, handle, person, name, node, sign_key, read_key, status, request FROM approver_keys
         WHERE tenant = ? AND id = ?",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.as_ref().map(row_key))
}

/// Every key of the tenant that isn't removed, oldest first: `{id, handle, name, node, status, signFingerprint,
/// readFingerprint, createdAt, lastUsedAt}`.
pub async fn list(db: &Db, tenant: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    let rows = sqlx::query(
        "SELECT id, handle, person, name, node, sign_key, read_key, status, request, created_at, last_used_at, usable_at
         FROM approver_keys WHERE tenant = ? AND status != 'removed' ORDER BY created_at",
    )
    .bind(tenant)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let k = row_key(r);
            serde_json::json!({"id": k.id, "handle": k.handle, "name": k.name, "node": k.node, "status": k.status,
                "request": k.request, "signFingerprint": fingerprint(&k.sign_key),
                "readFingerprint": fingerprint(&k.read_key), "createdAt": r.get::<i64, _>(9),
                "lastUsedAt": r.get::<Option<i64>, _>(10), "usableAt": r.get::<Option<i64>, _>(11)})
        })
        .collect())
}

/// What an enrolment answers.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Enrolled {
    pub id: String,
    pub request: String,
    pub sign_fingerprint: String,
    pub read_fingerprint: String,
    pub message: String,
}

/// A key's name: one line of 1 to 60 characters.
fn valid_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=60).contains(&n)
        && name.trim() == name
        && !name.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
}

/// Enrol a key for person `handle`, any member of the tenant, asked by `who` (`<tab>@<node>`): stored as pending, and a
/// request filed that only that person can approve.
pub async fn enroll(
    app: &App,
    tenant: &str,
    who: &str,
    node: &str,
    handle: &str,
    name: &str,
    sign_key: &str,
    read_key: &str,
    device: Option<&str>,
) -> Result<Enrolled, String> {
    let handle = handle.strip_prefix("person:").unwrap_or(handle);
    if crate::chain_approvals::on(&app.db).await.map_err(|e| e.to_string())? {
        return Err(
            "this control plane's approvals come from people's device chains: a device decides once it's on its \
                    person's chain (fleetlayer plane chain add-device, or the Fleetlayer app), with no approver key"
                .into(),
        );
    }
    if !valid_name(name) {
        return Err("a key's name is one line of 1 to 60 characters".into());
    }
    let sign = parse_public(sign_key)?;
    let read = parse_public(read_key)?;
    if sign == read {
        return Err("the sign key and the read key must be two different keys".into());
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(|e| e.to_string())?;
    let t = fleet.tenant(tenant).ok_or("no such tenant")?;
    // Anyone in the tenant enrols a key for themselves (sc-10502): it decides only what they may decide (the requests
    // that go to them, and an admin's), checked on every use by `stepup::person_may_decide`.
    if !t.people.contains_key(handle) {
        return Err(format!("person:{handle} isn't a member of the tenant"));
    }
    let id = format!("{PREFIX}{}", new_id());
    let target = format!("approver:{handle}/{id}");
    let b64 = |k: &[u8]| base64::engine::general_purpose::STANDARD.encode(k);
    let (sf, rf) = (fingerprint(&sign), fingerprint(&read));
    let detail = format!(
        "Enrol an approver key named {name:?}, from {node}, for person:{handle}. From then on it decides requests \
         as you, after a fingerprint or Face ID on that device. Its fingerprints: sign {sf}, read {rf}. Approve only \
         if you're setting up that device right now and it shows the same fingerprints."
    );
    // The limit in the same statement as the insert, so two at once can't both pass it.
    let request_id = format!("ap_{}", new_id());
    let added = sqlx::query(
        "INSERT INTO approver_keys (tenant, id, handle, name, node, sign_key, read_key, status, request, created_at, device)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?9, ?12
         WHERE (SELECT COUNT(*) FROM approver_keys WHERE tenant = ?1 AND handle = ?3
                AND (status = 'active' OR (status = 'pending' AND created_at > ?9 - ?11))) < ?10",
    )
    .bind(tenant)
    .bind(&id)
    .bind(handle)
    .bind(name)
    .bind(node)
    .bind(b64(&sign))
    .bind(b64(&read))
    .bind(&request_id)
    .bind(now_ms())
    .bind(MAX_KEYS)
    .bind(PENDING_MS)
    .bind(device)
    .execute(&app.db)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();
    if added != 1 {
        return Err(format!("person:{handle} already has {MAX_KEYS} approver keys: remove one first"));
    }
    // It goes to its own person, not the admins (sc-10502): only they approve it, so only they are asked, and a member,
    // who decides only what goes to her, can take its passkey step (`signin::post_stepup`) and vouch for it from her
    // first key.
    let to = format!("person:{handle}");
    let filed = crate::approvals::file_as(
        app,
        tenant,
        &request_id,
        who,
        "enroll",
        &target,
        crate::policy::ONCE,
        &detail,
        Some(&to),
    )
    .await
    .map_err(|e| e.to_string())?;
    let _ = filed;
    Ok(Enrolled {
        id: id.clone(),
        request: request_id.clone(),
        sign_fingerprint: sf.clone(),
        read_fingerprint: rf.clone(),
        message: format!(
            "Key {id} waits for person:{handle} to approve request {request_id} on the sign-in page, with their \
             passkey, within 15 minutes. Its fingerprints: sign {sf}, read {rf}."
        ),
    })
}

/// Whether a request enrols an approver key: the key's ID and handle from its target.
pub fn enrols(verb: &str, target: &str) -> Option<(String, String)> {
    if verb != "enroll" {
        return None;
    }
    let (handle, id) = target.strip_prefix("approver:")?.split_once('/')?;
    id.starts_with(PREFIX).then(|| (id.to_string(), handle.to_string()))
}

/// Tell the person's devices and the dashboard that a key became active (`access.approver`), so one they didn't add
/// can be removed. It approves at once: a person enrols a device to use it (Nathan, 3 Dec 2026: "if i enroll my
/// device, of course i'm going to need to use it to approve a deploy immediately"), so this event, and the email a
/// mail component sends from it, is what tells them about one they didn't add.
pub async fn announce_active(app: &App, tenant: &str, k: &Key, usable_at: i64) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "access.approver".into(),
        subject: Some(format!("person:{}", k.handle)),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("{}/active", k.id)),
        summary: format!(
            "A new approver key, {:?} from {}, now decides requests as person:{}. Not yours? Remove it now \
             (DELETE /v1/approver_keys/{}, the phone's Settings or the dashboard's Access page).",
            k.name, k.node, k.handle, k.id
        ),
        body: serde_json::json!({"id": k.id, "handle": k.handle, "name": k.name, "node": k.node, "usableAt": usable_at,
            "signFingerprint": fingerprint(&k.sign_key), "readFingerprint": fingerprint(&k.read_key)}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer access control").await;
    // The person's email: the one source of "a new approving device" mail (the sign-in service's approver_enrolled is
    // the step before it).
    crate::security::publish(
        app,
        tenant,
        "approver.activated",
        &k.handle,
        format!("A new approver key, {:?} from {}, now decides requests as person:{}", k.name, k.node, k.handle),
        serde_json::json!({"id": k.id, "device": k.name, "node": k.node, "usableAt": usable_at,
            "signFingerprint": fingerprint(&k.sign_key)}),
        Some(format!("{}/active", k.id)),
    )
    .await;
}

/// Whether `handle` has an active key other than `except`.
pub async fn has_active(db: &Db, tenant: &str, handle: &str, except: &str) -> anyhow::Result<bool> {
    let n: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM approver_keys WHERE tenant = ? AND handle = ? AND status = 'active' AND id != ?",
    )
    .bind(tenant)
    .bind(handle)
    .bind(except)
    .fetch_one(db)
    .await?;
    Ok(n > 0)
}

/// Where an enrolment stands after one of its two halves.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Active now; it decides from `usable_at` (milliseconds).
    Active { usable_at: i64 },
    /// Waiting for the other half: "match" (the passkey and These match) or "vouch" (an existing device's yes).
    Waiting(&'static str),
    /// Not pending any more, lapsed, or not for this request.
    Gone,
}

/// Record one half of key `id`'s enrolment (request `request`, person ID `person`): `matched` (the passkey and These
/// match on the sign-in page) or `vouched_by` (an active key of the same person signed yes). A person's first key is
/// active once matched; any later key needs both halves. Either decides at once.
pub async fn confirm(
    db: &Db,
    tenant: &str,
    id: &str,
    request: &str,
    person: &str,
    matched: bool,
    vouched_by: Option<&str>,
) -> anyhow::Result<Step> {
    let now = now_ms();
    let row = sqlx::query(
        "SELECT handle, status, request, created_at, matched_at, vouched_by FROM approver_keys WHERE tenant = ? AND id = ?",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok(Step::Gone) };
    let (handle, status, req, created): (String, String, String, i64) = (r.get(0), r.get(1), r.get(2), r.get(3));
    if status != "pending" || req != request || created <= now - PENDING_MS {
        return Ok(Step::Gone);
    }
    let matched_at: Option<i64> = if matched { Some(now) } else { r.get(4) };
    let vouched: Option<String> = vouched_by.map(str::to_string).or(r.get(5));
    sqlx::query("UPDATE approver_keys SET matched_at = ?, vouched_by = ? WHERE tenant = ? AND id = ?")
        .bind(matched_at)
        .bind(&vouched)
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await?;
    let first = !has_active(db, tenant, &handle, id).await?;
    let usable_at = match (matched_at.is_some(), vouched.is_some(), first) {
        (true, _, true) | (true, true, false) => now,
        (false, _, _) => return Ok(Step::Waiting("match")),
        (true, false, false) => return Ok(Step::Waiting("vouch")),
    };
    let done = sqlx::query(
        "UPDATE approver_keys SET status = 'active', person = ?, activated_at = ?, usable_at = ? WHERE tenant = ? AND id = ?
         AND request = ? AND status = 'pending'",
    )
    .bind(person)
    .bind(now)
    .bind(usable_at)
    .bind(tenant)
    .bind(id)
    .bind(request)
    .execute(db)
    .await?;
    Ok(if done.rows_affected() == 1 { Step::Active { usable_at } } else { Step::Gone })
}

/// For a request that enrols an approver key: whether nobody has anything left to decide, because its key isn't
/// waiting any more (confirmed, refused or removed) or lapsed. A request that enrols nothing: false.
pub async fn enrolment_over(db: &Db, tenant: &str, verb: &str, target: &str) -> anyhow::Result<bool> {
    let Some((id, _)) = enrols(verb, target) else { return Ok(false) };
    let row = sqlx::query("SELECT status, created_at FROM approver_keys WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(&id)
        .fetch_optional(db)
        .await?;
    Ok(row.is_none_or(|r| r.get::<String, _>(0) != "pending" || r.get::<i64, _>(1) <= now_ms() - PENDING_MS))
}

/// Refuses enrolment request `id` of `tenant` once its key `key` can't be enrolled any more (it lapsed, or was
/// removed), so it stops waiting on every device. Already decided: nothing happens.
pub async fn close(app: &App, tenant: &str, id: &str, key: &str) -> anyhow::Result<()> {
    let by = format!("the control plane (approver key {key} lapsed or was removed)");
    if let Some(d) = crate::approvals::decide(&app.db, tenant, id, false, None, &by).await? {
        crate::approvals::announce_decided(app, tenant, id, &d, false, &by).await;
    }
    Ok(())
}

/// Closes every enrolment request that has nothing left to decide. Lapsing happens with no call to the control plane,
/// so this runs every minute (`run`); the device list already leaves such requests out.
pub async fn close_over(app: &App) -> anyhow::Result<()> {
    let rows =
        sqlx::query("SELECT tenant, id, verb, target FROM approvals WHERE status = 'pending' AND verb = 'enroll'")
            .fetch_all(&app.db)
            .await?;
    for r in rows {
        let (tenant, id, verb, target): (String, String, String, String) = (r.get(0), r.get(1), r.get(2), r.get(3));
        if let Some((key, _)) = enrols(&verb, &target)
            && enrolment_over(&app.db, &tenant, &verb, &target).await?
        {
            close(app, &tenant, &id, &key).await?;
        }
    }
    Ok(())
}

const CLOSE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

pub async fn run(app: std::sync::Arc<App>) {
    loop {
        if let Err(e) = close_over(&app).await {
            tracing::warn!("closing lapsed approver enrolments: {e}");
        }
        tokio::time::sleep(CLOSE_EVERY).await;
    }
}

/// For `/healthz`: enrolment requests still open well after their key lapsed, which `run` should have closed.
pub async fn problems(db: &Db) -> Vec<String> {
    let stuck: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM approvals WHERE status = 'pending' AND verb = 'enroll' AND created_at <= ?",
    )
    .bind(now_ms() - PENDING_MS - 5 * 60_000)
    .fetch_one(db)
    .await
    .unwrap_or(0);
    if stuck == 0 {
        vec![]
    } else {
        vec![format!(
            "{stuck} approver enrolment request(s) still open 20 minutes after they were made: devices may list them"
        )]
    }
}

/// What the sign-in page shows of the key an enrolment request is for: `{id, handle, name, node, status,
/// signFingerprint, readFingerprint, lapsed}`, or None when the request doesn't enrol a key.
pub async fn enrolment_view(
    db: &Db,
    tenant: &str,
    verb: &str,
    target: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    let Some((id, _)) = enrols(verb, target) else { return Ok(None) };
    let row = sqlx::query("SELECT created_at FROM approver_keys WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(&id)
        .fetch_optional(db)
        .await?;
    let Some(k) = get(db, tenant, &id).await? else { return Ok(None) };
    let created: i64 = row.map(|r| r.get(0)).unwrap_or(0);
    Ok(Some(serde_json::json!({"id": k.id, "handle": k.handle, "name": k.name, "node": k.node, "status": k.status,
        "signFingerprint": fingerprint(&k.sign_key), "readFingerprint": fingerprint(&k.read_key),
        // The public key itself, which the sign-in service pins when the person confirms the fingerprints match, to
        // check this device's decisions itself.
        "signKey": base64::engine::general_purpose::STANDARD.encode(&k.sign_key),
        "readKey": base64::engine::general_purpose::STANDARD.encode(&k.read_key),
        "lapsed": k.status == "pending" && created <= now_ms() - PENDING_MS})))
}

/// Remove a key for good.
pub async fn remove(db: &Db, tenant: &str, id: &str) -> anyhow::Result<bool> {
    let done = sqlx::query(
        "UPDATE approver_keys SET status = 'removed', removed_at = ? WHERE tenant = ? AND id = ? AND status != 'removed'",
    )
    .bind(now_ms())
    .bind(tenant)
    .bind(id)
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

async fn touch(db: &Db, tenant: &str, id: &str) {
    let _ = sqlx::query("UPDATE approver_keys SET last_used_at = ? WHERE tenant = ? AND id = ?")
        .bind(now_ms())
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await;
}

/// One request as devices see it, or None.
pub async fn request(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<Request>> {
    let row = sqlx::query(
        "SELECT id, subject, verb, target, detail, hold_ms, created_at, status, detail_by, owner, agent_detail, goes_to
         FROM approvals WHERE tenant = ? AND id = ?",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| Request {
        id: r.get(0),
        from: r.get(1),
        verb: r.get(2),
        to: r.get(3),
        detail: r.get(4),
        hold_ms: r.get(5),
        created_at: r.get(6),
        status: r.get(7),
        detail_by: r.get(8),
        owner: r.get(9),
        agent_detail: r.get(10),
        goes_to: r.get(11),
    }))
}

/// An active key that the person behind it may still decide with: the key, the person's ID, and whether they decide as
/// an admin rather than as `owner`, a sensitive tool's owner the request names (sc-9039).
async fn active(
    app: &App,
    tenant: &str,
    id: &str,
    route: Option<&crate::stepup::Route>,
) -> Result<(Key, String, bool), String> {
    let k = get(&app.db, tenant, id).await.map_err(|e| e.to_string())?.ok_or(format!("no approver key {id}"))?;
    if k.status != "active" {
        // What a device shows while it waits: still pending, lapsed (start again), or removed (refused, or taken away).
        let created: i64 = sqlx::query_scalar("SELECT created_at FROM approver_keys WHERE tenant = ? AND id = ?")
            .bind(tenant)
            .bind(id)
            .fetch_one(&app.db)
            .await
            .map_err(|e| e.to_string())?;
        let state = match k.status.as_str() {
            "pending" if created <= now_ms() - PENDING_MS => "lapsed",
            s => s,
        };
        return Err(format!("approver key {id} is {state}"));
    }
    let person = k.person.clone().ok_or(format!("approver key {id} has no person"))?;
    let fleet = app.authz.fleet(&app.db).await.map_err(|e| e.to_string())?;
    let (pid, _, as_admin) = crate::stepup::person_may_decide(&fleet, tenant, &person, route)?;
    Ok((k, pid, as_admin))
}

fn header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty())
}

fn signature(headers: &axum::http::HeaderMap) -> Result<Vec<u8>, String> {
    let s = header(headers, SIGNATURE_HEADER).ok_or(format!("a device signs with {SIGNATURE_HEADER}"))?;
    base64::engine::general_purpose::STANDARD.decode(s).map_err(|_| "the signature isn't base64".into())
}

/// Whether the request names an approver key at all.
pub fn presented(headers: &axum::http::HeaderMap) -> bool {
    header(headers, KEY_HEADER).is_some()
}

/// A read of request `id`, signed with an active key's read key: the key.
pub async fn check_read(app: &App, tenant: &str, headers: &axum::http::HeaderMap, id: &str) -> Result<Key, String> {
    let key_id = header(headers, KEY_HEADER).ok_or("no approver key")?;
    let at: i64 = header(headers, TIME_HEADER)
        .and_then(|t| t.parse().ok())
        .ok_or(format!("a read names when it was signed in {TIME_HEADER} (milliseconds)"))?;
    if (now_ms() - at).abs() > READ_SKEW_MS {
        return Err("the read was signed more than five minutes from now: check the device's clock".into());
    }
    // One request: only whoever decides it reads it with their key. The list: any member's key, and it shows them
    // only what's theirs to decide (sc-10116).
    let route = if id == "*" {
        None
    } else {
        Some(crate::stepup::route_of_request(&app.db, tenant, id).await.map_err(|e| e.to_string())?)
    };
    let k = match active(app, tenant, key_id, route.as_ref()).await {
        Ok((k, _, _)) => k,
        // A person also reads their own agent's request that goes to someone else, as from their device.
        Err(e) if route.is_some() => {
            let (k, _, _) = active(app, tenant, key_id, None).await?;
            let from: Option<String> = sqlx::query_scalar("SELECT subject FROM approvals WHERE tenant = ? AND id = ?")
                .bind(tenant)
                .bind(id)
                .fetch_optional(&app.db)
                .await
                .map_err(|e| e.to_string())?;
            let fleet = app.authz.fleet(&app.db).await.map_err(|e| e.to_string())?;
            let handle = k.person.as_deref().and_then(|p| fleet.tenant(tenant)?.handles.get(p).cloned());
            let theirs = match (handle, from.filter(|f| !f.is_empty())) {
                (Some(h), Some(f)) => crate::approvals::theirs(app, tenant, &format!("person:{h}"), &f).await,
                _ => false,
            };
            if !theirs {
                return Err(e);
            }
            k
        }
        Err(e) => return Err(e),
    };
    if !verify(&k.read_key, &read_bytes(key_id, id, at), &signature(headers)?) {
        return Err(format!("approver key {key_id}'s signature doesn't verify"));
    }
    touch(&app.db, tenant, key_id).await;
    Ok(k)
}

/// A decision about request `r`, signed by an active key: the key, its person's ID and whether they decide as an admin
/// rather than as the sensitive tool's owner `r` names. Approving needs the sign key (a fingerprint); refusing takes
/// either.
pub async fn check_decision(
    app: &App,
    tenant: &str,
    headers: &axum::http::HeaderMap,
    r: &Request,
    approve: bool,
) -> Result<(Key, String, bool), String> {
    let key_id = header(headers, KEY_HEADER).ok_or("no approver key")?;
    let route = crate::stepup::Route { owner: r.owner.clone(), goes_to: r.goes_to.clone() };
    let (k, pid, as_admin) = active(app, tenant, key_id, Some(&route)).await?;
    // Bound to the fleet: this tenant, this install's sign-in issuer.
    let issuer = crate::api::signin_issuer();
    let msg = decision_bytes_v2(tenant, issuer.as_deref(), r, approve).ok_or("this request can't be signed")?;
    let sig = signature(headers)?;
    let ok = verify(&k.sign_key, &msg, &sig) || (!approve && verify(&k.read_key, &msg, &sig));
    if !ok {
        return Err(format!(
            "approver key {key_id}'s signature doesn't match request {} as it stands: it was signed for another \
             request, decision or hold",
            r.id
        ));
    }
    touch(&app.db, tenant, key_id).await;
    Ok((k, pid, as_admin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    fn req() -> Request {
        Request {
            id: "ap_1".into(),
            from: "infra@agents".into(),
            verb: "call".into(),
            to: "tool:1password/reveal/ab12@secrets#ff".into(),
            detail: Some("{\"why\":\"apply\"}".into()),
            hold_ms: 0,
            created_at: 1_700_000_000_000,
            status: "pending".into(),
            detail_by: None,
            owner: None,
            goes_to: None,
            agent_detail: None,
        }
    }

    #[test]
    fn decision_bytes_cover_every_field() {
        let base = decision_bytes_v2("default", None, &req(), true).unwrap();
        let text = String::from_utf8(base.clone()).unwrap();
        assert!(
            text.starts_with(
                "fleetlayer approval decision v2\nid 4:ap_1\ntenant 7:default\nissuer 1:-\ndecision 7:approve\n"
            ),
            "{text}"
        );
        assert_ne!(base, decision_bytes_v2("default", None, &req(), false).unwrap(), "the decision");
        for change in [
            |r: &mut Request| r.id = "ap_2".into(),
            |r: &mut Request| r.from = "other@agents".into(),
            |r: &mut Request| r.verb = "run".into(),
            |r: &mut Request| r.to = "tool:1password/reveal/ab12@secrets#fe".into(),
            |r: &mut Request| r.detail = Some("{\"why\":\"apply!\"}".into()),
            |r: &mut Request| r.detail = None,
            |r: &mut Request| r.hold_ms = 600_000,
            |r: &mut Request| r.created_at += 1,
        ] {
            let mut r = req();
            change(&mut r);
            assert_ne!(base, decision_bytes_v2("default", None, &r, true).unwrap());
        }
        let mut r = req();
        r.from = "a\nb".into();
        assert!(decision_bytes_v2("default", None, &r, true).is_none(), "no line breaks");
    }

    /// The vector the Swift apps test against byte for byte (FleetlayerCore): change it only with them.
    #[test]
    fn canonical_bytes_match_the_shared_test_vector() {
        let r = Request {
            id: "ap_test1".into(),
            from: "infra é@mac".into(),
            verb: "call".into(),
            to: "tool:1password/reveal/abc@secrets#def".into(),
            detail: Some("{\"why\":\"déploy the infra\"}".into()),
            hold_ms: 0,
            created_at: 1_796_000_000_000,
            status: "pending".into(),
            detail_by: None,
            owner: None,
            goes_to: None,
            agent_detail: None,
        };
        // v2 (sc-8761), the same request in tenant `default` of an install whose sign-in service is
        // https://signin.example.com: the vector the phone and Mac apps check too (ApprovalTests, VectorTests).
        let v2 = decision_bytes_v2("default", Some("https://signin.example.com/"), &r, true).unwrap();
        assert_eq!(
            String::from_utf8(v2.clone()).unwrap(),
            "fleetlayer approval decision v2\nid 8:ap_test1\ntenant 7:default\nissuer 26:https://signin.example.com\n\
             decision 7:approve\nfrom 12:infra é@mac\nverb 4:call\nto 37:tool:1password/reveal/abc@secrets#def\n\
             detail-sha256 64:e43d6f66cc5796f4581b5c9b7ee754f17fa715ff0bee2f5d1e9ca1bdfe9364f3\nhold-ms 1:0\n\
             created-at 13:1796000000000\n"
        );
        assert_eq!(
            hex::encode(sha2::Sha256::digest(&v2)),
            "db7f50feaf9ac49cfae745dca5fa63e92ea8bbd19ca42caaa7843a8c13018f25"
        );
        let none = decision_bytes_v2("default", None, &r, true).unwrap();
        assert!(String::from_utf8(none).unwrap().contains("\nissuer 1:-\n"), "no sign-in service: -");
        assert_ne!(v2, decision_bytes_v2("other", Some("https://signin.example.com"), &r, true).unwrap(), "the tenant");
        assert_ne!(
            v2,
            decision_bytes_v2("default", Some("https://other.example.com"), &r, true).unwrap(),
            "the issuer"
        );
        assert_eq!(
            hex::encode(sha2::Sha256::digest(read_bytes("apk_k1", "ap_test1", 1_796_000_000_123))),
            "d8df2416541c80f35095904e40ac8981e8b12e1a6173ce23ffd26694008b0736"
        );
    }

    #[test]
    fn signatures_verify_only_for_their_key_and_bytes() {
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap();
        let public = pair.public_key().as_ref().to_vec();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&public);
        assert_eq!(parse_public(&b64).unwrap(), public);
        assert!(parse_public("AAAA").is_err());
        let msg = decision_bytes_v2("default", None, &req(), true).unwrap();
        let sig = pair.sign(&rng, &msg).unwrap();
        assert!(verify(&public, &msg, sig.as_ref()));
        assert!(!verify(&public, &decision_bytes_v2("default", None, &req(), false).unwrap(), sig.as_ref()));
        assert_eq!(fingerprint(&public).len(), 39);
    }

    #[test]
    fn enrolment_targets_and_who_may_approve_them() {
        assert_eq!(enrols("enroll", "approver:nathan/apk_x"), Some(("apk_x".into(), "nathan".into())));
        assert_eq!(enrols("enroll", "approver:nathan/x"), None);
        assert_eq!(enrols("call", "approver:nathan/apk_x"), None);
        assert!(valid_name("MacBook Touch ID") && !valid_name("") && !valid_name(" x") && !valid_name("a\nb"));
    }

    /// A member who isn't an admin enrols a key for herself (sc-10502): once she confirms it, it decides the requests
    /// that go to her, and still not the ones that go to the tenant's admins.
    #[tokio::test]
    async fn a_member_enrols_a_key_that_decides_only_her_own_requests() {
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        use std::sync::Arc;
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: crate::revocation::AdminToken::fixed(None),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let db = &app.db;
        let i = crate::people::NewInvite { handle: "kim", role: "member", teams: &[], person: None };
        let code = crate::people::invite(db, crate::db::DEFAULT_TENANT, i, "admin").await.unwrap();
        let kim = crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: "Kim" })
            .await
            .unwrap()
            .person;
        let rng = SystemRandom::new();
        let pair = || {
            let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap()
        };
        let (sign, read) = (pair(), pair());
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let t = crate::db::DEFAULT_TENANT;
        let (sk, rk) = (b64(sign.public_key().as_ref()), b64(read.public_key().as_ref()));
        let e = enroll(&app, t, "person:kim", "device phone", "kim", "Kim's phone", &sk, &rk, None).await.unwrap();
        assert!(
            enroll(&app, t, "person:ana", "device phone", "ana", "Phone", &sk, &rk, None).await.is_err(),
            "not a member"
        );
        assert!(matches!(confirm(db, t, &e.id, &e.request, &kim, true, None).await.unwrap(), Step::Active { .. }));
        for (id, goes_to) in [("ap_hers", Some("person:kim")), ("ap_admins", None)] {
            sqlx::query(
                "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at, goes_to)
                 VALUES ('default', ?, 'build@laptop', 'call', 'tool:deploy@laptop', 'pending', 0, ?, ?)",
            )
            .bind(id)
            .bind(now_ms())
            .bind(goes_to)
            .execute(db)
            .await
            .unwrap();
        }
        let issuer = crate::api::signin_issuer();
        let decide = async |id: &str| {
            let r = request(db, t, id).await.unwrap().unwrap();
            let msg = decision_bytes_v2(t, issuer.as_deref(), &r, true).unwrap();
            let mut h = axum::http::HeaderMap::new();
            h.insert(KEY_HEADER, e.id.parse().unwrap());
            h.insert(SIGNATURE_HEADER, b64(sign.sign(&rng, &msg).unwrap().as_ref()).parse().unwrap());
            check_decision(&app, t, &h, &r, true).await
        };
        let (_, pid, as_admin) = decide("ap_hers").await.unwrap();
        assert_eq!((pid.as_str(), as_admin), (kim.as_str(), false));
        assert!(decide("ap_admins").await.unwrap_err().contains("isn't one of the tenant's admins"));
    }
}
