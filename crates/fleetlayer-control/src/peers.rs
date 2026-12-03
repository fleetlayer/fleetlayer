//! Connected fleets (federation stage 2, `docs/connected-fleets.md`): inviting another plane, joining one, the codes
//! each admin types, and the peers this plane keeps.
//!
//! A join is one WebSocket exchange at `/v1/peer`, dialled by the joiner (`fleetlayer-control peer join`, through the
//! running server, which can reach the signer):
//!
//! 1. joiner → `peer/join_commit {protocol, secret, commit}`: the invite's secret (over TLS; the inviter kept only
//!    its hash, since `peer invite` is a separate process) and a commitment to the joiner's nonce and card. The
//!    inviter uses the invite up and answers `{nonce, card}`.
//! 2. joiner → `peer/join_reveal {nonce, card, proof, address}`: the committed values and the joiner's join proof
//!    over the transcript. The inviter checks them, then answers with its own `{proof}`.
//!
//! The transcript holds the secret's hash, both cards, the commitment and both nonces, so the codes change if
//! anyone in between swapped a card or a nonce.
//!
//! Both sides then keep the other as `pending`, pinned to the history its card carried, and show their code. Each
//! admin types the code the other screen shows (`peer confirm`); the right one makes the peer `active`, a wrong one
//! removes it. A pending peer has no link and expires after an hour. Every change is audited, and the server
//! publishes `peer.changed` on `access` for each change it sees.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use fleetlayer_plane::join::{self, Role};
use fleetlayer_plane::{self as plane, Signed};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::Db;
use crate::plane::PlaneKeys;

/// How long a pending peer waits for its codes to be typed.
pub const PENDING_SECS: i64 = 3600;
/// How long each step of a join may take.
const STEP: Duration = Duration::from_secs(30);
/// The join protocol's version.
const PROTOCOL: u32 = 1;

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn unb64_32(s: &str, what: &str) -> Result<[u8; 32], String> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("{what} isn't 32 bytes of base64url"))
}

fn random32() -> Result<[u8; 32], String> {
    Ok(rand::random())
}

/// A peer's local name: lower-case letters, digits and hyphens, 1 to 40 characters, starting with a letter.
pub fn valid_name(name: &str) -> Result<(), String> {
    let ok = (1..=40).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if ok { Ok(()) } else { Err(format!("{name:?}: a peer's name is lower-case letters, digits and hyphens")) }
}

async fn log(db: &Db, tenant: &str, by: &str, decision: &str, verb: &str, target: &str, reason: &str) {
    let r = sqlx::query(
        "INSERT INTO audit_outbox (tenant, at, decision, subject, verb, target, reason) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(crate::db::now_ms())
    .bind(decision)
    .bind(by)
    .bind(verb)
    .bind(target)
    .bind(reason)
    .execute(db)
    .await;
    if let Err(e) = r {
        tracing::warn!("recording {verb} on {target} for the audit log: {e}");
    }
}

// ---------------------------------------------------------------- invites

/// Make an invite for a plane to join this one as `name`, good once, for `secs` (an hour by default, a week at
/// most). Only a hash of its secret is kept.
pub async fn invite(
    db: &Db,
    tenant: &str,
    plane_id: &str,
    address: &str,
    name: &str,
    secs: i64,
    by: &str,
) -> anyhow::Result<String> {
    valid_name(name).map_err(anyhow::Error::msg)?;
    anyhow::ensure!((60..=join::INVITE_MAX_SECS).contains(&secs), "an invite lasts between a minute and a week");
    anyhow::ensure!(
        join::address_ok(address),
        "peer_address in control.yaml must be wss:// (plain ws:// only to this machine)"
    );
    anyhow::ensure!(!name_taken(db, tenant, name).await?, "a peer is already called {name}");
    let at = now();
    let inv = join::Invite::new(plane_id, address, at + secs).map_err(anyhow::Error::msg)?;
    let secret = inv.secret().map_err(anyhow::Error::msg)?;
    sqlx::query(
        "INSERT INTO peer_invites (id, tenant, name, created_by, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(join::invite_id(&secret))
    .bind(tenant)
    .bind(name)
    .bind(by)
    .bind(at)
    .bind(at + secs)
    .execute(db)
    .await?;
    log(db, tenant, by, "changed", "peer.invite", &format!("peer:{name}"), &format!("good for {secs} s")).await;
    Ok(inv.encode())
}

async fn name_taken(db: &Db, tenant: &str, name: &str) -> anyhow::Result<bool> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM peers WHERE tenant = ? AND name = ? AND state != 'removed'")
        .bind(tenant)
        .bind(name)
        .fetch_one(db)
        .await?;
    Ok(n > 0)
}

/// Use an invite up, once: its tenant and name, if it's unused and unexpired.
async fn use_invite(db: &Db, id: &str, at: i64) -> Result<(String, String), String> {
    let row = sqlx::query(
        "UPDATE peer_invites SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL AND expires_at > ?1
         RETURNING tenant, name",
    )
    .bind(at)
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    row.map(|r| (r.get(0), r.get(1))).ok_or_else(|| "no such invite, or it's been used or has expired".to_string())
}

// ---------------------------------------------------------------- peers

/// A peer as `peer list` shows it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PeerRow {
    pub name: String,
    pub plane: String,
    pub state: String,
    pub role: String,
    /// The code this plane's screen shows, while pending.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suspended: Option<String>,
}

