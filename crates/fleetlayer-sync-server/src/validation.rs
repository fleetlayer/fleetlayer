//! Fleetlayer: the server's integrity check, from Lockbook's admin validation endpoints, kept as a method for tests and
//! operators instead of an admin API.

use crate::document_service::DocumentService;
use crate::guard::ServerTx;
use crate::schema::ServerV1;
use crate::{ServerError, ServerState};
use db_rs::views::hashmap::DbHashMap;
use fleetlayer_sync::model::ValidationFailure;
use fleetlayer_sync::model::account::Username;
use fleetlayer_sync::model::errors::{LbErrKind, LbResult};
use fleetlayer_sync::model::file_like::FileLike;
use fleetlayer_sync::model::file_metadata::Owner;
use fleetlayer_sync::model::server_meta::ServerMeta;
use fleetlayer_sync::model::server_tree::ServerTree;
use fleetlayer_sync::model::tree_like::TreeLike;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use tracing::error;
use uuid::Uuid;

/// Why the check couldn't run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ValidationError {}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Default)]
pub struct AccountValidation {
    pub tree_validation_failures: Vec<ValidationFailure>,
    pub documents_missing_size: Vec<Uuid>,
    pub documents_missing_content: Vec<Uuid>,
}

impl AccountValidation {
    pub fn is_empty(&self) -> bool {
        self.tree_validation_failures.is_empty()
            && self.documents_missing_content.is_empty()
            && self.documents_missing_size.is_empty()
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Default)]
pub struct ServerValidation {
    // accounts
    pub users_with_validation_failures: HashMap<Username, AccountValidation>,
    // index integrity
    pub usernames_mapped_to_wrong_accounts: HashMap<String, String>,
    // mapped username -> account username
    pub usernames_mapped_to_nonexistent_accounts: HashMap<String, Owner>,
    pub usernames_unmapped_to_accounts: HashSet<String>,
    pub owners_mapped_to_unowned_files: HashMap<Owner, HashSet<Uuid>>,
    pub owners_mapped_to_nonexistent_files: HashMap<Owner, HashSet<Uuid>>,
    pub owners_unmapped_to_owned_files: HashMap<Owner, HashSet<Uuid>>,
    pub owners_unmapped: HashSet<Owner>,
    pub sharees_mapped_to_unshared_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_mapped_to_nonexistent_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_mapped_for_owned_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_mapped_for_deleted_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_unmapped_to_shared_files: HashMap<Owner, HashSet<Uuid>>,
    pub sharees_unmapped: HashSet<Owner>,
    pub files_mapped_as_parent_to_non_children: HashMap<Uuid, HashSet<Uuid>>,
    pub files_mapped_as_parent_to_nonexistent_children: HashMap<Uuid, HashSet<Uuid>>,
    pub files_mapped_as_parent_to_self: HashSet<Uuid>,
    pub files_unmapped_as_parent_to_children: HashMap<Uuid, HashSet<Uuid>>,
    pub files_unmapped_as_parent: HashSet<Uuid>,
    pub files_mapped_to_non_attachments: HashMap<Uuid, HashSet<Uuid>>,
    pub files_unmapped_to_attachments: HashMap<Uuid, HashSet<Uuid>>,
    pub sizes_mapped_for_files_without_hmac: HashSet<Uuid>,
    pub sizes_mapped_for_nonexistent_files: HashSet<Uuid>,
    pub sizes_unmapped_for_files_with_hmac: HashSet<Uuid>,
    // document presence
    pub files_with_hmacs_and_no_contents: HashSet<Uuid>,
}

impl<D: DocumentService> ServerState<D> {
    /// Checks every account's tree, the server's indexes and that every document is stored: an empty report means
    /// all is well. Lockbook's admin endpoint, here a method for tests and operators.
    pub async fn validate(&self) -> Result<ServerValidation, ServerError<ValidationError>> {
        let mut guard = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut guard)?;
        let db = &mut *tx;

        let mut result = ServerValidation::default();

