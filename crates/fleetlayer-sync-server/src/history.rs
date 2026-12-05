//! Fleetlayer: every version of every document, kept for the server's retention after a newer one (or the document's
//! deletion) replaces it, so an agent overwriting or deleting files is a restore, not a loss.
//!
//! Each content change and deletion is recorded in the index (`versions`) in the same transaction as the change.
//! Versions are listed with [GetDocHistoryRequest] and read with [GetDocVersionRequest], a deleted document's too. Pruning, every
//! [PRUNE_EVERY], forgets each version replaced more than the retention ago and removes its content once nothing names
//! it: not the document's current version, not a version kept, and not an upload in flight (content returning to an
//! earlier version's has its `hmac`, so the same stored content can be named again at any time). It also removes the
//! content an upload stored before its metadata change failed, after [ORPHAN_GRACE].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fleetlayer_sync::model::api::*;
use fleetlayer_sync::model::clock::get_time;
use fleetlayer_sync::model::file_like::FileLike;
use fleetlayer_sync::model::file_metadata::{DocumentHmac, Owner};
use fleetlayer_sync::model::server_tree::ServerTree;
use fleetlayer_sync::model::tree_like::TreeLike;
use uuid::Uuid;

use crate::ServerError::ClientError;
use crate::document_service::DocumentService;
use crate::guard::ServerTx;
use crate::schema::ServerV1;
use crate::{RequestContext, ServerError, ServerState};

/// How often pruning runs.
pub const PRUNE_EVERY: Duration = Duration::from_secs(60 * 60);
/// How long content stored by an upload that then failed waits before it's removed: a retry of the same upload names
/// it again within that.
pub const ORPHAN_GRACE: Duration = Duration::from_secs(60 * 60);
/// The health check fails once pruning hasn't succeeded for this long.
pub const PRUNING_STALE: Duration = Duration::from_secs(3 * 60 * 60);
/// How many contents pruning removes per hold of the index lock.
const REMOVE_BATCH: usize = 64;

type Key = (Uuid, DocumentHmac);

/// Contents being stored that the index doesn't name yet.
#[derive(Clone, Default)]
pub struct Uploads(Arc<Mutex<HashMap<Key, usize>>>);

impl Uploads {
    /// Marks `keys` as being stored until the guard drops. Take it under the index lock, before the content is stored,
    /// and drop it after the change naming them is committed (or has failed).
    pub fn start(&self, keys: impl IntoIterator<Item = Key>) -> UploadGuard {
        let keys: Vec<Key> = keys.into_iter().collect();
        let mut map = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for key in &keys {
            *map.entry(*key).or_default() += 1;
        }
        UploadGuard { uploads: self.clone(), keys }
    }

    fn contains(&self, key: &Key) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains_key(key)
    }
}

#[must_use]
pub struct UploadGuard {
    uploads: Uploads,
    keys: Vec<Key>,
}

impl Drop for UploadGuard {
    fn drop(&mut self) {
        let mut map = self
            .uploads
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for key in &self.keys {
            if let Some(count) = map.get_mut(key) {
                *count -= 1;
                if *count == 0 {
                    map.remove(key);
                }
            }
        }
    }
}

/// How the last pruning went.
#[derive(Clone, Default)]
pub struct PruningStatus(Arc<Mutex<Status>>);

#[derive(Clone, Debug, Default)]
pub struct Status {
    /// When the server started pruning (milliseconds since the epoch).
    pub started: Option<i64>,
    pub last_success: Option<i64>,
    pub last_error: Option<String>,
}

impl PruningStatus {
    pub fn get(&self) -> Status {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        change(&mut self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    }

    /// Whether pruning is doing its job at `now`: it succeeded within [PRUNING_STALE] (or started less than that ago and
    /// hasn't failed yet). A server that doesn't prune (in-process ones) is healthy.
    pub fn healthy(&self, now: i64) -> Result<(), String> {
        let status = self.get();
        let Some(started) = status.started else { return Ok(()) };
        let stale = PRUNING_STALE.as_millis() as i64;
        let since = status.last_success.unwrap_or(started);
        if now - since <= stale && (status.last_success.is_some() || status.last_error.is_none()) {
            return Ok(());
        }
        Err(match status.last_error {
            Some(err) => format!("pruning history is failing: {err}"),
            None => "pruning history hasn't run".into(),
        })
    }
}

/// What one pruning did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    /// Versions forgotten.
    pub versions: usize,
    /// Contents removed from storage.
    pub contents: usize,
}

