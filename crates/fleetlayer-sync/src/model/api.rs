use crate::model::ValidationFailure;
use crate::model::account::{Account, Username};
use crate::model::crypto::*;
use crate::model::file_metadata::{DocumentHmac, FileDiff};
use crate::model::signed_file::SignedFile;
use http::Method;
use libsecp256k1::PublicKey;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt::Debug;
use std::marker::PhantomData;
use uuid::Uuid;

use crate::model::clock::{TimeGetter, timestamp};
use crate::model::errors::{LbResult, Unexpected};
use crate::model::{pubkey, wire};
use libsecp256k1::SecretKey;

use super::signed_meta::SignedMeta;

/// What each file costs against an account's data cap, beside its content.
pub const METADATA_FEE: u64 = 1000;

pub trait Request: Serialize + 'static {
    type Response: Debug + DeserializeOwned + Clone;
    type Error: Debug + DeserializeOwned + Clone;
    const METHOD: Method;
    const ROUTE: &'static str;
}

/// Fleetlayer: a request as it goes over the network: the bytes its signer signed, and the signature (sc-10017). The
/// bytes are the bincode of a [Timestamped] [RoutedRequest] (the same bytes and digest Lockbook signed), sent as they
/// were signed, so a server checks the signature over them before decoding anything, and an unsigned request costs it
/// one hash of a body its size cap bounds. Lockbook sent the decoded value and checked the signature over a
/// re-encoding of it, after decoding a request up to the size cap whoever sent it.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct RequestWrapper<T: Request> {
    #[serde(with = "serde_bytes")]
    pub signed: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub signature: Vec<u8>,
    #[serde(deserialize_with = "crate::model::wire_key::deserialize")]
    pub public_key: PublicKey,
    pub client_version: String,
    #[serde(skip)]
    pub request: PhantomData<T>,
}

impl<T: Request> RequestWrapper<T> {
    /// `request` for `route`'s server, signed by `sk` at the time `at` gives.
    pub fn sign(
        sk: &SecretKey, request: T, at: TimeGetter, client_version: String,
    ) -> LbResult<Self> {
        let routed = RoutedRequest { route: T::ROUTE.to_string(), request };
        let signed = wire::encode_signed(&timestamp(routed, at)).map_unexpected()?;
        Ok(RequestWrapper {
            signature: pubkey::sign_bytes(sk, &signed)?,
            signed,
            public_key: PublicKey::from_secret_key(sk),
            client_version,
            request: PhantomData,
        })
    }
}

/// Fleetlayer: a request with the route it's for, signed together, so a server refuses a signed request sent to any
/// other route (several requests encode the same, an empty usage query and an account deletion among them).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RoutedRequest<T> {
    pub route: String,
    pub request: T,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum ErrorWrapper<E> {
    Endpoint(E),
    ClientUpdateRequired,
    InvalidAuth,
    ExpiredAuth,
    InternalError,
    BadRequest,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct UpsertRequestV2 {
    pub updates: Vec<FileDiff<SignedMeta>>,
}

impl Request for UpsertRequestV2 {
    type Response = ();

    type Error = UpsertError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/upsert-file-metadata-v2";
}

/// Fleetlayer: an upsert that also carries the content of the new documents in it, so the server records a new
/// document's metadata and content together and no device sees a new document before its content. A new document's
/// metadata in `updates` carries its hmac and size, which [UpsertRequestV2] refuses.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct UpsertRequestV3 {
    pub updates: Vec<FileDiff<SignedMeta>>,
    pub new_contents: Vec<NewDocumentContent>,
}

/// The content of a document [UpsertRequestV3] creates.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct NewDocumentContent {
    pub id: Uuid,
    pub content: EncryptedDocument,
}

impl Request for UpsertRequestV3 {
    type Response = ();
    type Error = UpsertError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/upsert-file-metadata-v3";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum UpsertError {
    /// Arises during a call to upsert, when the caller does not have the correct old version of the
    /// File they're trying to modify
    OldVersionIncorrect,

    /// Arises during a call to upsert, when the old file is not known to the server
    OldFileNotFound,

    /// Arises during a call to upsert, when the caller suggests that a file is new, but the id already
    /// exists
    OldVersionRequired,

