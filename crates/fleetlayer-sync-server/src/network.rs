//! The server over HTTP: every route the core's network client sends ([fleetlayer_sync::io::network::Network]), each
//! request checked before it reaches the same handlers the in-process server calls.
//!
//! A request is a [RequestWrapper]: the request and the route it's for, signed with the account's key and timed, in
//! the wire format its header names. The server checks the signature, that it names the route it arrived on, and that
//! it was made within [MAX_DELAY] (allowing [MAX_SKEW] of clock difference), then answers with
//! `Result<Response, ErrorWrapper<Error>>` in the same format. A signature proves the account, not freshness beyond
//! that window: run the server behind TLS so nobody can see a request to replay it.
//!
//! Limits, so one client can't take the server down: only the two routes that carry a document read up to the
//! configured maximum (and only [MAX_UPLOADS] of them at once), every other route reads [MAX_SMALL_REQUEST]; a body
//! that stops arriving for [BODY_IDLE] is dropped, and a request ends after [REQUEST_TIMEOUT] whatever it's doing; at
//! most [MAX_CONCURRENT] requests are served at once.
//!
//! Documents are stored by their content's hash, and earlier versions are kept for the retention (`history`): listed by
//! `/get-document-history` and read by their hash with `/get-document-version`, a deleted document's too. `/health` fails when pruning them stops
//! working.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, get, on};
use db_rs::View;
use fleetlayer_sync::model::api::*;
use fleetlayer_sync::model::clock::get_time;
use fleetlayer_sync::model::errors::{LbErrKind, SignError};
use fleetlayer_sync::model::pubkey;
use fleetlayer_sync::model::wire::{WIRE_FORMAT_HEADER, WireFormat};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tower::limit::GlobalConcurrencyLimitLayer;
use tower_http::timeout::{RequestBodyTimeoutLayer, TimeoutLayer};

use crate::config::Config;
use crate::document_service::{DocumentService, OnDiskDocuments};
use crate::schema::ServerDb;
use crate::utils::get_build_info;
use crate::{RequestContext, ServerError, ServerState};

/// How old a request may be when it arrives.
pub const MAX_DELAY: Duration = Duration::from_secs(5 * 60);
/// How far ahead of the server's clock a client's may be.
pub const MAX_SKEW: Duration = Duration::from_secs(5 * 60);
/// The largest request the server reads by default: a document goes up whole, in one request.
pub const DEFAULT_MAX_REQUEST: usize = 256 * 1024 * 1024;
/// The largest request a route without a document in it reads.
pub const MAX_SMALL_REQUEST: usize = 1024 * 1024;
/// How many requests carrying a document the server reads at once: each can hold the maximum request in memory.
pub const MAX_UPLOADS: usize = 8;
/// How many requests the server serves at once.
pub const MAX_CONCURRENT: usize = 256;
/// How long a request body may stop arriving before the server drops it.
pub const BODY_IDLE: Duration = Duration::from_secs(30);
/// How long any request may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

impl ServerState<OnDiskDocuments> {
    /// A server keeping everything in `dir`: its index (`index/`) and its documents (`documents/`, one file per
    /// version, kept after a newer one replaces it). Everything the server has is in that folder, so moving it moves the
    /// server.
    pub fn open(dir: &Path, config: Config) -> std::io::Result<Self> {
        ServerState::open_with(dir, config, disk_documents(dir)?)
    }
}

/// The documents folder of a server in `dir` (`documents/`), after removing what writes the server's stopping cut short.
pub fn disk_documents(dir: &Path) -> std::io::Result<OnDiskDocuments> {
    let documents = dir.join("documents");
    std::fs::create_dir_all(&documents)?;
    remove_partial_writes(&documents)?;
    Ok(OnDiskDocuments::new(documents))
}

impl<D: DocumentService> ServerState<D> {
    /// A server keeping its index in `dir` (`index/`) and its documents in `documents`.
    pub fn open_with(dir: &Path, config: Config, documents: D) -> std::io::Result<Self> {
        let index = dir.join("index");
        std::fs::create_dir_all(&index)?;
        let index_db = ServerDb::init(&db_rs::config::Config::default().log_location(index))
            .map_err(|err| std::io::Error::other(format!("opening the index: {err:?}")))?;
        Ok(ServerState {
            config,
            index_db: Arc::new(tokio::sync::Mutex::new(index_db)),
            document_service: documents,
            clock: Default::default(),
            uploads: Default::default(),
            pruning: Default::default(),
        })
    }
}

