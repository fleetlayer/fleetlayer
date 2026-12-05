//! The server keeping documents in an S3-compatible bucket, against a small fake of one that keeps versions and enforces
//! Object Lock as S3 does: the startup check passes only when a locked version really can't be removed, devices sync
//! through it, and each replaced version stays locked until its retention passes.

use base64::Engine as _;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use fleetlayer_sync::io::docs::AsyncDocs;
use fleetlayer_sync::io::network::Network;
use fleetlayer_sync::model::api::GetDocHistoryRequest;
use fleetlayer_sync::model::clock::get_time;
use fleetlayer_sync::model::core_config::Config as CoreConfig;
use fleetlayer_sync_server::ServerState;
use fleetlayer_sync_server::config::{Config, DEFAULT_RETENTION, FeatureFlags};
use fleetlayer_sync_server::document_service::Documents;
use fleetlayer_sync_server::history::Pruned;
use fleetlayer_sync_server::network::{DEFAULT_MAX_REQUEST, router};
use fleetlayer_sync_server::s3::{LockMode, S3Documents, S3Settings};
use md5::Md5;
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

/// One version of an object; no body is a delete marker.
#[derive(Clone, Debug)]
struct Version {
    id: String,
    body: Option<Vec<u8>>,
    lock: Option<(String, i64)>,
}

#[derive(Default)]
struct Bucket {
    objects: HashMap<String, Vec<Version>>,
    /// Off: a store that ignores the lock headers.
    enforce_lock: bool,
    /// Off: no versions (and so no lock), as a bucket without Object Lock.
    versioning: bool,
    /// The credentials have s3:BypassGovernanceRetention.
    bypass_allowed: bool,
    requests: usize,
}

type Fake = Arc<Mutex<Bucket>>;

fn md5_of(body: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(Md5::digest(body))
}

fn lock_of(headers: &HeaderMap) -> Option<(String, i64)> {
    let mode = headers.get("x-amz-object-lock-mode")?.to_str().ok()?.to_string();
    let until = headers.get("x-amz-object-lock-retain-until-date")?.to_str().ok()?;
    let until = chrono::DateTime::parse_from_rfc3339(until).ok()?.timestamp_millis();
    Some((mode, until))
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    text.split(open).nth(1)?.split(close).next()
}

