use axum::http::StatusCode;
use fleetlayer_plane::envelope::EdSigner;
use fleetlayer_plane::policy::{Draft, SignedPolicy};

use super::{VERSIONS_PAGE, VersionsQuery, accept, get_versions, newest, required, signer_of};
use crate::authz::{effective, remove, store};
use crate::browser_keys::tests::{ed, now, planted};

const A: &str = "version: 2\ndefault: allow\n";
const B: &str = "version: 2\ndefault: deny\n";

fn sign(root: &str, signer: &EdSigner, version: u64, prev: Option<&str>, text: &str, at: i64) -> SignedPolicy {
    let d = Draft { root, tenant: "default", version, prev, at, root_version: 1, policy: text };
    SignedPolicy::make(&d, signer).unwrap()
}

#[tokio::test]
async fn a_signed_policy_is_taken_only_from_an_admin_as_the_next_version_and_then_decides() {
    let (app, root) = planted().await;
    let db = &app.db;
    let admin = EdSigner::new(ed(1).0);
    store(db, "default", A).await.expect("not signed yet: an unsigned policy is fine");
    assert!(!required(db, "default").await.unwrap());

    let stranger = sign(&root, &EdSigner::new(ed(2).0), 1, None, B, now());
    assert_eq!(accept(db, &stranger, now()).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let elsewhere = sign("fr_other", &admin, 1, None, B, now());
    assert_eq!(accept(db, &elsewhere, now()).await.unwrap_err().0, StatusCode::BAD_REQUEST, "another fleet key");
    let nobody = SignedPolicy::make(
        &Draft { root: &root, tenant: "nobody", version: 1, prev: None, at: now(), root_version: 1, policy: B },
        &admin,
    )
    .unwrap();
    assert_eq!(accept(db, &nobody, now()).await.unwrap_err().0, StatusCode::BAD_REQUEST, "no such tenant");
    let broken = sign(&root, &admin, 1, None, "version: 2\ndefault: sideways\n", now());
    assert_eq!(accept(db, &broken, now()).await.unwrap_err().0, StatusCode::BAD_REQUEST, "doesn't compile");
    let h = "a".repeat(64);
    let not_first = sign(&root, &admin, 2, Some(&h), B, now());
    let (code, why) = accept(db, &not_first, now()).await.unwrap_err();
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(why.contains("sign version 1"), "{why}");

    let v1 = sign(&root, &admin, 1, None, B, now() - 20);
    accept(db, &v1, now()).await.unwrap();
    assert_eq!(effective(db, "default").await.unwrap(), (B.to_string(), false), "the signed policy decides");
    assert!(required(db, "default").await.unwrap());
    assert_eq!(app.authz.policy(db, "default").await.unwrap().file.default, "deny");

    // One way: unsigned changes are refused from now on.
    let e = store(db, "default", A).await.unwrap_err().to_string();
    assert!(e.contains("sign-policy"), "{e}");
    assert!(remove(db, "default").await.unwrap_err().to_string().contains("sign-policy"));
    assert_eq!(effective(db, "default").await.unwrap().0, B);

    // Again, older, forked: refused, naming the newest.
    let (code, why) = accept(db, &v1, now()).await.unwrap_err();
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(why.contains("the newest is version 1"), "{why}");
    let fork = sign(&root, &admin, 1, None, A, now() - 20);
    assert_eq!(accept(db, &fork, now()).await.unwrap_err().0, StatusCode::CONFLICT);
    let wrong_prev = sign(&root, &admin, 2, Some(&h), A, now() - 10);
    assert!(accept(db, &wrong_prev, now()).await.unwrap_err().1.contains("forked"));

    let v2 = sign(&root, &admin, 2, Some(&v1.hash()), A, now() - 10);
    accept(db, &v2, now()).await.unwrap();
    assert_eq!(effective(db, "default").await.unwrap().0, A);
    assert_eq!(newest(db, "default").await.unwrap(), Some(v2.clone()));
    // Each version taken is in the key log, and nothing refused is.
    let logged: Vec<(String, i64, String)> =
        sqlx::query_as("SELECT subject, record_seq, hash FROM key_leaves WHERE kind = 'policy' ORDER BY record_seq")
            .fetch_all(db)
            .await
            .unwrap();
    assert_eq!(logged, vec![("default".to_string(), 1, v1.hash()), ("default".to_string(), 2, v2.hash())]);
    drop(v1);

    let s = signer_of(db, "default").await.unwrap();
    assert_eq!(s["version"], 2);
    assert_eq!(s["hash"], v2.hash());
    assert_eq!(s["by"]["kid"], admin_kid(&admin));
    assert!(signer_of(db, "other").await.unwrap().is_null());
}

fn admin_kid(s: &EdSigner) -> String {
    use fleetlayer_plane::envelope::Signer;
    s.admin().kid.clone()
}

#[tokio::test]
async fn an_unsigned_row_written_after_signing_doesnt_decide() {
    let (app, root) = planted().await;
    let db = &app.db;
    let admin = EdSigner::new(ed(1).0);
    accept(db, &sign(&root, &admin, 1, None, B, now()), now()).await.unwrap();
    // Written straight into the table, as an older control plane or a hand edit would.
    sqlx::query("UPDATE policy_files SET text = ? WHERE tenant = 'default'").bind(A).execute(db).await.unwrap();
    assert_eq!(effective(db, "default").await.unwrap().0, B);
}

#[tokio::test]
async fn the_post_route_takes_a_signed_policy_and_audits_it() {
    use axum::extract::State;

    let (app, root) = planted().await;
    let admin = EdSigner::new(ed(1).0);
    let v1 = sign(&root, &admin, 1, None, B, now());
    let body = axum::body::Bytes::from(serde_json::to_vec(&v1).unwrap());
    let out = super::post(State(app.clone()), body).await.unwrap().0;
    assert_eq!(out["version"], 1);
    assert_eq!(out["hash"], v1.hash());
    let audited: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'acl.policy'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(audited, 1);
    let junk = axum::body::Bytes::from_static(b"{\"version\": 1}");
    assert_eq!(super::post(State(app.clone()), junk).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    let huge = axum::body::Bytes::from(vec![b' '; fleetlayer_plane::policy::MAX_POLICY + 9000]);
    assert_eq!(super::post(State(app), huge).await.unwrap_err().0, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_signed_version_kept_in_git_applies_from_its_file() {
    use crate::policy_files::{Source, apply_all};

    let (app, root) = planted().await;
    let db = &app.db;
    let admin = EdSigner::new(ed(1).0);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("policy.json");
    let sources = vec![Source { tenant: None, path: file.clone() }];
    let v1 = sign(&root, &admin, 1, None, B, now() - 20);
    std::fs::write(&file, serde_json::to_string_pretty(&v1).unwrap()).unwrap();
    apply_all(&app, &sources).await;
    assert!(app.authz.file_errors.lock().unwrap().is_empty());
    assert_eq!(effective(db, "default").await.unwrap().0, B);
    apply_all(&app, &sources).await;
    assert!(app.authz.file_errors.lock().unwrap().is_empty(), "the same version again is nothing to do");

    let v2 = sign(&root, &admin, 2, Some(&v1.hash()), A, now() - 10);
    std::fs::write(&file, serde_json::to_string(&v2).unwrap()).unwrap();
    apply_all(&app, &sources).await;
    assert_eq!(effective(db, "default").await.unwrap().0, A);

    // Put back the older version, or an unsigned file: refused, and the newest keeps deciding.
    for bad in [serde_json::to_string(&v1).unwrap(), B.to_string()] {
        std::fs::write(&file, bad).unwrap();
        apply_all(&app, &sources).await;
        let errors = app.authz.file_errors.lock().unwrap().clone();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(effective(db, "default").await.unwrap().0, A);
    }
}

#[tokio::test]
async fn health_names_a_policy_signed_by_an_admin_the_root_has_dropped() {
    use fleetlayer_plane::root;

    let (app, root_id) = planted().await;
    let (k1, a1) = ed(1);
    accept(&app.db, &sign(&root_id, &EdSigner::new(ed(1).0), 1, None, B, now()), now()).await.unwrap();
    assert!(crate::session_rules::problems(&app).await.is_empty());

    let (_, a2) = ed(2);
    let s = crate::plane_root::state(&app.db).await.unwrap().unwrap();
    let v2 = root::next_by_admin(&s, &a1.kid, vec![a2], now()).sign(&k1);
    let plane = crate::browser_keys::tests::PLANE;
    crate::plane_root::accept(&app.db, Some(plane), None, &v2, now()).await.unwrap();
    let p = crate::session_rules::problems(&app).await;
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].contains("no longer an admin") && p[0].contains(&a1.kid), "{}", p[0]);
}

/// sc-10962: a node that keeps an older version than the one before the newest asks for the versions between, and the
/// plane sends the message again with exactly those, oldest first.
#[tokio::test]
async fn a_node_that_asks_for_the_versions_between_gets_them_with_the_message() {
    use fleetlayer_protocol::rpc::RpcError;
    use fleetlayer_protocol::session_rules::{Carried, GAP, TenantRules};
    let (app, root) = planted().await;
    let db = &app.db;
    let admin = EdSigner::new(ed(1).0);
    let v1 = sign(&root, &admin, 1, None, A, now() - 30);
    let v2 = sign(&root, &admin, 2, Some(&v1.hash()), B, now() - 20);
    let v3 = sign(&root, &admin, 3, Some(&v2.hash()), A, now() - 10);
    for v in [&v1, &v2, &v3] {
        accept(db, v, now()).await.unwrap();
    }
    assert_eq!(super::between(db, "default", 1, 3, 64).await.unwrap(), vec![v2.clone()]);
    assert_eq!(super::between(db, "default", 0, 3, 1).await.unwrap(), vec![v1.clone()], "at most the limit");
    let carried = Carried {
        tenants: vec![TenantRules { rules: serde_json::to_value(&v3).unwrap(), needs_allow: false, between: vec![] }],
        reply: false,
    };
    let mut e = RpcError::refused("a gap");
    e.data = Some(serde_json::json!({ GAP: { "tenant": "default", "version": 1 } }));
    let again = crate::session_rules::with_between(&app, &e, Some(&carried)).await.unwrap();
    assert_eq!(again.tenants[0].between, vec![serde_json::to_value(&v2).unwrap()]);
    let other = RpcError::refused("no gap");
    assert!(crate::session_rules::with_between(&app, &other, Some(&carried)).await.is_none());
}

#[tokio::test]
async fn only_an_admin_device_reads_a_tenants_versions_a_page_at_a_time() {
    use axum::extract::{Query, State};
    use axum::http::{HeaderMap, HeaderValue};
    use fleetlayer_plane::policy_read::{HTTP_HEADER, ReadProof};
    let (app, root) = planted().await;
    let admin = EdSigner::new(ed(1).0);
    let mut prev: Option<String> = None;
    let n = VERSIONS_PAGE as u64 + 2;
    for v in 1..=n {
        let text = if v % 2 == 0 { A } else { B };
        let p = sign(&root, &admin, v, prev.as_deref(), text, now() - 100 + i64::try_from(v).unwrap());
        accept(&app.db, &p, now()).await.unwrap();
        prev = Some(p.hash());
    }
    let ask = |proof: Option<ReadProof>, after: u64| {
        let app = app.clone();
        async move {
            let mut h = HeaderMap::new();
            if let Some(p) = proof {
                h.insert(HTTP_HEADER, HeaderValue::from_str(&p.to_header()).unwrap());
            }
            get_versions(State(app), h, Query(VersionsQuery { tenant: "default".into(), after })).await
        }
    };
    assert_eq!(ask(None, 0).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
    let stranger = ReadProof::make(&root, "default", &EdSigner::new(ed(2).0), now()).unwrap();
    assert_eq!(ask(Some(stranger), 0).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let stale = ReadProof::make(&root, "default", &admin, now() - 3600).unwrap();
    assert_eq!(ask(Some(stale), 0).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let other = ReadProof::make(&root, "another", &admin, now()).unwrap();
    assert_eq!(ask(Some(other), 0).await.unwrap_err().0, StatusCode::FORBIDDEN, "a proof for another tenant");

    let proof = ReadProof::make(&root, "default", &admin, now()).unwrap();
    let first = ask(Some(proof.clone()), 0).await.unwrap().0;
    let got: Vec<SignedPolicy> = serde_json::from_value(first["versions"].clone()).unwrap();
    assert_eq!(got.len(), VERSIONS_PAGE);
    assert_eq!((got[0].version, first["more"].as_bool()), (1, Some(true)));
    let rest = ask(Some(proof), VERSIONS_PAGE as u64).await.unwrap().0;
    let got: Vec<SignedPolicy> = serde_json::from_value(rest["versions"].clone()).unwrap();
    assert_eq!(got.iter().map(|p| p.version).collect::<Vec<_>>(), vec![n - 1, n]);
    assert_eq!(rest["more"].as_bool(), Some(false));
}
