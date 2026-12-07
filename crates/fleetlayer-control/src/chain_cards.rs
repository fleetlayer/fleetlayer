//! A node joining a person's device chain by invite (`docs/device-chains.md`, "A node joins your chain";
//! `fleetlayer_plane::chain_invite`).
//!
//! The plane only carries messages here, and decides nothing: the node's card is tagged under a key only the node and
//! the person's device hold, the device signs the link, and the node checks that link against its invite before it
//! proves it. What the plane keeps is which node sent which card, so it knows where to ask for the proof.
//!
//! - `link/chain_card` (node → plane): the node's card under an invite's ID, kept a day.
//! - `GET /v1/chains/cards/{invite}`: the card and its tag, for the person's device. No token: the ID is derived from
//!   the invite's key, and the card holds only public keys.
//! - `POST /v1/chains/pending` (`{invite, link}`): a node link the device signed, with no proof yet, at most five
//!   times per card. The plane asks the node that sent that card under that invite for its proof (`link/chain_node_proof`) and takes the link as `POST /v1/chains` would.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use fleetlayer_plane::chain::{self, Link, Op};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sqlx::Row;

use crate::App;
use crate::chains::{PostLink, internal, off, refuse};
use crate::db::now_ms;

type Refusal = (StatusCode, String);

/// How long a card is kept: as long as an invite lasts.
const KEPT_MS: i64 = 86_400_000;
/// How long the node has to prove the link.
const PROOF_WITHIN: Duration = Duration::from_secs(30);
/// The capability a node's link names when it proves chain links.
pub const CAPABILITY: &str = "chain-invite";

fn valid_invite(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// The most a card's JSON may be: a post-quantum age key is about 2,000 characters.
const MAX_CARD: usize = 4096;
/// How often a pending link may be sent for one card: each makes the node replay the chain.
const PENDING_TRIES: i64 = 5;

/// `link/chain_card`: keep the node's card under its invite's ID. Only a card with the node's own keys (the age keys
/// it joined with, and the sign key its hello proved), an ID another node hasn't taken, and one card per node: a new
/// invite's card replaces the last.
pub async fn card(app: &App, tenant: &str, node: &str, c: l::ChainCard) -> Result<Value, RpcError> {
    if !crate::chains::on() {
        return Err(RpcError::refused("device chains aren't on here"));
    }
    if !valid_invite(&c.invite) || c.tag.len() > 64 {
        return Err(RpcError::invalid_params("an invite's ID is 32 lowercase hex digits, and a tag 43 base64url ones"));
    }
    if c.card.to_string().len() > MAX_CARD {
        return Err(RpcError::invalid_params(format!("a node's card is at most {MAX_CARD} bytes")));
    }
    let card: chain::Node =
        serde_json::from_value(c.card).map_err(|e| RpcError::invalid_params(format!("not a node's card: {e}")))?;
    type Keys = (Option<String>, Option<String>, Option<String>, i64);
    let keys: Option<Keys> = sqlx::query_as(
        "SELECT public_key, pq_public_key, sign_key, sign_key_proven FROM nodes WHERE tenant = ? AND name = ?",
    )
    .bind(tenant)
    .bind(node)
    .fetch_optional(&app.db)
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    let Some((age, pq, sign, proven)) = keys else { return Err(RpcError::refused("this node isn't enrolled")) };
    if age.as_deref() != Some(card.x25519.as_str()) || pq.as_deref() != Some(card.pq.as_str()) {
        return Err(RpcError::refused("that card's age keys aren't the ones this node joined with"));
    }
    let sign_kid = sign.and_then(|k| URL_SAFE_NO_PAD.decode(k).ok()).map(|k| fleetlayer_plane::kid_of(&k));
    if proven != 1 || sign_kid.as_deref() != Some(card.sign.kid.as_str()) {
        return Err(RpcError::refused("that card's sign key isn't the one this node proved it holds"));
    }
    let body = serde_json::to_string(&card).map_err(|e| RpcError::internal(e.to_string()))?;
    let now = now_ms();
    let mut tx = app.db.begin().await.map_err(|e| RpcError::internal(e.to_string()))?;
    sqlx::query("DELETE FROM chain_cards WHERE received_at < ? OR (tenant = ? AND node = ? AND invite != ?)")
        .bind(now - KEPT_MS)
        .bind(tenant)
        .bind(node)
        .bind(&c.invite)
        .execute(&mut *tx)
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?;
    let held = sqlx::query(
        "INSERT INTO chain_cards (invite, tenant, node, sign_kid, card, tag, received_at) VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (invite) DO UPDATE SET sign_kid = excluded.sign_kid, card = excluded.card, tag = excluded.tag,
           received_at = excluded.received_at
         WHERE chain_cards.tenant = excluded.tenant AND chain_cards.node = excluded.node",
    )
    .bind(&c.invite)
    .bind(tenant)
    .bind(node)
    .bind(&card.sign.kid)
    .bind(&body)
    .bind(&c.tag)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| RpcError::internal(e.to_string()))?;
    if held.rows_affected() != 1 {
        return Err(RpcError::refused("another node holds that invite's card"));
    }
    tx.commit().await.map_err(|e| RpcError::internal(e.to_string()))?;
    Ok(json!({}))
}