async fn s3(
    State(fake): State<Fake>, method: Method, RawQuery(query): RawQuery, uri: axum::http::Uri,
    headers: HeaderMap, body: Bytes,
) -> Response {
    let key = uri.path().trim_start_matches("/bucket/").to_string();
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("");
    // signed for this bucket's credentials, with the body's hash among what's signed
    if !header("authorization").starts_with("AWS4-HMAC-SHA256 Credential=test-key/")
        || header("x-amz-content-sha256") != hex::encode(Sha256::digest(&body))
    {
        return (StatusCode::FORBIDDEN, "<Code>SignatureDoesNotMatch</Code>").into_response();
    }
    let mut bucket = fake.lock().unwrap();
    bucket.requests += 1;
    let now = get_time().0;
    let query = query.unwrap_or_default();
    let params: HashMap<&str, &str> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once('=').unwrap_or((p, "")))
        .collect();
    let version_id = params.get("versionId").map(|v| v.replace("%2B", "+").replace("%2F", "/"));
    let (enforce, versioning, bypass_allowed) =
        (bucket.enforce_lock, bucket.versioning, bucket.bypass_allowed);
    let versions = bucket.objects.entry(key.clone()).or_default();
    // the version a request names, or the newest
    let chosen = |versions: &Vec<Version>| match &version_id {
        Some(id) => versions.iter().position(|v| &v.id == id),
        None => versions.len().checked_sub(1),
    };
    match (method.as_str(), params.contains_key("retention")) {
        ("PUT", false) => {
            if header("content-md5") != md5_of(&body) {
                return (StatusCode::BAD_REQUEST, "<Code>BadDigest</Code>").into_response();
            }
            let lock = if enforce && versioning { lock_of(&headers) } else { None };
            let id = format!("v+{}/x", Uuid::new_v4());
            if !versioning {
                versions.clear();
            }
            versions.push(Version { id: id.clone(), body: Some(body.to_vec()), lock });
            if versioning {
                ([("x-amz-version-id", id)], "").into_response()
            } else {
                "".into_response()
            }
        }
        ("PUT", true) => {
            if header("content-md5") != md5_of(&body) {
                return (StatusCode::BAD_REQUEST, "<Code>BadDigest</Code>").into_response();
            }
            let text = String::from_utf8_lossy(&body);
            let (Some(mode), Some(until)) = (
                between(&text, "<Mode>", "</Mode>"),
                between(&text, "<RetainUntilDate>", "</RetainUntilDate>"),
            ) else {
                return (StatusCode::BAD_REQUEST, "<Code>MalformedXML</Code>").into_response();
            };
            let until = chrono::DateTime::parse_from_rfc3339(until)
                .unwrap()
                .timestamp_millis();
            let Some(at) = chosen(versions).filter(|at| versions[*at].body.is_some()) else {
                return (StatusCode::NOT_FOUND, "<Code>NoSuchVersion</Code>").into_response();
            };
            if !enforce {
                return "".into_response();
            }
            if until <= now || versions[at].lock.as_ref().is_some_and(|(_, held)| *held > until) {
                return (StatusCode::FORBIDDEN, "<Code>AccessDenied</Code>").into_response();
            }
            versions[at].lock = Some((mode.to_string(), until));
            "".into_response()
        }
        ("GET" | "HEAD", _) => match chosen(versions).map(|at| &versions[at]) {
            Some(Version { body: Some(content), lock, .. }) => {
                let mut answer = content.clone().into_response();
                if let Some((mode, until)) = lock {
                    let until = chrono::DateTime::from_timestamp_millis(*until)
                        .unwrap()
                        .to_rfc3339();
                    answer
                        .headers_mut()
                        .insert("x-amz-object-lock-mode", mode.parse().unwrap());
                    answer
                        .headers_mut()
                        .insert("x-amz-object-lock-retain-until-date", until.parse().unwrap());
                }
                answer
            }
            _ => (StatusCode::NOT_FOUND, "<Code>NoSuchKey</Code>").into_response(),
        },
        ("DELETE", _) if version_id.is_none() => {
            if versioning {
                versions.push(Version { id: Uuid::new_v4().to_string(), body: None, lock: None });
            } else {
                versions.clear();
            }
            StatusCode::NO_CONTENT.into_response()
        }
        ("DELETE", _) => {
            let Some(at) = chosen(versions) else {
                return (StatusCode::NOT_FOUND, "<Code>NoSuchVersion</Code>").into_response();
            };
            if let Some((mode, until)) = &versions[at].lock {
                let bypass = header("x-amz-bypass-governance-retention") == "true" && bypass_allowed;
                if *until > now && (mode == "COMPLIANCE" || !bypass) {
                    return (StatusCode::FORBIDDEN, "<Code>AccessDenied</Code>").into_response();
                }
            }
            versions.remove(at);
            StatusCode::NO_CONTENT.into_response()
        }
        _ => (StatusCode::NOT_IMPLEMENTED, "<Code>NotImplemented</Code>").into_response(),
    }
}

/// A fake bucket at an address, with these behaviours.
async fn bucket(enforce_lock: bool, versioning: bool, bypass_allowed: bool) -> (SocketAddr, Fake) {
    let fake: Fake = Arc::new(Mutex::new(Bucket {
        enforce_lock,
        versioning,
        bypass_allowed,
        ..Default::default()
    }));
    let app = Router::new()
        .route("/bucket/{*key}", any(s3))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, fake)
}

fn store(addr: SocketAddr, lock: Option<LockMode>) -> S3Documents {
    let settings = S3Settings {
        endpoint: format!("http://{addr}"),
        region: "us-east-1".into(),
        bucket: "bucket".into(),
        prefix: "sync/".into(),
        path_style: true,
        access_key_id: "test-key".into(),
        secret_access_key_file: "/dev/null".into(),
        object_lock: lock,
    };
    S3Documents::new(settings, "test-secret".into(), DEFAULT_RETENTION).unwrap()
}

