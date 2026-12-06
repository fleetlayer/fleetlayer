//! Browser keys: enrolled only by a root admin's statement for this plane, root and dashboard; once; revoked by the
//! admin token, the person's device, a root admin, signing out everywhere, or 90 days unused.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use fleetlayer_plane::Key;
use fleetlayer_plane::root::{self, Admin, Alg};

use super::*;

pub(crate) const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
/// A change to a statement, and the refusal it gets.
type Case = (fn(&mut Enrol), StatusCode);

pub(crate) const DASH: &str = "https://dash.example.com";

pub(crate) fn now() -> i64 {
    now_ms() / 1000
}

pub(crate) fn ed(n: u8) -> (Key, Admin) {
    let k = Key::from_seed(&[n; 32]);
    let a = Admin::new(Alg::EdDSA, &k.public()).unwrap();
    (k, a)
}

pub(crate) fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// A control plane whose root's one admin is `ed(1)`. Its root ID.
pub(crate) async fn planted() -> (Arc<App>, String) {
    let app = Arc::new(App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: crate::revocation::AdminToken::fixed(Some(crate::db::hash("admin-token"))),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    });
    let (k, a) = ed(1);
    let v = root::first(PLANE, &a, &Key::from_seed(&[9; 32]).public(), now()).sign(&k);
    let (code, _) = crate::plane_root::new_setup_code(&app.db, now()).await.unwrap();
    let state = crate::plane_root::accept(&app.db, Some(PLANE), Some(&code), &v, now()).await.unwrap();
    (app, state.root)
}

/// A new browser's public key: an uncompressed P-256 point.
fn browser_key() -> Vec<u8> {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 =
        ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
    let pair = ring::signature::EcdsaKeyPair::from_pkcs8(
        &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
        pkcs8.as_ref(),
        &rng,
    )
    .unwrap();
    ring::signature::KeyPair::public_key(&pair).as_ref().to_vec()
}

pub(crate) fn statement(root: &str, key: &[u8], handle: &str, person: &str, name: &str) -> Enrol {
    Enrol {
        plane: PLANE.into(),
        root: root.into(),
        key: b64(key),
        origin: DASH.into(),
        label: "Chrome on Mac".into(),
        handle: handle.into(),
        person: person.into(),
        name: name.into(),
        scope: "view".into(),
        at: now(),
        by: ed(1).1.kid,
    }
}

pub(crate) fn signed_by(n: u8, e: Enrol) -> Signed<Enrol> {
    let sig = b64(&ed(n).0.sign_raw(&e.bytes()));
    Signed { statement: e, sig }
}

pub(crate) fn admin() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("authorization", "Bearer admin-token".parse().unwrap());
    h
}

pub(crate) async fn status_of(app: &App, kid: &str) -> String {
    sqlx::query_scalar("SELECT status FROM browser_keys WHERE kid = ?").bind(kid).fetch_one(&app.db).await.unwrap()
}

#[test]
fn the_signed_bytes_are_the_plane_roots_lines_under_their_own_header() {
    let e = Enrol {
        plane: PLANE.into(),
        root: "fr_root".into(),
        key: "BAAA".into(),
        origin: DASH.into(),
        label: "Chrome on Mac".into(),
        handle: "lee".into(),
        person: "new".into(),
        name: "Lee Park".into(),
        scope: "view".into(),
        at: 1_765_000_000,
        by: "KID".into(),
    };
    assert_eq!(
        String::from_utf8(e.bytes()).unwrap(),
        "fleetlayer browser key v1\nplane 29:fp_abcdefghijklmnopqrstuvwxyz\nroot 7:fr_root\nkey 4:BAAA\n\
         origin 24:https://dash.example.com\nlabel 13:Chrome on Mac\nhandle 3:lee\nperson 3:new\nname 8:Lee Park\n\
         scope 4:view\nat 10:1765000000\nby 3:KID\n"
    );
    let r = Revoke { plane: PLANE.into(), root: "fr_root".into(), kid: "K".into(), at: 1, by: "KID".into() };
    assert!(String::from_utf8(r.bytes()).unwrap().starts_with("fleetlayer browser key revoke v1\nplane 29:"));
}

