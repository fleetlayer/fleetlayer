//! Device chains (`docs/device-chains.md`, `fleetlayer_plane::chain`): this control plane stores each person's chain
//! and serves it, and signs a device in with a key on its chain. It takes a link only when it extends the chain it has,
//! signed as the rules require, so it can't add a device, a node or a login key itself; the most it can do is refuse a
//! link or withhold the chain.
//!
//! - **Links** come in at `POST /v1/chains`, need no token (the signature decides) and are written in one transaction
//!   with the chain's checked state, its live keys (`chain_keys`) and the removal of the devices (and the approver
//!   keys they enrolled) that a key leaving the chain had earned, so a revoke and its effects commit together. A link
//!   is checked against the stored state, never by replaying the chain.
//! - **Signing in** (`POST /v1/chains/challenge`, `/v1/chains/verify`), as browser keys do: a single-use challenge for
//!   one key, signed with it, answered with a device token for the chain's person. Challenges are stateless (an expiry,
//!   a nonce and a MAC under a key this process made), so asking for one stores nothing and can't push anyone else's
//!   out; a used one is recorded until it expires. The token works only while its key is live on the chain, checked at
//!   every use ([`crate::devices::of`]), so revoking or rotating the key ends it at once.
//! - **An attestation** beside a link (`fleetlayer_plane::attestation`) is kept only when every certificate it
//!   carries is valid at this plane's clock as well as at the link's own time, which the signer chose: one that isn't
//!   is dropped before the link is stored, so its device replays as unconfirmed everywhere. The link itself is taken
//!   either way.
//! - **An admin's link** must name the root's latest version here. The chain format accepts older ones (a verifier
//!   can't know which version was latest when the link was signed); an honest plane can.
//! - Off unless `device_chains: true` in control.yaml.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_plane::chain::{self, By, Link, Op, Owner};
use fleetlayer_plane::root;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::Row;

use crate::App;
use crate::db::{DEFAULT_TENANT, Db, now_ms};

type Refusal = (StatusCode, String);

/// A link's largest JSON body: room for a platform attestation beside it (an App Attest object, or an Android
/// certificate chain).
pub const MAX_BODY: usize = 64 * 1024;
/// How long a sign-in challenge may be used for.
pub const CHALLENGE_MS: i64 = 60_000;
/// Root versions as stored were checked against the clock when taken; reading them mustn't depend on it again.
const STORED: i64 = i64::MAX / 2;

static ON: AtomicBool = AtomicBool::new(false);