/// Whether something in the index names stored content `key`: its document's current version (unless the document is
/// deleted, which is for good), a version the history keeps, or a failed upload waiting for its retry.
fn named(db: &mut ServerV1, key: &Key) -> Result<bool, String> {
    let (id, hmac) = key;
    if db
        .versions
        .get(id)
        .is_some_and(|versions| versions.iter().any(|v| v.hmac == *hmac))
        || db.scheduled_file_cleanups.contains_key(key)
    {
        return Ok(true);
    }
    let Some(meta) = db.metas.get(id) else { return Ok(false) };
    if meta.document_hmac() != Some(hmac) {
        return Ok(false);
    }
    let owner = meta.owner();
    let mut tree = ServerTree::new(
        owner,
        &mut db.owned_files,
        &mut db.shared_files,
        &mut db.file_children,
        &mut db.file_attachments,
        &mut db.metas,
    )
    .map_err(|err| format!("{err:?}"))?
    .to_lazy();
    Ok(!tree.calculate_deleted(id).map_err(|err| format!("{err:?}"))?)
}

/// Records a change to document `id`'s content in its history: `previous` is the content it had (for a document whose
/// history starts with this change), `new` the content it has now, `None` when it was deleted.
pub(crate) fn record(
    db: &mut ServerV1, id: Uuid, previous: Option<(DocumentHmac, u64)>,
    new: Option<(DocumentHmac, u64)>, now: i64,
) -> db_rs::errors::Result<()> {
    let mut versions = db.versions.get(&id).cloned().unwrap_or_default();
    if versions.is_empty() {
        if let Some((hmac, size)) = previous {
            versions.push(DocumentVersion { hmac, size, stored_at: now, replaced_at: None });
        }
    }
    if let (Some(last), Some((hmac, _))) = (versions.last(), new) {
        if last.replaced_at.is_none() && last.hmac == hmac {
            return Ok(());
        }
    }
    if let Some(last) = versions.last_mut() {
        last.replaced_at.get_or_insert(now);
    }
    if let Some((hmac, size)) = new {
        versions.push(DocumentVersion { hmac, size, stored_at: now, replaced_at: None });
    }
    if !versions.is_empty() {
        db.versions.insert(id, versions)?;
    }
    Ok(())
}

