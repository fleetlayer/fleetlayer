use crate::ServerError;
use crate::ServerError::ClientError;
use crate::document_service::{DocumentService, stored};
use crate::guard::ServerTx;
use crate::schema::ServerV1;

use crate::{RequestContext, ServerState};
use fleetlayer_sync::model::api::{UpsertError, *};
use fleetlayer_sync::model::clock::get_time;
use fleetlayer_sync::model::file_like::FileLike;
use fleetlayer_sync::model::file_metadata::{Diff, FileDiff, Owner};
use fleetlayer_sync::model::server_meta::{IntoServerMeta, ServerMeta};
use fleetlayer_sync::model::server_tree::ServerTree;
use fleetlayer_sync::model::signed_meta::SignedMeta;
use fleetlayer_sync::model::tree_like::TreeLike;
use std::collections::{HashMap, HashSet};
use tracing::{debug, warn};
use uuid::Uuid;

impl<D> ServerState<D>
where
    D: DocumentService,
{
    pub async fn upsert_file_metadata_v2(
        &self, context: RequestContext<UpsertRequestV2>,
    ) -> Result<(), ServerError<UpsertError>> {
        let UpsertRequestV2 { updates } = context.request;
        self.upsert(Owner(context.public_key), updates, vec![])
            .await
    }

    /// Fleetlayer: an upsert that carries the content of the new documents in it. The contents are stored first, so a
    /// new document's metadata never exists without its content; a content left behind by an upsert that then fails is
    /// referenced by nothing.
    pub async fn upsert_file_metadata_v3(
        &self, context: RequestContext<UpsertRequestV3>,
    ) -> Result<(), ServerError<UpsertError>> {
        let UpsertRequestV3 { updates, new_contents } = context.request;
        self.upsert(Owner(context.public_key), updates, new_contents)
            .await
    }

    async fn upsert(
        &self, req_owner: Owner, updates: Vec<FileDiff<SignedMeta>>,
        new_contents: Vec<NewDocumentContent>,
    ) -> Result<(), ServerError<UpsertError>> {
        // Fleetlayer: one change per file. With two, the checks saw the first and the promote kept the last, so a
        // file could be counted at one size and stored at another.
        let mut ids = HashSet::new();
        if !updates.iter().all(|update| ids.insert(*update.new.id())) {
            return Err(ClientError(UpsertError::DiffMalformed));
        }

        let mut with_content = HashSet::new();
        for NewDocumentContent { id, content } in &new_contents {
            let new = updates
                .iter()
                .find(|update| update.old.is_none() && update.new.id() == id)
                .ok_or(ClientError(UpsertError::DiffMalformed))?;
            let meta = &new.new.timestamped_value.value;
            if !new.new.is_document() {
                return Err(ClientError(UpsertError::DiffMalformed));
            }
            if *meta.doc_size() != Some(content.value.len()) {
                return Err(ClientError(UpsertError::SizeModificationInvalid));
            }
            if !with_content.insert(*id) {
                return Err(ClientError(UpsertError::DiffMalformed));
            }
        }
        if updates
            .iter()
            .any(|update| self.config.features.refuses(&update.new))
        {
            return Err(ClientError(UpsertError::DiffMalformed));
        }

        if new_contents.is_empty() {
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock)?;
            self.apply_upsert(&mut tx, req_owner, &updates, &with_content, true)?;
            tx.end()?;
            return Ok(());
        }

        // Fleetlayer: with contents, in the two phases a content change takes: check everything, store the contents
        // with no lock held, then check again and promote. A new document's id must be new, so its stored content
        // can't replace anyone else's.
        {
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock)?;
            if with_content.iter().any(|id| tx.metas.contains_key(id)) {
                return Err(ClientError(UpsertError::DiffMalformed));
            }
            self.apply_upsert(&mut tx, req_owner, &updates, &with_content, false)?;
        }

        let mut stored_contents = vec![];
        let mut result = Ok(());
        for NewDocumentContent { id, content } in &new_contents {
            let hmac = match updates
                .iter()
                .find(|update| update.new.id() == id)
                .and_then(|update| update.new.document_hmac().copied())
            {
                Some(hmac) => hmac,
                None => {
                    result = Err(ClientError(UpsertError::HmacModificationInvalid));
                    break;
                }
            };
            if let Err(err) = self.document_service.insert(*id, hmac, content).await {
                result = Err(stored(err));
                break;
            }
            stored_contents.push((*id, hmac));
        }

        if result.is_ok() {
            result = async {
                let mut lock = self.index_db.lock().await;
                let mut tx = ServerTx::begin(&mut lock)?;
                if with_content.iter().any(|id| tx.metas.contains_key(id)) {
                    return Err(ClientError(UpsertError::DiffMalformed));
                }
                self.apply_upsert(&mut tx, req_owner, &updates, &with_content, true)?;
                tx.end()?;
                Ok(())
            }
            .await;
        }
        if result.is_err() {
            // what another request committed meanwhile, at the same id and hmac, stays
            let committed: HashSet<Uuid> = {
                let lock = self.index_db.lock().await;
                stored_contents
                    .iter()
                    .filter(|(id, hmac)| {
                        lock.schema
                            .metas
                            .get(id)
                            .and_then(|meta| meta.document_hmac().copied())
                            == Some(*hmac)
                    })
                    .map(|(id, _)| *id)
                    .collect()
            };
            for (id, hmac) in stored_contents {
                if committed.contains(&id) {
                    continue;
                }
                if let Err(err) = self.document_service.delete(id, hmac).await {
                    warn!(?id, ?err, "couldn't remove the content of a refused upsert");
                }
            }
        }
        result
    }

    /// Everything an upsert checks and, when `commit`, changes, under the index lock. Without `commit` it changes
    /// nothing.
    fn apply_upsert(
        &self, db: &mut ServerV1, req_owner: Owner, updates: &[FileDiff<SignedMeta>],
        with_content: &HashSet<Uuid>, commit: bool,
    ) -> Result<(), ServerError<UpsertError>> {
        let mut prior_deleted = HashSet::new();
        let mut current_deleted = HashSet::new();

        // fail fast on things like access control
        let mut tree = ServerTree::new(
            req_owner,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        for id in tree.ids() {
            if tree.calculate_deleted(&id)? {
                prior_deleted.insert(id);
            }
        }

        let mut tree =
            tree.stage_diff_v3(updates.to_vec(), with_content, self.clock.now().0 as u64)?;
        tree.validate(req_owner)?;

        for id in tree.ids() {
            if tree.calculate_deleted(&id)? {
                current_deleted.insert(id);
            }
        }

        drop(tree);

        // Collect unique owners from the updates
        let mut affected_owners: HashSet<Owner> = HashSet::new();
        for update in updates {
            affected_owners.insert(update.new.owner());
            if let Some(old) = &update.old {
                affected_owners.insert(old.owner());
            }
        }

        // Get usage caps and calculate old/new usage for each affected owner
        // Each owner needs their own tree to see all their files
        let mut usages = HashMap::new();
        for &owner in &affected_owners {
            let mut tree = ServerTree::new(
                owner,
                &mut db.owned_files,
                &mut db.shared_files,
                &mut db.file_children,
                &mut db.file_attachments,
                &mut db.metas,
            )?
            .to_lazy();

            let old_usage = tree.calculate_usage(owner)?;
            let mut tree = tree.stage_unvalidated(updates.to_vec(), self.clock.now().0 as u64);
            let new_usage = tree.calculate_usage(owner)?;

            usages.insert(owner, (old_usage, new_usage));
        }

        let billed_owners: HashSet<Owner> = affected_owners
            .iter()
            .map(|owner| Self::billed_owner(db, *owner))
            .collect();
        for billed_owner in billed_owners {
            let usage_cap = self
                .get_cap(db, &billed_owner.0)
                .map_err(|err| internal!("{:?}", err))?;

            let (mut old_usage, mut new_usage) = (0, 0);
            for member in Self::family(db, billed_owner) {
                let (old, new) = match usages.get(&member) {
                    Some(usage) => *usage,
                    None => {
                        let usage = Self::usage(db, member)?;
                        (usage, usage)
                    }
                };
                old_usage += old;
                new_usage += new;
            }

            debug!(?billed_owner, ?old_usage, ?new_usage, ?usage_cap, "usage caps on upsert");

            if new_usage > usage_cap && new_usage >= old_usage {
                warn!(?billed_owner, "user over cap");
                return Err(ClientError(UpsertError::UsageIsOverDataCap));
            }
        }

        if !commit {
            return Ok(());
        }

        let tree = ServerTree::new(
            req_owner,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        let tree = tree.stage_unvalidated(updates.to_vec(), self.clock.now().0 as u64);
        let tree = tree.promote()?;

        for id in tree.ids() {
            if tree.find(&id)?.is_document()
                && current_deleted.contains(&id)
                && !prior_deleted.contains(&id)
            {
                let meta = tree.find(&id)?;
                if let Some(hmac) = meta.file.timestamped_value.value.document_hmac().copied() {
                    db.scheduled_file_cleanups
                        .insert((*meta.id(), hmac), get_time().0)?;
                }
            }
        }

        let all_files: Vec<ServerMeta> = tree.all_files()?.into_iter().cloned().collect();
        for meta in all_files {
            let id = meta.id();
            if current_deleted.contains(id) && !prior_deleted.contains(id) {
                for user_access_info in meta.user_access_keys() {
                    db.shared_files
                        .remove(&Owner(user_access_info.encrypted_for), id)?;
                }
                if let Some(of) = meta.attachment_of() {
                    db.file_attachments.remove(&of.id, id)?;
                }
            }
        }

        Ok(())
    }

    pub async fn change_doc_v2(
        &self, context: RequestContext<ChangeDocRequestV2>,
    ) -> Result<(), ServerError<ChangeDocError>> {
        use ChangeDocError::*;
        let ChangeDocRequestV2 { diff, new_content } = context.request;

        // Validate Diff
        if diff.diff() != vec![Diff::Hmac] || self.config.features.refuses(&diff.new) {
            return Err(ClientError(DiffMalformed));
        }
        // Fleetlayer: a stamp changes only with the content it describes
        if diff.old.as_ref().map(|old| old.document_hmac()) == Some(diff.new.document_hmac()) {
            return Err(ClientError(DiffMalformed));
        }

        match diff.new.timestamped_value.value.doc_size() {
            Some(size) => {
                if *size != new_content.value.len() {
                    return Err(ClientError(NewSizeIncorrect));
                }
            }
            None => {
                // do we even want to support this?
                if !new_content.value.is_empty() {
                    return Err(ClientError(NewSizeIncorrect));
                }
            }
        }

        let hmac_bytes = *diff.new.document_hmac().ok_or(ClientError(HmacMissing))?;
        let hmac = base64::encode_config(hmac_bytes, base64::URL_SAFE);

        let requester = Owner(context.public_key);
        let id = *diff.id();
        let new_meta = diff.new.clone().add_time(self.clock.now().0 as u64);

        // phase 1: validate request before io
        let mut lock = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut lock)?;
        let db = &mut *tx;
        let og_meta = db
            .metas
            .get(&id)
            .ok_or(ClientError(DocumentNotFound))?
            .clone();
        let tree_owner = og_meta.owner();

        let usage_cap = self
            .get_cap(db, &tree_owner.0)
            .map_err(|err| internal!("{:?}", err))?;
        let other_usage = Self::other_family_usage(db, tree_owner)?;

        let tree = ServerTree::new(
            requester,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        let current_meta = &tree
            .maybe_find(&id)
            // note: DocumentNotFound would be returned above, if NotPermissioned *you* don't have
            // access
            .ok_or(ClientError(NotPermissioned))?
            .file;

        if let Some(old) = &diff.old {
            if current_meta != old {
                return Err(ClientError(OldVersionIncorrect));
            }
        }

        let mut tree = tree.stage(vec![new_meta.clone()]);
        tree.validate(requester)?;

        let mut tree = ServerTree::new(
            tree_owner,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        let old_usage = tree.calculate_usage(tree_owner)?;
        let mut tree = tree.stage(vec![new_meta.clone()]); // todo check if this used to be stage
        let new_usage = tree.calculate_usage(tree_owner)?;
        debug!(?old_usage, ?new_usage, ?usage_cap, "usage caps on change doc");

        if new_usage + other_usage > usage_cap && new_usage >= old_usage {
            warn!("user over cap");
            return Err(ClientError(UsageIsOverDataCap));
        }

        db.scheduled_file_cleanups.remove(&(id, hmac_bytes))?;
        tx.end()?;
        drop(lock);

        self.document_service
            .insert(id, hmac_bytes, &new_content)
            .await
            .map_err(stored)?;
        debug!(?id, ?hmac, "Inserted document contents");

        let result = async {
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock)?;
            let db = &mut *tx;

            let mut tree = ServerTree::new(
                requester,
                &mut db.owned_files,
                &mut db.shared_files,
                &mut db.file_children,
                &mut db.file_attachments,
                &mut db.metas,
            )?
            .to_lazy();

            if tree.calculate_deleted(&id)? {
                return Err(ClientError(DocumentDeleted));
            }

            let current_meta = &tree
                .maybe_find(&id)
                .ok_or(ClientError(DocumentNotFound))?
                .file;

            if let Some(old) = &diff.old {
                if current_meta != old {
                    return Err(ClientError(OldVersionIncorrect));
                }
            }

            // every pull answered before this promote has an as_of at or below this version
            let new_meta = new_meta.file.add_time(get_time().0 as u64);
            let old_usage = tree.calculate_usage(tree_owner)?;
            let mut tree = tree.stage(vec![new_meta]);
            let new_usage = tree.calculate_usage(tree_owner)?;
            tree.validate(requester)?;
            if new_usage + other_usage > usage_cap && new_usage >= old_usage {
                warn!("user over cap");
                return Err(ClientError(UsageIsOverDataCap));
            }
            tree.promote()?;
            db.scheduled_file_cleanups.remove(&(id, hmac_bytes))?;

            if let Some(old_hmac) = diff.old.and_then(|old| old.document_hmac().copied()) {
                db.scheduled_file_cleanups
                    .insert((id, old_hmac), get_time().0)?;
            }

            tx.end()?;
            drop(lock);
            Ok(())
        };

        let result = result.await;

        if result.is_err() {
            // Identical uploads share this key, so deleting it here could remove bytes another
            // upload has committed or is about to commit. Schedule it instead, unless the file
            // already carries it; an upload of the same bytes unschedules it on store and commit.
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock)?;
            let db = &mut *tx;
            let committed_hmac = db
                .metas
                .get(&id)
                .and_then(|meta| meta.document_hmac().copied());
            if committed_hmac != Some(hmac_bytes) {
                db.scheduled_file_cleanups
                    .insert((id, hmac_bytes), get_time().0)?;
                debug!(
                    ?id,
                    ?hmac,
                    "Scheduled cleanup of new document contents after failed metadata update"
                );
            }
            tx.end()?;
        }

        result?;

        Ok(())
    }

    pub async fn get_document(
        &self, context: RequestContext<GetDocRequest>,
    ) -> Result<GetDocumentResponse, ServerError<GetDocumentError>> {
        let request = &context.request;
        let requester = Owner(context.public_key);
        {
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock)?;
            let db = &mut *tx;

            let meta_exists = db.metas.get(&request.id).is_some();

            let mut tree = ServerTree::new(
                requester,
                &mut db.owned_files,
                &mut db.shared_files,
                &mut db.file_children,
                &mut db.file_attachments,
                &mut db.metas,
            )?
            .to_lazy();

            if tree.maybe_find(&request.id).is_none() {
                return Err(if meta_exists {
                    ClientError(GetDocumentError::NotPermissioned)
                } else {
                    ClientError(GetDocumentError::DocumentNotFound)
                });
            }

            if tree.calculate_deleted(&request.id)? {
                return Err(ClientError(GetDocumentError::DocumentNotFound));
            }

            tx.end()?;
        };

        let Some(content) = self
            .document_service
            .maybe_get(request.id, request.hmac)
            .await
            .map_err(stored)?
        else {
            return Err(ClientError(GetDocumentError::DocumentNotFound));
        };

        Ok(GetDocumentResponse { content })
    }

    pub async fn get_file_ids(
        &self, context: RequestContext<GetFileIdsRequest>,
    ) -> Result<GetFileIdsResponse, ServerError<GetFileIdsError>> {
        let owner = Owner(context.public_key);
        let mut guard = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut guard)?;
        let db = &mut *tx;

        Ok(GetFileIdsResponse {
            ids: ServerTree::new(
                owner,
                &mut db.owned_files,
                &mut db.shared_files,
                &mut db.file_children,
                &mut db.file_attachments,
                &mut db.metas,
            )?
            .ids()
            .into_iter()
            .collect(),
        })
    }

    pub async fn get_updates_v2(
        &self, context: RequestContext<GetUpdatesRequestV2>,
    ) -> Result<GetUpdatesResponseV2, ServerError<GetUpdatesError>> {
        let request = &context.request;
        let owner = Owner(context.public_key);

        let mut guard = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut guard)?;
        let db = &mut *tx;

        let tree = ServerTree::new(
            owner,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        // A changed file of another owner may have just come into reach, by a share or by a move
        // into a share, bringing its unchanged descendants with it. Owners always hold their whole
        // tree because a file's owner is its parent's owner.
        let mut result_ids = HashSet::new();
        let mut reached = Vec::new();
        for id in tree.ids() {
            let file = tree.find(&id)?;
            if file.version >= request.since_metadata_version {
                result_ids.insert(id);
                if file.owner() != owner {
                    reached.push(id);
                }
            }
        }
        result_ids.extend(tree.tree.reachable(reached));

        Ok(GetUpdatesResponseV2 {
            as_of_metadata_version: self.clock.now().0 as u64,
            file_metadata: tree
                .all_files()?
                .into_iter()
                .filter(|meta| result_ids.contains(meta.id()))
                .map(|meta| meta.file.clone())
                .collect(),
        })
    }
}
