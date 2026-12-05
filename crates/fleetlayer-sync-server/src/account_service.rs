use crate::ServerError::ClientError;
use crate::document_service::{DocumentService, stored};
use crate::guard::ServerTx;
use crate::schema::{Account, ServerV1};
use crate::utils::username_is_valid;
use crate::{RequestContext, ServerError, ServerState};
use fleetlayer_sync::model::api::NewAccountError::{FileIdTaken, PublicKeyTaken, UsernameTaken};
use fleetlayer_sync::model::api::{
    DeleteAccountError, DeleteAccountRequest, FileUsage, GetPublicKeyError, GetPublicKeyRequest,
    GetPublicKeyResponse, GetUsageError, GetUsageRequest, GetUsageResponse, GetUsernameError,
    GetUsernameRequest, GetUsernameResponse, METADATA_FEE, NewAccountError, NewAccountRequestV2,
    NewAccountResponse,
};
use fleetlayer_sync::model::file_like::FileLike;
use fleetlayer_sync::model::file_metadata::Owner;
use fleetlayer_sync::model::pubkey;
use fleetlayer_sync::model::server_meta::IntoServerMeta;
use fleetlayer_sync::model::server_tree::ServerTree;
use fleetlayer_sync::model::tree_like::TreeLike;
use libsecp256k1::PublicKey;
use std::collections::HashSet;
use std::fmt::Debug;