/// `GET /v1/chains/cards/{invite}`: `{card, tag}`, or 404 until the node has sent it.
pub async fn get(State(app): State<Arc<App>>, Path(invite): Path<String>) -> Result<Json<Value>, Refusal> {
    off()?;
    if !valid_invite(&invite) {
        return Err(refuse(StatusCode::BAD_REQUEST, "an invite's ID is 32 lowercase hex digits"));
    }
    let row = sqlx::query("SELECT card, tag FROM chain_cards WHERE invite = ? AND received_at >= ?")
        .bind(&invite)
        .bind(now_ms() - KEPT_MS)
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "no node has sent its card under that invite yet"))?;
    let card: Value = serde_json::from_str(&row.get::<String, _>(0)).map_err(internal)?;
    Ok(Json(json!({"card": card, "tag": row.get::<String, _>(1)})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    /// The invite's ID, as `invite-node` printed it.
    pub invite: String,
    pub link: Link,
}

/// `POST /v1/chains/pending`: a node link the person's device signed, with the invite's ID. The node that sent that
/// card under that invite proves it; the plane then takes it, and answers as `POST /v1/chains` does.
pub async fn post(State(app): State<Arc<App>>, body: axum::body::Bytes) -> Result<Json<Value>, Refusal> {
    off()?;
    let p: Pending =
        serde_json::from_slice(&body).map_err(|e| refuse(StatusCode::BAD_REQUEST, format!("not a link: {e}")))?;
    let mut link = p.link;
    let Op::Node { node: card } = &link.link.op else {
        return Err(refuse(StatusCode::BAD_REQUEST, "only a link that adds a node waits for its proof"));
    };
    if link.proof.is_some() {
        return Err(refuse(StatusCode::BAD_REQUEST, "that link has its proof: send it to /v1/chains"));
    }
    let chain_id =
        link.link.chain.clone().ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "a node joins a chain that exists"))?;
    if !valid_invite(&p.invite) {
        return Err(refuse(StatusCode::BAD_REQUEST, "an invite's ID is 32 lowercase hex digits"));
    }
    let sent = sqlx::query("SELECT tenant, node, card FROM chain_cards WHERE invite = ? AND received_at >= ?")
        .bind(&p.invite)
        .bind(now_ms() - KEPT_MS)
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?
        .filter(|r| serde_json::from_str::<chain::Node>(&r.get::<String, _>(2)).ok().as_ref() == Some(card))
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "no node sent that card under that invite: it proves only its own"))?;
    let (tenant, node): (String, String) = (sent.get(0), sent.get(1));
    let counted = sqlx::query("UPDATE chain_cards SET tries = tries + 1 WHERE invite = ? AND tries < ?")
        .bind(&p.invite)
        .bind(PENDING_TRIES)
        .execute(&app.db)
        .await
        .map_err(internal)?;
    if counted.rows_affected() != 1 {
        return Err(refuse(StatusCode::TOO_MANY_REQUESTS, "too many tries for that invite: make a new one"));
    }
    let able = app
        .links
        .contracts
        .lock()
        .await
        .get(&(tenant.clone(), node.clone()))
        .is_some_and(|c| c.capabilities.iter().any(|c| c == CAPABILITY));
    if !able {
        return Err(refuse(
            StatusCode::CONFLICT,
            format!("{node} isn't linked, or runs a Fleetlayer that can't join a chain"),
        ));
    }
    // Only a link at the chain's head now: the node drops its invite when it proves, so a link that can't be taken
    // would spend it for nothing. (One landing in between still can: then make a new invite.)
    let head = crate::chains::state(&app.db, &chain_id)
        .await?
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, format!("there's no chain {chain_id} here")))?;
    if link.link.seq != head.seq + 1 || link.link.prev.as_deref() != Some(head.hash.as_str()) {
        return Err(refuse(StatusCode::CONFLICT, "that link isn't at the chain's head: fetch the chain again"));
    }
    let versions = crate::plane_root::chain(&app.db).await.map_err(internal)?;
    let links = crate::chains::links(&app.db, &chain_id).await?;
    let peer = app
        .links
        .peer(&tenant, &node)
        .await
        .ok_or_else(|| refuse(StatusCode::CONFLICT, format!("{node} isn't linked")))?;
    let ask = l::ChainNodeProof {
        versions: serde_json::to_value(&versions).map_err(internal)?,
        links: serde_json::to_value(&links).map_err(internal)?,
        link: serde_json::to_value(&link).map_err(internal)?,
    };
    let proved: Value = peer
        .request_within(l::method::CHAIN_NODE_PROOF, &ask, PROOF_WITHIN)
        .await
        .map_err(|e| refuse(StatusCode::FORBIDDEN, format!("{node} didn't prove that link: {}", e.message)))?;
    let proof =
        proved["proof"].as_str().ok_or_else(|| refuse(StatusCode::BAD_GATEWAY, format!("{node} sent no proof")))?;
    link.proof = Some(proof.to_string());
    let s = crate::chains::take(&app, &PostLink { link, new_person: None }, crate::chains::now()).await?;
    let _ = sqlx::query("DELETE FROM chain_cards WHERE invite = ?").bind(&p.invite).execute(&app.db).await;
    Ok(Json(crate::chains::summary(&s)))
}

#[cfg(test)]
#[path = "chain_cards_tests.rs"]
mod tests;