    /// Arises during a call to upsert, when the person making the request is not an owner of the file
    /// or has not signed the update
    NotPermissioned,

    /// Arises during a call to upsert, when a diff's new.id != old.id
    DiffMalformed,

    /// Metas in upsert cannot contain changes to digest
    HmacModificationInvalid,

    /// Metas in upsert cannot contain changes to doc size
    SizeModificationInvalid,

    RootModificationInvalid,

    /// Found update to a deleted file
    DeletedFileUpdated,

    /// Over the User's Tier Limit
    UsageIsOverDataCap,

    /// Other misc validation failures
    Validation(ValidationFailure),
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct ChangeDocRequestV2 {
    pub diff: FileDiff<SignedMeta>,
    pub new_content: EncryptedDocument,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum ChangeDocError {
    HmacMissing,
    NewSizeIncorrect,
    DocumentNotFound,
    DocumentDeleted,
    NotPermissioned,
    OldVersionIncorrect,
    DiffMalformed,
    UsageIsOverDataCap,
}

impl Request for ChangeDocRequestV2 {
    type Response = ();
    type Error = ChangeDocError;
    const METHOD: Method = Method::PUT;
    const ROUTE: &'static str = "/change-document-content-v2";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetDocRequest {
    pub id: Uuid,
    pub hmac: DocumentHmac,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetDocumentResponse {
    pub content: EncryptedDocument,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetDocumentError {
    DocumentNotFound,
    NotPermissioned,
    BandwidthExceeded,
}

impl Request for GetDocRequest {
    type Response = GetDocumentResponse;
    type Error = GetDocumentError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-document";
}

/// Fleetlayer: the versions of a document the server keeps, oldest first, the current one last (with no `replaced_at`)
/// unless the document was deleted. A version's content is read with [GetDocVersionRequest], a deleted document's too,
/// until the server's retention passes.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetDocHistoryRequest {
    pub id: Uuid,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetDocHistoryResponse {
    pub versions: Vec<DocumentVersion>,
    /// How long the server keeps a version after it's replaced or deleted, in milliseconds.
    pub retention_ms: u64,
}

/// One version of a document: its content's `hmac` and encrypted size, when the server stored it and when a newer
/// version (or the document's deletion) replaced it, in milliseconds since the epoch by the server's clock. Content that
/// returns to an earlier version's has that version's `hmac`.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub struct DocumentVersion {
    pub hmac: DocumentHmac,
    pub size: u64,
    pub stored_at: i64,
    pub replaced_at: Option<i64>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetDocHistoryError {
    DocumentNotFound,
    NotPermissioned,
}

impl Request for GetDocHistoryRequest {
    type Response = GetDocHistoryResponse;
    type Error = GetDocHistoryError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-document-history";
}

/// Fleetlayer: one version of a document from its history ([GetDocHistoryRequest]), a deleted document's too. Unlike
/// [GetDocRequest], which sync uses and which refuses a deleted document's content, so a merge never reads a base the
/// other side deleted.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetDocVersionRequest {
    pub id: Uuid,
    pub hmac: DocumentHmac,
}

impl Request for GetDocVersionRequest {
    type Response = GetDocumentResponse;
    type Error = GetDocHistoryError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-document-version";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetPublicKeyRequest {
    pub username: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetPublicKeyResponse {
    #[serde(deserialize_with = "crate::model::wire_key::deserialize")]
    pub key: PublicKey,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetPublicKeyError {
    InvalidUsername,
    UserNotFound,
}

impl Request for GetPublicKeyRequest {
    type Response = GetPublicKeyResponse;
    type Error = GetPublicKeyError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-public-key";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsernameRequest {
    #[serde(deserialize_with = "crate::model::wire_key::deserialize")]
    pub key: PublicKey,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsernameResponse {
    pub username: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetUsernameError {
    UserNotFound,
}

impl Request for GetUsernameRequest {
    type Response = GetUsernameResponse;
    type Error = GetUsernameError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-username";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsageRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUsageResponse {
    pub usages: Vec<FileUsage>,
    pub cap: u64,
}

impl GetUsageResponse {
    pub fn sum_server_usage(&self) -> u64 {
        self.usages.iter().map(|usage| usage.size_bytes).sum()
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
pub struct FileUsage {
    pub file_id: Uuid,
    pub size_bytes: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetUsageError {
    UserNotFound,
}

impl Request for GetUsageRequest {
    type Response = GetUsageResponse;
    type Error = GetUsageError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-usage";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetFileIdsRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetFileIdsResponse {
    pub ids: HashSet<Uuid>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetFileIdsError {
    UserNotFound,
}

impl Request for GetFileIdsRequest {
    type Response = GetFileIdsResponse;
    type Error = GetFileIdsError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-file-ids";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetUpdatesRequestV2 {
    pub since_metadata_version: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct GetUpdatesResponse {
    pub as_of_metadata_version: u64,
    pub file_metadata: Vec<SignedFile>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct GetUpdatesResponseV2 {
    pub as_of_metadata_version: u64,
    pub file_metadata: Vec<SignedMeta>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetUpdatesError {
    UserNotFound,
}

impl Request for GetUpdatesRequestV2 {
    type Response = GetUpdatesResponseV2;
    type Error = GetUpdatesError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-updates-v2";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct NewAccountRequestV2 {
    pub username: Username,
    #[serde(deserialize_with = "crate::model::wire_key::deserialize")]
    pub public_key: PublicKey,
    pub root_folder: SignedMeta,
}

impl NewAccountRequestV2 {
    pub fn new(account: &Account, root_folder: &SignedMeta) -> Self {
        let root_folder = root_folder.clone();
        NewAccountRequestV2 {
            username: account.username.clone(),
            public_key: account.public_key(),
            root_folder,
        }
    }
}

impl Request for NewAccountRequestV2 {
    type Response = NewAccountResponse;
    type Error = NewAccountError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/new-account-v2";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct NewAccountResponse {
    pub last_synced: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum NewAccountError {
    UsernameTaken,
    PublicKeyTaken,
    InvalidUsername,
    FileIdTaken,
    Disabled,
    RateLimited,
    /// Fleetlayer: the root isn't a root owned by, and signed with, the new account's key.
    RootInvalid,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct NewSubAccountRequest {
    pub username: Username,
    #[serde(deserialize_with = "crate::model::wire_key::deserialize")]
    pub public_key: PublicKey,
    pub root_folder: SignedMeta,
    pub counter: u32,
}

impl Request for NewSubAccountRequest {
    type Response = ();
    type Error = NewSubAccountError;
    const METHOD: Method = Method::POST;
    const ROUTE: &'static str = "/new-sub-account";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum NewSubAccountError {
    UsernameTaken,
    PublicKeyTaken,
    InvalidUsername,
    FileIdTaken,
    Disabled,
    RateLimited,
    NotPermissioned,
    CounterIncorrect,
    RootInvalid,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct ListSubAccountsRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct ListSubAccountsResponse {
    pub sub_accounts: Vec<SubAccountInfo>,
    pub next_counter: u32,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct SubAccountInfo {
    pub username: Username,
    #[serde(deserialize_with = "crate::model::wire_key::deserialize")]
    pub public_key: PublicKey,
    pub counter: u32,
    pub usage: u64,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum ListSubAccountsError {
    UserNotFound,
}

impl Request for ListSubAccountsRequest {
    type Response = ListSubAccountsResponse;
    type Error = ListSubAccountsError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/list-sub-accounts";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct DeleteSubAccountRequest {
    pub username: Username,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum DeleteSubAccountError {
    UserNotFound,
}

impl Request for DeleteSubAccountRequest {
    type Response = ();
    type Error = DeleteSubAccountError;
    const METHOD: Method = Method::DELETE;
    const ROUTE: &'static str = "/delete-sub-account";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetBuildInfoRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum GetBuildInfoError {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct GetBuildInfoResponse {
    pub build_version: String,
    pub git_commit_hash: String,
}

impl Request for GetBuildInfoRequest {
    type Response = GetBuildInfoResponse;
    type Error = GetBuildInfoError;
    const METHOD: Method = Method::GET;
    const ROUTE: &'static str = "/get-build-info";
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub struct DeleteAccountRequest {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
pub enum DeleteAccountError {
    UserNotFound,
}

impl Request for DeleteAccountRequest {
    type Response = ();
    type Error = DeleteAccountError;
    const METHOD: Method = Method::DELETE;
    const ROUTE: &'static str = "/delete-account";
}
