//! The secret the control plane's storage keys come from (`fleetlayer_plane::storage`): 32 random bytes in
//! `storage.key` in the signer's folder, made the first time a key is asked for. It never leaves this folder: the
//! control plane gets only the key for one purpose, derived from it.

use std::path::Path;

const FILE: &str = "storage.key";

/// The secret, made now if there's none yet. The caller holds the signer's folder lock.
pub fn secret(dir: &Path) -> anyhow::Result<[u8; 32]> {
    use std::os::unix::fs::MetadataExt;
    let path = dir.join(FILE);
    match std::fs::symlink_metadata(&path) {
        Ok(meta) => {
            anyhow::ensure!(meta.file_type().is_file(), "{} isn't a plain file: refused", path.display());
            anyhow::ensure!(meta.mode() & 0o077 == 0, "{} can be read by others: chmod 600 it", path.display());
            let bytes = std::fs::read(&path)?;
            bytes.try_into().map_err(|_| anyhow::anyhow!("{} isn't 32 bytes", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut s = [0u8; 32];
            ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut s)
                .map_err(|_| anyhow::anyhow!("no randomness"))?;
            // Whole or not at all: written beside it, then linked into place (a link never replaces a file), so a
            // crash can't leave a short one.
            let tmp = dir.join(format!("{FILE}.tmp.{}", std::process::id()));
            let _ = std::fs::remove_file(&tmp);
            super::write_private(&tmp, &s, true)?;
            let linked = std::fs::hard_link(&tmp, &path);
            let _ = std::fs::remove_file(&tmp);
            match linked {
                Ok(()) => Ok(s),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => secret(dir),
                Err(e) => Err(e.into()),
            }
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_secret_is_made_once_kept_private_and_never_followed_through_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let first = secret(d.path()).unwrap();
        assert_eq!(secret(d.path()).unwrap(), first, "the same secret from then on");
        let mode = std::fs::metadata(d.path().join(FILE)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::set_permissions(d.path().join(FILE), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(secret(d.path()).is_err(), "readable by others");
        let e = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(d.path().join(FILE), e.path().join(FILE)).unwrap();
        assert!(secret(e.path()).is_err(), "a link is refused");
    }
}