#[test]
fn origins_are_a_scheme_and_a_host_and_nothing_else() {
    for ok in [DASH, "https://a.b:8443", "http://localhost:3000", "http://127.0.0.1"] {
        assert!(valid_origin(ok), "{ok}");
    }
    for bad in [
        "https://dash.example.com/",
        "https://dash.example.com/x",
        "http://dash.example.com",
        "https://user@dash.example.com",
        "https://Dash.example.com",
        "https://dash.example.com:",
        "https://.example.com",
        "ftp://x",
        "https://",
    ] {
        assert!(!valid_origin(bad), "{bad}");
    }
    assert_eq!(dashboard_origin(Some("https://Dash.Example.com/fleet")).as_deref(), Some(DASH));
    assert_eq!(dashboard_origin(None), None);
}

#[tokio::test]
async fn a_root_admin_enrols_a_key_once_for_a_new_person_who_never_signs_in() {
    let (app, root) = planted().await;
    let key = browser_key();
    let s = signed_by(1, statement(&root, &key, "lee", "new", "Lee Park"));
    let Json(v) = enrol(&app, &s, Some(DASH)).await.unwrap();
    let kid = v["kid"].as_str().unwrap().to_string();
    assert_eq!((v["handle"].as_str(), v["label"].as_str()), (Some("lee"), Some("Chrome on Mac")));
    assert_eq!(v["fingerprint"].as_str(), Some(fingerprint(&key).as_str()));
    let person = v["person"].as_str().unwrap();
    assert!(!crate::people::signs_in(&app.db, person).await.unwrap());
    // The same statement again, or the same key in another: refused
    assert_eq!(enrol(&app, &s, Some(DASH)).await.unwrap_err().0, StatusCode::CONFLICT);
    let again = signed_by(1, statement(&root, &key, "lee", "existing", ""));
    assert_eq!(enrol(&app, &again, Some(DASH)).await.unwrap_err().0, StatusCode::CONFLICT);
    // Another key for lee, as an existing person
    let second = signed_by(1, statement(&root, &browser_key(), "lee", "existing", ""));
    assert_eq!(enrol(&app, &second, Some(DASH)).await.unwrap()["person"].as_str(), Some(person));
    // Listed for the admin token, revoked by it, and never enrolled again
    let Json(l) = list(State(app.clone()), admin()).await.unwrap();
    assert_eq!(l["keys"].as_array().unwrap().len(), 2);
    let Json(r) = delete(State(app.clone()), admin(), Path(kid.clone()), Default::default()).await.unwrap();
    assert_eq!(r["revoked"], true);
    assert_eq!(status_of(&app, &kid).await, "revoked");
    assert_eq!(enrol(&app, &s, Some(DASH)).await.unwrap_err().0, StatusCode::CONFLICT, "a replay after revoking");
}

