use crate::io::docs::LocalDocuments;
use crate::io::server::Server;
use std::collections::HashSet;

use crate::Lb;
use crate::model::ValidationFailure;
use crate::model::crypto::{AESKey, DecryptedDocument, EncryptedDocument};
use crate::model::errors::{LbErrKind, LbResult};
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{DocumentHmac, FileType};
use crate::model::filename::DocumentType;
use crate::model::meta::{EncryptedStamp, MAX_ENCRYPTED_STAMP_LENGTH, STAMP_NONCE_LENGTH};
use crate::model::secret_filename::HmacSha256;
use crate::model::tree_like::TreeLike;
use crate::model::{compression_service, symkey, validate};
use hmac::{KeyInit, Mac};
use uuid::Uuid;

use super::events::Actor;

impl<S: Server, D: LocalDocuments> Lb<S, D> {
    #[instrument(level = "debug", skip(self), err(Debug))]
    pub async fn read_document(
        &self, id: Uuid, user_activity: bool,
    ) -> LbResult<DecryptedDocument> {
        let (_, doc) = self.read_document_with_hmac(id, user_activity).await?;
        Ok(doc)
    }

    /// Fleetlayer: the version of document `id` whose hmac is `hmac`, from this device's store or the server's, such as
    /// the base a plain file on disk was last written from. The server keeps a version while a file points at it.
    #[instrument(level = "debug", skip(self), err(Debug))]
    pub async fn read_document_version(
        &self, id: Uuid, hmac: DocumentHmac,
    ) -> LbResult<DecryptedDocument> {
        let key = {
            let tx = self.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            validate::is_document(tree.find(&id)?)?;
            tree.decrypt_key(&id, &self.keychain)?
        };
        let encrypted = match self.docs.maybe_get(id, hmac).await? {
            Some(encrypted) => encrypted,
            None => self.fetch_doc(id, hmac).await?,
        };
        decrypt_decompress_document(&key, &encrypted)
    }