struct Pending {
    id: i64,
    role: Role,
    transcript: [u8; 32],
}

fn role_of(s: &str) -> Role {
    if s == "inviter" { Role::Inviter } else { Role::Joiner }
}

/// Pending peers past their hour become removed (audited).
pub async fn expire(db: &Db, at: i64) -> anyhow::Result<()> {
    let gone = sqlx::query(
        "UPDATE peers SET state = 'removed', updated_at = ?1 WHERE state = 'pending' AND expires_at <= ?1
         RETURNING tenant, name",
    )
    .bind(at)
    .fetch_all(db)
    .await?;
    for r in gone {
        let (tenant, name): (String, String) = (r.get(0), r.get(1));
        log(db, &tenant, "fleetlayer", "changed", "peer.expired", &format!("peer:{name}"), "its codes weren't typed")
            .await;
    }
    Ok(())
}

pub async fn list(db: &Db, tenant: &str, all: bool) -> anyhow::Result<Vec<PeerRow>> {
    expire(db, now()).await?;
    let rows = sqlx::query(
        "SELECT name, plane_id, state, role, transcript, expires_at, confirmed_by, suspended_reason FROM peers
         WHERE tenant = ? AND (? OR state != 'removed') ORDER BY name, id",
    )
    .bind(tenant)
    .bind(all)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let state: String = r.get(2);
            let role: String = r.get(3);
            let code = (state == "pending")
                .then(|| unb64_32(&r.get::<String, _>(4), "transcript").ok())
                .flatten()
                .map(|t| join::code(role_of(&role), &t));
            PeerRow {
                name: r.get(0),
                plane: r.get(1),
                expires: if state == "pending" { r.get(5) } else { None },
                state,
                role,
                code,
                confirmed_by: r.get(6),
                suspended: r.get(7),
            }
        })
        .collect())
}

async fn pending(db: &Db, tenant: &str, name: &str) -> anyhow::Result<Pending> {
    expire(db, now()).await?;
    let r = sqlx::query("SELECT id, role, transcript FROM peers WHERE tenant = ? AND name = ? AND state = 'pending'")
        .bind(tenant)
        .bind(name)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!("no pending peer called {name} (peer list shows them; one expires an hour after joining)")
        })?;
    Ok(Pending {
        id: r.get(0),
        role: role_of(&r.get::<String, _>(1)),
        transcript: unb64_32(&r.get::<String, _>(2), "transcript").map_err(anyhow::Error::msg)?,
    })
}

/// Type the code the other plane's screen shows. The right one makes the peer active here; one from this plane's own
/// screen is refused (nothing changes); any other ends the join: the pending peer is removed.
pub async fn confirm(db: &Db, tenant: &str, name: &str, typed: &str, by: &str) -> anyhow::Result<()> {
    let p = pending(db, tenant, name).await?;
    let typed = join::normalise_code(typed);
    let target = format!("peer:{name}");
    if typed == join::code(p.role, &p.transcript) {
        anyhow::bail!("that's the code on this plane's own screen: type the one the other plane shows");
    }
    if typed != join::code(p.role.other(), &p.transcript) {
        sqlx::query("UPDATE peers SET state = 'removed', updated_at = ? WHERE id = ?")
            .bind(now())
            .bind(p.id)
            .execute(db)
            .await?;
        log(db, tenant, by, "denied", "peer.confirm", &target, "a wrong code: the join is ended").await;
        anyhow::bail!("that code doesn't match: the join is ended, and the other plane needs a new invite");
    }
    sqlx::query(
        "UPDATE peers SET state = 'active', confirmed_by = ?, confirmed_at = ?, expires_at = NULL, updated_at = ?
         WHERE id = ? AND state = 'pending'",
    )
    .bind(by)
    .bind(now())
    .bind(now())
    .bind(p.id)
    .execute(db)
    .await?;
    log(db, tenant, by, "changed", "peer.confirm", &target, "the code matches: active on this side").await;
    Ok(())
}

/// Suspend, resume or remove a peer. Removing keeps its row (the history) but drops it from everything else.
pub async fn set_state(
    db: &Db,
    tenant: &str,
    name: &str,
    to: &str,
    reason: Option<&str>,
    by: &str,
) -> anyhow::Result<()> {
    let from: &[&str] = match to {
        "suspended" => &["active"],
        "active" => &["suspended"],
        "removed" => &["pending", "active", "suspended"],
        _ => anyhow::bail!("not a state a peer can be put in: {to}"),
    };
    let current: Option<String> =
        sqlx::query_scalar("SELECT state FROM peers WHERE tenant = ? AND name = ? AND state != 'removed'")
            .bind(tenant)
            .bind(name)
            .fetch_optional(db)
            .await?;
    let current = current.ok_or_else(|| anyhow::anyhow!("no peer called {name}"))?;
    anyhow::ensure!(from.contains(&current.as_str()), "{name} is {current}: it can't become {to}");
    sqlx::query(
        "UPDATE peers SET state = ?, suspended_reason = ?, updated_at = ? WHERE tenant = ? AND name = ? AND state = ?",
    )
    .bind(to)
    .bind(if to == "suspended" { reason } else { None })
    .bind(now())
    .bind(tenant)
    .bind(name)
    .bind(&current)
    .execute(db)
    .await?;
    let why = reason.map(|r| format!("{current} -> {to}: {r}")).unwrap_or_else(|| format!("{current} -> {to}"));
    log(db, tenant, by, "changed", "peer.state", &format!("peer:{name}"), &why).await;
    Ok(())
}