#[tokio::test]
async fn only_this_planes_root_admins_enrol_for_its_dashboard_now() {
    let (app, root) = planted().await;
    let refused = |r: Result<Json<Value>, Refusal>| r.unwrap_err().0;
    let key = browser_key();
    let st = || statement(&root, &key, "lee", "new", "Lee");
    // Not an admin, or a signature over something else
    let mut e = st();
    e.by = ed(2).1.kid;
    assert_eq!(refused(enrol(&app, &signed_by(2, e), Some(DASH)).await), StatusCode::FORBIDDEN);
    let mut tampered = signed_by(1, st());
    tampered.statement.label = "Firefox".into();
    assert_eq!(refused(enrol(&app, &tampered, Some(DASH)).await), StatusCode::FORBIDDEN);
    let mut handle = signed_by(1, st());
    handle.statement.handle = "sam".into();
    assert_eq!(refused(enrol(&app, &handle, Some(DASH)).await), StatusCode::FORBIDDEN);
    // Another plane or root, too old or too far ahead
    for change in [
        |e: &mut Enrol| e.plane = "fp_zzzzzzzzzzzzzzzzzzzzzzzzzz".into(),
        |e: &mut Enrol| e.root = "fr_other".into(),
        // Well past the allowed skew: a statement one second past it passed once the clock had ticked on a slow
        // runner (CI, 6 Dec 2026).
        |e: &mut Enrol| e.at -= SKEW_SECS + 60,
        |e: &mut Enrol| e.at += SKEW_SECS + 60,
    ] {
        let mut e = st();
        change(&mut e);
        assert_eq!(refused(enrol(&app, &signed_by(1, e), Some(DASH)).await), StatusCode::FORBIDDEN);
    }
    // Another origin than the dashboard's, or no dashboard named
    let mut e = st();
    e.origin = "https://evil.example.com".into();
    assert_eq!(refused(enrol(&app, &signed_by(1, e), Some(DASH)).await), StatusCode::FORBIDDEN);
    assert_eq!(refused(enrol(&app, &signed_by(1, st()), None).await), StatusCode::CONFLICT);
    // Malformed: another scope, a long label, a bad handle, a new person with no name, a missing existing one
    let cases: [Case; 6] = [
        (|e| e.scope = "delegate".into(), StatusCode::BAD_REQUEST),
        (|e| e.label = "x".repeat(65), StatusCode::BAD_REQUEST),
        (|e| e.handle = "Lee!".into(), StatusCode::BAD_REQUEST),
        (|e| e.name = " ".into(), StatusCode::BAD_REQUEST),
        (|e| e.person = "maybe".into(), StatusCode::BAD_REQUEST),
        (
            |e| {
                e.person = "existing".into();
                e.name = String::new();
            },
            StatusCode::NOT_FOUND,
        ),
    ];
    for (change, status) in cases {
        let mut e = st();
        change(&mut e);
        assert_eq!(refused(enrol(&app, &signed_by(1, e), Some(DASH)).await), status);
    }
    // A new person whose handle is taken
    crate::people::person_add(&app.db, DEFAULT_TENANT, "sam", None, "test").await.unwrap();
    let e = statement(&root, &key, "sam", "new", "Sam");
    assert_eq!(refused(enrol(&app, &signed_by(1, e), Some(DASH)).await), StatusCode::CONFLICT);
    let none: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM browser_keys").fetch_one(&app.db).await.unwrap();
    assert_eq!(none, 0);
}