/// `device_chains` in control.yaml, once at start.
pub fn configure(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

pub(crate) fn refuse(code: StatusCode, why: impl Into<String>) -> Refusal {
    (code, why.into())
}

pub(crate) fn off() -> Result<(), Refusal> {
    if on() { Ok(()) } else { Err(refuse(StatusCode::NOT_FOUND, "device chains are off on this control plane")) }
}

pub(crate) fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn owner_key(o: &Owner) -> String {
    match o {
        Owner::Person { id } => format!("person:{id}"),
        Owner::Plane {} => "plane".into(),
    }
}

/// The plane root's states, one per version, as stored.
pub async fn roots<'e, E: sqlx::SqliteExecutor<'e>>(db: E) -> Result<Vec<root::State>, Refusal> {
    let versions = crate::plane_root::chain(db).await.map_err(internal)?;
    if versions.is_empty() {
        return Err(refuse(
            StatusCode::CONFLICT,
            "this control plane has no fleet key yet: device chains start from it",
        ));
    }
    chain::root_states(&versions, None, STORED).map_err(internal)
}

/// A chain's links, in order.
pub async fn links<'e, E: sqlx::SqliteExecutor<'e>>(db: E, id: &str) -> Result<Vec<Link>, Refusal> {
    let rows = sqlx::query("SELECT body FROM device_chains WHERE chain = ? ORDER BY seq")
        .bind(id)
        .fetch_all(db)
        .await
        .map_err(internal)?;
    rows.iter()
        .map(|r| serde_json::from_str(&r.get::<String, _>(0)).map_err(|e| internal(format!("a stored link: {e}"))))
        .collect()
}

/// Where a stored chain stands, as its latest link left it when taken; none when there's no such chain.
pub async fn state<'e, E: sqlx::SqliteExecutor<'e>>(db: E, id: &str) -> Result<Option<chain::State>, Refusal> {
    let body: Option<String> = sqlx::query_scalar("SELECT state FROM chain_owners WHERE chain = ?")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(internal)?;
    body.map(|b| serde_json::from_str(&b).map_err(|e| internal(format!("the stored chain {id}: {e}")))).transpose()
}

/// The chain of an owner (`person:<ID>` or `plane`), if it has one.
pub async fn chain_of(db: &Db, owner: &str) -> Result<Option<String>, Refusal> {
    sqlx::query_scalar("SELECT chain FROM chain_owners WHERE owner = ?")
        .bind(owner)
        .fetch_optional(db)
        .await
        .map_err(internal)
}

/// A new person a chain's first link starts, as the plane will call them. Outside the signature: the plane names
/// people anyway, and can't change whose keys they are.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewPerson {
    pub handle: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PostLink {
    pub link: Link,
    /// For a chain's first link, when its person isn't on the plane yet.
    #[serde(default)]
    pub new_person: Option<NewPerson>,
}

/// `POST /v1/chains`: one signed link (`{link: {link, sig, proof}, newPerson?}`); answers where the chain stands
/// (`{chain, owner, seq, hash, devices, nodes}`). No token: only the signer's key can make a link.
pub async fn post(State(app): State<Arc<App>>, body: axum::body::Bytes) -> Result<Json<Value>, Refusal> {
    off()?;
    if body.len() > MAX_BODY {
        return Err(refuse(StatusCode::PAYLOAD_TOO_LARGE, format!("a link is at most {MAX_BODY} bytes")));
    }
    let p: PostLink =
        serde_json::from_slice(&body).map_err(|e| refuse(StatusCode::BAD_REQUEST, format!("not a link: {e}")))?;
    let s = take(&app, &p, now()).await?;
    let mut out = summary(&s);
    crate::attestation::add_confirmations(&mut out, &links(&app.db, &s.chain).await?, &s);
    Ok(Json(out))
}

pub(crate) fn summary(s: &chain::State) -> Value {
    json!({"chain": s.chain, "owner": s.owner, "seq": s.seq, "hash": s.hash, "devices": s.devices, "nodes": s.nodes})
}

/// Take a link: check it extends the stored chain, write it with the chain's live keys, and end what a key that left
/// the chain had earned.
pub async fn take(app: &App, p: &PostLink, at: i64) -> Result<chain::State, Refusal> {
    let l = &p.link;
    let mut tx = app.db.begin_with("BEGIN IMMEDIATE").await.map_err(internal)?;
    // Read inside the transaction, so a root version that removes an admin can't race their link.
    let roots = roots(&mut *tx).await?;
    let plane = roots.last().expect("roots() refuses an empty root").plane.clone();
    if l.link.plane != plane {
        return Err(refuse(
            StatusCode::BAD_REQUEST,
            format!("that link is for control plane {}, and this is {plane}", l.link.plane),
        ));
    }
    if let By::Admin { root_version, .. } = &l.link.by
        && usize::try_from(*root_version).ok() != Some(roots.len())
    {
        return Err(refuse(
            StatusCode::BAD_REQUEST,
            format!("an admin's link names the fleet key's latest version here, {}", roots.len()),
        ));
    }
    let bad = |e: chain::ChainError| {
        let code = match e.kind {
            chain::ErrorKind::Signer | chain::ErrorKind::Signature | chain::ErrorKind::Proof => StatusCode::FORBIDDEN,
            chain::ErrorKind::Duplicate | chain::ErrorKind::Limit => StatusCode::CONFLICT,
            _ => StatusCode::BAD_REQUEST,
        };
        refuse(code, e.message)
    };
    let before = match &l.link.chain {
        None => None,
        Some(id) => Some(
            state(&mut *tx, id)
                .await?
                .ok_or_else(|| refuse(StatusCode::NOT_FOUND, format!("there's no chain {id} here")))?,
        ),
    };
    let s = chain::check(before.as_ref(), l, &roots, at).map_err(bad)?;
    // An attestation whose certificates aren't valid now is dropped: the link's `at` was the signer's to choose.
    let mut stored = l.clone();
    let dropped = match &l.attestation {
        Some(a) => fleetlayer_plane::attestation::current_at(a, at).err(),
        None => None,
    };
    if dropped.is_some() {
        stored.attestation = None;
    }
    let l = &stored;
    let owner = owner_key(&s.owner);
    if before.is_none() {
        let taken: Option<String> = sqlx::query_scalar("SELECT chain FROM chain_owners WHERE owner = ?")
            .bind(&owner)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        if taken.is_some() {
            return Err(refuse(
                StatusCode::CONFLICT,
                format!("{owner} has a chain already: add to it (a fleet admin may sign the next link)"),
            ));
        }
        if let Owner::Person { id } = &s.owner {
            let member: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM members WHERE tenant = ? AND person = ? AND removed_at IS NULL")
                    .bind(DEFAULT_TENANT)
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(internal)?;
            if member.is_none() {
                let Some(np) = &p.new_person else {
                    return Err(refuse(
                        StatusCode::NOT_FOUND,
                        format!("{id} isn't a member here: send newPerson with the handle to make them"),
                    ));
                };
                // A root admin putting its own key on its own chain is the plane's owner: an admin here too.
                let own = matches!((&l.link.by, &l.link.op), (By::Admin { kid, .. }, Op::Add { device }) if *kid == device.key.kid);
                add_person(&mut tx, id, np, if own { "admin" } else { "member" }).await?;
            }
        }
        sqlx::query("INSERT INTO chain_owners (chain, owner, state) VALUES (?, ?, '')")
            .bind(&s.chain)
            .bind(&owner)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
    } else if p.new_person.is_some() {
        return Err(refuse(StatusCode::BAD_REQUEST, "newPerson goes only with a chain's first link"));
    }
    // An admin's link records its date, so the root's next version must be dated after it (`plane_root::take`):
    // otherwise the chain would stop checking for every verifier.
    let admin_at = matches!(l.link.by, By::Admin { .. }).then_some(l.link.at);
    let inserted = sqlx::query(
        "INSERT INTO device_chains (chain, seq, body, accepted_at, admin_at) VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
    )
    .bind(&s.chain)
    .bind(i64::try_from(s.seq).map_err(internal)?)
    .bind(serde_json::to_string(l).map_err(internal)?)
    .bind(now_ms())
    .bind(admin_at)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    if inserted.rows_affected() != 1 {
        return Err(refuse(StatusCode::CONFLICT, format!("link {} was taken meanwhile: fetch the chain again", s.seq)));
    }
    // In the key transparency log, with the link (sc-9497): a link nobody can see logged isn't taken.
    let leaf = fleetlayer_tlog::KeyLeaf {
        root: roots.last().expect("roots() refuses an empty root").root.clone(),
        kind: fleetlayer_tlog::key_leaf::Kind::ChainLink,
        subject: s.chain.clone(),
        seq: s.seq,
        hash: l.hash(),
    };
    crate::key_log::append(&mut tx, &leaf).await.map_err(internal)?;
    sqlx::query("UPDATE chain_owners SET state = ? WHERE chain = ?")
        .bind(serde_json::to_string(&s).map_err(internal)?)
        .bind(&s.chain)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    write_keys(&mut tx, &s).await?;
    // What a device that left had approved ends with it (sc-10981).
    crate::chain_approvals::end_revoked(&mut tx, &s.chain).await.map_err(internal)?;
    // What a key that left had earned goes in the same transaction: its device tokens (already refused by
    // `devices::of`) and the approver keys those devices enrolled.
    let stale: Vec<String> = sqlx::query_scalar(
        "SELECT d.id FROM devices d WHERE d.chain = ? AND NOT EXISTS
           (SELECT 1 FROM chain_keys k WHERE k.chain = d.chain AND k.kid = d.chain_kid AND k.login = 1)",
    )
    .bind(&s.chain)
    .fetch_all(&mut *tx)
    .await
    .map_err(internal)?;
    let gone = crate::devices::delete_in(&mut tx, DEFAULT_TENANT, &stale).await.map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    if gone > 0 {
        crate::devices::GONE.notify_one();
    }
    let by = match &l.link.by {
        By::Device { kid } => format!("device:{kid}"),
        By::Admin { kid, .. } => format!("root-admin:{kid}"),
    };
    let mut what = format!("link {} ({})", s.seq, op_name(&l.link.op));
    if let Some(e) = &dropped {
        what.push_str(&format!(", its attestation dropped: {e}"));
    }
    if let Err(e) = record(app, &by, &format!("chain:{}", s.chain), what).await {
        tracing::warn!("device chain: link stored, but the audit entry wasn't written: {}", e.1);
    }
    Ok(s)
}

fn op_name(op: &Op) -> &'static str {
    match op {
        Op::Add { .. } => "add",
        Op::Revoke { .. } => "revoke",
        Op::Node { .. } => "node",
        Op::DropNode { .. } => "drop-node",
        Op::Rotate { .. } => "rotate",
    }
}