impl<D> ServerState<D>
where
    D: DocumentService,
{
    pub async fn get_document_history(
        &self, context: RequestContext<GetDocHistoryRequest>,
    ) -> Result<GetDocHistoryResponse, ServerError<GetDocHistoryError>> {
        let versions = self
            .readable_history(context.public_key, context.request.id)
            .await?;
        Ok(GetDocHistoryResponse {
            versions,
            retention_ms: self.config.retention.as_millis() as u64,
        })
    }

    pub async fn get_document_version(
        &self, context: RequestContext<GetDocVersionRequest>,
    ) -> Result<GetDocumentResponse, ServerError<GetDocHistoryError>> {
        let GetDocVersionRequest { id, hmac } = context.request;
        let versions = self.readable_history(context.public_key, id).await?;
        if !versions.iter().any(|v| v.hmac == hmac) {
            return Err(ClientError(GetDocHistoryError::DocumentNotFound));
        }
        // pruning may remove it between the check and the read
        let content = self
            .document_service
            .maybe_get(id, hmac)
            .await
            .map_err(crate::document_service::stored)?
            .ok_or(ClientError(GetDocHistoryError::DocumentNotFound))?;
        Ok(GetDocumentResponse { content })
    }

    /// Document `id`'s history, if `reader` can see the document (deleted or not).
    async fn readable_history(
        &self, reader: libsecp256k1::PublicKey, id: Uuid,
    ) -> Result<Vec<DocumentVersion>, ServerError<GetDocHistoryError>> {
        let mut lock = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut lock)?;
        let db = &mut *tx;
        let meta_exists = db.metas.get(&id).is_some();
        let versions = db.versions.get(&id).cloned().unwrap_or_default();
        let tree = ServerTree::new(
            Owner(reader),
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();
        if tree.maybe_find(&id).is_none() {
            return Err(ClientError(if meta_exists {
                GetDocHistoryError::NotPermissioned
            } else {
                GetDocHistoryError::DocumentNotFound
            }));
        }
        drop(tree);
        tx.end()?;
        Ok(versions)
    }

    /// Forgets the versions replaced more than the retention before `now` and removes the contents nothing names any
    /// more, and the contents failed uploads left more than [ORPHAN_GRACE] before `now`.
    pub async fn prune_history(&self, now: i64) -> Result<Pruned, String> {
        let keep_from = now - self.config.retention.as_millis() as i64;
        let orphans_from = now - ORPHAN_GRACE.as_millis() as i64;
        let mut pruned = Pruned::default();
        let mut candidates: Vec<Key> = vec![];
        {
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock).map_err(|err| format!("{err:?}"))?;
            let db = &mut *tx;
            let expired: Vec<Uuid> = db
                .versions
                .iter()
                .filter(|(_, versions)| {
                    versions
                        .iter()
                        .any(|v| v.replaced_at.is_some_and(|at| at <= keep_from))
                })
                .map(|(id, _)| *id)
                .collect();
            for id in expired {
                let versions = db.versions.get(&id).cloned().unwrap_or_default();
                let (gone, kept): (Vec<_>, Vec<_>) = versions
                    .into_iter()
                    .partition(|v| v.replaced_at.is_some_and(|at| at <= keep_from));
                pruned.versions += gone.len();
                candidates.extend(gone.iter().map(|v| (id, v.hmac)));
                if kept.is_empty() {
                    db.versions.remove(&id).map_err(|err| format!("{err:?}"))?;
                } else {
                    db.versions.insert(id, kept).map_err(|err| format!("{err:?}"))?;
                }
            }
            let orphans: Vec<Key> = db
                .scheduled_file_cleanups
                .iter()
                .filter(|(_, at)| **at <= orphans_from)
                .map(|(key, _)| *key)
                .collect();
            for key in orphans {
                db.scheduled_file_cleanups
                    .remove(&key)
                    .map_err(|err| format!("{err:?}"))?;
                candidates.push(key);
            }
            tx.end().map_err(|err| format!("{err:?}"))?;
        }
        candidates.sort();
        candidates.dedup();
        // Each batch is checked again and removed under the lock, so no change can name a content between its check and
        // its removal; an upload stores its content without the lock, so one in flight is left alone. A removal that
        // fails puts it and every one not reached back in the queue, so the next pruning tries them again.
        let mut done = 0;
        for batch in candidates.chunks(REMOVE_BATCH) {
            let mut lock = self.index_db.lock().await;
            let mut failed = None;
            for key in batch {
                if self.uploads.contains(key) || named(&mut lock.schema, key)? {
                    done += 1;
                    continue;
                }
                if let Err(err) = self.document_service.delete(key.0, key.1).await {
                    failed = Some(format!("removing a content: {err:?}"));
                    break;
                }
                done += 1;
                pruned.contents += 1;
            }
            if let Some(err) = failed {
                let mut tx = ServerTx::begin(&mut lock).map_err(|err| format!("{err:?}"))?;
                for key in &candidates[done..] {
                    tx.scheduled_file_cleanups
                        .insert(*key, orphans_from)
                        .map_err(|err| format!("{err:?}"))?;
                }
                tx.end().map_err(|err| format!("{err:?}"))?;
                return Err(err);
            }
        }
        Ok(pruned)
    }

    /// Prunes now and every [PRUNE_EVERY], recording how each went for the health check.
    pub async fn keep_pruning(self) {
        self.pruning.update(|status| status.started = Some(get_time().0));
        let mut every = tokio::time::interval(PRUNE_EVERY);
        loop {
            every.tick().await;
            let now = get_time().0;
            match self.prune_history(now).await {
                Ok(pruned) => {
                    if pruned != Pruned::default() {
                        tracing::info!(pruned.versions, pruned.contents, "pruned history");
                    }
                    self.pruning.update(|status| {
                        status.last_success = Some(now);
                        status.last_error = None;
                    });
                }
                Err(err) => {
                    tracing::error!("pruning history: {err}");
                    self.pruning.update(|status| status.last_error = Some(err));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_health_check_fails_when_pruning_stops_working() {
        let hour = 60 * 60 * 1000;
        let status = PruningStatus::default();
        assert!(status.healthy(0).is_ok(), "a server that doesn't prune");
        status.update(|s| s.started = Some(0));
        assert!(status.healthy(hour).is_ok(), "the first run is under way");
        assert!(status.healthy(4 * hour).is_err(), "it never ran");
        status.update(|s| s.last_success = Some(4 * hour));
        assert!(status.healthy(5 * hour).is_ok());
        status.update(|s| s.last_error = Some("storage unreachable".into()));
        assert!(status.healthy(5 * hour).is_ok(), "one failure, the last success recent");
        let err = status.healthy(8 * hour).unwrap_err();
        assert!(err.contains("storage unreachable"), "{err}");
        status.update(|s| {
            s.started = Some(10 * hour);
            s.last_success = None;
            s.last_error = Some("refused".into());
        });
        assert!(status.healthy(10 * hour).is_err(), "failing from the start");
    }
}