#[tokio::test]
async fn the_startup_check_passes_only_when_a_locked_version_really_stays() {
    // a bucket that keeps versions and enforces the lock, in either mode; the probe ends up behind a delete marker, for
    // the lifecycle rule to remove once its lock passes
    let (addr, fake) = bucket(true, true, false).await;
    store(addr, Some(LockMode::Compliance)).check().await.unwrap();
    store(addr, Some(LockMode::Governance)).check().await.unwrap();
    for (key, versions) in &fake.lock().unwrap().objects {
        assert!(key.starts_with("sync/fleetlayer-probe/"), "{key}");
        assert!(versions.last().unwrap().body.is_none() && versions[0].lock.is_some(), "{versions:?}");
    }
    // no lock asked: it only has to store, read and remove
    store(addr, None).check().await.unwrap();

    // a store that ignores Object Lock
    let (addr, _) = bucket(false, true, false).await;
    let err = store(addr, Some(LockMode::Compliance))
        .check()
        .await
        .unwrap_err();
    assert!(err.contains("didn't lock the probe"), "{err}");

    // no versioning
    let (addr, _) = bucket(true, false, false).await;
    let err = store(addr, Some(LockMode::Governance))
        .check()
        .await
        .unwrap_err();
    assert!(err.contains("doesn't keep versions"), "{err}");

    // credentials that can bypass a governance lock (a compliance lock holds even then)
    let (addr, _) = bucket(true, true, true).await;
    let err = store(addr, Some(LockMode::Governance))
        .check()
        .await
        .unwrap_err();
    assert!(err.contains("can bypass the lock"), "{err}");
    store(addr, Some(LockMode::Compliance)).check().await.unwrap();
}

const DAY: i64 = 24 * 60 * 60 * 1000;

#[tokio::test(flavor = "multi_thread")]
async fn devices_sync_through_a_bucket_and_replaced_versions_stay_locked() {
    let (bucket_addr, fake) = bucket(true, true, false).await;
    let documents = store(bucket_addr, Some(LockMode::Compliance));
    documents.check().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        features: FeatureFlags { new_accounts: true, meta_v2: true },
        data_cap: 1 << 30,
        retention: DEFAULT_RETENTION,
    };
    let state = ServerState::open_with(dir.path(), config, Documents::S3(documents)).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(state.clone(), DEFAULT_MAX_REQUEST)
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("http://{addr}");

    let one = device().await;
    one.create_account("alice", &url).await.unwrap();
    let id = one
        .write_files(&[("/notes/plan.md".into(), b"first\n".to_vec())])
        .await
        .unwrap()[0];
    one.sync().await.unwrap();
    one.write_document(id, b"second\n").await.unwrap();
    one.sync().await.unwrap();

    let two = device().await;
    two.import_account(&one.export_account_private_key().unwrap(), &url)
        .await
        .unwrap();
    two.sync().await.unwrap();
    assert_eq!(two.read_document(id, false).await.unwrap(), b"second\n");

    let alice = one.get_account().unwrap().clone();
    let versions = Network::default()
        .request(&alice, GetDocHistoryRequest { id })
        .await
        .unwrap()
        .versions;
    let (first, second) = (versions[0], versions[1]);
    let replaced = first.replaced_at.unwrap();
    let key = |v: fleetlayer_sync::model::api::DocumentVersion| {
        format!("sync/documents/{id}/{}", hex::encode(v.hmac))
    };
    let (first_key, second_key) = (key(first), key(second));
    let lock_of = |key: &str, at: usize| fake.lock().unwrap().objects[key][at].lock.clone().unwrap().1;
    let retention = DEFAULT_RETENTION.as_millis() as i64;
    let seconds = |ms: i64| ms.div_euclid(1000) + i64::from(ms.rem_euclid(1000) > 0);

    // someone holding the keys writes junk over the replaced version's key: the extension still goes to the copy the
    // server stored, to the retention after it was replaced
    {
        let mut bucket = fake.lock().unwrap();
        let versions = bucket.objects.get_mut(&first_key).unwrap();
        versions.push(Version { id: "junk".into(), body: Some(b"junk".to_vec()), lock: None });
    }
    let now = get_time().0;
    assert_eq!(state.keep_locks(now).await.unwrap(), 1);
    assert_eq!(state.keep_locks(now).await.unwrap(), 0, "done once");
    assert_eq!(lock_of(&first_key, 0) / 1000, seconds(replaced + retention));
    assert_eq!(fake.lock().unwrap().objects[&first_key][1].lock, None, "the junk got nothing");

    // the current version is locked again once less than half the retention is left on its lock
    let written = lock_of(&second_key, 0);
    assert_eq!(state.keep_locks(now + 14 * DAY).await.unwrap(), 0);
    assert_eq!(state.keep_locks(now + 16 * DAY).await.unwrap(), 1);
    assert!(lock_of(&second_key, 0) >= written + 16 * DAY, "rolled forward");
    fake.lock().unwrap().objects.get_mut(&first_key).unwrap().pop();

    // pruning after the retention removes it: a delete marker, the locked version still in the bucket
    let pruned = state.prune_history(get_time().0 + 31 * DAY).await.unwrap();
    assert_eq!(pruned, Pruned { versions: 1, contents: 1 });
    let versions = fake.lock().unwrap().objects[&first_key].clone();
    assert!(versions.last().unwrap().body.is_none(), "{versions:?}");
    assert!(versions.iter().any(|v| v.body.is_some()), "{versions:?}");
    let three = device().await;
    three
        .import_account(&one.export_account_private_key().unwrap(), &url)
        .await
        .unwrap();
    three.sync().await.unwrap();
    assert_eq!(three.read_document(id, false).await.unwrap(), b"second\n");
}

