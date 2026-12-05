//! Signing a browser in with its key: a single-use challenge for one key, signed on the key's origin, accepted only
//! while the key is active, its person a member and its origin the plane's dashboard; only a dashboard's token asks.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

use super::*;
use crate::browser_keys::tests::{DASH, PLANE, admin, planted, signed_by, statement, status_of as key_status};
use crate::browser_keys::{b64, enrol};

/// A browser: its key pair, enrolled for `handle` on the dashboard. Its key ID.
async fn browser(app: &App, root: &str, handle: &str, person: &str) -> (EcdsaKeyPair, String) {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let name = if person == "new" { handle } else { "" };
    let e = statement(root, pair.public_key().as_ref(), handle, person, name);
    let Json(v) = enrol(app, &signed_by(1, e), Some(DASH)).await.unwrap();
    (pair, v["kid"].as_str().unwrap().to_string())
}

async fn ask(app: &App, kid: &str) -> String {
    let Json(v) = challenge_for(&app.db, kid, Some(DASH)).await.unwrap();
    assert_eq!(v["plane"].as_str(), Some(PLANE));
    v["challenge"].as_str().unwrap().to_string()
}

fn signed(pair: &EcdsaKeyPair, kid: &str, challenge: &str, origin: &str) -> VerifyRequest {
    let rng = ring::rand::SystemRandom::new();
    let sig = pair.sign(&rng, &login_bytes(PLANE, origin, kid, challenge)).unwrap();
    VerifyRequest { kid: kid.into(), challenge: challenge.into(), origin: origin.into(), sig: b64(sig.as_ref()) }
}

#[test]
fn the_browser_signs_the_plane_origin_key_and_challenge() {
    assert_eq!(
        String::from_utf8(login_bytes(PLANE, DASH, "kid1", "ch")).unwrap(),
        "fleetlayer browser login v1\nplane 29:fp_abcdefghijklmnopqrstuvwxyz\norigin 24:https://dash.example.com\n\
         kid 4:kid1\nchallenge 2:ch\n"
    );
}

