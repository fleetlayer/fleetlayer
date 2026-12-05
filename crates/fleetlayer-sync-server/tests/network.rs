//! The server over HTTP, with the core's own network client: devices sync through it, it keeps what it has across a
//! restart and every version of a document, and it refuses requests that aren't what their signature says.

use std::net::SocketAddr;
use std::path::Path;

use fleetlayer_sync::io::docs::AsyncDocs;
use fleetlayer_sync::io::network::ApiError;
use fleetlayer_sync::io::network::Network;
use fleetlayer_sync::model::account::Account;
use fleetlayer_sync::model::api::{
    DeleteAccountRequest, ErrorWrapper, GetDocHistoryError, GetDocHistoryRequest, GetDocRequest,
    GetDocVersionRequest, GetDocumentError, GetFileIdsRequest, GetUsernameRequest, NewAccountError,
    NewAccountRequestV2, Request, RequestWrapper,
};
use fleetlayer_sync::model::clock::{Timestamp, get_time};
use fleetlayer_sync::model::core_config::Config as CoreConfig;
use fleetlayer_sync::model::entropy::Entropy;
use fleetlayer_sync::model::meta::Meta;
use fleetlayer_sync::model::pubkey;
use fleetlayer_sync::model::wire::{WIRE_FORMAT_HEADER, WireFormat};
use fleetlayer_sync_server::ServerState;
use fleetlayer_sync_server::config::{Config, DEFAULT_RETENTION, FeatureFlags};
use fleetlayer_sync_server::document_service::OnDiskDocuments;
use fleetlayer_sync_server::history::Pruned;
use fleetlayer_sync_server::network::{DEFAULT_MAX_REQUEST, MAX_SMALL_REQUEST, router};
use serde::de::DeserializeOwned;

mod common;
use common::{Signer, packed_upload, signed};
use tokio::sync::oneshot;
use uuid::Uuid;

type Lb = fleetlayer_sync::Lb<Network, AsyncDocs>;

/// A running server: stopping it waits for it to finish what it's doing, as a stop signal does.
struct Server {
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Server {
    async fn stop(self) {
        let _ = self.stop.send(());
        self.task.await.unwrap();
    }
}

/// A server on `dir`, on `port` (0 for any), and its address.
async fn serve(dir: &Path, port: u16, new_accounts: bool) -> (SocketAddr, Server) {
    let (addr, server, _) = serve_state(dir, port, new_accounts).await;
    (addr, server)
}

/// [serve], and the server's state.
async fn serve_state(
    dir: &Path, port: u16, new_accounts: bool,
) -> (SocketAddr, Server, ServerState<OnDiskDocuments>) {
    let config = Config {
        features: FeatureFlags { new_accounts, meta_v2: true },
        data_cap: 1 << 30,
        retention: DEFAULT_RETENTION,
    };
    let state = ServerState::open(dir, config).unwrap();
    let kept = state.clone();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let app =
        router(state, DEFAULT_MAX_REQUEST).into_make_service_with_connect_info::<SocketAddr>();
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async { stopped.await.unwrap_or(()) })
            .await
            .unwrap()
    });
    (addr, Server { stop, task }, kept)
}

async fn device() -> Lb {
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
    Lb::in_memory(config, Network::default(), AsyncDocs::in_memory())
        .await
        .unwrap()
}

fn url(addr: SocketAddr) -> String {
    format!("http://{addr}")
}

fn versions_kept(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("documents")).unwrap().count()
}

#[tokio::test]
async fn devices_sync_through_it_and_it_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, server) = serve(dir.path(), 0, true).await;

    let one = device().await;
    one.create_account("alice", &url(addr)).await.unwrap();
    let id = one
        .write_files(&[("/notes/plan.md".into(), b"first\n".to_vec())])
        .await
        .unwrap()[0];
    one.sync().await.unwrap();

    let two = device().await;
    two.import_account(&one.export_account_private_key().unwrap(), &url(addr))
        .await
        .unwrap();
    two.sync().await.unwrap();
    assert_eq!(two.read_document(id, false).await.unwrap(), b"first\n");

    two.write_document(id, b"second\n").await.unwrap();
    two.sync().await.unwrap();
    one.sync().await.unwrap();
    assert_eq!(one.read_document(id, false).await.unwrap(), b"second\n");
    // the first version is still there: the history a restore reads
    assert_eq!(versions_kept(dir.path()), 2);

    // a restart on the same folder keeps the tree and the documents
    server.stop().await;
    let (_, server) = serve(dir.path(), addr.port(), false).await;
    let three = device().await;
    three
        .import_account(&one.export_account_private_key().unwrap(), &url(addr))
        .await
        .unwrap();
    three.sync().await.unwrap();
    assert_eq!(three.read_document(id, false).await.unwrap(), b"second\n");
    assert_eq!(three.get_by_path("/notes/plan.md").await.unwrap().id, id);
    server.stop().await;
}

