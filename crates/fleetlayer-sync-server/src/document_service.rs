use base64::Engine as _;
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

    /// Fleetlayer: stores a document as [DocumentStore::insert] does, and answers how it's locked where the storage
    /// locks what it stores (Object Lock): the stored copy's own version, and until when nobody can remove it.
    fn insert_locked(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> impl std::future::Future<Output = LbResult<Option<StoredLock>>> + Send
    where
        Self: Sync,
    {
        async move {
            self.insert(id, hmac, content).await?;
            Ok(None)
        }
    }

    /// Fleetlayer: extends the lock of the stored copy `lock` names to `until` (milliseconds since the epoch).
    fn keep_until(
        &self, _id: Uuid, _hmac: DocumentHmac, _lock: &StoredLock, _until: i64,
    ) -> impl std::future::Future<Output = LbResult<()>> + Send {
        async { Ok(()) }
    }
}

/// Fleetlayer: how a stored copy is locked: the storage's own version of it (S3's version id), and until when
/// (milliseconds since the epoch).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredLock {
    pub version: String,
    pub until: i64,
}

/// Fleetlayer: where the server keeps documents: a folder, or an S3-compatible bucket.
#[derive(Clone)]
pub enum Documents {
    Disk(OnDiskDocuments),
    S3(crate::s3::S3Documents),
}

impl DocumentStore for Documents {
    async fn insert(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<()> {
        match self {
            Documents::Disk(d) => d.insert(id, hmac, content).await,
            Documents::S3(d) => d.insert(id, hmac, content).await,
        }
    }

    async fn maybe_get(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<Option<EncryptedDocument>> {
        match self {
            Documents::Disk(d) => d.maybe_get(id, hmac).await,
            Documents::S3(d) => d.maybe_get(id, hmac).await,
        }
    }

    async fn delete(&self, id: Uuid, hmac: DocumentHmac) -> LbResult<()> {
        match self {
            Documents::Disk(d) => d.delete(id, hmac).await,
            Documents::S3(d) => d.delete(id, hmac).await,
        }
    }

    fn exists(&self, id: Uuid, hmac: DocumentHmac) -> bool {
        match self {
            Documents::Disk(d) => d.exists(id, hmac),
            Documents::S3(d) => d.exists(id, hmac),
        }
    }
}

impl DocumentService for Documents {
    fn get_path(&self, id: Uuid, hmac: DocumentHmac) -> PathBuf {
        match self {
            Documents::Disk(d) => d.get_path(id, hmac),
            Documents::S3(d) => d.get_path(id, hmac),
        }
    }

    async fn insert_locked(
        &self, id: Uuid, hmac: DocumentHmac, content: &EncryptedDocument,
    ) -> LbResult<Option<StoredLock>> {
        match self {
            Documents::Disk(d) => d.insert_locked(id, hmac, content).await,
            Documents::S3(d) => d.insert_locked(id, hmac, content).await,
        }
    }

    async fn keep_until(
        &self, id: Uuid, hmac: DocumentHmac, lock: &StoredLock, until: i64,
    ) -> LbResult<()> {
        match self {
            Documents::Disk(d) => d.keep_until(id, hmac, lock, until).await,
            Documents::S3(d) => d.keep_until(id, hmac, lock, until).await,
        }
    }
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
        let hmac = fleetlayer_sync::model::b64::URL_SAFE.encode(hmac);
        path.push(format!("{id}-{hmac}"));
        path
    }
}
