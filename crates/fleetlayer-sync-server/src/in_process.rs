//! The server as a library inside a client's process. It trusts its caller: requests carry no
//! signature, and the account's public key stands in for the one a signature would prove.

use base64::Engine as _;
use std::collections::HashMap;
use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use db_rs::View;
use fleetlayer_sync::io::copy::copy_db;
use fleetlayer_sync::io::network::ApiError;
use fleetlayer_sync::io::server::{ApiResult, Server};
use fleetlayer_sync::model::account::Account;
use fleetlayer_sync::model::api::*;
use fleetlayer_sync::model::crypto::EncryptedDocument;
use fleetlayer_sync::model::file_metadata::DocumentHmac;
use uuid::Uuid;

use crate::config::{Config, DEFAULT_RETENTION, FeatureFlags};
use crate::document_service::DocumentService;
use crate::schema::ServerDb;
use crate::utils::get_build_info;
use crate::{RequestContext, ServerError, ServerState};
use fleetlayer_sync::io::docs::DocumentStore;
use fleetlayer_sync::model::errors::LbResult;

/// A server whose index and documents live in memory.
pub type InMemoryServer = ServerState<InMemDocuments>;

impl InMemoryServer {
    /// An empty server that accepts new accounts.
    pub fn in_memory() -> Self {
        ServerState::with_documents(InMemDocuments::default())
    }
}

impl<D: DocumentService> ServerState<D> {
    /// [`InMemoryServer::in_memory`] with `documents` as its document store.
    pub fn with_documents(documents: D) -> Self {
        let config = in_process_config();
        let index_db = ServerDb::init(&db_rs::config::Config::in_memory())
            .expect("an in-memory database initializes");
        Self {
            config,
            index_db: Arc::new(tokio::sync::Mutex::new(index_db)),
            document_service: documents,
            clock: Default::default(),
            uploads: Default::default(),
            pruning: Default::default(),
        }
    }
}

impl<D: DocumentService> ServerState<D> {
    /// A server holding this one's index, its settings and `documents`, sharing nothing with it.
    pub async fn copy_with<E: DocumentService>(&self, documents: E) -> ServerState<E> {
        let index_db =
            copy_db(&mut *self.index_db.lock().await).expect("an in-memory database copies");
        ServerState {
            config: self.config.clone(),
            index_db: Arc::new(tokio::sync::Mutex::new(index_db)),
            document_service: documents,
            clock: Arc::new((*self.clock).clone()),
            uploads: Default::default(),
            pruning: Default::default(),
        }
    }
}

/// What each account on an in-process server may store: 25 MB, so tests reach it quickly.
pub const IN_PROCESS_DATA_CAP: u64 = 25_000_000;

/// The settings of an in-process server: accounts open, every metadata version accepted.
fn in_process_config() -> Config {
    Config {
        features: FeatureFlags { new_accounts: true, meta_v2: true },
        data_cap: IN_PROCESS_DATA_CAP,
        retention: DEFAULT_RETENTION,
    }
}

/// Documents held in memory.
#[derive(Clone, Default)]
pub struct InMemDocuments {
    docs: Arc<Mutex<HashMap<(Uuid, DocumentHmac), EncryptedDocument>>>,
}

impl InMemDocuments {
    /// A store holding these documents, sharing nothing with this one.
    pub fn copy(&self) -> Self {
        Self { docs: Arc::new(Mutex::new(self.docs.lock().unwrap().clone())) }
    }
}