#[tokio::test]
async fn new_accounts_are_refused_unless_turned_on() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, server) = serve(dir.path(), 0, false).await;
    let account = Account::new("bob".into(), url(addr));
    let root = Meta::create_root(&account, &Entropy::default())
        .unwrap()
        .sign_with(&account)
        .unwrap();
    let answer = Network::default()
        .request(&account, NewAccountRequestV2::new(&account, &root))
        .await;
    assert!(matches!(answer, Err(ApiError::Endpoint(NewAccountError::Disabled))), "{answer:?}");
    server.stop().await;
}

#[tokio::test]
async fn an_account_is_made_only_by_its_own_key() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, server) = serve(dir.path(), 0, true).await;
    let network = Network::default();
    let (alice, mallory) =
        (Account::new("alice".into(), url(addr)), Account::new("mallory".into(), url(addr)));
    let root_of = |account: &Account| {
        Meta::create_root(account, &Entropy::default())
            .unwrap()
            .sign_with(account)
            .unwrap()
    };

    // someone else's key, sent by mallory
    let answer = network
        .request(&mallory, NewAccountRequestV2::new(&alice, &root_of(&alice)))
        .await;
    assert!(matches!(answer, Err(ApiError::Endpoint(NewAccountError::RootInvalid))), "{answer:?}");

    // mallory's key with a root mallory didn't sign
    let mut request = NewAccountRequestV2::new(&mallory, &root_of(&mallory));
    request.root_folder = root_of(&alice);
    let answer = network.request(&mallory, request).await;
    assert!(matches!(answer, Err(ApiError::Endpoint(NewAccountError::RootInvalid))), "{answer:?}");

    // alice herself, as the core does it
    network
        .request(&alice, NewAccountRequestV2::new(&alice, &root_of(&alice)))
        .await
        .unwrap();
    server.stop().await;
}

/// Posts `body` to `route` as the core's client would, and reads the answer as `T`'s.
async fn post<T: Request>(
    addr: SocketAddr, route: &str, body: Vec<u8>,
) -> Result<T::Response, ErrorWrapper<T::Error>>
where
    T::Response: DeserializeOwned,
    T::Error: DeserializeOwned,
{
    let answer = reqwest::Client::new()
        .request(T::METHOD, format!("http://{addr}{route}"))
        .header(WIRE_FORMAT_HEADER, "bincode")
        .body(body)
        .send()
        .await
        .unwrap();
    assert!(answer.status().is_success(), "{}", answer.status());
    WireFormat::Bincode
        .deserialize(&answer.bytes().await.unwrap())
        .unwrap()
}

async fn send<T: Request>(
    addr: SocketAddr, wrapper: &RequestWrapper<T>,
) -> Result<T::Response, ErrorWrapper<T::Error>>
where
    T::Response: DeserializeOwned,
    T::Error: DeserializeOwned,
{
    post::<T>(addr, T::ROUTE, WireFormat::Bincode.serialize(wrapper).unwrap()).await
}

const HOUR: i64 = 60 * 60 * 1000;

