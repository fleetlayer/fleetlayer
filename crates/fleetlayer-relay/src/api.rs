//! The relay's own API, on its own name: claiming a name, the tunnel, and opening each connection's side.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::json;

use crate::names::{self, Claim};
use crate::refusals::Reason;
use crate::{Frame, Relay};

/// How long a control plane has to sign the tunnel's nonce.
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// A ping this often keeps the tunnel open through NATs and finds a dead one.
const PING_EVERY: Duration = Duration::from_secs(30);
/// No frame at all (pongs included) for this long ends the tunnel.
const SILENCE: Duration = Duration::from_secs(95);

pub fn router(relay: Arc<Relay>) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/healthz", get(healthz))
        .route("/v1/names", post(claim).layer(DefaultBodyLimit::max(1024)))
        .route("/v1/tunnel", get(tunnel))
        .route("/v1/accept/{id}", get(accept))
        .layer(axum::middleware::from_fn(fleetlayer_web::style_errors))
        .with_state(relay)
}

async fn home() -> Response {
    fleetlayer_web::pane_response(
        StatusCode::OK,
        "Fleetlayer relay",
        None,
        "Fleetlayer relay",
        "<p>This relay gives computers running <a href=\"https://fleetlayer.ai\">Fleetlayer</a> an https address, so \
         their owners' phones can reach them. It passes each connection through to that computer without opening \
         it: the computer holds the certificate for its address.</p><p>Report abuse of an address here to \
         <a href=\"mailto:abuse@fleetlayer.ai\">abuse@fleetlayer.ai</a>.</p>",
    )
}