/// The chain's live keys as the link left them: each device's signing key (`login` when its kind may sign in), each
/// login key, each node's sign key.
async fn write_keys(tx: &mut sqlx::SqliteConnection, s: &chain::State) -> Result<(), Refusal> {
    sqlx::query("DELETE FROM chain_keys WHERE chain = ?").bind(&s.chain).execute(&mut *tx).await.map_err(internal)?;
    let mut keys: Vec<(&str, &str, bool)> = vec![];
    for d in &s.devices {
        keys.push((&d.device.key.kid, d.device.kind.name(), d.device.kind.signs_links()));
        if let Some(l) = &d.device.login {
            keys.push((&l.kid, "login", true));
        }
    }
    for n in &s.nodes {
        keys.push((&n.node.sign.kid, "node", false));
    }
    for (kid, kind, login) in keys {
        sqlx::query("INSERT INTO chain_keys (chain, kid, kind, login) VALUES (?, ?, ?, ?)")
            .bind(&s.chain)
            .bind(kid)
            .bind(kind)
            .bind(i64::from(login))
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
    }
    Ok(())
}

/// Make the person a chain's first link names, with the ID the link signed.
async fn add_person(tx: &mut sqlx::SqliteConnection, id: &str, np: &NewPerson, role: &str) -> Result<(), Refusal> {
    if !crate::people::valid_slug(&np.handle) || np.handle.starts_with("p_") {
        return Err(refuse(
            StatusCode::BAD_REQUEST,
            "a handle is lowercase letters, digits, . _ and -, not starting p_",
        ));
    }
    let name = np.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&np.handle);
    if name.chars().count() > 100 || !chain::shown_safely(name) {
        return Err(refuse(StatusCode::BAD_REQUEST, "a display name is 1 to 100 characters, nothing hidden"));
    }
    let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM people WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
    if known.is_some() {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!("{id} was a person here before: a chain can't take their ID"),
        ));
    }
    sqlx::query("INSERT INTO people (id, display_name, created_at, sign_in) VALUES (?, ?, ?, 1)")
        .bind(id)
        .bind(name)
        .bind(now_ms())
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    sqlx::query("INSERT INTO members (tenant, person, handle, role, added_at) VALUES (?, ?, ?, ?, ?)")
        .bind(DEFAULT_TENANT)
        .bind(id)
        .bind(&np.handle)
        .bind(role)
        .bind(now_ms())
        .execute(&mut *tx)
        .await
        .map_err(|e| refuse(StatusCode::CONFLICT, format!("the handle {} is taken: {e}", np.handle)))?;
    crate::people::log(
        &mut *tx,
        DEFAULT_TENANT,
        "device-chain",
        "person.add",
        &format!("person:{}", np.handle),
        &format!("made by a fleet admin's first link of their device chain, as {role}"),
    )
    .await
    .map_err(internal)?;
    Ok(())
}