#[tokio::test]
async fn requests_must_be_what_their_signature_says() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, server) = serve(dir.path(), 0, true).await;
    let key = pubkey::generate_key();
    let public = libsecp256k1::PublicKey::from_secret_key(&key);
    let other = libsecp256k1::PublicKey::from_secret_key(&pubkey::generate_key());

    // a good request reaches the handler: nobody has that key
    let good = signed(&key, GetUsernameRequest { key: other }, get_time);
    assert!(matches!(send(addr, &good).await, Err(ErrorWrapper::Endpoint(_))));

    // changed after signing
    let mut changed = good.clone();
    changed.signed = signed(&key, GetUsernameRequest { key: public }, get_time).signed;
    assert_eq!(send(addr, &changed).await, Err(ErrorWrapper::InvalidAuth));

    // signed by someone else's key
    let mut stolen = good.clone();
    stolen.public_key = other;
    assert_eq!(send(addr, &stolen).await, Err(ErrorWrapper::InvalidAuth));

    // too old (a replay), or from too far ahead
    let old = signed(&key, GetUsernameRequest { key: other }, || Timestamp(get_time().0 - HOUR));
    assert_eq!(send(addr, &old).await, Err(ErrorWrapper::ExpiredAuth));
    let ahead = signed(&key, GetUsernameRequest { key: other }, || Timestamp(get_time().0 + HOUR));
    assert_eq!(send(addr, &ahead).await, Err(ErrorWrapper::ExpiredAuth));
    let absurd = signed(&key, GetUsernameRequest { key: other }, || Timestamp(i64::MAX));
    assert_eq!(send(addr, &absurd).await, Err(ErrorWrapper::ExpiredAuth));

    // a routine request sent again to another route of the same shape: a sync's file listing as an account deletion
    let listing = signed(&key, GetFileIdsRequest {}, get_time);
    let replayed = post::<DeleteAccountRequest>(
        addr,
        DeleteAccountRequest::ROUTE,
        WireFormat::Bincode.serialize(&listing).unwrap(),
    )
    .await;
    assert_eq!(replayed, Err(ErrorWrapper::InvalidAuth));

    // signed, but with bytes after the request, ending in a fresh time where the server first reads it: the signed
    // bytes have one reading
    let mut trailing = good.clone();
    trailing.signed.extend(get_time().0.to_le_bytes());
    trailing.signature = pubkey::sign_bytes(&key, &trailing.signed).unwrap();
    assert_eq!(send(addr, &trailing).await, Err(ErrorWrapper::BadRequest));

    // not a request at all
    let garbage = post::<GetUsernameRequest>(addr, GetUsernameRequest::ROUTE, vec![1, 2, 3]).await;
    assert_eq!(garbage, Err(ErrorWrapper::BadRequest));

    // a length prefix claiming far more than the body holds (the route's string, first in the request), on a small
    // route and on the documents' large one: refused at once
    let mut huge = u64::MAX.to_le_bytes().to_vec();
    huge.extend([b'a'; 256]);
    let started = std::time::Instant::now();
    let refused = post::<GetUsernameRequest>(addr, GetUsernameRequest::ROUTE, huge.clone()).await;
    assert_eq!(refused, Err(ErrorWrapper::BadRequest));
    use fleetlayer_sync::model::api::ChangeDocRequestV2;
    let refused = post::<ChangeDocRequestV2>(addr, ChangeDocRequestV2::ROUTE, huge).await;
    assert_eq!(refused, Err(ErrorWrapper::BadRequest));
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());

    // and it says it's up
    let health = reqwest::get(format!("http://{addr}/health")).await.unwrap();
    assert_eq!(health.text().await.unwrap(), "ok");
    server.stop().await;
}

#[tokio::test]
async fn only_documents_may_be_large() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, server) = serve(dir.path(), 0, true).await;
    let large = vec![0u8; MAX_SMALL_REQUEST + 1];
    let status = |route: &'static str, method: reqwest::Method| {
        let large = large.clone();
        async move {
            reqwest::Client::new()
                .request(method, format!("http://{addr}{route}"))
                .header(WIRE_FORMAT_HEADER, "bincode")
                .body(large)
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    // too large for a username lookup, read whole (and found not to be a request) for a document
    assert_eq!(status(GetUsernameRequest::ROUTE, GetUsernameRequest::METHOD).await, 413);
    use fleetlayer_sync::model::api::ChangeDocRequestV2;
    assert_eq!(status(ChangeDocRequestV2::ROUTE, ChangeDocRequestV2::METHOD).await, 200);
    server.stop().await;
}

const DAY: i64 = 24 * HOUR;

