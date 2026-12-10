//! Device chains at the control plane: links taken only when they extend the stored chain, one chain per owner, a
//! root admin's link only under the root's latest version, a person made by their own first link, and devices signed
//! in with a chain key whose tokens end the moment the key leaves the chain.

use axum::http::HeaderValue;
use fleetlayer_plane::Key;
use fleetlayer_plane::chain::{Device, Draft, Kind};
use fleetlayer_plane::root::{Admin, Alg};

use super::*;
use crate::browser_keys::tests::{PLANE, ed, planted};

const PERSON: &str = "p_owner0000000000000000";

fn at() -> i64 {
    now_ms() / 1000
}

fn cli(n: u8, label: &str) -> Device {
    Device { key: ed(n).1, kind: Kind::Cli, label: label.into(), login: None }
}

fn draft(root: &str, before: Option<&chain::State>, op: Op, by: By) -> Draft {
    Draft {
        plane: PLANE.into(),
        root: root.into(),
        owner: Owner::Person { id: PERSON.into() },
        chain: before.map(|s| s.chain.clone()),
        seq: before.map_or(1, |s| s.seq + 1),
        prev: before.map(|s| s.hash.clone()),
        at: at(),
        op,
        by,
    }
}

/// Signed by `ed(signer)`, with `ed(proof)`'s proof.
fn signed(d: Draft, signer: u8, proof: Option<u8>) -> Link {
    let bytes = d.bytes();
    let sig = ed(signer).0.sign_raw(&bytes);
    let p = proof.map(|n| ed(n).0.sign_raw(&bytes));
    d.signed(&sig, p.as_ref().map(|p| p.as_slice()))
}

fn post(link: Link, new_person: Option<&str>) -> PostLink {
    PostLink { link, new_person: new_person.map(|h| NewPerson { handle: h.into(), name: None }) }
}

/// A plane whose root admin `ed(1)` started its own chain, as the owner: the chain's state.
pub(crate) async fn started() -> (Arc<App>, String, chain::State) {
    configure(true);
    let (app, root) = planted().await;
    let first = signed(
        draft(&root, None, Op::Add { device: cli(1, "laptop") }, By::Admin { kid: ed(1).1.kid, root_version: 1 }),
        1,
        None,
    );
    let s = take(&app, &post(first, Some("owner")), at()).await.unwrap();
    (app, root, s)
}

/// Sign `kid`'s key `ed(n)` in on the chain: its device token.
pub(crate) async fn sign_in(app: &App, s: &chain::State, n: u8, label: &str) -> Result<String, Refusal> {
    let kid = ed(n).1.kid;
    let Json(c) = challenge_for(&app.db, &s.chain, &kid).await?;
    let ch = c["challenge"].as_str().unwrap();
    let sig = ed(n).0.sign_raw(&chain::login_bytes(PLANE, &s.root, &s.chain, &kid, ch, label));
    let r = VerifyRequest {
        chain: s.chain.clone(),
        kid,
        challenge: ch.into(),
        label: label.into(),
        sig: crate::browser_keys::b64(&sig),
    };
    let Json(v) = verify(&app.db, &r).await?;
    Ok(v["token"].as_str().unwrap().to_string())
}

async fn device_of(app: &App, token: &str) -> Result<Option<crate::devices::Device>, Refusal> {
    let mut h = HeaderMap::new();
    h.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
    crate::devices::of(app, &h).await
}

#[tokio::test]
async fn a_root_admins_own_first_link_makes_them_an_admin_member() {
    let (app, _, s) = started().await;
    assert_eq!(s.seq, 1);
    let role: String =
        sqlx::query_scalar("SELECT role FROM members WHERE person = ?").bind(PERSON).fetch_one(&app.db).await.unwrap();
    assert_eq!(role, "admin");
    assert_eq!(chain_of(&app.db, &format!("person:{PERSON}")).await.unwrap(), Some(s.chain.clone()));
    assert_eq!(state(&app.db, &s.chain).await.unwrap(), Some(s));
}

/// sc-9497: each link taken is logged in the key transparency log with it, by its chain, number and hash.
#[tokio::test]
async fn every_link_taken_is_in_the_key_log() {
    let (app, root, s) = started().await;
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "desktop") }, By::Device { kid: ed(1).1.kid });
    let second = signed(d, 1, Some(2));
    let s2 = take(&app, &post(second, None), at()).await.unwrap();
    let rows: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT subject, record_seq, hash FROM key_leaves WHERE kind = 'chain-link' ORDER BY record_seq",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert_eq!(rows, vec![(s.chain.clone(), 1, s.hash.clone()), (s.chain.clone(), 2, s2.hash.clone())]);
}