        let mut deleted_ids = HashSet::new();
        for (id, meta) in db
            .metas
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            // todo: optimize
            let mut tree = ServerTree::new(
                meta.owner(),
                &mut db.owned_files,
                &mut db.shared_files,
                &mut db.file_children,
                &mut db.file_attachments,
                &mut db.metas,
            )?
            .to_lazy();
            if tree.calculate_deleted(&id)? {
                deleted_ids.insert(id);
            }
        }

        // validate accounts
        for (owner, account) in db
            .accounts
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            let validation = self.validate_account_helper(db, owner)?;
            if !validation.is_empty() {
                result
                    .users_with_validation_failures
                    .insert(account.username, validation);
            }
        }

        // validate index: usernames
        for (username, owner) in db
            .usernames
            .iter()
            .map(|(key, value)| (key.clone(), *value))
            .collect::<HashMap<_, _>>()
        {
            if let Some(account) = db.accounts.get(&owner) {
                if username != account.username {
                    result
                        .usernames_mapped_to_wrong_accounts
                        .insert(username, account.username.clone());
                }
            } else {
                result
                    .usernames_mapped_to_nonexistent_accounts
                    .insert(username, owner);
            }
        }
        for (_, account) in db
            .accounts
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            if db.usernames.get(&account.username).is_none() {
                result
                    .usernames_unmapped_to_accounts
                    .insert(account.username.clone());
            }
        }

        // validate index: owned_files
        for (owner, ids) in db
            .owned_files
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            for id in ids {
                if let Some(meta) = db.metas.get(&id) {
                    if meta.owner() != owner {
                        insert(&mut result.owners_mapped_to_unowned_files, owner, id);
                    }
                } else {
                    insert(&mut result.owners_mapped_to_nonexistent_files, owner, id);
                }
            }
        }
        for (id, meta) in db
            .metas
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            if let Some(ids) = db.owned_files.get(&meta.owner()) {
                if !ids.contains(&id) {
                    insert(&mut result.owners_unmapped_to_owned_files, meta.owner(), *meta.id());
                }
            } else {
                result.owners_unmapped.insert(meta.owner());
            }
        }

        // validate index: shared_files
        for (sharee, ids) in db
            .shared_files
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            for id in ids {
                if let Some(meta) = db.metas.get(&id) {
                    if !meta.user_access_keys().iter().any(|k| {
                        !k.deleted && k.encrypted_for == sharee.0 && k.encrypted_by != sharee.0
                    }) {
                        insert(&mut result.sharees_mapped_to_unshared_files, sharee, id);
                    }
                } else {
                    insert(&mut result.sharees_mapped_to_nonexistent_files, sharee, id);
                }
                if deleted_ids.contains(&id) {
                    insert(&mut result.sharees_mapped_for_deleted_files, sharee, id);
                }
            }
        }
        for (id, meta) in db
            .metas
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            if deleted(&db.metas, &meta) {
                continue;
            }

            for k in meta.user_access_keys() {
                if k.deleted {
                    continue;
                }
                let sharee = Owner(k.encrypted_for);
                if let Some(ids) = db.shared_files.get(&sharee) {
                    let self_share = k.encrypted_for == k.encrypted_by;
                    let indexed_share = ids.contains(&id);
                    if self_share && indexed_share {
                        insert(&mut result.sharees_mapped_for_owned_files, sharee, id);
                    } else if !self_share && !indexed_share {
                        insert(&mut result.sharees_unmapped_to_shared_files, sharee, id);
                    }
                } else {
                    result.sharees_unmapped.insert(meta.owner());
                }
            }
        }

        // validate index: file_children
        for (parent_id, child_ids) in db
            .file_children
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            for child_id in child_ids {
                if let Some(meta) = db.metas.get(&child_id) {
                    if meta.parent() != &parent_id {
                        insert(
                            &mut result.files_mapped_as_parent_to_non_children,
                            parent_id,
                            child_id,
                        );
                    }
                } else {
                    insert(
                        &mut result.files_mapped_as_parent_to_nonexistent_children,
                        parent_id,
                        child_id,
                    );
                }
            }
        }
        for (id, meta) in db
            .metas
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            if let Some(child_ids) = db.file_children.get(meta.parent()) {
                if meta.is_root() && child_ids.contains(&id) {
                    result.files_mapped_as_parent_to_self.insert(id);
                } else if !meta.is_root() && !child_ids.contains(&id) {
                    insert(&mut result.files_unmapped_as_parent_to_children, *meta.parent(), id);
                }
            } else {
                result.files_unmapped_as_parent.insert(*meta.parent());
            }
        }

        // validate index: file_attachments
        for (file_id, attachment_ids) in db.file_attachments.iter() {
            for attachment_id in attachment_ids {
                let attached = db.metas.get(attachment_id).is_some_and(|meta| {
                    meta.attachment_of().map(|of| of.id) == Some(*file_id)
                        && !deleted(&db.metas, meta)
                });
                if !attached {
                    insert(&mut result.files_mapped_to_non_attachments, *file_id, *attachment_id);
                }
            }
        }
        for (id, meta) in db.metas.iter() {
            if let Some(of) = meta.attachment_of() {
                let indexed = db
                    .file_attachments
                    .get(&of.id)
                    .is_some_and(|ids| ids.contains(id));
                if !indexed && !deleted(&db.metas, meta) {
                    insert(&mut result.files_unmapped_to_attachments, of.id, *id);
                }
            }
        }

        // validate presence of documents
        for (id, meta) in db
            .metas
            .iter()
            .map(|(key, value)| (*key, value.clone()))
            .collect::<HashMap<_, _>>()
        {
            if let Some(hmac) = meta.document_hmac() {
                if !deleted_ids.contains(&id) && !self.document_service.exists(id, *hmac) {
                    result.files_with_hmacs_and_no_contents.insert(id);
                }
            }
        }

        Ok(result)
    }

    pub fn validate_account_helper(
        &self, db: &mut ServerV1, owner: Owner,
    ) -> LbResult<AccountValidation> {
        let mut result = AccountValidation::default();

        let mut tree = ServerTree::new(
            owner,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        for id in tree.ids() {
            if !tree.calculate_deleted(&id)? {
                let file = tree.find(&id)?;
                if file.is_document() && file.document_hmac().is_some() {
                    if file.file.timestamped_value.value.doc_size().is_none() {
                        result.documents_missing_size.push(id);
                    }

                    if !self
                        .document_service
                        .exists(id, *file.document_hmac().unwrap())
                    {
                        result.documents_missing_content.push(id);
                    }
                }
            }
        }

        let validation_res = tree.stage(None).validate(owner);
        match validation_res {
            Ok(_) => {}
            Err(err) => match err.kind {
                LbErrKind::Validation(validation) => {
                    result.tree_validation_failures.push(validation)
                }
                _ => {
                    error!(?owner, ?err, "Unexpected error while validating tree")
                }
            },
        }

        Ok(result)
    }
}

/// Whether a file is implicitly deleted for checking & rebuilding server tree indexes
fn deleted(metas: &DbHashMap<Uuid, ServerMeta>, file: &ServerMeta) -> bool {
    let mut visited = HashSet::new();
    let mut to_visit = vec![file];
    while let Some(file) = to_visit.pop() {
        if !visited.insert(*file.id()) {
            continue;
        }
        if file.explicitly_deleted() {
            return true;
        }
        if !file.is_root() {
            match metas.get(file.parent()) {
                Some(parent) => to_visit.push(parent),
                None => {
                    error!("missing parent for file {:?}", file.parent());
                    return true;
                }
            }
        }
        if let Some(document) = file.attachment_of().and_then(|of| metas.get(&of.id)) {
            to_visit.push(document);
        }
    }
    false
}

fn insert<K: Hash + Eq, V: Hash + Eq>(map: &mut HashMap<K, HashSet<V>>, k: K, v: V) {
    map.entry(k).or_default().insert(v);
}
