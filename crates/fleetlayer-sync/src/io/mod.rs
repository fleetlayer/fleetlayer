//! Members of this model are concerned with the details of IO, generally
//! disk and network. This is the module any on-disk migrations will live
//! and ideas around network, disk, and memory caches will be expressed.
//! Code here should not be platform dependent, and should strive to be
//! suitable for a range of devices: iPhones with flaky networks to servers
//! and workstations with excellent networks.

pub mod copy;
pub mod docs;
pub mod network;
pub mod server;

use crate::Lb;
use crate::model::account::Account;
use crate::model::file_metadata::Owner;
use crate::model::hasher::UuidIdentityHasherBuilder;
use crate::model::signed_meta::SignedMeta;
use crate::service::activity::DocEvent;
use crate::service::lb_id::LbID;
use db_rs::View;
use db_rs::config::Config;
use db_rs::errors::Result as DbResult;
use db_rs::guard::WriteTx;
use db_rs::views::{
    composite_view::{Composite, Schema},
    hashmap::DbHashMap,
    option::DbOption,
    vec::DbVec,
};
use std::error::Error;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use uuid::Uuid;
use web_time::{Duration, Instant};

pub(crate) type LbDb = Arc<RwLock<CoreDb>>;
// todo: limit visibility
pub type CoreDb = Composite<CoreV5>;
pub type InitResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Default)]
pub struct CoreV5 {
    pub account: DbOption<Account>,
    pub last_synced: DbOption<i64>,
    pub root: DbOption<Uuid>,
    pub local_metadata: DbHashMap<Uuid, SignedMeta, UuidIdentityHasherBuilder>,
    pub base_metadata: DbHashMap<Uuid, SignedMeta, UuidIdentityHasherBuilder>,

    /// map from pub key to username
    pub pub_key_lookup: DbHashMap<Owner, String>,

    pub doc_events: DbVec<DocEvent>,
    pub id: DbOption<LbID>,
    pub pinned_files: DbVec<Uuid>,
}

impl Schema for CoreV5 {
    fn views_mut(&mut self) -> impl AsMut<[&mut dyn View]> {
        let views: [&mut dyn View; 9] = [
            &mut self.account,
            &mut self.last_synced,
            &mut self.root,
            &mut self.local_metadata,
            &mut self.base_metadata,
            &mut self.pub_key_lookup,
            &mut self.doc_events,
            &mut self.id,
            &mut self.pinned_files,
        ];
        views
    }
}

pub fn init_read_only(path: &Path) -> InitResult<CoreDb> {
    Ok(CoreDb::init(
        &Config::default()
            .log_location(path.join("CoreV5"))
            .read_only(),
    )?)
}

pub fn init(path: &Path) -> InitResult<CoreDb> {
    let directory = path.join("CoreV5");
    fs::create_dir_all(&directory)?;
    let mut db = CoreDb::init(&Config::default().log_location(directory))?;
    if let Some(bytes) = db.log_mut().take_incomplete_write() {
        error!(bytes, "discarded an incomplete database write");
    }
    Ok(db)
}

pub struct LbRO<'a> {
    guard: RwLockReadGuard<'a, CoreDb>,
}

impl LbRO<'_> {
    pub fn db(&self) -> &CoreV5 {
        &self.guard.schema
    }
}

pub struct LbTx<'a> {
    guard: RwLockWriteGuard<'a, CoreDb>,
    tx: Option<WriteTx>,
}

impl LbTx<'_> {
    pub fn db(&mut self) -> &mut CoreV5 {
        &mut self.guard.schema
    }

    pub fn end(mut self) {
        self.flush().unwrap();
    }

    fn flush(&mut self) -> DbResult<()> {
        let tx = self.tx.take().unwrap();
        tx.end_tx(&mut *self.guard)?;
        Ok(())
    }
}

impl Drop for LbTx<'_> {
    fn drop(&mut self) {
        if self.tx.is_some() {
            if let Err(error) = self.flush() {
                error!(?error, "failed to flush database transaction on drop");
            }
        }
    }
}

impl<S, D> Lb<S, D> {
    pub async fn ro_tx(&self) -> LbRO<'_> {
        let start = Instant::now();

        let guard = self.db.read().await;

        if start.elapsed() > Duration::from_millis(100) {
            warn!("readonly transaction lock acquisition took {:?}", start.elapsed());
        }

        LbRO { guard }
    }

    /// note: you cannot call init for the same config, from the same tokio runtime, or you risk
    /// deadlock. See the test `contended_transactions_do_not_block_the_runtime` for more info.
    /// several workarounds exist for this situation that shouldn't really be required:
    /// Lb is cheap to clone within the same runtime
    /// Different data directories are fine
    ///
    /// If this situation actually becomes required:
    ///
    /// a config could be added to turn off file locks which is what results in tokio deadlocks, but
    /// then what are you doing with multiple log writers writing to the same location?
    ///
    /// we could incur a small perf penalty and put the begin_tx in a tokio::blocking wrapper. This
    /// is how tokio wants us to handle this, but I do not want the overhead.
    pub async fn begin_tx(&self) -> LbTx<'_> {
        let start = Instant::now();

        let mut guard = self.db.write().await;

        if start.elapsed() > Duration::from_millis(100) {
            warn!("readwrite transaction lock acquisition took {:?}", start.elapsed());
        }

        let previous_seq = guard.last_modified();
        let tx = guard.write_tx().unwrap();
        if let Some(bytes) = guard.log_mut().take_incomplete_write() {
            error!(bytes, "discarded an incomplete database write");
        }
        self.notify_catch_up(&guard.schema, previous_seq).await;

        LbTx { guard, tx: Some(tx) }
    }
}