async fn device() -> fleetlayer_sync::Lb<Network, AsyncDocs> {
    let config = CoreConfig {
        writeable_path: std::env::temp_dir()
            .join(Uuid::new_v4().to_string())
            .to_string_lossy()
            .into_owned(),
        background_work: false,
        logs: false,
        stdout_logs: false,
        colored_logs: false,
        client_name: "tests".into(),
        ..Default::default()
    };
    fleetlayer_sync::Lb::in_memory(config, Network::default(), AsyncDocs::in_memory())
        .await
        .unwrap()
}

/// Against a real bucket with Object Lock, which the fake can't stand in for (it checks no signatures): set
/// FLEETLAYER_TEST_S3 to "endpoint region bucket access-key secret-key" and run with --ignored. The startup check, a
/// locked write, extending that copy's lock by its version, reading it and removing it.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn against_a_real_bucket() {
    let spec = std::env::var("FLEETLAYER_TEST_S3").expect("FLEETLAYER_TEST_S3");
    let [endpoint, region, bucket, key, secret] = spec.split(' ').collect::<Vec<_>>()[..] else {
        panic!("FLEETLAYER_TEST_S3: endpoint region bucket access-key secret-key")
    };
    let settings = S3Settings {
        endpoint: endpoint.into(),
        region: region.into(),
        bucket: bucket.into(),
        prefix: format!("test-{}/", Uuid::new_v4()),
        path_style: true,
        access_key_id: key.into(),
        secret_access_key_file: "/dev/null".into(),
        // compliance: an admin's keys can bypass a governance lock, which the check refuses
        object_lock: Some(LockMode::Compliance),
    };
    use fleetlayer_sync::io::docs::DocumentStore;
    use fleetlayer_sync_server::document_service::DocumentService;
    let store = S3Documents::new(settings, secret.into(), Duration::from_secs(60 * 60)).unwrap();
    store.check().await.unwrap();
    let (id, hmac) = (Uuid::new_v4(), [7u8; 32]);
    let content = fleetlayer_sync::model::crypto::AESEncrypted::new(vec![1, 2, 3], vec![4; 12]);
    let lock = store.insert_locked(id, hmac, &content).await.unwrap().expect("locked");
    store
        .keep_until(id, hmac, &lock, lock.until + 60 * 60 * 1000)
        .await
        .unwrap();
    assert_eq!(store.maybe_get(id, hmac).await.unwrap(), Some(content));
    assert!(store.exists(id, hmac));
    store.delete(id, hmac).await.unwrap();
    assert_eq!(store.maybe_get(id, hmac).await.unwrap(), None);
}