impl DocumentStore for InMemDocuments {
    async fn insert(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<()> {
        self.docs
            .lock()
            .unwrap()
            .insert((id, hmac), content.clone());
        Ok(())
    }

    async fn maybe_get(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<Option<EncryptedDocument>> {
        Ok(self.docs.lock().unwrap().get(&(id, hmac)).cloned())
    }

    async fn delete(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<()> {
        self.docs.lock().unwrap().remove(&(id, hmac));
        Ok(())
    }

    fn exists(&self, id: Uuid, hmac: DocumentHmac) -> bool {
        self.docs.lock().unwrap().contains_key(&(id, hmac))
    }
}

impl DocumentService for InMemDocuments {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf {
        let hmac = fleetlayer_sync::model::b64::URL_SAFE.encode(hmac);
        PathBuf::from(format!("memory/{id}-{hmac}"))
    }
}

fn context<T>(account: &Account, request: T) -> RequestContext<T> {
    RequestContext { request, public_key: account.public_key(), ip: None }
}

fn api_error<E: Debug>(err: ServerError<E>) -> ApiError<E> {
    match err {
        ServerError::ClientError(e) => ApiError::Endpoint(e),
        ServerError::InternalError(e) => {
            tracing::error!("internal: {e}");
            ApiError::InternalError
        }
    }
}

impl<D> Server for ServerState<D>
where
    D: DocumentService,
{
    async fn new_account_v2(
        &self, account: &Account, request: NewAccountRequestV2,
    ) -> ApiResult<NewAccountRequestV2> {
        ServerState::new_account_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn new_sub_account(
        &self, account: &Account, request: NewSubAccountRequest,
    ) -> ApiResult<NewSubAccountRequest> {
        ServerState::new_sub_account(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn list_sub_accounts(
        &self, account: &Account, request: ListSubAccountsRequest,
    ) -> ApiResult<ListSubAccountsRequest> {
        ServerState::list_sub_accounts(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn delete_sub_account(
        &self, account: &Account, request: DeleteSubAccountRequest,
    ) -> ApiResult<DeleteSubAccountRequest> {
        ServerState::delete_sub_account(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn change_doc_v2(
        &self, account: &Account, request: ChangeDocRequestV2,
    ) -> ApiResult<ChangeDocRequestV2> {
        ServerState::change_doc_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn upsert_file_metadata_v2(
        &self, account: &Account, request: UpsertRequestV2,
    ) -> ApiResult<UpsertRequestV2> {
        ServerState::upsert_file_metadata_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn upsert_file_metadata_v3(
        &self, account: &Account, request: UpsertRequestV3,
    ) -> ApiResult<UpsertRequestV3> {
        ServerState::upsert_file_metadata_v3(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_document(
        &self, account: &Account, request: GetDocRequest,
    ) -> ApiResult<GetDocRequest> {
        ServerState::get_document(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_document_history(
        &self, account: &Account, request: GetDocHistoryRequest,
    ) -> ApiResult<GetDocHistoryRequest> {
        ServerState::get_document_history(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_document_version(
        &self, account: &Account, request: GetDocVersionRequest,
    ) -> ApiResult<GetDocVersionRequest> {
        ServerState::get_document_version(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_public_key(
        &self, account: &Account, request: GetPublicKeyRequest,
    ) -> ApiResult<GetPublicKeyRequest> {
        ServerState::get_public_key(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_username(
        &self, account: &Account, request: GetUsernameRequest,
    ) -> ApiResult<GetUsernameRequest> {
        ServerState::get_username(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_usage(
        &self, account: &Account, request: GetUsageRequest,
    ) -> ApiResult<GetUsageRequest> {
        ServerState::get_usage(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_file_ids(
        &self, account: &Account, request: GetFileIdsRequest,
    ) -> ApiResult<GetFileIdsRequest> {
        ServerState::get_file_ids(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_updates_v2(
        &self, account: &Account, request: GetUpdatesRequestV2,
    ) -> ApiResult<GetUpdatesRequestV2> {
        ServerState::get_updates_v2(self, context(account, request))
            .await
            .map_err(api_error)
    }

    async fn get_build_info(
        &self, _: &Account, _: GetBuildInfoRequest,
    ) -> ApiResult<GetBuildInfoRequest> {
        get_build_info().map_err(api_error)
    }

    async fn delete_account(
        &self, account: &Account, request: DeleteAccountRequest,
    ) -> ApiResult<DeleteAccountRequest> {
        ServerState::delete_account(self, context(account, request))
            .await
            .map_err(api_error)
    }
}