async fn record(app: &App, subject: &str, target: &str, reason: String) -> Result<(), Refusal> {
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject: subject.into(),
        verb: "chain.link".into(),
        target: target.into(),
        reason,
    };
    app.audit.record(&app.db, DEFAULT_TENANT, entry).await.map_err(internal)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainQuery {
    /// A person's ID (`p_…`).
    pub person: Option<String>,
    /// `plane`, for the plane's own chain.
    pub owner: Option<String>,
}

/// Anyone with a token or a device's token may read chains: they hold public keys, person IDs and device labels.
async fn reader(app: &App, headers: &HeaderMap) -> Result<(), Refusal> {
    if crate::api::scope_of(app, headers).await.is_some() || crate::devices::of(app, headers).await?.is_some() {
        Ok(())
    } else {
        Err(refuse(StatusCode::UNAUTHORIZED, "a token is needed to read device chains"))
    }
}

/// `GET /v1/chains?person=<ID>` or `?owner=plane`: that owner's chain, `{chain, owner, links}`. 404 when there's none.
pub async fn get_by_owner(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<ChainQuery>,
) -> Result<Json<Value>, Refusal> {
    off()?;
    reader(&app, &headers).await?;
    let owner = match (q.person, q.owner.as_deref()) {
        (Some(p), None) => format!("person:{p}"),
        (None, Some("plane")) => "plane".into(),
        _ => return Err(refuse(StatusCode::BAD_REQUEST, "ask for ?person=<ID> or ?owner=control plane")),
    };
    let id = chain_of(&app.db, &owner)
        .await?
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, format!("{owner} has no chain")))?;
    served(&app.db, &id, &owner).await
}