async fn healthz(State(relay): State<Arc<Relay>>) -> Response {
    let health = relay.health();
    let status = if health["ok"] == true { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE };
    (status, Json(health)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimRequest {
    /// The control plane's Ed25519 public key, base64.
    key: String,
}

async fn claim(
    State(relay): State<Arc<Relay>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(req): Json<ClaimRequest>,
) -> Response {
    let key = match STANDARD.decode(req.key.as_bytes()) {
        Ok(k) if k.len() == 32 => k,
        _ => return (StatusCode::BAD_REQUEST, "key: an Ed25519 public key, 32 bytes in base64").into_response(),
    };
    let client = relay.client_ip(peer);
    if relay.client_blocked(client) {
        relay.refused(Reason::BlockedClient);
        return (StatusCode::FORBIDDEN, "this address is blocked").into_response();
    }
    let by = names::address_hash(&relay.salt, client);
    let limits = &relay.cfg.limits;
    let caps = names::Caps { per_day: limits.names_per_address_per_day, per_week: limits.names_per_week };
    match names::claim(&relay.db, &key, &by, Relay::now(), caps).await {
        Ok(Claim::Name { label, new }) => {
            if new {
                tracing::info!(label, "a new name");
                relay.week_full.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            let status = if new { StatusCode::CREATED } else { StatusCode::OK };
            (status, Json(json!({ "label": label, "address": relay.address(&label) }))).into_response()
        }
        Ok(Claim::TooMany) => {
            relay.refused(Reason::DailyLimit);
            (StatusCode::TOO_MANY_REQUESTS, "this address has claimed its names for today").into_response()
        }
        Ok(Claim::WeekFull { frees_at }) => {
            relay.refused(Reason::WeekFull);
            if !relay.week_full.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(
                    per_week = limits.names_per_week,
                    frees_at,
                    "the relay has given out this week's new names: claims are refused until older ones leave the 7 days"
                );
            }
            (StatusCode::SERVICE_UNAVAILABLE, week_full_message(frees_at)).into_response()
        }
        Ok(Claim::Blocked(_)) => {
            relay.refused(Reason::BlockedKey);
            (StatusCode::FORBIDDEN, "this key's name is blocked").into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "claiming a name failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// What a control plane refused for the week's cap is told: the day a name frees up (in UTC), and the way round it.
fn week_full_message(frees_at: i64) -> String {
    let again = jiff::Timestamp::from_second(frees_at)
        .map(|t| format!("Try again on {}", t.strftime("%A %-d %b")))
        .unwrap_or_else(|_| "Try again next week".to_owned());
    format!(
        "the relay has given out all its new names for this week. {again}, or connect this machine with Tailscale \
         instead: fleetlayer.ai/docs/guides/your-phone/"
    )
}

#[test]
fn week_full_names_the_day() {
    // Noon UTC on 15 Dec 2026.
    let msg = week_full_message(1_797_336_000);
    assert!(msg.contains("Try again on Tuesday 15 Dec, or connect"), "{msg}");
    assert!(msg.contains("fleetlayer.ai/docs/guides/your-phone/"), "{msg}");
}

async fn tunnel(State(relay): State<Arc<Relay>>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(4096).on_upgrade(move |ws| async move {
        if let Err(why) = serve_tunnel(relay, ws).await {
            tracing::debug!(why, "a tunnel ended");
        }
    })
}

async fn send(ws: &mut WebSocket, frame: &Frame) -> Result<(), &'static str> {
    let text = serde_json::to_string(frame).expect("frames serialise");
    ws.send(Message::Text(text.into())).await.map_err(|_| "the tunnel broke")
}

/// Closes with a reason the control plane logs and shows.
async fn refuse(mut ws: WebSocket, reason: &'static str) -> Result<(), &'static str> {
    let frame = axum::extract::ws::CloseFrame { code: 4003, reason: reason.into() };
    let _ = ws.send(Message::Close(Some(frame))).await;
    Err(reason)
}

async fn serve_tunnel(relay: Arc<Relay>, mut ws: WebSocket) -> Result<(), &'static str> {
    let nonce = STANDARD.encode(rand::random::<[u8; 32]>());
    send(&mut ws, &Frame::Hello { nonce: nonce.clone() }).await?;
    let auth = match tokio::time::timeout(AUTH_TIMEOUT, ws.recv()).await {
        Ok(Some(Ok(Message::Text(t)))) => serde_json::from_str::<Frame>(&t).ok(),
        _ => None,
    };
    let Some(Frame::Auth { name: label, sig }) = auth else {
        return refuse(ws, "expected auth").await;
    };
    let Ok(Some((key, blocked))) = names::key_of(&relay.db, &label).await else {
        return refuse(ws, "unknown name").await;
    };
    let sig = STANDARD.decode(sig.as_bytes()).unwrap_or_default();
    let public = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key);
    if public.verify(&crate::auth_message(&label, &nonce), &sig).is_err() {
        return refuse(ws, "bad signature").await;
    }
    if blocked.is_some() {
        return refuse(ws, "this name is blocked").await;
    }
    let (frames, mut queued) = tokio::sync::mpsc::channel(64);
    let Ok(t) = relay.add_tunnel(&label, frames).await else {
        return refuse(ws, "the relay couldn't register the tunnel").await;
    };
    tracing::info!(label, "tunnel open");
    let result = async {
        send(&mut ws, &Frame::Ready { address: relay.address(&label) }).await?;
        let mut ping = tokio::time::interval(PING_EVERY);
        let mut heard = tokio::time::Instant::now();
        loop {
            tokio::select! {
                frame = queued.recv() => match frame {
                    Some(f) => send(&mut ws, &f).await?,
                    None => return Err("replaced"),
                },
                msg = ws.recv() => match msg {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return Ok(()),
                    Some(Ok(_)) => heard = tokio::time::Instant::now(),
                },
                _ = ping.tick() => {
                    if heard.elapsed() > SILENCE {
                        return Err("the control plane went silent");
                    }
                    ws.send(Message::Ping(Vec::new().into())).await.map_err(|_| "the tunnel broke")?;
                }
                () = t.kick.notified() => {
                    let frame = axum::extract::ws::CloseFrame { code: 4000, reason: "replaced or blocked".into() };
                    let _ = ws.send(Message::Close(Some(frame))).await;
                    return Err("replaced or blocked");
                }
            }
        }
    }
    .await;
    relay.remove_tunnel(&label, &t).await;
    tracing::info!(label, "tunnel closed");
    result
}

async fn accept(State(relay): State<Arc<Relay>>, Path(id): Path<String>, ws: WebSocketUpgrade) -> Response {
    let Some(waiting) = relay.pending.lock().expect("pending").remove(&id) else {
        return (StatusCode::NOT_FOUND, "no connection waits under that id").into_response();
    };
    ws.max_message_size(1 << 20).on_upgrade(move |ws| async move {
        let _ = waiting.send(ws);
    })
}