/// Removes what writes cut short (the server stopped mid-write) left behind.
fn remove_partial_writes(documents: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(documents)? {
        let path = entry?.path();
        let partial = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.starts_with("partial-"));
        if partial {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// The routes, for `state`, reading requests that carry a document up to `max_request` bytes. Serve it with
/// `into_make_service_with_connect_info::<SocketAddr>()`.
pub fn router<D>(state: ServerState<D>, max_request: usize) -> Router
where
    D: DocumentService + Send + Sync,
{
    let state = Arc::new(state);
    let uploads = Arc::new(Semaphore::new(MAX_UPLOADS));
    // Decoding runs on the blocking pool, where a client hanging up can't stop it, so the upload slot (released when
    // the request is dropped) doesn't bound it: each upload's decode holds a permit of its own until it ends.
    let upload_decodes = Arc::new(Semaphore::new(MAX_UPLOADS));

    /// One route: decode and check the request, call the handler, encode its answer.
    macro_rules! route {
        ($router:expr, $request:ty, $handler:ident) => {
            route!(@ $router, $request, $handler, DefaultBodyLimit::max(MAX_SMALL_REQUEST), None)
        };
        ($router:expr, $request:ty, $handler:ident, upload) => {
            route!(
                @ $router,
                $request,
                $handler,
                tower::ServiceBuilder::new()
                    .layer(GlobalConcurrencyLimitLayer::with_semaphore(uploads.clone()))
                    .layer(DefaultBodyLimit::max(max_request)),
                Some(upload_decodes.clone())
            )
        };
        (@ $router:expr, $request:ty, $handler:ident, $limit:expr, $decodes:expr) => {{
            let decodes: Option<Arc<Semaphore>> = $decodes;
            $router.route(
                <$request>::ROUTE,
                on(
                    filter(<$request>::METHOD),
                    move |State(state): State<Arc<ServerState<D>>>,
                     ConnectInfo(ip): ConnectInfo<SocketAddr>,
                     headers: HeaderMap,
                     body: Bytes| {
                      let decodes = decodes.clone();
                      async move {
                        let format = format_of(&headers);
                        let permit = match decodes {
                            Some(decodes) => Some(decodes.acquire_owned().await.expect("never closed")),
                            None => None,
                        };
                        let answer: Result<
                            <$request as Request>::Response,
                            ErrorWrapper<<$request as Request>::Error>,
                        > = match decode_off_runtime::<$request>(format, body, ip, permit).await {
                            Ok(context) => state.$handler(context).await.map_err(wrap),
                            Err(err) => Err(err),
                        };
                        encode(format, &answer)
                      }
                    },
                )
                .layer($limit),
            )
        }};
    }

    let router = Router::new().route("/health", get(health::<D>));
    let router = route!(router, NewAccountRequestV2, new_account_v2);
    let router = route!(router, NewSubAccountRequest, new_sub_account);
    let router = route!(router, ListSubAccountsRequest, list_sub_accounts);
    let router = route!(router, DeleteSubAccountRequest, delete_sub_account);
    let router = route!(router, ChangeDocRequestV2, change_doc_v2, upload);
    let router = route!(router, UpsertRequestV2, upsert_file_metadata_v2);
    let router = route!(router, UpsertRequestV3, upsert_file_metadata_v3, upload);
    let router = route!(router, GetDocRequest, get_document);
    let router = route!(router, GetDocHistoryRequest, get_document_history);
    let router = route!(router, GetDocVersionRequest, get_document_version);
    let router = route!(router, GetPublicKeyRequest, get_public_key);
    let router = route!(router, GetUsernameRequest, get_username);
    let router = route!(router, GetUsageRequest, get_usage);
    let router = route!(router, GetFileIdsRequest, get_file_ids);
    let router = route!(router, GetUpdatesRequestV2, get_updates_v2);
    let router = route!(router, DeleteAccountRequest, delete_account);
    router
        .route(
            GetBuildInfoRequest::ROUTE,
            on(filter(GetBuildInfoRequest::METHOD), |headers: HeaderMap| async move {
                let answer: Result<GetBuildInfoResponse, ErrorWrapper<GetBuildInfoError>> =
                    get_build_info().map_err(wrap);
                encode(format_of(&headers), &answer)
            }),
        )
        .layer(DefaultBodyLimit::max(MAX_SMALL_REQUEST))
        .layer(RequestBodyTimeoutLayer::new(BODY_IDLE))
        .layer(TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, REQUEST_TIMEOUT))
        .layer(GlobalConcurrencyLimitLayer::new(MAX_CONCURRENT))
        .with_state(state)
}

/// Whether the server answers and its history is being pruned: for uptime checks.
async fn health<D: DocumentService>(State(state): State<Arc<ServerState<D>>>) -> Response {
    match state.pruning.healthy(get_time().0) {
        Ok(()) => "ok".into_response(),
        Err(problem) => (StatusCode::SERVICE_UNAVAILABLE, problem).into_response(),
    }
}

fn filter(method: axum::http::Method) -> MethodFilter {
    MethodFilter::try_from(method).expect("every route uses a standard method")
}

fn format_of(headers: &HeaderMap) -> WireFormat {
    WireFormat::from_header(
        headers
            .get(WIRE_FORMAT_HEADER)
            .and_then(|value| value.to_str().ok()),
    )
}

/// [decode] on tokio's blocking pool. Decoding and checking a request up to the size cap takes a fraction of a second
/// of CPU and never yields, so on the runtime it would hold up every other request on its worker, `/health` included,
/// and the request timeout couldn't interrupt it (sc-9986). The work is bounded because keys are read only in their
/// full form (`fleetlayer_sync::model::wire_key`), and an upload's decode holds `permit`, one of [MAX_UPLOADS], until it
/// ends, even when its client has gone.
async fn decode_off_runtime<T>(
    format: WireFormat, body: Bytes, ip: SocketAddr, permit: Option<OwnedSemaphorePermit>,
) -> Result<RequestContext<T>, ErrorWrapper<T::Error>>
where
    T: Request + DeserializeOwned + Send + 'static,
    T::Error: Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let decoded = decode::<T>(format, &body, ip);
        drop(permit);
        decoded
    })
    .await
    .unwrap_or_else(|err| {
        tracing::error!("decoding a request: {err}");
        Err(ErrorWrapper::InternalError)
    })
}