/// `GET /v1/chains/<id>`: `{chain, owner, links}`.
pub async fn get(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, Refusal> {
    off()?;
    reader(&app, &headers).await?;
    let owner: Option<String> = sqlx::query_scalar("SELECT owner FROM chain_owners WHERE chain = ?")
        .bind(&id)
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?;
    let owner = owner.ok_or_else(|| refuse(StatusCode::NOT_FOUND, format!("there's no chain {id} here")))?;
    served(&app.db, &id, &owner).await
}

/// The chain's links, and the plane's view of which devices are confirmed when apps are pinned here
/// (`confirmations`; each device works it out again for itself).
async fn served(db: &Db, id: &str, owner: &str) -> Result<Json<Value>, Refusal> {
    let links = links(db, id).await?;
    let mut out = json!({"chain": id, "owner": owner, "links": links});
    if let Some(s) = state(db, id).await? {
        crate::attestation::add_confirmations(&mut out, &links, &s);
    }
    Ok(Json(out))
}

// ---------------------------------------------------------------- signing in

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    pub chain: String,
    pub kid: String,
}

/// Whether `kid` may sign in on `chain` now: a live login key of a person's chain whose person is still a member.
/// `Some(person)` when it may. One answer for every reason it can't, so a caller learns nothing more.
async fn may_sign_in(db: &Db, chain: &str, kid: &str) -> Result<String, Refusal> {
    let person: Option<String> = sqlx::query_scalar(
        "SELECT substr(o.owner, 8) FROM chain_keys k JOIN chain_owners o ON o.chain = k.chain
         JOIN members m ON m.tenant = ? AND m.person = substr(o.owner, 8) AND m.removed_at IS NULL
         WHERE k.chain = ? AND k.kid = ? AND k.login = 1 AND o.owner LIKE 'person:%'",
    )
    .bind(DEFAULT_TENANT)
    .bind(chain)
    .bind(kid)
    .fetch_optional(db)
    .await
    .map_err(internal)?;
    person.ok_or_else(|| refuse(StatusCode::FORBIDDEN, "that key can't sign in here"))
}

/// `POST /v1/chains/challenge` `{chain, kid}`: `{challenge, plane, root, expiresAt}`, single use, for that key only,
/// good for a minute. No token: the challenge is worth nothing without the key, and asking for one stores nothing.
pub async fn post_challenge(
    State(app): State<Arc<App>>,
    Json(r): Json<ChallengeRequest>,
) -> Result<Json<Value>, Refusal> {
    off()?;
    challenge_for(&app.db, &r.chain, &r.kid).await
}

/// The key this process signs its challenges with: made at start, never stored, so a restart only ends the challenges
/// waiting (each good for a minute).
fn challenge_key() -> &'static [u8; 32] {
    static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let mut k = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut k).expect("the OS has randomness");
        k
    })
}

/// The MAC over a challenge's expiry and nonce, for one chain and key.
fn challenge_mac(chain_id: &str, kid: &str, expires: &[u8; 8], nonce: &[u8; 8]) -> Hmac<Sha256> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(challenge_key()).expect("HMAC takes any key length");
    for part in [b"fleetlayer chain challenge v1".as_slice(), chain_id.as_bytes(), kid.as_bytes()] {
        m.update(&(part.len() as u64).to_be_bytes());
        m.update(part);
    }
    m.update(expires);
    m.update(nonce);
    m
}