/// Keep a peer, pending, after a join that checked out.
#[allow(clippy::too_many_arguments)]
async fn keep_pending(
    db: &Db,
    tenant: &str,
    name: &str,
    role: Role,
    card: &Signed,
    checked: &plane::Card,
    transcript: &[u8; 32],
    address: Option<&str>,
    by: &str,
) -> Result<(), String> {
    let at = now();
    sqlx::query(
        "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, address, created_by,
                            created_at, updated_at, expires_at)
         VALUES (?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(name)
    .bind(&checked.id)
    .bind(role.as_str())
    .bind(serde_json::to_string(&checked.history).map_err(|e| e.to_string())?)
    .bind(serde_json::to_string(card).map_err(|e| e.to_string())?)
    .bind(b64(transcript))
    .bind(address)
    .bind(by)
    .bind(at)
    .bind(at)
    .bind(at + PENDING_SECS)
    .execute(db)
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            format!("plane {} is already a peer here, or {name} is taken", checked.id)
        } else {
            e.to_string()
        }
    })?;
    log(
        db,
        tenant,
        by,
        "changed",
        "peer.join",
        &format!("peer:{name}"),
        &format!("{} joined as {}, pending its codes", checked.id, role.as_str()),
    )
    .await;
    Ok(())
}

async fn already_peer(db: &Db, plane_id: &str) -> Result<bool, String> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM peers WHERE plane_id = ? AND state != 'removed'")
        .bind(plane_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(n > 0)
}