#[tokio::test]
async fn every_version_is_kept_for_the_retention_a_deleted_files_too() {
    let dir = tempfile::tempdir().unwrap();
    let (addr, server, state) = serve_state(dir.path(), 0, true).await;
    let one = device().await;
    one.create_account("alice", &url(addr)).await.unwrap();
    let ids = one
        .write_files(&[
            ("/notes/gone.md".into(), b"first\n".to_vec()),
            ("/notes/kept.md".into(), b"draft\n".to_vec()),
        ])
        .await
        .unwrap();
    let (gone, kept) = (ids[0], ids[1]);
    one.sync().await.unwrap();
    // an agent rewrites one, puts it back as it was, then deletes it
    for content in [&b"second\n"[..], b"first\n"] {
        one.write_document(gone, content).await.unwrap();
        one.sync().await.unwrap();
    }
    one.delete(&gone).await.unwrap();
    one.write_document(kept, b"final\n").await.unwrap();
    one.sync().await.unwrap();

    let network = Network::default();
    let alice = one.get_account().unwrap().clone();
    let history = network
        .request(&alice, GetDocHistoryRequest { id: gone })
        .await
        .unwrap();
    assert_eq!(history.retention_ms, DEFAULT_RETENTION.as_millis() as u64);
    let versions = history.versions;
    assert_eq!(versions.len(), 3, "{versions:?}");
    // putting it back as it was has the first version's hash; the deletion replaced the last
    assert_eq!(versions[0].hmac, versions[2].hmac);
    assert!(versions.iter().all(|v| v.replaced_at.is_some()), "{versions:?}");
    // every version reads, though the file's deleted; sync's own read still refuses a deleted file
    for v in &versions {
        network
            .request(&alice, GetDocVersionRequest { id: gone, hmac: v.hmac })
            .await
            .unwrap();
    }
    let refused = network
        .request(&alice, GetDocRequest { id: gone, hmac: versions[2].hmac })
        .await;
    assert!(
        matches!(refused, Err(ApiError::Endpoint(GetDocumentError::DocumentNotFound))),
        "{refused:?}"
    );
    // someone else reads neither the history nor a version
    let mallory = device().await;
    mallory.create_account("mallory", &url(addr)).await.unwrap();
    let mallory = mallory.get_account().unwrap().clone();
    let refused = network
        .request(&mallory, GetDocHistoryRequest { id: gone })
        .await;
    assert!(
        matches!(refused, Err(ApiError::Endpoint(GetDocHistoryError::NotPermissioned))),
        "{refused:?}"
    );
    let refused = network
        .request(&mallory, GetDocVersionRequest { id: gone, hmac: versions[1].hmac })
        .await;
    assert!(
        matches!(refused, Err(ApiError::Endpoint(GetDocHistoryError::NotPermissioned))),
        "{refused:?}"
    );

    // within the retention nothing goes; after it, the replaced versions and their contents do, the current one stays
    let now = get_time().0;
    assert_eq!(state.prune_history(now).await.unwrap(), Pruned::default());
    let documents = versions_kept(dir.path());
    assert_eq!(documents, 4, "first and second of one, draft and final of the other");
    let pruned = state.prune_history(now + 31 * DAY).await.unwrap();
    assert_eq!(pruned, Pruned { versions: 4, contents: 3 });
    assert_eq!(versions_kept(dir.path()), 1);
    let history = network
        .request(&alice, GetDocHistoryRequest { id: kept })
        .await
        .unwrap();
    assert_eq!(history.versions.len(), 1);
    assert_eq!(history.versions[0].replaced_at, None);
    assert!(
        network
            .request(&alice, GetDocHistoryRequest { id: gone })
            .await
            .unwrap()
            .versions
            .is_empty()
    );
    let two = device().await;
    two.import_account(&one.export_account_private_key().unwrap(), &url(addr))
        .await
        .unwrap();
    two.sync().await.unwrap();
    assert_eq!(two.read_document(kept, false).await.unwrap(), b"final\n");
    server.stop().await;
}

/// Posts a packed upload and checks the server keeps answering `/health` while it's in flight; returns its answer and
/// how long it took.
async fn post_packed(
    addr: SocketAddr, body: Vec<u8>,
) -> (Result<(), ErrorWrapper<fleetlayer_sync::model::api::ChangeDocError>>, std::time::Duration) {
    use fleetlayer_sync::model::api::ChangeDocRequestV2;
    let started = std::time::Instant::now();
    let upload = tokio::spawn(async move {
        post::<ChangeDocRequestV2>(addr, ChangeDocRequestV2::ROUTE, body)
            .await
            .map(|_| ())
    });
    let client = reqwest::Client::new();
    while !upload.is_finished() {
        let asked = std::time::Instant::now();
        let health = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.get(format!("http://{addr}/health")).send(),
        )
        .await
        .expect("/health didn't answer within 2s while an upload was being decoded")
        .unwrap();
        assert!(health.status().is_success());
        assert!(asked.elapsed() < std::time::Duration::from_secs(2));
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    (upload.await.unwrap(), started.elapsed())
}

