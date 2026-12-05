use db_rs::View;
use db_rs::config::Config;
use db_rs::views::{
    composite_view::{Composite, Schema},
    hashmap::DbHashMap,
    hashmap_set::DbHashMapSet,
};
use fleetlayer_sync::io::InitResult;
use fleetlayer_sync::model::api::DocumentVersion;
use fleetlayer_sync::model::file_metadata::{DocumentHmac, Owner};
use fleetlayer_sync::model::server_meta::ServerMeta;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub username: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubAccount {
    pub parent: Owner,
    pub counter: u32,
    pub deleted: bool,
}

pub type ServerDb = Composite<ServerV1>;

#[derive(Default)]
pub struct ServerV1 {
    pub usernames: DbHashMap<String, Owner>,
    pub metas: DbHashMap<Uuid, ServerMeta>,
    pub accounts: DbHashMap<Owner, Account>,
    pub owned_files: DbHashMapSet<Owner, Uuid>,
    pub shared_files: DbHashMapSet<Owner, Uuid>,
    pub file_children: DbHashMapSet<Uuid, Uuid>,
    /// Contents stored by an upload whose metadata change then failed, by when: removed after [crate::history::ORPHAN_GRACE]
    /// unless something names them by then.
    pub scheduled_file_cleanups: DbHashMap<(Uuid, DocumentHmac), i64>,
    pub sub_accounts: DbHashMap<Owner, SubAccount>,
    pub sub_accounts_by_parent: DbHashMapSet<Owner, Owner>,
    pub file_attachments: DbHashMapSet<Uuid, Uuid>,
    /// Fleetlayer: each document's versions, oldest first (`history`).
    pub versions: DbHashMap<Uuid, Vec<DocumentVersion>>,
    /// Fleetlayer: how each stored copy is locked, where the storage locks them (`history`, `s3`).
    pub locks: DbHashMap<(Uuid, DocumentHmac), crate::document_service::StoredLock>,
}

impl Schema for ServerV1 {
    fn views_mut(&mut self) -> impl AsMut<[&mut dyn View]> {
        let views: [&mut dyn View; 12] = [
            &mut self.usernames,
            &mut self.metas,
            &mut self.accounts,
            &mut self.owned_files,
            &mut self.shared_files,
            &mut self.file_children,
            &mut self.scheduled_file_cleanups,
            &mut self.sub_accounts,
            &mut self.sub_accounts_by_parent,
            &mut self.file_attachments,
            &mut self.versions,
            &mut self.locks,
        ];
        views
    }
}

/// The server's index, in `path`/ServerV1.
pub fn init(path: &Path) -> InitResult<ServerDb> {
    let directory = path.join("ServerV1");
    fs::create_dir_all(&directory)?;
    let mut db = ServerDb::init(&Config::default().log_location(directory))?;
    if let Some(bytes) = db.log_mut().take_incomplete_write() {
        tracing::error!(bytes, "discarded an incomplete database write");
    }
    Ok(db)
}