pub async fn challenge_for(pool: &Db, chain_id: &str, kid: &str) -> Result<Json<Value>, Refusal> {
    may_sign_in(pool, chain_id, kid).await?;
    let roots = roots(pool).await?;
    let latest = roots.last().expect("roots() refuses an empty root");
    let expires = now_ms() + CHALLENGE_MS;
    let mut nonce = [0u8; 8];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut nonce)
        .map_err(|_| internal("the OS has no randomness"))?;
    let exp = expires.to_be_bytes();
    // 32 bytes: the expiry, the nonce and the MAC's first 16 bytes.
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&exp);
    bytes[8..16].copy_from_slice(&nonce);
    bytes[16..].copy_from_slice(&challenge_mac(chain_id, kid, &exp, &nonce).finalize().into_bytes()[..16]);
    let challenge = crate::browser_keys::b64(&bytes);
    Ok(Json(json!({"challenge": challenge, "plane": latest.plane, "root": latest.root, "expiresAt": expires})))
}

/// Whether `challenge` is one this process made for `chain_id` and `kid` and that hasn't expired: its expiry if so.
fn challenge_ok(chain_id: &str, kid: &str, challenge: &str, now: i64) -> Option<i64> {
    let bytes = crate::browser_keys::unb64(challenge).ok()?;
    let bytes: [u8; 32] = bytes.try_into().ok()?;
    let exp: [u8; 8] = bytes[..8].try_into().ok()?;
    let nonce: [u8; 8] = bytes[8..16].try_into().ok()?;
    challenge_mac(chain_id, kid, &exp, &nonce).verify_truncated_left(&bytes[16..]).ok()?;
    let expires = i64::from_be_bytes(exp);
    (expires > now && expires <= now + CHALLENGE_MS).then_some(expires)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyRequest {
    pub chain: String,
    pub kid: String,
    pub challenge: String,
    /// What the device calls itself, signed with the challenge; it labels the device token.
    pub label: String,
    /// base64url: ASN.1 DER for ES256, 64 bytes for EdDSA.
    pub sig: String,
}

/// `POST /v1/chains/verify` `{chain, kid, challenge, label, sig}`: `{token, device, person, handle}`, a device token
/// for the chain's person, shown once. A challenge signs one device in, once.
pub async fn post_verify(State(app): State<Arc<App>>, Json(r): Json<VerifyRequest>) -> Result<Json<Value>, Refusal> {
    off()?;
    verify(&app.db, &r).await
}

pub async fn verify(db: &Db, r: &VerifyRequest) -> Result<Json<Value>, Refusal> {
    let no = || refuse(StatusCode::FORBIDDEN, "that sign-in doesn't verify: ask for a new challenge");
    let now = now_ms();
    let expires = challenge_ok(&r.chain, &r.kid, &r.challenge, now).ok_or_else(no)?;
    let person = may_sign_in(db, &r.chain, &r.kid).await.map_err(|_| no())?;
    let s = state(db, &r.chain).await?.ok_or_else(no)?;
    let sig = crate::browser_keys::unb64(&r.sig).map_err(|_| no())?;
    chain::check_login(&s, &r.kid, &r.challenge, &r.label, &sig).map_err(|_| no())?;
    if !crate::devices::valid_label(&r.label) {
        return Err(refuse(StatusCode::BAD_REQUEST, "a device's label is one line of 1 to 60 characters"));
    }
    // Used up once it has signed someone in: recorded until it expires, when the MAC refuses it anyway. Only a
    // signature from the key gets this far, so nobody else can spend a challenge or cost the plane a write.
    sqlx::query("DELETE FROM chain_challenges WHERE expires_at <= ?").bind(now).execute(db).await.map_err(internal)?;
    let fresh = sqlx::query("INSERT INTO chain_challenges (hash, expires_at) VALUES (?, ?) ON CONFLICT DO NOTHING")
        .bind(crate::db::hash(&r.challenge))
        .bind(expires)
        .execute(db)
        .await
        .map_err(internal)?;
    if fresh.rows_affected() != 1 {
        return Err(no());
    }
    let (id, token) = crate::devices::add_chained(db, DEFAULT_TENANT, &person, &r.label, (&r.chain, &r.kid))
        .await
        .map_err(|e| refuse(StatusCode::CONFLICT, e.to_string()))?;
    let handle = crate::people::handle_of(db, DEFAULT_TENANT, &person).await.map_err(internal)?;
    Ok(Json(json!({"token": token, "device": id, "person": person, "handle": handle})))
}

#[cfg(test)]
#[path = "chains_tests.rs"]
pub(crate) mod tests;
