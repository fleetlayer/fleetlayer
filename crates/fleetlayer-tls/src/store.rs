//! Where the ACME account and the certificate chain are kept. Never the private key: that stays in `Settings::dir`.

use std::path::{Path, PathBuf};

use async_trait::async_trait;

/// A small key-value store for the ACME account (`account <directory URL>`) and the certificate chain
/// (`chain <names>`), both PEM or JSON text. The control plane keeps them in its database, so they move with it.
#[async_trait]
pub trait Store: Send + Sync + 'static {
    async fn get(&self, key: &str) -> anyhow::Result<Option<String>>;
    async fn put(&self, key: &str, value: &str) -> anyhow::Result<()>;
}

/// A [`Store`] in a directory: one file per key, named by the key's SHA-256, private to the user.
pub struct DirStore {
    dir: PathBuf,
}

impl DirStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, key: &str) -> PathBuf {
        use sha2::Digest;
        self.dir.join(format!("{}.store", hex::encode(sha2::Sha256::digest(key.as_bytes()))))
    }
}

#[async_trait]
impl Store for DirStore {
    async fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        match tokio::fs::read_to_string(self.path(key)).await {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    async fn put(&self, key: &str, value: &str) -> anyhow::Result<()> {
        write_private(&self.path(key), value.as_bytes()).await
    }
}

/// Writes a file only its owner can read, atomically (a temporary file renamed into place), making its directory
/// (also private) if needed.
pub(crate) async fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let path = path.to_owned();
    let bytes = bytes.to_owned();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let dir = path.parent().ok_or_else(|| anyhow::anyhow!("{} has no directory", path.display()))?;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(dir)?;
        let tmp = path.with_extension("tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut f = options.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dir_store_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = DirStore::new(tmp.path().join("store"));
        assert_eq!(store.get("chain a").await.unwrap(), None);
        store.put("chain a", "one").await.unwrap();
        store.put("chain a", "two").await.unwrap();
        store.put("account x", "acct").await.unwrap();
        assert_eq!(store.get("chain a").await.unwrap().as_deref(), Some("two"));
        assert_eq!(store.get("account x").await.unwrap().as_deref(), Some("acct"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let f = std::fs::read_dir(tmp.path().join("store")).unwrap().next().unwrap().unwrap();
            assert_eq!(f.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
