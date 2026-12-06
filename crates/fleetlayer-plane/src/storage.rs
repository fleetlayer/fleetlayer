//! Data a control plane keeps sealed at rest, under a key from its plane signer (sc-9507): the push handles of its
//! people's phones.
//!
//! The signer keeps one random 32-byte secret in its state folder, never replicated and never sent. For each
//! [purpose](PURPOSES) it derives a key of its own ([`derive`]) and gives it to the control plane over its link
//! (`link/plane_storage_key`), which keeps it in memory only. A copy of the control plane's database (its replica in
//! a bucket, a backup, a snapshot of its volume) then holds the handles only sealed. Losing the signer's folder loses
//! the key: the control plane clears what it can no longer open, and each phone registers again.
//!
//! On its way, the key is sealed to an X25519 key the control plane makes for that one request ([`wrap`],
//! [`unwrap`]): someone who records the link (inside a hosted cell, the cell's own network) doesn't get it.
//!
//! What it doesn't cover: a copy of the signer's folder together with the database (a backup tool that copies both
//! volumes) holds the key beside the handles; and the key isn't rotated (removing `storage.key` replaces it, and every
//! phone then turns push on again).
//!
//! A sealed value is `s1.` and base64url of a random 12-byte nonce and the ChaCha20-Poly1305 ciphertext, bound to
//! what the caller names (a row's tenant and ID), so a sealed value moved to another row doesn't open.

use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use sha2::Sha256;

use crate::B64;

/// The push handles of people's phones (`devices.push_handle`).
pub const PUSH_HANDLES: &str = "push-handles";
/// The purposes a signer derives a key for: no other.
pub const PURPOSES: &[&str] = &[PUSH_HANDLES];

const INFO: &str = "fleetlayer-plane-storage/1 ";
const WRAP_INFO: &[u8] = b"fleetlayer-plane-storage/1 wrap";
const WRAP_CONTEXT: &str = "fleetlayer-plane-storage/1 key in transit";
const PREFIX: &str = "s1.";

/// The key for `purpose`, from the signer's secret. None for a purpose not in [`PURPOSES`].
pub fn derive(secret: &[u8; 32], purpose: &str) -> Option<[u8; 32]> {
    if !PURPOSES.contains(&purpose) {
        return None;
    }
    let mut key = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(None, secret)
        .expand(format!("{INFO}{purpose}").as_bytes(), &mut key)
        .expect("32 bytes is a valid HKDF length");
    Some(key)
}

/// Whether a stored value is sealed (else it was stored before its plane had a key, in clear).
pub fn is_sealed(value: &str) -> bool {
    value.starts_with(PREFIX)
}

/// `plaintext` sealed under `key`, bound to `context`.
pub fn seal(key: &[u8; 32], context: &str, plaintext: &[u8]) -> Result<String, String> {
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).map_err(|e| format!("no randomness: {e}"))?;
    let ct = ChaCha20Poly1305::new(key.into())
        .encrypt(&Nonce::from(nonce), Payload { msg: plaintext, aad: context.as_bytes() })
        .map_err(|_| "sealing failed".to_string())?;
    Ok(format!("{PREFIX}{}", B64.encode([nonce.as_slice(), &ct].concat())))
}

/// What [`seal`] sealed under `key` for `context`; None if it isn't sealed, is damaged, or was sealed under another key
/// or for another context.
pub fn open(key: &[u8; 32], context: &str, sealed: &str) -> Option<Vec<u8>> {
    let raw = B64.decode(sealed.strip_prefix(PREFIX)?).ok()?;
    if raw.len() < 12 + 16 {
        return None;
    }
    let (nonce, ct) = raw.split_at(12);
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    ChaCha20Poly1305::new(key.into()).decrypt(&Nonce::from(nonce), Payload { msg: ct, aad: context.as_bytes() }).ok()
}

/// `key` sealed to `to` (the asker's X25519 public key, for this request only): (the sender's public key, the sealed
/// key), both base64url.
pub fn wrap(key: &[u8; 32], to: &[u8; 32]) -> Result<(String, String), String> {
    let mine = crate::link::Ephemeral::generate()?;
    let shared = mine.agree(to)?;
    let wk = wrap_key(&shared, &mine.public(), to);
    Ok((B64.encode(mine.public()), seal(&wk, WRAP_CONTEXT, key)?))
}