// ---------------------------------------------------------------- the exchange

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rpc {
    jsonrpc: String,
    id: u64,
    method: String,
    params: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitParams {
    protocol: u32,
    secret: String,
    commit: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevealParams {
    nonce: String,
    card: Signed,
    proof: Signed,
    #[serde(default)]
    address: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitAnswer {
    nonce: String,
    card: Signed,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevealAnswer {
    proof: Signed,
}

fn answer(id: u64, r: Result<Value, String>) -> String {
    match r {
        Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
        Err(m) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32001, "message": m}}),
    }
    .to_string()
}

async fn next_text(socket: &mut WebSocket) -> Result<String, String> {
    loop {
        match tokio::time::timeout(STEP, socket.recv()).await {
            Err(_) => return Err("the other side took too long".into()),
            Ok(None) => return Err("the other side closed the connection".into()),
            Ok(Some(Err(e))) => return Err(e.to_string()),
            Ok(Some(Ok(Message::Text(t)))) => return Ok(t.to_string()),
            Ok(Some(Ok(Message::Close(_)))) => return Err("the other side closed the connection".into()),
            Ok(Some(Ok(_))) => continue,
        }
    }
}

async fn next_rpc(socket: &mut WebSocket, method: &str) -> Result<(u64, Value), String> {
    let text = next_text(socket).await?;
    let rpc: Rpc = serde_json::from_str(&text).map_err(|e| format!("not a peer request: {e}"))?;
    if rpc.jsonrpc != "2.0" || rpc.method != method {
        return Err(format!("expected {method}"));
    }
    Ok((rpc.id, rpc.params))
}

/// `GET /v1/peer`: a joining plane's WebSocket. No bearer token: the invite's secret and the plane keys are the proof.
pub async fn upgrade(State(app): State<Arc<App>>, _headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if crate::plane::own_card(now()).is_none() {
        return (StatusCode::NOT_FOUND, "this plane can't be joined: it has no plane signer set up, or no card now\n")
            .into_response();
    }
    let keys: Arc<dyn PlaneKeys> = Arc::new(crate::plane::Signer(app.clone()));
    ws.max_message_size(256 * 1024).on_upgrade(move |socket| accept(app, keys, socket))
}

/// The inviting side of a join.
pub async fn accept(app: Arc<App>, keys: Arc<dyn PlaneKeys>, mut socket: WebSocket) {
    let mut used: Option<(String, String)> = None;
    let r = inviter(&app, keys.as_ref(), &mut socket, &mut used).await;
    if let Err(e) = r {
        // A join that fails after the invite was used is audited against it; one that never named a good invite
        // is only logged (strangers can dial in).
        match &used {
            Some((tenant, name)) => {
                log(&app.db, tenant, "peer", "denied", "peer.join", &format!("peer:{name}"), &e).await;
            }
            None => tracing::info!("a join at /v1/peer failed before naming a good invite: {e}"),
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}

async fn inviter(
    app: &App,
    keys: &dyn PlaneKeys,
    socket: &mut WebSocket,
    used: &mut Option<(String, String)>,
) -> Result<(), String> {
    let (id, p) = next_rpc(socket, "peer/join_commit").await?;
    let step = async {
        let c: CommitParams = serde_json::from_value(p).map_err(|e| format!("peer/join_commit: {e}"))?;
        if c.protocol != PROTOCOL {
            return Err(format!("join protocol {} isn't spoken here (this plane speaks {PROTOCOL})", c.protocol));
        }
        let commitment = unb64_32(&c.commit, "commit")?;
        let secret = unb64_32(&c.secret, "secret")?;
        let at = now();
        let (own, own_card) = keys.card(at)?;
        let invite_id = join::invite_id(&secret);
        let (tenant, name) = match use_invite(&app.db, &invite_id, at).await {
            Ok(v) => v,
            Err(e) => {
                // An invite that exists but is used up or expired: the attempt is audited against it.
                let known = sqlx::query("SELECT tenant, name FROM peer_invites WHERE id = ?")
                    .bind(&invite_id)
                    .fetch_optional(&app.db)
                    .await
                    .ok()
                    .flatten();
                *used = known.map(|r| (r.get(0), r.get(1)));
                return Err(e);
            }
        };
        *used = Some((tenant.clone(), name.clone()));
        Ok((commitment, secret, own, own_card, tenant, name))
    }
    .await;
    let (commitment, secret, own, own_card, tenant, name) = match step {
        Ok(v) => v,
        Err(e) => {
            let _ = socket.send(Message::Text(answer(id, Err(e.clone())).into())).await;
            return Err(e);
        }
    };
    let nonce_i = random32()?;
    socket
        .send(Message::Text(answer(id, Ok(json!({"nonce": b64(&nonce_i), "card": own}))).into()))
        .await
        .map_err(|e| e.to_string())?;

    let (id, p) = next_rpc(socket, "peer/join_reveal").await?;
    let step = async {
        let r: RevealParams = serde_json::from_value(p).map_err(|e| format!("peer/join_reveal: {e}"))?;
        let nonce_j = unb64_32(&r.nonce, "nonce")?;
        if join::commit(&nonce_j, &r.card) != commitment {
            return Err("the joiner's nonce and card aren't what it committed to".to_string());
        }
        let at = now();
        let theirs = plane::check_card(&r.card, at)?;
        if theirs.id == own_card.id {
            return Err("a plane can't join itself".into());
        }
        if already_peer(&app.db, &theirs.id).await? {
            return Err(format!("plane {} is already a peer here", theirs.id));
        }
        let t = join::transcript(&secret, &own, &r.card, &commitment, &nonce_i, &nonce_j);
        join::check_join_proof(&theirs, &r.proof, &own_card.id, Role::Joiner, &t, at)?;
        if let Some(a) = &r.address
            && !join::address_ok(a)
        {
            return Err("the joiner's address isn't wss://".into());
        }
        let proof = keys.join_proof(&theirs.id, Role::Inviter, &t).await?;
        keep_pending(&app.db, &tenant, &name, Role::Inviter, &r.card, &theirs, &t, r.address.as_deref(), "peer")
            .await?;
        Ok(json!({"proof": proof}))
    }
    .await;
    let failed = step.as_ref().err().cloned();
    let _ = socket.send(Message::Text(answer(id, step).into())).await;
    failed.map_or(Ok(()), Err)
}

/// Join the plane `invite_text` names, as `name` here. Returns the code this plane's screen shows.
pub async fn join_plane(
    app: &App,
    keys: &dyn PlaneKeys,
    tenant: &str,
    invite_text: &str,
    name: &str,
    address: Option<&str>,
    by: &str,
) -> Result<String, String> {
    valid_name(name)?;
    if name_taken(&app.db, tenant, name).await.map_err(|e| e.to_string())? {
        return Err(format!("a peer is already called {name}"));
    }
    let at = now();
    let inv = join::Invite::decode(invite_text, at)?;
    let secret = inv.secret()?;
    let (own, own_card) = keys.card(at)?;
    if inv.plane == own_card.id {
        return Err("that invite is this plane's own".into());
    }
    if already_peer(&app.db, &inv.plane).await? {
        return Err(format!("plane {} is already a peer here", inv.plane));
    }
    let r = joiner(app, keys, &inv, &secret, &own, &own_card, tenant, name, address, by).await;
    let target = format!("peer:{name}");
    match &r {
        Ok(_) => {}
        Err(e) => log(&app.db, tenant, by, "denied", "peer.join", &target, e).await,
    }
    r
}

#[allow(clippy::too_many_arguments)]
async fn joiner(
    app: &App,
    keys: &dyn PlaneKeys,
    inv: &join::Invite,
    secret: &[u8; 32],
    own: &Signed,
    own_card: &plane::Card,
    tenant: &str,
    name: &str,
    address: Option<&str>,
    by: &str,
) -> Result<String, String> {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as M;
    let (mut ws, _) = tokio::time::timeout(STEP, tokio_tungstenite::connect_async(inv.address.as_str()))
        .await
        .map_err(|_| format!("{} didn't answer", inv.address))?
        .map_err(|e| format!("dialling {}: {e}", inv.address))?;
    async fn call<S>(ws: &mut S, id: u64, method: &str, params: Value) -> Result<Value, String>
    where
        S: futures::Sink<M> + futures::Stream<Item = Result<M, tokio_tungstenite::tungstenite::Error>> + Unpin,
        <S as futures::Sink<M>>::Error: std::fmt::Display,
    {
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        ws.send(M::Text(req.into())).await.map_err(|e| e.to_string())?;
        loop {
            let m = tokio::time::timeout(STEP, ws.next())
                .await
                .map_err(|_| "the other plane took too long".to_string())?
                .ok_or("the other plane closed the connection")?
                .map_err(|e| e.to_string())?;
            let M::Text(t) = m else {
                if matches!(m, M::Close(_)) {
                    return Err("the other plane closed the connection".into());
                }
                continue;
            };
            let v: Value = serde_json::from_str(&t).map_err(|e| format!("not an answer: {e}"))?;
            if v["id"] != id {
                return Err("an answer to another request".into());
            }
            if let Some(m) = v["error"]["message"].as_str() {
                return Err(format!("the other plane refused: {m}"));
            }
            return Ok(v["result"].clone());
        }
    }
    let nonce_j = random32()?;
    let commitment = join::commit(&nonce_j, own);
    let a = call(
        &mut ws,
        1,
        "peer/join_commit",
        json!({"protocol": PROTOCOL, "secret": b64(secret), "commit": b64(&commitment)}),
    )
    .await?;
    let a: CommitAnswer = serde_json::from_value(a).map_err(|e| format!("the other plane's answer: {e}"))?;
    let at = now();
    let theirs = plane::check_card(&a.card, at)?;
    if theirs.id != inv.plane {
        return Err(format!("the other plane is {}, and the invite named {}", theirs.id, inv.plane));
    }
    let nonce_i = unb64_32(&a.nonce, "nonce")?;
    let t = join::transcript(secret, &a.card, own, &commitment, &nonce_i, &nonce_j);
    let proof = keys.join_proof(&theirs.id, Role::Joiner, &t).await?;
    let b = call(
        &mut ws,
        2,
        "peer/join_reveal",
        json!({"nonce": b64(&nonce_j), "card": own, "proof": proof, "address": address}),
    )
    .await?;
    let _ = ws.close(None).await;
    let b: RevealAnswer = serde_json::from_value(b).map_err(|e| format!("the other plane's answer: {e}"))?;
    join::check_join_proof(&theirs, &b.proof, &own_card.id, Role::Inviter, &t, at)?;
    keep_pending(&app.db, tenant, name, Role::Joiner, &a.card, &theirs, &t, Some(&inv.address), by).await?;
    Ok(join::code(Role::Joiner, &t))
}

// ---------------------------------------------------------------- the server's side

/// `POST /v1/peers/join` (admin token): `{invite, name, tenant?}` → `{name, plane, code}`. `fleetlayer-control peer
/// join` calls it, since only the running server can reach the plane's signer.
pub async fn post_join(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Result<axum::Json<Value>, (StatusCode, String)> {
    match crate::api::scope_of(&app, &headers).await {
        Some(crate::api::Scope::Admin) => {}
        Some(_) => return Err((StatusCode::FORBIDDEN, "an admin token is needed".into())),
        None => return Err((StatusCode::UNAUTHORIZED, "an admin token is needed".into())),
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Body {
        invite: String,
        name: String,
        #[serde(default)]
        tenant: Option<String>,
        #[serde(default)]
        by: Option<String>,
    }
    let b: Body = serde_json::from_value(body).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let tenant = crate::people::tenant_or_first(&app.db, b.tenant.as_deref())
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
        .id;
    let keys = crate::plane::Signer(app.clone());
    let by = b.by.unwrap_or_else(|| "admin".into());
    let code = join_plane(&app, &keys, &tenant, &b.invite, &b.name, peer_address(), &by)
        .await
        .map_err(|e| (StatusCode::CONFLICT, e))?;
    let plane: String =
        sqlx::query_scalar("SELECT plane_id FROM peers WHERE tenant = ? AND name = ? AND state = 'pending'")
            .bind(&tenant)
            .bind(&b.name)
            .fetch_one(&app.db)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(axum::Json(json!({"name": b.name, "plane": plane, "code": code})))
}

/// `fleetlayer-control peer join`: ask the running server (on its `listen` address, with the admin token) to join,
/// since only it can reach the signer.
pub async fn cli_join(
    settings: &crate::settings::Settings,
    tenant: Option<&str>,
    invite: &str,
    name: &str,
    by: &str,
) -> anyhow::Result<Value> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr = settings.listen.unwrap_or_else(|| "127.0.0.1:7600".parse().expect("an address"));
    let token_file = settings
        .admin_token_file
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("peer join asks the running server: set admin_token_file in control.yaml"))?;
    let token = std::fs::read_to_string(token_file)?.trim().to_string();
    let body = json!({"invite": invite, "name": name, "tenant": tenant, "by": by}).to_string();
    let req = format!(
        "POST /v1/peers/join HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut s = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|e| anyhow::anyhow!("the control plane isn't answering on {addr}: {e}"))?;
    s.write_all(req.as_bytes()).await?;
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(90), s.read_to_end(&mut out)).await??;
    let text = String::from_utf8_lossy(&out);
    let (head, rest) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let ok = head.starts_with("HTTP/1.1 200");
    let rest =
        if head.to_ascii_lowercase().contains("transfer-encoding: chunked") { unchunk(rest) } else { rest.to_string() };
    anyhow::ensure!(ok, "{}", rest.trim());
    Ok(serde_json::from_str(&rest)?)
}

fn unchunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].trim_start_matches("\r\n");
    }
    out
}

