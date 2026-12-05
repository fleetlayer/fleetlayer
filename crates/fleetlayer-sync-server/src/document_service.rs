use crate::ServerError;
use fleetlayer_sync::io::docs::DocumentStore;
use fleetlayer_sync::model::crypto::EncryptedDocument;
use fleetlayer_sync::model::errors::{LbErr, LbErrKind, LbResult};
use fleetlayer_sync::model::file_metadata::DocumentHmac;
use std::fmt::Debug;
use std::path::PathBuf;
use tokio::fs::{File, remove_file};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

/// The server's [DocumentStore], whose documents each have a path.
pub trait DocumentService: DocumentStore {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf;
}

/// A store failure as an endpoint's internal error.
pub fn stored<T: Debug>(err: LbErr) -> ServerError<T> {
    internal!("document store: {:?}", err)
}

/// Documents kept as one file each in a folder.
#[derive(Clone)]
pub struct OnDiskDocuments {
    folder: PathBuf,
}

impl OnDiskDocuments {
    /// A store keeping its documents in `folder`, which must exist.
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }
}

fn unexpected(err: impl Debug) -> LbErr {
    LbErrKind::Unexpected(format!("{err:?}")).into()
}

impl DocumentStore for OnDiskDocuments {
    async fn insert(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<()> {
        let content = bincode::serialize(content).map_err(unexpected)?;
        let path = self.get_path(id, hmac);
        // Fleetlayer: whole or not at all, and on disk before the server answers: a temporary file beside it, synced,
        // then renamed into place, and the rename synced too. A write that fails leaves nothing behind; one the
        // server's stopping cuts short is removed when it next opens.
        let temp = path.with_extension(format!("partial-{}", Uuid::new_v4()));
        let written = async {
            let mut file = File::create(&temp).await?;
            file.write_all(&content).await?;
            file.sync_all().await?;
            drop(file);
            tokio::fs::rename(&temp, &path).await
        }
        .await;
        if let Err(err) = written {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(unexpected(err));
        }
        if let Some(dir) = path.parent() {
            File::open(dir)
                .await
                .map_err(unexpected)?
                .sync_all()
                .await
                .map_err(unexpected)?;
        }
        Ok(())
    }

    async fn maybe_get(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<Option<EncryptedDocument>> {
        let path = self.get_path(id, hmac);
        if !path.exists() {
            return Ok(None);
        }
        let mut file = File::open(path).await.map_err(unexpected)?;
        let mut content = vec![];
        file.read_to_end(&mut content).await.map_err(unexpected)?;
        Ok(Some(bincode::deserialize(&content).map_err(unexpected)?))
    }

    async fn delete(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<()> {
        let path = self.get_path(id, hmac);
        // I'm not sure this check should exist, the two situations it gets utilized is when we re-delete
        // an already deleted file and when we move a file from version 0 -> N. Maybe it would be more
        // efficient for the caller to look at the metadata and make a more informed decision about
        // whether this needs to be called or not. Perhaps an async version should be used if we do keep
        // the check.
        if path.exists() {
            remove_file(path).await.map_err(unexpected)?;
        }
        Ok(())
    }

    fn exists(&self, id: Uuid, hmac: DocumentHmac) -> bool {
        self.get_path(id, hmac).exists()
    }
}

impl DocumentService for OnDiskDocuments {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf {
        let mut path = self.folder.clone();
        // we may need to truncate this
        let hmac = base64::encode_config(hmac, base64::URL_SAFE);
        path.push(format!("{id}-{hmac}"));
        path
    }
}