#[tokio::test]
async fn a_person_has_at_most_ten_keys() {
    let (app, root) = planted().await;
    for n in 0..MAX_KEYS {
        let person = if n == 0 { ("new", "Lee") } else { ("existing", "") };
        let e = statement(&root, &browser_key(), "lee", person.0, person.1);
        let _ = enrol(&app, &signed_by(1, e), Some(DASH)).await.unwrap();
    }
    let e = statement(&root, &browser_key(), "lee", "existing", "");
    assert_eq!(enrol(&app, &signed_by(1, e), Some(DASH)).await.unwrap_err().0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn keys_are_revoked_by_their_person_a_root_admin_signing_out_and_disuse() {
    let (app, root) = planted().await;
    let mut kids = vec![];
    for (n, handle) in [(1, "lee"), (2, "lee"), (3, "sam"), (4, "sam")] {
        let person = if n % 2 == 1 { ("new", handle) } else { ("existing", "") };
        let e = statement(&root, &browser_key(), handle, person.0, person.1);
        kids.push(enrol(&app, &signed_by(1, e), Some(DASH)).await.unwrap()["kid"].as_str().unwrap().to_string());
    }
    let lee = crate::people::resolve_person(&app.db, DEFAULT_TENANT, "lee").await.unwrap();
    let (_, token) = crate::devices::add(&app.db, DEFAULT_TENANT, &lee, "phone", None, "test").await.unwrap();
    let mut device = HeaderMap::new();
    device.insert("authorization", format!("Bearer {token}").parse().unwrap());
    // Lee's device lists and revokes Lee's keys only
    let Json(l) = list(State(app.clone()), device.clone()).await.unwrap();
    assert_eq!(l["keys"].as_array().unwrap().len(), 2);
    let e = delete(State(app.clone()), device.clone(), Path(kids[2].clone()), Default::default()).await.unwrap_err();
    assert_eq!(e.0, StatusCode::NOT_FOUND);
    let _ = delete(State(app.clone()), device.clone(), Path(kids[0].clone()), Default::default()).await.unwrap();
    assert_eq!(status_of(&app, &kids[0]).await, "revoked");
    // No credential: refused
    let e = delete(State(app.clone()), HeaderMap::new(), Path(kids[1].clone()), Default::default()).await.unwrap_err();
    assert_eq!(e.0, StatusCode::UNAUTHORIZED);
    // A root admin's signed statement, for that key only
    let r = Revoke { plane: PLANE.into(), root: root.clone(), kid: kids[2].clone(), at: now(), by: ed(1).1.kid };
    let body = |r: &Revoke, n: u8| {
        let sig = b64(&ed(n).0.sign_raw(&r.bytes()));
        let v =
            json!({"statement": {"plane": r.plane, "root": r.root, "kid": r.kid, "at": r.at, "by": r.by}, "sig": sig});
        axum::body::Bytes::from(v.to_string())
    };
    let e = delete(State(app.clone()), HeaderMap::new(), Path(kids[3].clone()), body(&r, 1)).await.unwrap_err();
    assert_eq!(e.0, StatusCode::BAD_REQUEST, "a statement for another key");
    let e = delete(State(app.clone()), HeaderMap::new(), Path(kids[2].clone()), body(&r, 2)).await.unwrap_err();
    assert_eq!(e.0, StatusCode::FORBIDDEN, "signed by someone else");
    let _ = delete(State(app.clone()), HeaderMap::new(), Path(kids[2].clone()), body(&r, 1)).await.unwrap();
    assert_eq!(status_of(&app, &kids[2]).await, "revoked");
    // Signing Lee out everywhere; Sam's last key unused for 90 days
    assert_eq!(signed_out(&app.db, DEFAULT_TENANT, &lee, now_ms(), "test").await.unwrap(), 1);
    assert_eq!(status_of(&app, &kids[1]).await, "revoked");
    sqlx::query("UPDATE browser_keys SET created_at = ? WHERE kid = ?")
        .bind(now_ms() - IDLE_EXPIRY_MS - 1)
        .bind(&kids[3])
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(expire_idle(&app.db).await.unwrap(), 1);
    assert_eq!(status_of(&app, &kids[3]).await, "revoked");
    let audited: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_outbox WHERE verb = 'browser_key.revoke'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(audited, 4);
}

/// The sweep picks idle keys, then revokes each: a key that signs a browser in between stays (found by hosted sync's
/// browser-keys model).
#[tokio::test]
async fn a_key_used_after_the_sweep_picked_it_isnt_revoked() {
    let (app, root) = planted().await;
    let e = statement(&root, &browser_key(), "lee", "new", "Lee");
    let kid = enrol(&app, &signed_by(1, e), Some(DASH)).await.unwrap()["kid"].as_str().unwrap().to_string();
    let picked_at = now_ms() + 1;
    // Used after the sweep's cut-off (its SELECT saw it idle), before its UPDATE.
    sqlx::query("UPDATE browser_keys SET last_used_at = ? WHERE kid = ?")
        .bind(picked_at + 1)
        .bind(&kid)
        .execute(&app.db)
        .await
        .unwrap();
    assert!(!revoke_if_idle(&app.db, DEFAULT_TENANT, &kid, "the device sweep", "idle", Some(picked_at)).await.unwrap());
    assert_eq!(status_of(&app, &kid).await, "active");
    assert_eq!(expire_idle_before(&app.db, picked_at).await.unwrap(), 0);
    assert_eq!(expire_idle_before(&app.db, picked_at + 2).await.unwrap(), 1);
    assert_eq!(status_of(&app, &kid).await, "revoked");
}

#[tokio::test]
async fn a_root_admin_lists_every_key_with_a_signed_statement() {
    let (app, root) = planted().await;
    let e = statement(&root, &browser_key(), "lee", "new", "Lee");
    let _ = enrol(&app, &signed_by(1, e), Some(DASH)).await.unwrap();
    let l = ListKeys { plane: PLANE.into(), root: root.clone(), at: now(), by: ed(1).1.kid };
    let sign = |n: u8| Signed { statement: l.clone(), sig: b64(&ed(n).0.sign_raw(&l.bytes())) };
    let Json(v) = list_signed(State(app.clone()), Json(sign(1))).await.unwrap();
    let keys = v["keys"].as_array().unwrap();
    assert_eq!((keys.len(), keys[0]["handle"].as_str()), (1, Some("lee")));
    assert!(keys[0].get("publicKey").is_none());
    assert_eq!(list_signed(State(app.clone()), Json(sign(2))).await.unwrap_err().0, StatusCode::FORBIDDEN);
    assert_eq!(list(State(app.clone()), HeaderMap::new()).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
}

/// The test vector in docs/browser-keys.md: an enrol statement signed by an ES256 admin (as phones sign, ASN.1 DER)
/// and by an EdDSA one (`Key::from_seed(&[7; 32])`), for the browser key `VECTOR_BROWSER`.
const VECTOR_BROWSER: &str = "BM4NSUEPcqvdXqYZl0hPk_t8PyYmSVJjjjFJh0avbrmwea-DkGxwP6SFy1G8Q0Kxw2GVG8pm9O8H2QNr8SRfhbk";
const VECTOR_ES_PUB: &str = "BLnsPArJ01K8_bw3uO7K6OIdymEbQTW-lZ79tkSTr-uyDeXhv7MI8pkblOjXBLG33tlHnmqXSw4X-pN3Qmm5G8U";
const VECTOR_ES_SIG: &str =
    "MEUCIQC5Rz2yWcUPY0EYavTcHCd6s6vPlRue3ILfvMTVN2N2aAIgXAl-_3b9DKVFoKCMaGFQwDd8-rAgzVUn4x-qkwUNQ1w";
const VECTOR_ED_SIG: &str = "KLdc2FQcONBuMVZrEiYge8aEJRCd_spYYTXKmYkcp1atHOBwut1kKItU6njetXo9Lk_qDu4bi20BTBnKx1TtAQ";

fn vector(by: &str) -> Enrol {
    Enrol {
        plane: PLANE.into(),
        root: "fr_abcdefghijklmnopqrstuvwxyz".into(),
        key: VECTOR_BROWSER.into(),
        origin: DASH.into(),
        label: "Chrome on Mac".into(),
        handle: "lee".into(),
        person: "new".into(),
        name: "Lee Park".into(),
        scope: "view".into(),
        at: 1_765_000_000,
        by: by.into(),
    }
}

#[test]
fn the_documented_test_vector_verifies() {
    let unb = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s).unwrap();
    let es = Admin::new(Alg::ES256, &unb(VECTOR_ES_PUB)).unwrap();
    assert_eq!(es.kid, "a5sbjwybk7ijhmhg");
    let e = vector(&es.kid);
    assert_eq!(
        String::from_utf8(e.bytes()).unwrap(),
        format!(
            "fleetlayer browser key v1\nplane 29:{PLANE}\nroot 29:fr_abcdefghijklmnopqrstuvwxyz\nkey 87:{VECTOR_BROWSER}\n\
             origin 24:{DASH}\nlabel 13:Chrome on Mac\nhandle 3:lee\nperson 3:new\nname 8:Lee Park\nscope 4:view\n\
             at 10:1765000000\nby 16:a5sbjwybk7ijhmhg\n"
        )
    );
    es.verifies(&e.bytes(), &unb(VECTOR_ES_SIG)).unwrap();
    let (k, ed) = ed(7);
    assert_eq!(ed.kid, "72asyextvngonlc5");
    let e = vector(&ed.kid);
    assert_eq!(b64(&k.sign_raw(&e.bytes())), VECTOR_ED_SIG);
    ed.verifies(&e.bytes(), &unb(VECTOR_ED_SIG)).unwrap();
    assert_eq!(fingerprint(&unb(VECTOR_BROWSER)), "ae24 62ea faf6 cd6f 6e21 c9ae 5cb1 3ad5");
}

#[tokio::test]
async fn an_admin_the_latest_root_version_dropped_enrols_nothing() {
    let (app, root) = planted().await;
    let state = crate::plane_root::state(&app.db).await.unwrap().unwrap();
    let (k1, a1) = ed(1);
    let (_, a2) = ed(2);
    // Version 2: ed(2) replaces ed(1)
    let v2 = root::next_by_admin(&state, &a1.kid.clone(), vec![a2], now()).sign(&k1);
    crate::plane_root::accept(&app.db, Some(PLANE), None, &v2, now()).await.unwrap();
    let e = statement(&root, &browser_key(), "lee", "new", "Lee");
    assert_eq!(enrol(&app, &signed_by(1, e), Some(DASH)).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let mut e = statement(&root, &browser_key(), "lee", "new", "Lee");
    e.by = ed(2).1.kid;
    let _ = enrol(&app, &signed_by(2, e), Some(DASH)).await.unwrap();
}

#[tokio::test]
async fn handles_name_current_members_only_and_removing_one_revokes_their_keys() {
    let (app, root) = planted().await;
    let refused = |r: Result<Json<Value>, Refusal>| r.unwrap_err().0;
    let e = statement(&root, &browser_key(), "lee", "new", "Lee");
    let Json(v) = enrol(&app, &signed_by(1, e), Some(DASH)).await.unwrap();
    let (kid, person) = (v["kid"].as_str().unwrap().to_string(), v["person"].as_str().unwrap().to_string());
    // A person's ID is never a handle, new or existing
    let e = statement(&root, &browser_key(), &person, "existing", "");
    assert_eq!(refused(enrol(&app, &signed_by(1, e), Some(DASH)).await), StatusCode::BAD_REQUEST);
    let e = statement(&root, &browser_key(), "p_new", "new", "P");
    assert_eq!(refused(enrol(&app, &signed_by(1, e), Some(DASH)).await), StatusCode::BAD_REQUEST);
    // Removing Lee revokes Lee's key, and Lee is no longer an existing person to enrol for
    crate::people::member_remove(&app.db, DEFAULT_TENANT, "lee", "test").await.unwrap();
    assert_eq!(status_of(&app, &kid).await, "revoked");
    let e = statement(&root, &browser_key(), "lee", "existing", "");
    assert_eq!(refused(enrol(&app, &signed_by(1, e), Some(DASH)).await), StatusCode::NOT_FOUND);
    // A key nobody has: 404
    let e = delete(State(app.clone()), admin(), Path("nokey".into()), Default::default()).await.unwrap_err();
    assert_eq!(e.0, StatusCode::NOT_FOUND);
}

#[test]
fn labels_and_names_show_as_what_they_say() {
    assert!(shown_safely("Chrome on Mac") && shown_safely("Lée Park 李"));
    for bad in ["a\u{202e}b", "a\u{200b}b", "a\u{2066}b", "a\u{feff}", "a\nb", "a\u{ad}b"] {
        assert!(!shown_safely(bad), "{bad:?}");
    }
    assert_eq!(dashboard_origin(Some("https://dash.example.com:443/")).as_deref(), Some(DASH));
    assert_eq!(
        dashboard_origin(Some("HTTPS://dash.example.com:8443")).as_deref(),
        Some("https://dash.example.com:8443")
    );
}
