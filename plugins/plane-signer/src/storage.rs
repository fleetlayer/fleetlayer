//! The secret the control plane's storage keys come from (`fleetlayer_plane::storage`): 32 random bytes in
//! `storage.key` in the signer's folder, made the first time a key is asked for. It never leaves this folder: the
//! control plane gets only the key for one purpose, derived from it.

use std::path::Path;

use fleetlayer_plane as plane;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

const FILE: &str = "storage.key";

/// The answer to `_fleetlayer.dev/plane/storage_key`: the key for `purpose`, sealed to the asker's X25519 key `to`.
/// Only once the plane is set up (its keys made), like its card: a signer still waiting for its owner has no folder of
/// its own yet, and nothing is stored sealed before the owner's devices exist. The caller holds the folder lock.
pub fn answer(dir: &Path, purpose: &str, to: &str) -> Result<Value, RpcError> {
    let to = plane::storage::x25519_from_b64(to).map_err(RpcError::invalid_params)?;
    if !plane::storage::PURPOSES.contains(&purpose) {
        return Err(RpcError::refused(format!("no storage key for {purpose:?}")));
    }
    if !super::keys_path(dir).exists() {
        return Err(RpcError::refused("waiting for its owner: the control plane has no keys yet"));
    }
    let secret =
        zeroize::Zeroizing::new(secret(dir).map_err(|e| RpcError::internal(format!("the storage secret: {e}")))?);
    let key = zeroize::Zeroizing::new(plane::storage::derive(&secret, purpose).expect("a known purpose"));
    let (from, sealed) = plane::storage::wrap(&key, &to).map_err(RpcError::invalid_params)?;
    super::log(dir, json!({"event": "storage_key", "purpose": purpose}));
    Ok(json!({"from": from, "key": sealed}))
}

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
    fn any_askers_key_gets_the_same_key_once_the_plane_is_set_up() {
        use base64::Engine as _;
        let d = tempfile::tempdir().unwrap();
        let mine = plane::link::Ephemeral::generate().unwrap();
        let to = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mine.public());
        let e = answer(d.path(), plane::storage::PUSH_HANDLES, &to).unwrap_err();
        assert!(e.message.contains("waiting for its owner"), "{}", e.message);
        assert!(!d.path().join(FILE).exists(), "no secret before the control plane is set up");
        std::fs::write(super::super::keys_path(d.path()), "{}").unwrap();
        let mut keys = std::collections::HashSet::new();
        // Random X25519 keys, most of which aren't Ed25519 points: every one must be taken.
        for _ in 0..64 {
            let mine = plane::link::Ephemeral::generate().unwrap();
            let to = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mine.public());
            let v = answer(d.path(), plane::storage::PUSH_HANDLES, &to).unwrap();
            let key = plane::storage::unwrap(&mine, v["from"].as_str().unwrap(), v["key"].as_str().unwrap());
            keys.insert(key.expect("it opens"));
        }
        assert_eq!(keys.len(), 1, "the same key every time");
        assert!(answer(d.path(), "other", &to).is_err(), "only known purposes");
        assert!(answer(d.path(), plane::storage::PUSH_HANDLES, "c2hvcnQ").is_err(), "32 bytes only");
    }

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