/// A server on a runtime of its own with one worker thread, as a busy server's worker is: work that holds it holds
/// `/health` too, which the test, on its own thread, sees. It stops when the test ends.
fn serve_on_one_worker(dir: &Path) -> SocketAddr {
    let dir = dir.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let (addr, server) = serve(&dir, 0, true).await;
                tx.send(addr).unwrap();
                let _ = server.task.await;
            })
    });
    rx.recv().unwrap()
}

/// An upload near the size cap, packed with access entries, is refused fast and doesn't stop the server answering
/// while it's handled (sc-9986, sc-10017). Unsigned, or signed by a key no account has, none of it is decoded. From an
/// account, compressed keys (5µs each to read, where a full one takes 0.1µs) are refused at the first; full ones are
/// read, off the runtime, and the request is then refused for what it says.
#[tokio::test]
async fn a_packed_upload_is_refused_fast() {
    use fleetlayer_sync::model::api::ChangeDocError;
    let dir = tempfile::tempdir().unwrap();
    let addr = serve_on_one_worker(dir.path());
    let one = device().await;
    one.create_account("alice", &url(addr)).await.unwrap();
    let alice = one.get_account().unwrap().clone();

    type Expected = fn(&Result<(), ErrorWrapper<ChangeDocError>>) -> bool;
    let cases: [(&str, Signer, bool, Expected); 5] = [
        ("unsigned", Signer::Nobody, false, |a| *a == Err(ErrorWrapper::InvalidAuth)),
        ("unsigned, compressed keys", Signer::Nobody, true, |a| {
            *a == Err(ErrorWrapper::InvalidAuth)
        }),
        ("signed by a stranger", Signer::Stranger, false, |a| *a == Err(ErrorWrapper::InvalidAuth)),
        ("an account's, compressed keys", Signer::Account(&alice), true, |a| {
            *a == Err(ErrorWrapper::BadRequest)
        }),
        ("an account's, full keys", Signer::Account(&alice), false, |a| {
            matches!(a, Err(ErrorWrapper::Endpoint(_)))
        }),
    ];
    for (what, signer, compressed, expected) in cases {
        let (answer, took) = post_packed(addr, packed_upload(signer, compressed)).await;
        eprintln!("{what}: {answer:?} in {took:?}");
        assert!(expected(&answer), "{what}: {answer:?}");
        assert!(took < std::time::Duration::from_secs(10), "{what}: {took:?}");
    }
}

/// A large document read as JSON, which writes it as an array of numbers, doesn't stop the server answering while it's
/// written out (sc-10017).
#[tokio::test]
async fn a_large_answer_doesnt_hold_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let addr = serve_on_one_worker(dir.path());
    let one = device().await;
    one.create_account("alice", &url(addr)).await.unwrap();
    // bytes that don't compress, so the stored document is as large as this
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let content: Vec<u8> = (0..48 * 1024 * 1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect();
    let id = one
        .write_files(&[("/big.bin".into(), content)])
        .await
        .unwrap()[0];
    one.sync().await.unwrap();
    let alice = one.get_account().unwrap().clone();
    let hmac = Network::default()
        .request(&alice, GetDocHistoryRequest { id })
        .await
        .unwrap()
        .versions[0]
        .hmac;

    let request = signed(&alice.private_key, GetDocRequest { id, hmac }, get_time);
    let body = WireFormat::Json.serialize(&request).unwrap();
    let started = std::time::Instant::now();
    let read = tokio::spawn(async move {
        let answer = reqwest::Client::new()
            .request(GetDocRequest::METHOD, format!("http://{addr}{}", GetDocRequest::ROUTE))
            .header(WIRE_FORMAT_HEADER, "json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert!(answer.status().is_success(), "{}", answer.status());
        answer.bytes().await.unwrap().len()
    });
    let client = reqwest::Client::new();
    while !read.is_finished() {
        let health = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            client.get(format!("http://{addr}/health")).send(),
        )
        .await
        .expect("/health didn't answer within 2s while a large answer was written out")
        .unwrap();
        assert!(health.status().is_success());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let written = read.await.unwrap();
    eprintln!("a {} MiB JSON answer in {:?}", written >> 20, started.elapsed());
}