#[tokio::test]
async fn a_signed_challenge_signs_the_browser_in_once() {
    let (app, root) = planted().await;
    let (pair, kid) = browser(&app, &root, "lee", "new").await;
    let challenge = ask(&app, &kid).await;
    let r = signed(&pair, &kid, &challenge, DASH);
    let Json(v) = verify_with(&app.db, &r, Some(DASH)).await.unwrap();
    assert_eq!(v["handle"].as_str(), Some("lee"));
    let used: Option<i64> = sqlx::query_scalar("SELECT last_used_at FROM browser_keys WHERE kid = ?")
        .bind(&kid)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(used.is_some());
    // The same challenge again: used up
    assert_eq!(verify_with(&app.db, &r, Some(DASH)).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let Json(s) = status_of(&app.db, &kid, Some(DASH)).await.unwrap();
    assert_eq!(s["handle"].as_str(), Some("lee"));
}

#[tokio::test]
async fn a_challenge_is_for_one_key_one_origin_and_a_minute() {
    let (app, root) = planted().await;
    let (pair, kid) = browser(&app, &root, "lee", "new").await;
    let (other, other_kid) = browser(&app, &root, "lee", "existing").await;
    let refused = |r: Result<Json<Value>, Refusal>| r.unwrap_err().0;
    // Signed by another key, or for another key's challenge
    let c = ask(&app, &kid).await;
    assert_eq!(refused(verify_with(&app.db, &signed(&other, &kid, &c, DASH), Some(DASH)).await), StatusCode::FORBIDDEN);
    let c = ask(&app, &kid).await;
    let r = signed(&other, &other_kid, &c, DASH);
    assert_eq!(refused(verify_with(&app.db, &r, Some(DASH)).await), StatusCode::FORBIDDEN);
    // From another origin, even signed for it
    let c = ask(&app, &kid).await;
    let r = signed(&pair, &kid, &c, "https://evil.example.com");
    assert_eq!(refused(verify_with(&app.db, &r, Some(DASH)).await), StatusCode::FORBIDDEN);
    // Expired
    let c = ask(&app, &kid).await;
    sqlx::query("UPDATE browser_challenges SET expires_at = ?").bind(now_ms() - 1).execute(&app.db).await.unwrap();
    assert_eq!(refused(verify_with(&app.db, &signed(&pair, &kid, &c, DASH), Some(DASH)).await), StatusCode::FORBIDDEN);
    // At most five waiting for one key: asking for more drops the oldest, so the newest still signs in
    let oldest = ask(&app, &kid).await;
    for _ in 0..MAX_WAITING {
        ask(&app, &kid).await;
    }
    let waiting: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM browser_challenges WHERE kid = ?")
        .bind(&kid)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(waiting, MAX_WAITING);
    assert_eq!(
        refused(verify_with(&app.db, &signed(&pair, &kid, &oldest, DASH), Some(DASH)).await),
        StatusCode::FORBIDDEN
    );
    let newest = ask(&app, &kid).await;
    assert!(verify_with(&app.db, &signed(&pair, &kid, &newest, DASH), Some(DASH)).await.is_ok());
    assert!(challenge_for(&app.db, &other_kid, Some(DASH)).await.is_ok());
}

#[tokio::test]
async fn a_revoked_key_a_removed_person_or_a_moved_dashboard_signs_nobody_in() {
    let (app, root) = planted().await;
    let (pair, kid) = browser(&app, &root, "lee", "new").await;
    let (_, sam) = browser(&app, &root, "sam", "new").await;
    let refused = |r: Result<Json<Value>, Refusal>| r.unwrap_err().0;
    // The dashboard moved: the key was paired on the old one
    assert_eq!(refused(challenge_for(&app.db, &kid, Some("https://new.example.com")).await), StatusCode::FORBIDDEN);
    assert_eq!(refused(status_of(&app.db, &kid, Some("https://new.example.com")).await), StatusCode::FORBIDDEN);
    assert_eq!(refused(status_of(&app.db, &kid, None).await), StatusCode::FORBIDDEN);
    // Revoked between the challenge and the answer
    let c = ask(&app, &kid).await;
    let Json(_) =
        crate::browser_keys::delete(State(app.clone()), admin(), Path(kid.clone()), Default::default()).await.unwrap();
    assert_eq!(key_status(&app, &kid).await, "revoked");
    assert_eq!(refused(verify_with(&app.db, &signed(&pair, &kid, &c, DASH), Some(DASH)).await), StatusCode::FORBIDDEN);
    assert_eq!(refused(status_of(&app.db, &kid, Some(DASH)).await), StatusCode::FORBIDDEN);
    // Sam's person removed by hand (not through member_remove, which revokes): the key alone isn't enough
    sqlx::query("UPDATE members SET removed_at = 1 WHERE handle = 'sam'").execute(&app.db).await.unwrap();
    assert_eq!(refused(status_of(&app.db, &sam, Some(DASH)).await), StatusCode::FORBIDDEN);
    assert_eq!(refused(challenge_for(&app.db, &sam, Some(DASH)).await), StatusCode::FORBIDDEN);
}

async fn token(app: &App, scope: &str) -> HeaderMap {
    let token =
        crate::db::add_token(&app.db, crate::db::DEFAULT_TENANT, &format!("dash-{scope}"), scope).await.unwrap();
    let mut h = HeaderMap::new();
    h.insert("authorization", format!("Bearer {token}").parse().unwrap());
    h
}

#[tokio::test]
async fn only_a_view_only_dashboards_token_asks() {
    let (app, root) = planted().await;
    let (_, kid) = browser(&app, &root, "lee", "new").await;
    let challenge_req = || Json(ChallengeRequest { kid: kid.clone() });
    let verify_req =
        || Json(VerifyRequest { kid: kid.clone(), challenge: "c".into(), origin: DASH.into(), sig: "s".into() });
    let view = token(&app, "view").await;
    for (headers, want) in [
        (HeaderMap::new(), StatusCode::UNAUTHORIZED),
        (admin(), StatusCode::FORBIDDEN),
        (token(&app, "delegate").await, StatusCode::FORBIDDEN),
        (token(&app, "read").await, StatusCode::FORBIDDEN),
    ] {
        let e = challenge(State(app.clone()), headers.clone(), challenge_req()).await.unwrap_err();
        assert_eq!(e.0, want);
        let e = verify(State(app.clone()), headers.clone(), verify_req()).await.unwrap_err();
        assert_eq!(e.0, want);
        let e = status(State(app.clone()), headers, Path(kid.clone())).await.unwrap_err();
        assert_eq!(e.0, want);
        assert!(!e.1.contains("pair the browser again"), "refused for the token: {}", e.1);
    }
    // The view token gets past, to the plane's own dashboard setting (none in tests): the key can't sign in there
    let e = status(State(app.clone()), view.clone(), Path(kid.clone())).await.unwrap_err();
    assert_eq!(e.0, StatusCode::FORBIDDEN);
    assert!(e.1.contains("pair the browser again"), "{}", e.1);
    let e = challenge(State(app.clone()), view, challenge_req()).await.unwrap_err();
    assert!(e.1.contains("pair the browser again"), "{}", e.1);
}

#[tokio::test]
async fn only_a_signature_counts_as_use_and_a_key_unused_for_90_days_signs_nobody_in() {
    let (app, root) = planted().await;
    let (pair, kid) = browser(&app, &root, "lee", "new").await;
    let used = || async {
        sqlx::query_scalar::<_, Option<i64>>("SELECT last_used_at FROM browser_keys WHERE kid = ?")
            .bind(&kid)
            .fetch_one(&app.db)
            .await
            .unwrap()
    };
    // Rechecks don't count
    let _ = status_of(&app.db, &kid, Some(DASH)).await.unwrap();
    assert_eq!(used().await, None);
    // A signature does, written at most once an hour
    let c = ask(&app, &kid).await;
    let _ = verify_with(&app.db, &signed(&pair, &kid, &c, DASH), Some(DASH)).await.unwrap();
    let first = used().await.expect("used");
    sqlx::query("UPDATE browser_keys SET last_used_at = ?").bind(first - 1_000).execute(&app.db).await.unwrap();
    let c = ask(&app, &kid).await;
    let _ = verify_with(&app.db, &signed(&pair, &kid, &c, DASH), Some(DASH)).await.unwrap();
    assert_eq!(used().await, Some(first - 1_000), "within the hour: not written again");
    // Unused for 90 days, before the sweep revokes it: refused, and nothing revives it
    let old = now_ms() - crate::browser_keys::IDLE_EXPIRY_MS - 1;
    sqlx::query("UPDATE browser_keys SET last_used_at = ?").bind(old).execute(&app.db).await.unwrap();
    let refused = |r: Result<Json<Value>, Refusal>| r.unwrap_err().0;
    assert_eq!(refused(status_of(&app.db, &kid, Some(DASH)).await), StatusCode::FORBIDDEN);
    assert_eq!(refused(challenge_for(&app.db, &kid, Some(DASH)).await), StatusCode::FORBIDDEN);
    assert_eq!(used().await, Some(old));
    assert_eq!(crate::devices::problems(&app.db).await.len(), 0, "not overdue for the sweep yet");
}
