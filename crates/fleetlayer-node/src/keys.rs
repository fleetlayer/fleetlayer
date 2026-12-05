//! The node's own keys, made on first run and kept in `~/.config/fleetlayer/` (0600): an age X25519 identity
//! (`node-key`) and an age post-quantum one (`node-pq-key`, hybrid ML-KEM-768 + X25519). Their public halves go to the
//! control plane in `link/hello`; other nodes seal secrets to both, the post-quantum layer inside the X25519 one
//! (`crate::sync`, `docs/protocol.md` section 8), and only this node can open them. The private halves never leave
//! these files.

use std::io::Write;
use std::path::Path;
use std::str::FromStr;

use age::x25519::Identity;

/// Load the node's identity, or make one and save it.
pub fn load_or_create(path: &Path) -> anyhow::Result<Identity> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let line = text.lines().find(|l| l.starts_with("AGE-SECRET-KEY-")).unwrap_or_default();
            Identity::from_str(line.trim()).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            use std::os::unix::fs::OpenOptionsExt;
            #[allow(
                deprecated,
                reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: the node's own key, which the control plane pins"
            )]
            let id = Identity::generate();
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
            use age::secrecy::ExposeSecret;
            writeln!(f, "# fleetlayer node key (age X25519). Public: {}", id.to_public())?;
            writeln!(f, "{}", id.to_string().expose_secret())?;
            tracing::info!(public = %id.to_public(), "made this node's key");
            Ok(id)
        }
        Err(e) => Err(anyhow::anyhow!("reading {}: {e}", path.display())),
    }
}

/// Load the node's post-quantum identity, or make one and save it.
pub fn load_or_create_pq(path: &Path) -> anyhow::Result<age::pq::Identity> {
    match std::fs::read_to_string(path).map(zeroize::Zeroizing::new) {
        Ok(text) => {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path)?.permissions().mode();
            anyhow::ensure!(mode & 0o077 == 0, "{} can be read by others: chmod 600 it", path.display());
            let line = text.lines().find(|l| l.starts_with("AGE-SECRET-KEY-PQ-")).unwrap_or_default();
            age::pq::Identity::from_str(line.trim()).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            use std::os::unix::fs::OpenOptionsExt;
            let id = age::pq::Identity::generate();
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
            use age::secrecy::ExposeSecret;
            writeln!(f, "# fleetlayer node post-quantum key (age ML-KEM-768 + X25519)")?;
            writeln!(f, "{}", id.to_string().expose_secret())?;
            tracing::info!(fingerprint = %fingerprint(&id.to_public().to_string()), "made this node's post-quantum key");
            Ok(id)
        }
        Err(e) => Err(anyhow::anyhow!("reading {}: {e}", path.display())),
    }
}

/// A short fingerprint for showing a public key to a person: the first 16 hex characters of its SHA-256.
pub fn fingerprint(public: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(public.as_bytes()))[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_made_once_and_read_back() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("node-key");
        let a = load_or_create(&p).unwrap();
        let b = load_or_create(&p).unwrap();
        assert_eq!(a.to_public().to_string(), b.to_public().to_string());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(a.to_public().to_string().starts_with("age1"));
        assert_eq!(fingerprint("age1abc").len(), 16);
        let q = d.path().join("node-pq-key");
        let (x, y) = (load_or_create_pq(&q).unwrap(), load_or_create_pq(&q).unwrap());
        assert_eq!(x.to_public().to_string(), y.to_public().to_string());
        assert!(x.to_public().to_string().starts_with("age1pq1"));
        assert_eq!(std::fs::metadata(&q).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::set_permissions(&q, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_or_create_pq(&q).err().unwrap().to_string().contains("chmod 600"));
    }
}