    /// Fleetlayer: the stamp of document `id`'s current version and that version's hmac, as written with
    /// [Lb::write_document_stamped]; None when that version has none. Check it before trusting it: it's what the writer
    /// put there, encrypted only with the document's key, which everyone who may write the document holds.
    #[instrument(level = "debug", skip(self), err(Debug))]
    pub async fn read_stamp(&self, id: Uuid) -> LbResult<(Option<DocumentHmac>, Option<Vec<u8>>)> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
        let file = tree.find(&id)?;
        validate::is_document(file)?;
        let hmac = file.document_hmac().copied();
        let Some(stamp) = file.stamp().cloned() else { return Ok((hmac, None)) };
        let key = tree.decrypt_key(&id, &self.keychain)?;
        Ok((hmac, Some(decrypt_stamp(&key, &stamp)?)))
    }

    #[instrument(level = "debug", skip(self, content), err(Debug))]
    pub async fn write_document(&self, id: Uuid, content: &[u8]) -> LbResult<()> {
        self.write_document_stamped(id, content, None).await
    }

    /// Fleetlayer: [Lb::write_document], with `stamp` (at most about 4 KB) saying who wrote this version. The core keeps
    /// it encrypted with the document's key, beside the version, and never reads inside it: the writer signs it and
    /// readers check it. A later version without one says nothing about who wrote it.
    #[instrument(level = "debug", skip(self, content, stamp), err(Debug))]
    pub async fn write_document_stamped(
        &self, id: Uuid, content: &[u8], stamp: Option<&[u8]>,
    ) -> LbResult<()> {
        // get info so we can do operations while not holding lock
        let (id, key) = {
            let tx = self.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            let id = match tree.find(&id)?.file_type() {
                FileType::Document | FileType::Folder => id,
                FileType::Link { target } => target,
            };
            validate::is_document(tree.find(&id)?)?;
            (id, tree.decrypt_key(&id, &self.keychain)?)
        };

        // do the operations
        let (hmac, encrypted) = compress_encrypt_document(&key, content)?;
        let encrypted_size = encrypted.value.len();
        let stamp = encrypt_stamp(&key, stamp)?;
        let pending = self.docs.insert_pending(id, hmac, &encrypted).await?;

        // commit the result
        {
            let mut tx = self.begin_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata)
                .to_staged(&mut db.local_metadata)
                .to_lazy();
            pending.promote().await?;
            tree.overwrite_document_hmac(
                &id,
                Some(hmac),
                Some(encrypted_size),
                stamp,
                &self.keychain,
            )?;
            tx.end();
        }

        self.events.doc_written(id, Actor::User(None));

        Ok(())
    }

    /// Fleetlayer: writes each `(path, content)`, creating documents and folders that don't exist
    /// yet, in one transaction. Much cheaper than [Lb::create_at_path] and [Lb::write_document]
    /// per file for a burst of files (a checkout, an agent's output), and all or nothing: if one
    /// path is refused, none is written. Returns each document's id, in the order first given.
    #[instrument(level = "debug", skip(self, files), err(Debug))]
    pub async fn write_files(&self, files: &[(String, Vec<u8>)]) -> LbResult<Vec<Uuid>> {
        self.write_files_stamped(files, &[]).await
    }

    /// Fleetlayer: [Lb::write_files], with `stamps[i]` saying who wrote `files[i]` (see [Lb::write_document_stamped]).
    /// Files past the end of `stamps` get none.
    #[instrument(level = "debug", skip(self, files, stamps), err(Debug))]
    pub async fn write_files_stamped(
        &self, files: &[(String, Vec<u8>)], stamps: &[Option<Vec<u8>>],
    ) -> LbResult<Vec<Uuid>> {
        let mut tx = self.begin_tx().await;
        let db = tx.db();
        let root = *db.root.as_ref().ok_or(LbErrKind::RootNonexistent)?;
        let mut tree = (&db.base_metadata)
            .to_staged(&mut db.local_metadata)
            .to_lazy();

        let batch = tree.write_at_paths(files, stamps, &root, &self.keychain, &self.entropy)?;
        for document in &batch.written {
            self.docs
                .insert_pending(document.id, document.hmac, &document.encrypted)
                .await?
                .promote()
                .await?;
        }
        tree.stage_and_promote(batch.staged)?;
        tx.end();

        let ids: Vec<Uuid> = batch.written.iter().map(|document| document.id).collect();
        self.events.meta_changed(Actor::User(None));
        for id in &ids {
            self.events.doc_written(*id, Actor::User(None));
        }
        Ok(ids)
    }

    #[instrument(level = "debug", skip(self), err(Debug))]
    pub async fn read_document_with_hmac(
        &self, id: Uuid, user_activity: bool,
    ) -> LbResult<(Option<DocumentHmac>, DecryptedDocument)> {
        // get info + on-disk bytes so we can decrypt without holding the lock
        let mut retried = false;
        let info: Option<(DocumentHmac, AESKey, Option<EncryptedDocument>)> = loop {
            let tx = self.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();

            let file = tree.find(&id)?;
            validate::is_document(file)?;
            let hmac = file.document_hmac().copied();

            if tree.calculate_deleted(&id)? {
                return Err(LbErrKind::FileNonexistent.into());
            }

            match hmac {
                Some(hmac) => {
                    let key = tree.decrypt_key(&id, &self.keychain)?;
                    let local_blob = self.docs.maybe_get(id, hmac).await?;
                    if local_blob.is_none() && !retried {
                        drop(tx);
                        // catch up our local db and try to read again
                        self.begin_tx().await.end();
                        retried = true;
                        continue;
                    }
                    break Some((hmac, key, local_blob));
                }
                None => break None,
            }
        };

        // do decrypt + decompress without holding the lock; fetch from the
        // server first if the blob wasn't already local.
        let (hmac, doc) = match info {
            None => (None, vec![]),
            Some((hmac, key, local_blob)) => {
                let encrypted = match local_blob {
                    Some(blob) => blob,
                    // todo: if document not found -- need to trigger a pull
                    None => self.fetch_doc(id, hmac).await?,
                };
                let doc = decrypt_decompress_document(&key, &encrypted)?;
                (Some(hmac), doc)
            }
        };

        Ok((hmac, doc))
    }

    #[instrument(level = "debug", skip(self, content), err(Debug))]
    pub async fn safe_write(
        &self, id: Uuid, old_hmac: Option<DocumentHmac>, content: &[u8], origin: Option<Uuid>,
    ) -> LbResult<DocumentHmac> {
        self.safe_write_stamped(id, old_hmac, content, origin, None)
            .await
    }

    /// Fleetlayer: [Lb::safe_write] with a stamp (see [Lb::write_document_stamped]).
    #[instrument(level = "debug", skip(self, content, stamp), err(Debug))]
    pub async fn safe_write_stamped(
        &self, id: Uuid, old_hmac: Option<DocumentHmac>, content: &[u8], origin: Option<Uuid>,
        stamp: Option<&[u8]>,
    ) -> LbResult<DocumentHmac> {
        // get info so we can do operations while not holding lock
        let (target_id, key) = {
            let tx = self.ro_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            let file = tree.find(&id)?;
            if file.document_hmac() != old_hmac.as_ref() {
                return Err(LbErrKind::ReReadRequired.into());
            }
            let target_id = match file.file_type() {
                FileType::Document | FileType::Folder => id,
                FileType::Link { target } => target,
            };
            validate::is_document(tree.find(&target_id)?)?;
            (target_id, tree.decrypt_key(&target_id, &self.keychain)?)
        };

        // do the operations
        let (hmac, encrypted) = compress_encrypt_document(&key, content)?;
        let encrypted_size = encrypted.value.len();
        let stamp = encrypt_stamp(&key, stamp)?;
        let pending = self
            .docs
            .insert_pending(target_id, hmac, &encrypted)
            .await?;

        // commit the result
        {
            let mut tx = self.begin_tx().await;
            let db = tx.db();
            let mut tree = (&db.base_metadata)
                .to_staged(&mut db.local_metadata)
                .to_lazy();
            pending.promote().await?;
            if tree.find(&id)?.document_hmac() != old_hmac.as_ref() {
                return Err(LbErrKind::ReReadRequired.into());
            }
            tree.overwrite_document_hmac(
                &target_id,
                Some(hmac),
                Some(encrypted_size),
                stamp,
                &self.keychain,
            )?;
            tx.end();
        }

        self.events.doc_written(target_id, Actor::User(origin));

        Ok(hmac)
    }

    /// Writes `ours`, an edit of `base`, to a document that may have changed since `base` was
    /// read from it. Changes made since merge in as sync would merge them; where the document's
    /// type has no merge it's left untouched and this returns `ReReadRequired`. `ours` equal to
    /// `base` is no edit. Returns the document's hmac after and whether there were changes to merge.
    #[instrument(level = "debug", skip(self, base, ours), err(Debug))]
    pub async fn write_from_base(
        &self, id: Uuid, base: &[u8], ours: Vec<u8>, origin: Option<Uuid>,
    ) -> LbResult<(Option<DocumentHmac>, bool)> {
        self.write_from_base_stamped(id, base, ours, origin, None)
            .await
    }

    /// Fleetlayer: [Lb::write_from_base], with `stamp` saying who wrote `ours` (see [Lb::write_document_stamped]). A
    /// version merged with changes made since `base` is nobody's alone, as when sync merges, so it gets none.
    #[instrument(level = "debug", skip(self, base, ours, stamp), err(Debug))]
    pub async fn write_from_base_stamped(
        &self, id: Uuid, base: &[u8], ours: Vec<u8>, origin: Option<Uuid>, stamp: Option<&[u8]>,
    ) -> LbResult<(Option<DocumentHmac>, bool)> {
        let name = self.get_file_by_id(id).await?.name;
        loop {
            let (hmac, theirs) = self.read_document_with_hmac(id, false).await?;
            if theirs == ours || ours == base {
                return Ok((hmac, false));
            }
            let moved = theirs != base;
            let merged;
            let content = if moved {
                merged = DocumentType::from_file_name_using_extension(&name)
                    .merge(base, &ours, &theirs)
                    .ok_or(LbErrKind::ReReadRequired)?;
                &merged
            } else {
                &ours
            };
            let stamp = if moved { None } else { stamp };
            match self
                .safe_write_stamped(id, hmac, content, origin, stamp)
                .await
            {
                Ok(hmac) => return Ok((Some(hmac), moved)),
                // another process wrote between our read and write; merge with that too
                Err(err) if err.kind == LbErrKind::ReReadRequired => continue,
                Err(err) => return Err(err),
            }
        }
    }

    /// Deletes the documents no file points at any more. With [crate::model::core_config::Config::keep_synced_documents]
    /// off, also those the server has, unless a local edit started from them or they're in `recent` (what the last
    /// sync brought in, which a reader is about to read).
    pub(crate) async fn cleanup(&self, recent: &HashSet<Uuid>) -> LbResult<()> {
        let tx = self.ro_tx().await;
        let db = tx.db();

        let tree = db.base_metadata.stage(&db.local_metadata);

        let mut file_hmacs = HashSet::new();
        if self.config.keep_synced_documents {
            let base_files = tree.base.all_files()?.into_iter();
            let local_files = tree.staged.all_files()?.into_iter();
            file_hmacs.extend(
                base_files
                    .chain(local_files)
                    .filter_map(|f| f.document_hmac().map(|hmac| (*f.id(), *hmac))),
            );
        } else {
            for local in tree.staged.all_files()? {
                let base = tree.base.maybe_find(local.id());
                let base_hmac = base.and_then(|base| base.document_hmac()).copied();
                let local_hmac = local.document_hmac().copied();
                if local_hmac != base_hmac {
                    file_hmacs.extend(local_hmac.map(|hmac| (*local.id(), hmac)));
                    file_hmacs.extend(base_hmac.map(|hmac| (*local.id(), hmac)));
                }
            }
            for id in recent {
                let hmac = tree.staged.maybe_find(id).or(tree.base.maybe_find(id));
                file_hmacs.extend(
                    hmac.and_then(|f| f.document_hmac())
                        .map(|hmac| (*id, *hmac)),
                );
            }
        }

        self.docs.retain(file_hmacs).await?;

        drop(tx);

        Ok(())
    }
}