/// The request in `body`, once its signature and time check out.
fn decode<T: Request + DeserializeOwned>(
    format: WireFormat, body: &[u8], ip: SocketAddr,
) -> Result<RequestContext<T>, ErrorWrapper<T::Error>> {
    let wrapper: RequestWrapper<T> = format
        .deserialize(body)
        .map_err(|_| ErrorWrapper::BadRequest)?;
    let signed = wrapper.signed_request;
    let public_key = signed.public_key;
    // The route is signed with the request: one sent to another route than its signer meant is refused.
    if signed.timestamped_value.value.route != T::ROUTE {
        return Err(ErrorWrapper::InvalidAuth);
    }
    pubkey::verify(
        &public_key,
        &signed,
        MAX_DELAY.as_millis() as u64,
        MAX_SKEW.as_millis() as u64,
        get_time().0,
    )
    .map_err(|err| match err.kind {
        LbErrKind::Sign(SignError::SignatureExpired(_) | SignError::SignatureInTheFuture(_)) => {
            ErrorWrapper::ExpiredAuth
        }
        _ => ErrorWrapper::InvalidAuth,
    })?;
    Ok(RequestContext { request: signed.timestamped_value.value.request, public_key, ip: Some(ip) })
}

fn wrap<E: std::fmt::Debug>(err: ServerError<E>) -> ErrorWrapper<E> {
    match err {
        ServerError::ClientError(err) => ErrorWrapper::Endpoint(err),
        ServerError::InternalError(err) => {
            tracing::error!("internal error: {err}");
            ErrorWrapper::InternalError
        }
    }
}

fn encode<T: Serialize>(format: WireFormat, answer: &T) -> Response {
    match format.serialize(answer) {
        Ok(bytes) => {
            let content_type = if format == WireFormat::Json {
                "application/json"
            } else {
                "application/octet-stream"
            };
            ([(header::CONTENT_TYPE, content_type)], bytes).into_response()
        }
        Err(err) => {
            tracing::error!("encoding an answer: {err}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