#[tokio::test]
async fn one_chain_per_owner_and_new_people_only_by_name() {
    let (app, root, _) = started().await;
    // Another first link for the same person.
    let again = signed(
        draft(&root, None, Op::Add { device: cli(2, "other") }, By::Admin { kid: ed(1).1.kid, root_version: 1 }),
        1,
        Some(2),
    );
    assert_eq!(take(&app, &post(again, None), at()).await.unwrap_err().0, StatusCode::CONFLICT);
    // Someone the plane doesn't have, without newPerson.
    let mut d = draft(&root, None, Op::Add { device: cli(3, "x") }, By::Admin { kid: ed(1).1.kid, root_version: 1 });
    d.owner = Owner::Person { id: "p_nobody00000000000000".into() };
    assert_eq!(take(&app, &post(signed(d, 1, Some(3)), None), at()).await.unwrap_err().0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_link_is_taken_only_as_the_chain_and_root_allow() {
    let (app, root, s) = started().await;
    // A root version that isn't the latest (or doesn't exist).
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "b") }, By::Admin { kid: ed(1).1.kid, root_version: 2 });
    assert_eq!(take(&app, &post(signed(d, 1, Some(2)), None), at()).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    // Signed by a key that isn't on the chain.
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "b") }, By::Device { kid: ed(5).1.kid });
    assert_eq!(take(&app, &post(signed(d, 5, Some(2)), None), at()).await.unwrap_err().0, StatusCode::FORBIDDEN);
    // A signature that doesn't match.
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "b") }, By::Device { kid: ed(1).1.kid });
    let mut l = signed(d, 1, Some(2));
    if let Op::Add { device } = &mut l.link.op {
        device.label = "changed".into();
    }
    assert_eq!(take(&app, &post(l, None), at()).await.unwrap_err().0, StatusCode::FORBIDDEN);
    // newPerson only with a first link.
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "b") }, By::Device { kid: ed(1).1.kid });
    assert_eq!(take(&app, &post(signed(d, 1, Some(2)), Some("x")), at()).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    // The same link twice: the second doesn't follow the first.
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "b") }, By::Device { kid: ed(1).1.kid });
    let l = signed(d, 1, Some(2));
    take(&app, &post(l.clone(), None), at()).await.unwrap();
    assert_eq!(take(&app, &post(l, None), at()).await.unwrap_err().0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_device_signs_in_with_its_chain_key_until_the_key_is_revoked() {
    let (app, root, s) = started().await;
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "desktop") }, By::Device { kid: ed(1).1.kid });
    let s2 = take(&app, &post(signed(d, 1, Some(2)), None), at()).await.unwrap();
    let token = sign_in(&app, &s2, 2, "desktop").await.unwrap();
    let dev = device_of(&app, &token).await.unwrap().unwrap();
    assert_eq!((dev.person.as_str(), dev.handle.as_str()), (PERSON, "owner"));

    // Revoked by the laptop: the token stops at once, and its row goes.
    let d = draft(&root, Some(&s2), Op::Revoke { kid: ed(2).1.kid }, By::Device { kid: ed(1).1.kid });
    take(&app, &post(signed(d, 1, None), None), at()).await.unwrap();
    assert!(device_of(&app, &token).await.is_err());
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE chain_kid = ?")
        .bind(ed(2).1.kid)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
    // And it can't ask to sign in again.
    assert_eq!(sign_in(&app, &s2, 2, "desktop").await.unwrap_err().0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_token_ends_even_before_its_row_is_deleted() {
    let (app, root, s) = started().await;
    let token = sign_in(&app, &s, 1, "laptop").await.unwrap();
    assert!(device_of(&app, &token).await.unwrap().is_some());
    // As if the clean-up after a revoke hadn't run: only the chain's keys changed.
    sqlx::query("DELETE FROM chain_keys WHERE chain = ?").bind(&s.chain).execute(&app.db).await.unwrap();
    assert!(device_of(&app, &token).await.is_err());
    let _ = root;
}

#[tokio::test]
async fn a_challenge_works_once_for_its_key_and_its_label() {
    let (app, _, s) = started().await;
    let kid = ed(1).1.kid;
    let Json(c) = challenge_for(&app.db, &s.chain, &kid).await.unwrap();
    let ch = c["challenge"].as_str().unwrap().to_string();
    let sig = ed(1).0.sign_raw(&chain::login_bytes(PLANE, &s.root, &s.chain, &kid, &ch, "laptop"));
    let req = |label: &str| VerifyRequest {
        chain: s.chain.clone(),
        kid: kid.clone(),
        challenge: ch.clone(),
        label: label.into(),
        sig: crate::browser_keys::b64(&sig),
    };
    // Another label than the one signed: refused, without spending the challenge (only the key's signature can).
    assert_eq!(verify(&app.db, &req("other")).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chain_challenges").fetch_one(&app.db).await.unwrap();
    assert_eq!(stored, 0);
    let Json(_) = verify(&app.db, &req("laptop")).await.unwrap();
    assert_eq!(verify(&app.db, &req("laptop")).await.unwrap_err().0, StatusCode::FORBIDDEN);
    // A key that isn't on any chain gets no challenge.
    assert_eq!(challenge_for(&app.db, &s.chain, &ed(7).1.kid).await.unwrap_err().0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn nodes_and_browsers_never_sign_in() {
    let (app, root, s) = started().await;
    let rng = ring::rand::SystemRandom::new();
    let doc =
        ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let pair =
        ring::signature::EcdsaKeyPair::from_pkcs8(&ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng)
            .unwrap();
    let key = Admin::new(Alg::ES256, ring::signature::KeyPair::public_key(&pair).as_ref()).unwrap();
    let browser = Device { key: key.clone(), kind: Kind::Browser, label: "Chrome".into(), login: None };
    let d = draft(&root, Some(&s), Op::Add { device: browser }, By::Device { kid: ed(1).1.kid });
    let bytes = d.bytes();
    let l = d.signed(&ed(1).0.sign_raw(&bytes), Some(pair.sign(&rng, &bytes).unwrap().as_ref()));
    let s2 = take(&app, &post(l, None), at()).await.unwrap();
    assert_eq!(challenge_for(&app.db, &s2.chain, &key.kid).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let _ = Key::from_seed(&[0; 32]);
}

#[tokio::test]
async fn asking_for_challenges_never_pushes_out_anyone_elses() {
    let (app, _, s) = started().await;
    let kid = ed(1).1.kid;
    let Json(c) = challenge_for(&app.db, &s.chain, &kid).await.unwrap();
    let ch = c["challenge"].as_str().unwrap().to_string();
    // Someone else asks for many more for the same key.
    for _ in 0..50 {
        let Json(_) = challenge_for(&app.db, &s.chain, &kid).await.unwrap();
    }
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chain_challenges").fetch_one(&app.db).await.unwrap();
    assert_eq!(stored, 0, "making a challenge stores nothing");
    let sig = ed(1).0.sign_raw(&chain::login_bytes(PLANE, &s.root, &s.chain, &kid, &ch, "laptop"));
    let r = VerifyRequest {
        chain: s.chain.clone(),
        kid: kid.clone(),
        challenge: ch.clone(),
        label: "laptop".into(),
        sig: crate::browser_keys::b64(&sig),
    };
    let Json(_) = verify(&app.db, &r).await.unwrap();
    // Once only.
    assert_eq!(verify(&app.db, &r).await.unwrap_err().0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_challenge_is_only_ever_one_this_plane_made_for_that_key() {
    let (app, root, s) = started().await;
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "desktop") }, By::Device { kid: ed(1).1.kid });
    let s2 = take(&app, &post(signed(d, 1, Some(2)), None), at()).await.unwrap();
    let k1 = ed(1).1.kid;
    let k2 = ed(2).1.kid;
    let Json(c) = challenge_for(&app.db, &s2.chain, &k1).await.unwrap();
    let ch = c["challenge"].as_str().unwrap().to_string();
    let now = now_ms();
    assert!(challenge_ok(&s2.chain, &k1, &ch, now).is_some());
    // Not for another key, not once expired, not made up, not altered.
    assert!(challenge_ok(&s2.chain, &k2, &ch, now).is_none());
    assert!(challenge_ok(&s2.chain, &k1, &ch, now + CHALLENGE_MS + 1).is_none());
    assert!(challenge_ok(&s2.chain, &k1, &crate::browser_keys::b64(&[7u8; 32]), now).is_none());
    let mut bytes = crate::browser_keys::unb64(&ch).unwrap();
    bytes[0] ^= 1;
    assert!(challenge_ok(&s2.chain, &k1, &crate::browser_keys::b64(&bytes), now).is_none());
    // Signed by key 2 over key 1's challenge: refused.
    let sig = ed(2).0.sign_raw(&chain::login_bytes(PLANE, &s2.root, &s2.chain, &k2, &ch, "desktop"));
    let r = VerifyRequest {
        chain: s2.chain.clone(),
        kid: k2,
        challenge: ch,
        label: "desktop".into(),
        sig: crate::browser_keys::b64(&sig),
    };
    assert_eq!(verify(&app.db, &r).await.unwrap_err().0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_new_root_version_is_dated_after_every_admin_link() {
    let (app, _, s) = started().await;
    let roots = roots(&app.db).await.unwrap();
    let latest = roots.last().unwrap();
    let first_at: i64 = sqlx::query_scalar("SELECT admin_at FROM device_chains WHERE chain = ? AND seq = 1")
        .bind(&s.chain)
        .fetch_one(&app.db)
        .await
        .unwrap();
    let v =
        |t: i64| fleetlayer_plane::root::next_by_admin(latest, &ed(1).1.kid, vec![ed(1).1, ed(3).1], t).sign(&ed(1).0);
    let early = crate::plane_root::accept(&app.db, Some(PLANE), None, &v(first_at), now_ms() / 1000).await;
    assert_eq!(early.unwrap_err().0, StatusCode::CONFLICT);
    crate::plane_root::accept(&app.db, Some(PLANE), None, &v(first_at + 1), now_ms() / 1000).await.unwrap();
}

#[tokio::test]
async fn a_revoke_removes_the_approver_keys_its_devices_enrolled_in_the_same_link() {
    let (app, root, s) = started().await;
    let d = draft(&root, Some(&s), Op::Add { device: cli(2, "desktop") }, By::Device { kid: ed(1).1.kid });
    let s2 = take(&app, &post(signed(d, 1, Some(2)), None), at()).await.unwrap();
    let token = sign_in(&app, &s2, 2, "desktop").await.unwrap();
    let dev = device_of(&app, &token).await.unwrap().unwrap();
    sqlx::query(
        "INSERT INTO approver_keys (id, tenant, handle, person, name, node, sign_key, read_key, status, request,
           created_at, device)
         VALUES ('ak_1', ?, 'owner', ?, 'desktop', 'device desktop', 's', 'r', 'active', '{}', 0, ?)",
    )
    .bind(DEFAULT_TENANT)
    .bind(PERSON)
    .bind(&dev.id)
    .execute(&app.db)
    .await
    .unwrap();
    let d = draft(&root, Some(&s2), Op::Revoke { kid: ed(2).1.kid }, By::Device { kid: ed(1).1.kid });
    take(&app, &post(signed(d, 1, None), None), at()).await.unwrap();
    let status: String =
        sqlx::query_scalar("SELECT status FROM approver_keys WHERE id = 'ak_1'").fetch_one(&app.db).await.unwrap();
    assert_eq!(status, "removed");
}

/// One self-signed certificate, valid from a day before `at` to a day after: enough for the plane's clock check.
fn certificate_around(at: i64) -> String {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    p.not_before = time::OffsetDateTime::from_unix_timestamp(at - 86_400).unwrap();
    p.not_after = time::OffsetDateTime::from_unix_timestamp(at + 86_400).unwrap();
    crate::browser_keys::b64(p.self_signed(&key).unwrap().der())
}

/// An attestation is stored with its link while its certificates are valid at the plane's clock, and dropped (the
/// link still taken, its hash unchanged) when they aren't, whatever time the link itself names.
#[tokio::test]
async fn an_attestation_out_of_date_at_the_planes_clock_is_dropped_and_the_link_kept() {
    use fleetlayer_plane::attestation::Attestation;
    let (app, root, s) = started().await;
    let attested = |before: &chain::State, n: u8| {
        let d = draft(&root, Some(before), Op::Add { device: cli(n, "desktop") }, By::Device { kid: ed(1).1.kid });
        let mut l = signed(d, 1, Some(n));
        l.attestation = Some(Attestation::AndroidKey { chain: vec![certificate_around(at())] });
        l
    };
    let kept = attested(&s, 2);
    let s2 = take(&app, &post(kept.clone(), None), at()).await.unwrap();
    assert_eq!(links(&app.db, &s.chain).await.unwrap()[1], kept);

    // Three days on, the same certificate has expired: the link's own `at` doesn't matter.
    let late = attested(&s2, 3);
    assert!(serde_json::to_vec(&late).unwrap().len() < MAX_BODY);
    let s3 = take(&app, &post(late.clone(), None), at() + 3 * 86_400).await.unwrap();
    let stored = links(&app.db, &s.chain).await.unwrap().remove(2);
    assert_eq!(stored.attestation, None);
    assert_eq!((stored.hash(), s3.hash), (late.hash(), late.hash()));
}
