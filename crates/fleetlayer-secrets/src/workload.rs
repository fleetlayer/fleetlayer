//! Workload identity: what a node signs to ask the sign-in service for a short-lived token about itself (a JWT that
//! OpenBao's, or a cloud's, JWT login trusts), so no long-lived token for those sits on the machine.
//!
//! The node keeps its own Ed25519 key ([`NodeKey`], `node-sign-key`, mode 0600). The sign-in service pins its public
//! key once a person confirms it there with their passkey, seeing the node's name and the key's
//! [`fingerprint`]; from then on, every request is a [`Request`] signed with that key, fresh for a minute and never
//! reused (its nonce). The control plane never carries the key or the request, so a compromised control plane
//! can't make one.

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What every signed request starts with, so a signature for anything else can't pass for one.
const DOMAIN: &str = "fleetlayer workload request v1\n";
/// A request older or newer than this is refused.
pub const FRESH_SECS: i64 = 60;

/// What a node asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// `enrol` (pin this key for this node, once a person confirms) or `token`.
    pub purpose: String,
    /// The node's name.
    pub node: String,
    /// The key's fingerprint ([`fingerprint`]): which pinned key to check it with.
    pub kid: String,
    /// The audience of the token asked for (`openbao-workload`); empty for an enrolment.
    #[serde(default)]
    pub aud: String,
    /// Unix seconds.
    pub iat: i64,
    /// Random, never reused.
    pub nonce: String,
    /// For an enrolment: the public key itself (base64url, 32 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
}

/// A node's workload key.
pub struct NodeKey(SigningKey);

impl NodeKey {
    /// The key kept at `path` (its 32-byte seed in base64, mode 0600), made only when there's no file at all; a file
    /// that's there but isn't a key is an error, never replaced (the sign-in service would refuse the new key until a
    /// person confirms it again).
    pub fn load_or_create(path: &Path) -> Result<NodeKey, String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let std64 = base64::engine::general_purpose::STANDARD;
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let seed: [u8; 32] = std64
                    .decode(text.trim())
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .ok_or_else(|| format!("{} isn't a node signing key", path.display()))?;
                return Ok(NodeKey(SigningKey::from_bytes(&seed)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("reading the node signing key {}: {e}", path.display())),
        }
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("making a node signing key: {e}"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("keeping the node signing key at {}: {e}", path.display()))?;
        f.write_all(std64.encode(seed).as_bytes())
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("keeping the node signing key at {}: {e}", path.display()))?;
        Ok(NodeKey(SigningKey::from_bytes(&seed)))
    }

    #[cfg(test)]
    pub fn from_seed(seed: [u8; 32]) -> NodeKey {
        NodeKey(SigningKey::from_bytes(&seed))
    }

    /// The public key, base64url.
    pub fn public(&self) -> String {
        B64.encode(self.0.verifying_key().to_bytes())
    }

    pub fn fingerprint(&self) -> String {
        fingerprint(&self.0.verifying_key().to_bytes())
    }

    /// The request, encoded, and its signature: what goes in the form (`request`, `signature`).
    pub fn sign(&self, req: &Request) -> (String, String) {
        let body = B64.encode(serde_json::to_vec(req).unwrap_or_default());
        let sig = self.0.sign(format!("{DOMAIN}{body}").as_bytes());
        (body, B64.encode(sig.to_bytes()))
    }
}

/// A key's fingerprint as people compare it: `SHA256:` and the first 16 bytes of its digest in hex, in groups of four.
pub fn fingerprint(public: &[u8; 32]) -> String {
    let d = Sha256::digest(public);
    let hex: Vec<String> = d[..16].chunks(2).map(|c| format!("{:02x}{:02x}", c[0], c[1])).collect();
    format!("SHA256:{}", hex.join(":"))
}

/// The public key a request names (an enrolment carries it), decoded.
pub fn public_key(b64: &str) -> Result<[u8; 32], String> {
    B64.decode(b64).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| "not an Ed25519 public key".to_string())
}

/// Read a request without checking it (to find which key to check it with).
pub fn read(body: &str) -> Result<Request, String> {
    let bytes = B64.decode(body).map_err(|_| "the request isn't base64url".to_string())?;
    if bytes.len() > 4096 {
        return Err("the request is too long".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("the request isn't readable: {e}"))
}

/// Check a request's signature with `public` and that it's fresh at `now` (Unix seconds). The nonce is the caller's to
/// remember.
pub fn verify(body: &str, signature: &str, public: &[u8; 32], now: i64) -> Result<Request, String> {
    let req = read(body)?;
    let vk = VerifyingKey::from_bytes(public).map_err(|_| "not a valid Ed25519 key".to_string())?;
    let sig: [u8; 64] = B64
        .decode(signature)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| "the signature isn't readable".to_string())?;
    vk.verify_strict(format!("{DOMAIN}{body}").as_bytes(), &Signature::from_bytes(&sig))
        .map_err(|_| "the signature doesn't match the node's key".to_string())?;
    if (now - req.iat).abs() > FRESH_SECS {
        return Err(format!("the request is from {} s away from now: check the node's clock", now - req.iat));
    }
    if req.nonce.len() < 16 || req.nonce.len() > 64 {
        return Err("the nonce is 16 to 64 characters".into());
    }
    Ok(req)
}

/// A random nonce for a request.
pub fn nonce() -> String {
    let mut b = [0u8; 18];
    let _ = getrandom::fill(&mut b);
    B64.encode(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(iat: i64) -> Request {
        Request {
            purpose: "token".into(),
            node: "agents".into(),
            kid: "k".into(),
            aud: "openbao-workload".into(),
            iat,
            nonce: "0123456789abcdef0".into(),
            public_key: None,
        }
    }

    #[test]
    fn a_signed_request_verifies_only_with_its_key_and_while_fresh() {
        let k = NodeKey::from_seed([7; 32]);
        let other = NodeKey::from_seed([8; 32]);
        let (body, sig) = k.sign(&req(1_000));
        let public = public_key(&k.public()).unwrap();
        assert_eq!(verify(&body, &sig, &public, 1_030).unwrap(), req(1_000));
        assert!(
            verify(&body, &sig, &public_key(&other.public()).unwrap(), 1_000).unwrap_err().contains("doesn't match")
        );
        assert!(verify(&body, &sig, &public, 1_000 + FRESH_SECS + 1).unwrap_err().contains("clock"));
        // Changing the request breaks the signature.
        let mut changed = req(1_000);
        changed.aud = "aws".into();
        let (body2, _) = k.sign(&changed);
        assert!(verify(&body2, &sig, &public, 1_000).is_err());
        assert!(k.fingerprint().starts_with("SHA256:") && k.fingerprint().len() == 7 + 39);
    }

    #[test]
    fn the_key_file_is_made_once_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("node-sign-key");
        let a = NodeKey::load_or_create(&p).unwrap();
        let b = NodeKey::load_or_create(&p).unwrap();
        assert_eq!(a.public(), b.public());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::write(&p, "nonsense").unwrap();
        assert!(NodeKey::load_or_create(&p).is_err());
    }
}
