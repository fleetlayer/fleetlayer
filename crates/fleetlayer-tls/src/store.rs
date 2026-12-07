//! Where the certificate chain is kept, and how the keys are written to `Settings::dir` (never to the store).

use std::path::{Path, PathBuf};

use async_trait::async_trait;

/// Where the certificate chain is kept (`chain <directory> <names>`, PEM): public, so it may be copied anywhere. The
/// control plane keeps it in its database, so a moved copy can order its replacement. Never the private key or the
/// ACME account's key: an account's recent validations let its key order certificates for the same names without a
/// new check, so both stay in `Settings::dir` on the machine.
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

/// Writes a file only its owner can read, atomically: a new temporary file with a random name (never one that's already
/// there, so never through a link someone left), renamed into place. Makes its directory if needed, and keeps it
/// private to the owner even when it was there already.
pub(crate) async fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let path = path.to_owned();
    let bytes = bytes.to_owned();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
        let dir = path.parent().ok_or_else(|| anyhow::anyhow!("{} has no directory", path.display()))?;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(dir)?;
        #[cfg(unix)]
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tmp = dir.join(format!(".{name}.{:016x}.tmp", rand::random::<u64>()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut f = options.open(&tmp)?;
        let written = f.write_all(&bytes).and_then(|()| f.sync_all()).and_then(|()| std::fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(written?)
    })
    .await?
}

/// Reads a file [`write_private`] wrote. None when it isn't there, or when anyone but its owner could read or change it
/// (then it isn't trusted: the caller makes a new one).
pub(crate) async fn read_private(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    let meta = match tokio::fs::symlink_metadata(path).await {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
            tracing::warn!(file = %path.display(), "tls: not a private file (a link, or readable by others): ignored");
            return Ok(None);
        }
    }
    #[cfg(not(unix))]
    if !meta.is_file() {
        return Ok(None);
    }
    Ok(Some(tokio::fs::read(path).await?))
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

#[cfg(all(test, unix))]
mod private_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[tokio::test]
    async fn private_files_stay_private() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tls");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let f = dir.join("key.pem");
        write_private(&f, b"secret").await.unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700, "an existing dir tightened");
        assert_eq!(read_private(&f).await.unwrap().as_deref(), Some(&b"secret"[..]));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read_private(&f).await.unwrap(), None, "readable by others: not trusted");
        let link = dir.join("link.pem");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        assert_eq!(read_private(&link).await.unwrap(), None, "a link: not trusted");
        assert_eq!(read_private(&dir.join("missing")).await.unwrap(), None);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temporary file left behind");
    }
}