static PEER_ADDRESS: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// `peer_address` in control.yaml: where other planes dial this one (`wss://<host>/v1/peer`).
pub fn configure(address: Option<String>) {
    let _ = PEER_ADDRESS.set(address);
}

pub fn peer_address() -> Option<&'static str> {
    PEER_ADDRESS.get().and_then(|a| a.as_deref())
}

type Snapshot = std::collections::BTreeMap<(String, String, String), String>;

async fn snapshot(db: &Db) -> anyhow::Result<Snapshot> {
    let rows =
        sqlx::query("SELECT tenant, name, plane_id, state FROM peers WHERE state != 'removed' OR updated_at > ?")
            .bind(now() - 86_400)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().map(|r| ((r.get(0), r.get(1), r.get(2)), r.get(3))).collect())
}

/// What changed between two looks at the peers: `(tenant, name, plane, from, to)`.
fn changes(before: &Snapshot, after: &Snapshot) -> Vec<(String, String, String, Option<String>, String)> {
    after
        .iter()
        .filter(|(k, v)| before.get(*k) != Some(*v))
        .map(|((t, n, p), v)| {
            (t.clone(), n.clone(), p.clone(), before.get(&(t.clone(), n.clone(), p.clone())).cloned(), v.clone())
        })
        .collect()
}

