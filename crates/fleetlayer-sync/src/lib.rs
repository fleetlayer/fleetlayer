//! Fleetlayer's sync engine core: the file tree, its validation, the three-way merge of trees and documents, and the
//! sync with a server. Forked from the core library of Lockbook (https://github.com/lockbook/lockbook, `lb-rs`), changed
//! for Fleetlayer; see NOTICE.
//!
//! - [Lb] is the engine instance a node runs per synced folder; its methods are in [service].
//! - [model] holds the data structures and the contracts between components.
//! - [io] holds the local database, the local document store and the network.
use crate::io::docs::LocalDocuments;

#[macro_use]
extern crate tracing;

pub mod io;
pub mod macros;
pub mod model;
pub mod service;
pub mod subscribers;

/// Do devices create attachments folders? Off until every client in the field reads metadata V2;
/// turning it on is a change to this line.
pub const ATTACHMENTS_FOLDERS: bool = false;

// C headers name only `blocking::Lb`; cbindgen keys types by bare name, so this one stays out.
/// cbindgen:ignore
#[derive(Clone)]
pub struct Lb<S = Network, D = AsyncDocs> {
    pub config: Config,
    pub user_last_seen: Arc<RwLock<Instant>>,
    pub user_wake: Arc<Notify>,
    pub keychain: Keychain,
    pub entropy: Entropy,
    pub db: LbDb,
    pub docs: D,
    pub client: S,
    pub events: EventSubs,
    pub status: StatusUpdater,
    pub syncer: Syncer,
    /// Does this device create attachments folders? Gates creating them and nothing else: a device
    /// that doesn't reads, merges, moves, renames, deletes and shares them like one that does.
    /// Set in code, not configured: every instance starts at [ATTACHMENTS_FOLDERS], and tests turn
    /// it on for the devices they need before using them.
    pub attachments_folders: bool,
    #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
    /// The file that keeps two instances on one data directory from syncing at once; None for an
    /// instance with no data directory.
    pub(crate) sync_lock: Option<std::path::PathBuf>,
}

impl Lb {
    #[instrument(name = "Lb::init", level = "info", skip_all, err(Debug))]
    pub async fn init(config: Config) -> LbResult<Self> {
        let docs = AsyncDocs::from(&config);
        let path = Path::new(&config.writeable_path);
        let db = if config.read_only { io::init_read_only(path) } else { io::init(path) }
            .map_err(|err| LbErrKind::Unexpected(format!("{err:#?}")))?;
        #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
        let sync_lock = Some(Path::new(&config.writeable_path).join("sync.lock"));
        let client = Network { client_type: config.client_type, ..Network::default() };

        Self::assemble(
            config,
            db,
            docs,
            client,
            #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
            sync_lock,
        )
        .await
    }
}

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    /// An instance whose database lives in memory, shared with no other process, that keeps its
    /// documents in `docs` and sends every request to `server`. Only logs and panic reports use
    /// `config.writeable_path`.
    pub async fn in_memory(config: Config, server: S, docs: D) -> LbResult<Self> {
        let db = io::CoreDb::init(&db_rs::config::Config::in_memory())?;

        Self::assemble(
            config,
            db,
            docs,
            server,
            #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
            None,
        )
        .await
    }

    async fn assemble(
        config: Config, db: io::CoreDb, docs: D, client: S,
        #[cfg(not(any(target_family = "wasm", target_os = "ios")))] sync_lock: Option<
            std::path::PathBuf,
        >,
    ) -> LbResult<Self> {
        let keychain = Keychain::from(db.schema.account.as_ref());
        let entropy = Entropy::new(&config);
        let db = Arc::new(RwLock::new(db));

        let status = StatusUpdater::default();
        let syncer = Default::default();
        let events = EventSubs::default();
        let user_last_seen = Arc::new(RwLock::new(Instant::now()));
        let user_wake = Arc::new(Notify::new());

        let result = Self {
            config,
            keychain,
            entropy,
            db,
            docs,
            client,
            syncer,
            attachments_folders: ATTACHMENTS_FOLDERS,
            events,
            status,
            user_last_seen,
            user_wake,
            #[cfg(not(any(target_family = "wasm", target_os = "ios")))]
            sync_lock,
        };

        #[cfg(not(target_family = "wasm"))]
        if !result.config.read_only {
            result.setup_syncer();
            result.setup_status().await?;
        }

        Ok(result)
    }
}

pub fn get_code_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub static CORE_CODE_VERSION: &str = env!("CARGO_PKG_VERSION");

use crate::subscribers::syncer::Syncer;

use db_rs::View;
use io::LbDb;
use io::docs::AsyncDocs;
use io::network::Network;
use io::server::Server;
use model::core_config::Config;
use model::entropy::Entropy;
pub use model::errors::{LbErrKind, LbResult};
use service::events::EventSubs;
use service::keychain::Keychain;
use std::path::Path;
use std::sync::Arc;
use subscribers::status::StatusUpdater;
use tokio::sync::{Notify, RwLock};
pub use uuid::Uuid;
use web_time::Instant;
