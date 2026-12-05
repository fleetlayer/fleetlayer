//! The reference server for `fleetlayer-sync`: it validates every change to a file tree, stores the trees and the
//! encrypted documents, and answers the client's requests: in the client's process (`in_process`, for tests and local
//! use) or over HTTP (`network`, the `fleetlayer-sync-server` binary). Forked from Lockbook's server
//! (https://github.com/lockbook/lockbook), changed for Fleetlayer: no billing, admin, metrics or bandwidth limits. See
//! NOTICE.

use document_service::DocumentService;
use fleetlayer_sync::model::clock;
use schema::ServerDb;
use std::fmt::Debug;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::Mutex;

use libsecp256k1::PublicKey;
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct ServerState<D>
where
    D: DocumentService,
{
    pub config: config::Config,
    pub index_db: Arc<Mutex<ServerDb>>,
    pub document_service: D,
    /// Stamps metadata versions and `as_of_metadata_version`.
    pub clock: Arc<clock::Clock>,
    /// Contents being stored that the index doesn't name yet, which pruning leaves alone.
    pub uploads: history::Uploads,
    /// How the last pruning went, for the health check.
    pub pruning: history::PruningStatus,
}

#[derive(Clone)]
pub struct RequestContext<TRequest> {
    pub request: TRequest,
    pub public_key: PublicKey,
    pub ip: Option<SocketAddr>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ServerError<U: Debug> {
    ClientError(U),
    InternalError(String),
}

#[macro_export]
macro_rules! internal {
    ($($arg:tt)*) => {{
        let msg = format!($($arg)*);
        tracing::error!("{}", msg);
        $crate::ServerError::InternalError(msg)
    }};
}

pub mod account_service;
pub mod config;
pub mod document_service;
pub mod error_handler;
pub mod file_service;
pub mod guard;
pub mod history;
#[cfg(feature = "in-process")]
pub mod in_process;
pub mod network;
pub mod s3;
pub mod schema;
pub mod sub_account_service;
pub mod utils;
pub mod validation;