/// Every ten seconds: pending peers past their hour are removed, and each change to a peer (made here or by
/// `fleetlayer-control peer …`) goes out as `peer.changed` on `access`.
pub async fn run(app: Arc<App>) {
    let mut before = match snapshot(&app.db).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("reading the peers: {e}");
            Snapshot::new()
        }
    };
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        if let Err(e) = expire(&app.db, now()).await {
            tracing::warn!("expiring pending peers: {e}");
        }
        let Ok(after) = snapshot(&app.db).await else { continue };
        for (tenant, name, plane, from, to) in changes(&before, &after) {
            let e = fleetlayer_protocol::ext::Event {
                channel: "access".into(),
                kind: "peer.changed".into(),
                subject: Some(format!("peer:{name}")),
                at: jiff::Timestamp::now(),
                dedupe_key: None,
                summary: format!(
                    "connected fleet {name} ({plane}): {}{to}",
                    from.as_ref().map(|f| format!("{f} -> ")).unwrap_or_default()
                ),
                body: json!({"name": name, "plane": plane, "from": from, "to": to}),
            };
            let _ = crate::route::publish(&app, &tenant, e, "fleetlayer peers").await;
        }
        before = after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::Key;

    /// A plane's keys held in the test, standing in for its signer.
    struct TestKeys {
        g: Key,
        r: Key,
        joins: std::sync::Mutex<Vec<String>>,
    }

    impl TestKeys {
        fn new() -> Arc<TestKeys> {
            Arc::new(TestKeys { g: Key::generate().unwrap(), r: Key::generate().unwrap(), joins: Default::default() })
        }

        fn id(&self) -> String {
            plane::plane_id(&self.g.public(), &self.r.public())
        }
    }

    #[async_trait::async_trait]
    impl PlaneKeys for TestKeys {
        fn card(&self, now: i64) -> Result<(Signed, plane::Card), String> {
            let rh = plane::recovery_hash_b64(&self.r.public());
            let rh_raw = base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, &rh).unwrap();
            let c = plane::Card {
                v: 1,
                id: self.id(),
                genesis: plane::public_b64(&self.g.public()),
                recovery_hash: rh,
                history: vec![],
                keys: plane::replay(&self.g.public(), &rh_raw, &[], now).unwrap(),
                issued: now,
                expires: now + plane::CARD_LIFE_SECS,
            };
            let signed = self.g.sign(plane::DOMAIN_CARD, &serde_json::to_value(&c).unwrap());
            Ok((signed, c))
        }

        async fn join_proof(&self, peer: &str, role: Role, t: &[u8; 32]) -> Result<Signed, String> {
            self.joins.lock().unwrap().push(peer.to_string());
            Ok(self.g.sign(join::DOMAIN_JOIN, &join::join_proof_payload(&self.id(), peer, role, t)))
        }
    }

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    /// An inviting plane listening at `/v1/peer` on a loopback port, with its own keys.
    async fn listen(app: Arc<App>, keys: Arc<TestKeys>) -> String {
        let router = axum::Router::new().route(
            "/v1/peer",
            axum::routing::get(move |ws: WebSocketUpgrade| {
                let (app, keys) = (app.clone(), keys.clone() as Arc<dyn PlaneKeys>);
                async move { ws.on_upgrade(move |s| accept(app, keys, s)) }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(l, router).await });
        format!("ws://127.0.0.1:{port}/v1/peer")
    }

    async fn audit_has(db: &Db, verb: &str, decision: &str) -> bool {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_outbox WHERE verb = ? AND decision = ?")
            .bind(verb)
            .bind(decision)
            .fetch_one(db)
            .await
            .unwrap();
        n > 0
    }

    /// Invite, join and confirm between two planes: each side pins the other, shows its own code, and becomes active
    /// only when its admin types the other side's code. The invite works once; both signers listed the other plane.
    #[tokio::test]
    async fn two_planes_join_and_each_types_the_others_code() {
        let (a, b) = (app().await, app().await);
        let (ka, kb) = (TestKeys::new(), TestKeys::new());
        let t = crate::db::DEFAULT_TENANT;
        let address = listen(a.clone(), ka.clone()).await;
        let text = invite(&a.db, t, &ka.id(), &address, "beta", 3600, "admin").await.unwrap();
        assert!(text.starts_with("fli_"));
        let kept: String = sqlx::query_scalar("SELECT id FROM peer_invites").fetch_one(&a.db).await.unwrap();
        assert!(!text.contains(&kept), "only a hash of the secret is kept");

        let code_b =
            join_plane(&b, kb.as_ref(), t, &text, "alpha", Some("wss://beta.example/v1/peer"), "admin").await.unwrap();
        let la = list(&a.db, t, false).await.unwrap();
        let lb = list(&b.db, t, false).await.unwrap();
        assert_eq!((la.len(), lb.len()), (1, 1));
        assert_eq!(
            (la[0].name.as_str(), la[0].plane.as_str(), la[0].state.as_str()),
            ("beta", kb.id().as_str(), "pending")
        );
        assert_eq!(
            (lb[0].name.as_str(), lb[0].plane.as_str(), lb[0].role.as_str()),
            ("alpha", ka.id().as_str(), "joiner")
        );
        assert_eq!(lb[0].code.as_deref(), Some(code_b.as_str()));
        let code_a = la[0].code.clone().unwrap();
        assert_ne!(code_a, code_b);
        assert_eq!(*ka.joins.lock().unwrap(), [kb.id()]);
        assert_eq!(*kb.joins.lock().unwrap(), [ka.id()]);
        let addr: Option<String> = sqlx::query_scalar("SELECT address FROM peers").fetch_one(&a.db).await.unwrap();
        assert_eq!(addr.as_deref(), Some("wss://beta.example/v1/peer"));

        // Each admin's own code is refused without ending anything; the other side's code confirms.
        assert!(confirm(&a.db, t, "beta", &code_a, "admin").await.unwrap_err().to_string().contains("own screen"));
        confirm(&a.db, t, "beta", &code_b.to_uppercase(), "admin").await.unwrap();
        confirm(&b.db, t, "alpha", &code_a, "admin").await.unwrap();
        assert_eq!(list(&a.db, t, false).await.unwrap()[0].state, "active");
        assert_eq!(list(&b.db, t, false).await.unwrap()[0].code, None, "no code once active");
        assert!(audit_has(&a.db, "peer.join", "changed").await && audit_has(&b.db, "peer.confirm", "changed").await);

        // The invite was good once.
        let (c, kc) = (app().await, TestKeys::new());
        let e = join_plane(&c, kc.as_ref(), t, &text, "alpha", None, "admin").await.unwrap_err();
        assert!(e.contains("used"), "{e}");
        assert!(audit_has(&a.db, "peer.join", "denied").await, "a failed use of a known invite is audited");

        // Suspend, resume, remove.
        set_state(&a.db, t, "beta", "suspended", Some("testing"), "admin").await.unwrap();
        assert_eq!(list(&a.db, t, false).await.unwrap()[0].suspended.as_deref(), Some("testing"));
        assert!(set_state(&a.db, t, "beta", "suspended", None, "admin").await.is_err());
        set_state(&a.db, t, "beta", "active", None, "admin").await.unwrap();
        set_state(&a.db, t, "beta", "removed", None, "admin").await.unwrap();
        assert!(list(&a.db, t, false).await.unwrap().is_empty());
        assert_eq!(list(&a.db, t, true).await.unwrap().len(), 1, "removing keeps the row");
    }

    /// A wrong code ends the join on that side; an expired invite, an invite for a plane we're joined to, and a
    /// pending peer past its hour are all refused or removed.
    #[tokio::test]
    async fn wrong_codes_expired_invites_and_old_pending_peers() {
        let (a, b) = (app().await, app().await);
        let (ka, kb) = (TestKeys::new(), TestKeys::new());
        let t = crate::db::DEFAULT_TENANT;
        let address = listen(a.clone(), ka.clone()).await;
        let text = invite(&a.db, t, &ka.id(), &address, "beta", 3600, "admin").await.unwrap();
        join_plane(&b, kb.as_ref(), t, &text, "alpha", None, "admin").await.unwrap();
        let e = confirm(&b.db, t, "alpha", "zoo zoo zoo zoo", "admin").await.unwrap_err();
        assert!(e.to_string().contains("ended"), "{e}");
        assert!(list(&b.db, t, false).await.unwrap().is_empty());
        assert!(audit_has(&b.db, "peer.confirm", "denied").await);
        // Joined already (a's side is still pending): a second join to the same plane is refused on a's side.
        let again = invite(&a.db, t, &ka.id(), &address, "beta2", 3600, "admin").await.unwrap();
        let e = join_plane(&b, kb.as_ref(), t, &again, "alpha", None, "admin").await.unwrap_err();
        assert!(e.contains("already a peer"), "{e}");
        // An expired invite is refused before dialling.
        sqlx::query("UPDATE peer_invites SET expires_at = 0").execute(&a.db).await.unwrap();
        let old = join::Invite { expires: now() - 1, ..join::Invite::decode(&again, now()).unwrap() }.encode();
        assert!(join_plane(&b, kb.as_ref(), t, &old, "alpha", None, "admin").await.unwrap_err().contains("expired"));
        // A pending peer past its hour is removed.
        sqlx::query("UPDATE peers SET expires_at = 1 WHERE state = 'pending'").execute(&a.db).await.unwrap();
        expire(&a.db, now()).await.unwrap();
        assert!(list(&a.db, t, false).await.unwrap().is_empty());
        assert!(audit_has(&a.db, "peer.expired", "changed").await);
        // Names and invite lifetimes are checked.
        assert!(invite(&a.db, t, &ka.id(), &address, "Bad Name", 3600, "admin").await.is_err());
        assert!(invite(&a.db, t, &ka.id(), &address, "ok", 30 * 86_400, "admin").await.is_err());
        assert!(invite(&a.db, t, &ka.id(), "ws://127.0.0.1.example/v1/peer", "ok", 3600, "admin").await.is_err());
    }

    /// The inviter refuses a reveal that doesn't match the commitment, and a joiner's card for another plane than its
    /// proof: the join fails, and the inviter keeps nothing.
    #[tokio::test]
    async fn a_reveal_that_breaks_its_commitment_is_refused() {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as M;
        let a = app().await;
        let (ka, kb, kc) = (TestKeys::new(), TestKeys::new(), TestKeys::new());
        let t = crate::db::DEFAULT_TENANT;
        let address = listen(a.clone(), ka.clone()).await;
        let text = invite(&a.db, t, &ka.id(), &address, "beta", 3600, "admin").await.unwrap();
        let inv = join::Invite::decode(&text, now()).unwrap();
        let (ws_url, secret) = (inv.address.clone(), inv.secret().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(ws_url.as_str()).await.unwrap();
        let (card_b, _) = kb.card(now()).unwrap();
        let (card_c, _) = kc.card(now()).unwrap();
        let nonce = [4u8; 32];
        let commit = join::commit(&nonce, &card_b);
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "peer/join_commit",
                         "params": {"protocol": 1, "secret": b64(&secret), "commit": b64(&commit)}});
        ws.send(M::Text(req.to_string().into())).await.unwrap();
        let M::Text(first) = ws.next().await.unwrap().unwrap() else { panic!() };
        let first: Value = serde_json::from_str(&first).unwrap();
        assert!(first["result"]["card"].is_object(), "{first}");
        // Reveals another card than it committed to.
        let proof =
            kc.g.sign(join::DOMAIN_JOIN, &join::join_proof_payload(&kc.id(), &ka.id(), Role::Joiner, &[0u8; 32]));
        let req = json!({"jsonrpc": "2.0", "id": 2, "method": "peer/join_reveal",
                         "params": {"nonce": b64(&nonce), "card": card_c, "proof": proof}});
        ws.send(M::Text(req.to_string().into())).await.unwrap();
        let M::Text(second) = ws.next().await.unwrap().unwrap() else { panic!() };
        assert!(second.contains("committed"), "{second}");
        assert!(list(&a.db, t, true).await.unwrap().is_empty());
        assert!(audit_has(&a.db, "peer.join", "denied").await);
    }

    #[test]
    fn changes_name_what_moved() {
        let k = |n: &str| ("default".to_string(), n.to_string(), format!("fp_{n}"));
        let before: Snapshot = [(k("a"), "pending".to_string()), (k("b"), "active".to_string())].into();
        let after: Snapshot =
            [(k("a"), "active".to_string()), (k("b"), "active".to_string()), (k("c"), "pending".to_string())].into();
        let c = changes(&before, &after);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].1.as_str(), c[0].3.as_deref(), c[0].4.as_str()), ("a", Some("pending"), "active"));
        assert_eq!((c[1].1.as_str(), c[1].3.as_deref()), ("c", None));
    }
}