/// An asker's X25519 public key (base64url, 32 bytes) for [`wrap`]: any 32 bytes are one (never read as an Ed25519
/// key, which most of them aren't); a low-order one is refused when agreeing.
pub fn x25519_from_b64(s: &str) -> Result<[u8; 32], String> {
    B64.decode(s)
        .map_err(|e| format!("not base64url: {e}"))?
        .try_into()
        .map_err(|_| "an X25519 public key is 32 bytes".to_string())
}

/// What [`wrap`] sealed to `mine`, from the sender's public key `from` (base64url); None if it doesn't open.
pub fn unwrap(mine: &crate::link::Ephemeral, from: &str, sealed: &str) -> Option<[u8; 32]> {
    let from: [u8; 32] = B64.decode(from).ok()?.try_into().ok()?;
    let shared = mine.agree(&from).ok()?;
    let wk = wrap_key(&shared, &from, &mine.public());
    zeroize::Zeroizing::new(open(&wk, WRAP_CONTEXT, sealed)?).as_slice().try_into().ok()
}

fn wrap_key(shared: &[u8; 32], from: &[u8; 32], to: &[u8; 32]) -> zeroize::Zeroizing<[u8; 32]> {
    let mut k = zeroize::Zeroizing::new([0u8; 32]);
    hkdf::Hkdf::<Sha256>::new(Some(&[from.as_slice(), to].concat()), shared)
        .expand(WRAP_INFO, k.as_mut())
        .expect("32 bytes is a valid HKDF length");
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_value_opens_only_under_its_key_and_for_its_row() {
        let key = derive(&[7; 32], PUSH_HANDLES).unwrap();
        assert_ne!(key, derive(&[8; 32], PUSH_HANDLES).unwrap(), "another secret, another key");
        assert!(derive(&[7; 32], "anything-else").is_none(), "only the purposes it knows");
        let s = seal(&key, "default/d1", b"ph_abc").unwrap();
        assert!(is_sealed(&s) && !s.contains("ph_abc"));
        assert_ne!(s, seal(&key, "default/d1", b"ph_abc").unwrap(), "a fresh nonce each time");
        assert_eq!(open(&key, "default/d1", &s).as_deref(), Some(b"ph_abc".as_slice()));
        assert!(open(&key, "default/d2", &s).is_none(), "moved to another row");
        assert!(open(&derive(&[8; 32], PUSH_HANDLES).unwrap(), "default/d1", &s).is_none(), "another key");
        assert!(open(&key, "default/d1", "ph_abc").is_none(), "not sealed");
        let mut raw = B64.decode(&s[3..]).unwrap();
        raw[20] ^= 1;
        assert!(open(&key, "default/d1", &format!("s1.{}", B64.encode(&raw))).is_none(), "changed");
        assert!(open(&key, "default/d1", "s1.AAAA").is_none(), "too short");
    }

    #[test]
    fn a_key_in_transit_opens_only_for_the_one_who_asked() {
        let key = derive(&[7; 32], PUSH_HANDLES).unwrap();
        let asker = crate::link::Ephemeral::generate().unwrap();
        let (from, sealed) = wrap(&key, &asker.public()).unwrap();
        assert_eq!(unwrap(&asker, &from, &sealed), Some(key));
        let other = crate::link::Ephemeral::generate().unwrap();
        assert!(unwrap(&other, &from, &sealed).is_none(), "someone else's request");
        assert!(wrap(&key, &[0; 32]).is_err(), "a low-order key");
    }

    #[test]
    fn the_push_handles_key_is_pinned() {
        // The signer and every control plane must derive the same key from the same secret, release after release.
        let key = derive(&[0; 32], PUSH_HANDLES).unwrap();
        let expected = "572a5a303ea50ea23eec4eaad915c8a14410112a213c91b9c04a5307eddd0459";
        assert_eq!(key.iter().map(|b| format!("{b:02x}")).collect::<String>(), expected);
    }
}
