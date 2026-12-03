//! The plane's identity for federation, stage 1 (`docs/plane-identity.md`): its public card, signed by the plane
//! signer plugin on the node `control.yaml` names (`plane_signer: {node, plugin}`), which holds the key. This control
//! plane never holds the key: it asks for a freshly signed card every hour, checks it, keeps the newest in memory, and
//! serves it at `/.well-known/fleetlayer-plane`. `/healthz` warns 12 hours before the card expires and fails once it
//! has.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::Json;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use fleetlayer_protocol::link as l;
use serde_json::Value;

use crate::App;

static SIGNER: OnceLock<Option<(String, String)>> = OnceLock::new();
static CARD: Mutex<Option<(fleetlayer_plane::Signed, fleetlayer_plane::Card)>> = Mutex::new(None);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// How often a fresh card is asked for.
const REFRESH: Duration = Duration::from_secs(3600);
/// How long before a card expires `/healthz` warns.
const WARN_BEFORE_SECS: i64 = 12 * 3600;

pub fn configure(signer: Option<(String, String)>) {
    let _ = SIGNER.set(signer);
}

fn signer() -> Option<&'static (String, String)> {
    SIGNER.get().and_then(|s| s.as_ref())
}

/// Ask the signer for a card, check it and keep it. A card for another plane than the one kept (a signer swapped
/// out underneath) is refused: the plane's ID never changes.
pub async fn refresh(app: &App) -> Result<(), String> {
    let Some((node, plugin)) = signer() else { return Ok(()) };
    let peer = app
        .links
        .peer(crate::db::DEFAULT_TENANT, node)
        .await
        .ok_or_else(|| format!("the plane signer's node {node} isn't linked"))?;
    let v: Value = peer
        .request_within(l::method::PLANE_CARD, &l::PlaneCard { plugin: plugin.clone() }, Duration::from_secs(15))
        .await
        .map_err(|e| format!("the plane signer on {node}: {}", e.message))?;
    take(&v["card"], jiff::Timestamp::now().as_second())
}

/// Check a signed card and keep it.
pub fn take(card: &Value, now: i64) -> Result<(), String> {
    let signed: fleetlayer_plane::Signed =
        serde_json::from_value(card.clone()).map_err(|e| format!("the signer's answer isn't a card: {e}"))?;
    let checked = fleetlayer_plane::check_card(&signed, now)?;
    let mut kept = CARD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, old)) = kept.as_ref()
        && old.id != checked.id
    {
        return Err(format!("the signer gave a card for plane {}, and this plane is {}", checked.id, old.id));
    }
    *kept = Some((signed, checked));
    Ok(())
}

/// Every hour, a fresh card; a failure is kept for `/healthz` and tried again in five minutes.
pub async fn run(app: Arc<App>) {
    if signer().is_none() {
        return;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    loop {
        let r = refresh(&app).await;
        let wait = match &r {
            Ok(()) => REFRESH,
            Err(e) => {
                tracing::warn!("refreshing the plane's card: {e}");
                Duration::from_secs(300)
            }
        };
        *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = r.err();
        tokio::time::sleep(wait).await;
    }
}

/// What `/healthz` says about the card: nothing without a signer, a warning when it expires within 12 hours, a
/// failure when there's none or it has expired.
pub fn problem(now: i64) -> Option<String> {
    signer()?;
    let last = LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let why = last.map(|e| format!(" (last try: {e})")).unwrap_or_default();
    match CARD.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        None => Some(format!("the plane has no card yet from its signer{why}")),
        Some((_, c)) if c.expires <= now => Some(format!("the plane's card expired{why}")),
        Some((_, c)) if c.expires - now <= WARN_BEFORE_SECS => {
            Some(format!("the plane's card expires in {} hours{why}", (c.expires - now) / 3600))
        }
        _ => None,
    }
}

/// `GET /.well-known/fleetlayer-plane`: the public card (`{card}`), or 404 saying why there's none.
pub async fn well_known() -> axum::response::Response {
    let now = jiff::Timestamp::now().as_second();
    let kept = CARD.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match kept {
        Some((signed, card)) if card.expires > now => {
            ([(axum::http::header::CACHE_CONTROL, "public, max-age=300")], Json(serde_json::json!({"card": signed})))
                .into_response()
        }
        _ if signer().is_none() => {
            (StatusCode::NOT_FOUND, "this plane has no plane signer set up (plane_signer in control.yaml)\n")
                .into_response()
        }
        _ => (StatusCode::NOT_FOUND, "this plane's card isn't available now: its signer hasn't answered\n")
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_checked_kept_and_never_swapped_for_another_plane() {
        let (g, r) = (fleetlayer_plane::Key::generate().unwrap(), fleetlayer_plane::Key::generate().unwrap());
        let now = 1_800_000_000;
        let card = |g: &fleetlayer_plane::Key, r: &fleetlayer_plane::Key| {
            let c = fleetlayer_plane::Card {
                v: 1,
                id: fleetlayer_plane::plane_id(&g.public(), &r.public()),
                genesis: fleetlayer_plane::public_b64(&g.public()),
                recovery_hash: fleetlayer_plane::recovery_hash_b64(&r.public()),
                history: vec![],
                keys: vec![fleetlayer_plane::KeyState {
                    kid: g.kid(),
                    ed25519: fleetlayer_plane::public_b64(&g.public()),
                    since: 0,
                    until: None,
                }],
                issued: now,
                expires: now + fleetlayer_plane::CARD_LIFE_SECS,
            };
            serde_json::to_value(g.sign(fleetlayer_plane::DOMAIN_CARD, &serde_json::to_value(c).unwrap())).unwrap()
        };
        take(&card(&g, &r), now).unwrap();
        let other = (fleetlayer_plane::Key::generate().unwrap(), fleetlayer_plane::Key::generate().unwrap());
        assert!(take(&card(&other.0, &other.1), now).unwrap_err().contains("this plane is"));
        let mut forged = card(&g, &r);
        forged["payload"]["expires"] = serde_json::json!(now + 2 * fleetlayer_plane::CARD_LIFE_SECS);
        assert!(take(&forged, now).is_err(), "a changed card doesn't verify");
    }
}