/// What a document's metadata records for `content` under its key.
pub(crate) fn document_hmac(key: &AESKey, content: &[u8]) -> LbResult<DocumentHmac> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|err| LbErrKind::Unexpected(format!("hmac creation error: {err:?}")))?;
    mac.update(content);
    Ok(mac.finalize().into_bytes().into())
}

pub(crate) fn compress_encrypt_document(
    key: &AESKey, content: &[u8],
) -> LbResult<(DocumentHmac, EncryptedDocument)> {
    let hmac = document_hmac(key, content)?;
    let compressed = compression_service::compress(content)?;
    let encrypted = symkey::encrypt(key, &compressed)?;
    Ok((hmac, encrypted))
}

fn decrypt_decompress_document(
    key: &AESKey, encrypted: &EncryptedDocument,
) -> LbResult<DecryptedDocument> {
    let compressed = symkey::decrypt(key, encrypted)?;
    let doc = compression_service::decompress(&compressed)?;
    Ok(doc)
}

/// Fleetlayer: a stamp's bytes, refused (not a panic) when its nonce is the wrong length.
pub(crate) fn decrypt_stamp(key: &AESKey, stamp: &EncryptedStamp) -> LbResult<Vec<u8>> {
    if stamp.nonce.len() != STAMP_NONCE_LENGTH {
        return Err(LbErrKind::Validation(ValidationFailure::InvalidStamp(Uuid::nil())).into());
    }
    symkey::decrypt(key, stamp)
}

/// Fleetlayer: a stamp encrypted with its document's key, refused when longer than a version may carry.
pub(crate) fn encrypt_stamp(
    key: &AESKey, stamp: Option<&[u8]>,
) -> LbResult<Option<EncryptedStamp>> {
    let Some(stamp) = stamp else { return Ok(None) };
    let encrypted = symkey::encrypt(key, &stamp.to_vec())?;
    if encrypted.value.len() > MAX_ENCRYPTED_STAMP_LENGTH {
        return Err(LbErrKind::Validation(ValidationFailure::InvalidStamp(Uuid::nil())).into());
    }
    Ok(Some(encrypted))
}