impl<D> ServerState<D>
where
    D: DocumentService,
{
    /// Create a new account given a username, public_key, and root folder.
    /// Checks that username is valid, and that username, public_key and root_folder are new.
    /// Inserts all of these values into their respective keys along with the default free account tier size
    pub async fn new_account_v2(
        &self, mut context: RequestContext<NewAccountRequestV2>,
    ) -> Result<NewAccountResponse, ServerError<NewAccountError>> {
        context.request.username = context.request.username.to_lowercase();
        let request = &context.request;

        tracing::info!("new-account attempt username: {}", request.username);

        if !username_is_valid(&request.username) {
            return Err(ClientError(NewAccountError::InvalidUsername));
        }

        if !&self.config.features.new_accounts {
            return Err(ClientError(NewAccountError::Disabled));
        }

        if self.config.features.refuses(&request.root_folder) {
            return Err(internal!("new account root is V2 metadata"));
        }

        // Fleetlayer: an account is made only by its own key, with a root that key signed and owns
        if request.public_key != context.public_key {
            return Err(ClientError(NewAccountError::RootInvalid));
        }
        let root = &request.root_folder;
        let signed_at = root.timestamped_value.timestamp;
        if !root.is_root()
            || root.owner() != Owner(request.public_key)
            || pubkey::verify(&request.public_key, root, 0, 0, signed_at).is_err()
        {
            return Err(ClientError(NewAccountError::RootInvalid));
        }

        let mut guard = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut guard)?;
        let db = &mut *tx;
        let root = request
            .root_folder
            .clone()
            .add_time(self.clock.now().0 as u64);
        if db.accounts.contains_key(&Owner(request.public_key)) {
            return Err(ClientError(PublicKeyTaken));
        }

        if db.usernames.contains_key(&request.username) {
            return Err(ClientError(UsernameTaken));
        }

        if db.metas.contains_key(root.id()) {
            return Err(ClientError(FileIdTaken));
        }

        let username = &request.username;
        let account = Account { username: username.clone() };

        let owner = Owner(request.public_key);

        let mut owned_files = HashSet::new();
        owned_files.insert(*root.id());

        db.accounts.insert(owner, account)?;
        db.usernames.insert(username.clone(), owner)?;
        db.owned_files.insert(owner, *root.id())?;
        db.shared_files.create_key(owner)?;
        db.file_children.create_key(*root.id())?;
        db.metas.insert(*root.id(), root.clone())?;

        tx.end()?;

        Ok(NewAccountResponse { last_synced: root.version })
    }

    pub async fn get_public_key(
        &self, context: RequestContext<GetPublicKeyRequest>,
    ) -> Result<GetPublicKeyResponse, ServerError<GetPublicKeyError>> {
        let request = &context.request;
        self.public_key_from_username(&request.username).await
    }

    pub async fn public_key_from_username(
        &self, username: &str,
    ) -> Result<GetPublicKeyResponse, ServerError<GetPublicKeyError>> {
        self.index_db
            .lock()
            .await
            .schema
            .usernames
            .get(username)
            .map(|owner| Ok(GetPublicKeyResponse { key: owner.0 }))
            .unwrap_or(Err(ClientError(GetPublicKeyError::UserNotFound)))
    }

    pub async fn get_username(
        &self, context: RequestContext<GetUsernameRequest>,
    ) -> Result<GetUsernameResponse, ServerError<GetUsernameError>> {
        self.username_from_public_key(context.request.key).await
    }

    pub async fn username_from_public_key(
        &self, key: PublicKey,
    ) -> Result<GetUsernameResponse, ServerError<GetUsernameError>> {
        self.index_db
            .lock()
            .await
            .schema
            .accounts
            .get(&Owner(key))
            .map(|account| Ok(GetUsernameResponse { username: account.username.clone() }))
            .unwrap_or(Err(ClientError(GetUsernameError::UserNotFound)))
    }

    pub async fn get_usage(
        &self, context: RequestContext<GetUsageRequest>,
    ) -> Result<GetUsageResponse, ServerError<GetUsageError>> {
        let mut lock = self.index_db.lock().await;
        let mut tx = ServerTx::begin(&mut lock)?;
        let db = &mut *tx;

        let cap = self.get_cap(db, &context.public_key)?;
        let owner = Owner(context.public_key);

        let mut tree = ServerTree::new(
            owner,
            &mut db.owned_files,
            &mut db.shared_files,
            &mut db.file_children,
            &mut db.file_attachments,
            &mut db.metas,
        )?
        .to_lazy();

        let usages = tree
            .ids()
            .into_iter()
            .filter_map(|file_id| {
                if tree.calculate_deleted(&file_id).unwrap_or(true) {
                    return None;
                }
                let file = tree.find(&file_id).ok()?;
                if file.owner() != owner {
                    return None;
                }
                let file_size = file.doc_size().unwrap_or(0) as u64;
                Some(FileUsage { file_id, size_bytes: file_size + METADATA_FEE })
            })
            .collect();

        Ok(GetUsageResponse { usages, cap })
    }

    /// What the account that pays for `public_key`'s files may store: the server's cap.
    pub fn get_cap(
        &self, db: &ServerV1, public_key: &PublicKey,
    ) -> Result<u64, ServerError<GetUsageHelperError>> {
        db.accounts
            .get(&Self::billed_owner(db, Owner(*public_key)))
            .ok_or(ServerError::ClientError(GetUsageHelperError::UserNotFound))?;
        Ok(self.config.data_cap)
    }

    pub async fn delete_account(
        &self, context: RequestContext<DeleteAccountRequest>,
    ) -> Result<(), ServerError<DeleteAccountError>> {
        self.delete_account_helper(&context.public_key, false)
            .await?;

        Ok(())
    }

    pub async fn delete_account_helper(
        &self, public_key: &PublicKey, free_username: bool,
    ) -> Result<(), ServerError<DeleteAccountHelperError>> {
        let mut docs_to_delete = Vec::new();

        {
            let mut lock = self.index_db.lock().await;
            let mut tx = ServerTx::begin(&mut lock)?;
            let db = &mut *tx;

            let mut owners = vec![Owner(*public_key)];
            owners.extend(Self::live_sub_accounts(db, Owner(*public_key)));

            for Owner(public_key) in &owners {
                let mut tree = ServerTree::new(
                    Owner(*public_key),
                    &mut db.owned_files,
                    &mut db.shared_files,
                    &mut db.file_children,
                    &mut db.file_attachments,
                    &mut db.metas,
                )?
                .to_lazy();
                let metas_to_delete = tree.ids();

                for id in metas_to_delete.clone() {
                    if !tree.calculate_deleted(&id)? {
                        let meta = tree.find(&id)?;
                        if meta.is_document() && &(meta.owner().0) == public_key {
                            if let Some(hmac) = meta.document_hmac() {
                                docs_to_delete.push((*meta.id(), *hmac));
                            }
                        }
                    }
                }
                db.owned_files.clear_key(&Owner(*public_key))?;
                db.shared_files.clear_key(&Owner(*public_key))?;

                for id in metas_to_delete {
                    if let Some(meta) = db.metas.get(&id) {
                        if &(meta.owner().0) == public_key {
                            // Fleetlayer: the account's history goes with it
                            if let Some(versions) = db.versions.remove(&id)? {
                                docs_to_delete.extend(versions.iter().map(|v| (id, v.hmac)));
                            }
                            for user_access_key in meta.user_access_keys() {
                                let sharee = Owner(user_access_key.encrypted_for);
                                db.shared_files.remove(&sharee, meta.id())?;
                            }
                            db.metas.remove(&id)?;
                            db.file_children.clear_key(&id)?;
                            db.file_attachments.clear_key(&id)?;
                        }
                    }
                }

                if free_username {
                    let username = db
                        .accounts
                        .remove(&Owner(*public_key))?
                        .ok_or(ClientError(DeleteAccountHelperError::UserNotFound))?
                        .username;
                    db.usernames.remove(&username)?;
                }

                if let Some(mut sub_account) = db.sub_accounts.get(&Owner(*public_key)).cloned() {
                    sub_account.deleted = true;
                    db.sub_accounts.insert(Owner(*public_key), sub_account)?;
                }
                if free_username {
                    let sub_accounts = db.sub_accounts_by_parent.get(&Owner(*public_key));
                    for sub_account in sub_accounts.cloned().unwrap_or_default() {
                        db.sub_accounts.remove(&sub_account)?;
                    }
                    db.sub_accounts_by_parent.clear_key(&Owner(*public_key))?;
                }
            }

            // Fleetlayer: a locked copy stays in the bucket until its lock passes; the index forgets it now
            for key in &docs_to_delete {
                db.locks.remove(key)?;
            }
            tx.end()?;
            drop(lock);
        }

        docs_to_delete.sort();
        docs_to_delete.dedup();
        for (id, version) in docs_to_delete {
            self.document_service
                .delete(id, version)
                .await
                .map_err(stored)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum GetUsageHelperError {
    UserNotFound,
}

#[derive(Debug)]
pub enum DeleteAccountHelperError {
    UserNotFound,
}
