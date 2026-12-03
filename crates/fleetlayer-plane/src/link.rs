//! The link between two joined planes (federation stage 2, part 2): authenticated, then encrypted, in the SIGMA
//! pattern.
//!
//! 1. The dialler says hello with a nonce and an ephemeral X25519 key.
//! 2. The acceptor answers with its nonce, ephemeral key and public card.
//! 3. The dialler proves first: its card and a link proof over the transcript, naming the acceptor.
//! 4. The acceptor proves second, only once the dialler's proof checks out against a pinned key of an active peer, so
//!    a stranger who dials in never gets a signature.
//!
//! The transcript covers both plane IDs, both nonces, both ephemeral keys and both cards. Session keys come from
//! HKDF-SHA256 over the X25519 secret, salted with the transcript, one per direction. Every later frame is
//! ChaCha20-Poly1305 with its counter as the nonce: a frame replayed, reordered or forged doesn't open, and the link
//! closes.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Card, Signed, b64, canonical, verify};

pub const DOMAIN_PROOF: &str = "fleetlayer-peer-proof/1";
const DOMAIN_TRANSCRIPT: &str = "fleetlayer-peer-proof/1 transcript";
const INFO_D2A: &[u8] = b"fleetlayer-peer-link/1 dialler to acceptor";
const INFO_A2D: &[u8] = b"fleetlayer-peer-link/1 acceptor to dialler";

/// Which end of a link a proof is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Dialler,
    Acceptor,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Dialler => "dialler",
            Role::Acceptor => "acceptor",
        }
    }
}

/// An ephemeral X25519 key for one link.
pub struct Ephemeral(x25519_dalek::StaticSecret);

impl Ephemeral {
    pub fn generate() -> Result<Ephemeral, String> {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| format!("no randomness: {e}"))?;
        Ok(Ephemeral(x25519_dalek::StaticSecret::from(b)))
    }

    pub fn public(&self) -> [u8; 32] {
        x25519_dalek::PublicKey::from(&self.0).to_bytes()
    }

    /// The shared secret with the other end's ephemeral key, refused when it isn't contributory (a low-order key
    /// would make it a value an attacker knows).
    pub fn agree(&self, theirs: &[u8; 32]) -> Result<SecretKey, String> {
        let s = self.0.diffie_hellman(&x25519_dalek::PublicKey::from(*theirs));
        if !s.was_contributory() {
            return Err("the other end's ephemeral key is a low-order point".into());
        }
        Ok(SecretKey::new(s.to_bytes()))
    }
}

fn h(parts: &[&[u8]]) -> [u8; 32] {
    let mut d = Sha256::new();
    d.update(DOMAIN_TRANSCRIPT.as_bytes());
    d.update([0u8]);
    for p in parts {
        d.update((p.len() as u64).to_be_bytes());
        d.update(p);
    }
    d.finalize().into()
}

fn card_bytes(card: &Signed) -> Vec<u8> {
    canonical(&serde_json::to_value(card).unwrap_or_default()).into_bytes()
}

/// What one handshake said, in order: the dialler's and acceptor's plane IDs, nonces, ephemeral keys and cards.
#[allow(clippy::too_many_arguments)]
pub fn transcript(
    dialler: &str,
    acceptor: &str,
    dialler_nonce: &[u8; 32],
    acceptor_nonce: &[u8; 32],
    dialler_eph: &[u8; 32],
    acceptor_eph: &[u8; 32],
    dialler_card: &Signed,
    acceptor_card: &Signed,
) -> [u8; 32] {
    h(&[
        dialler.as_bytes(),
        acceptor.as_bytes(),
        dialler_nonce,
        acceptor_nonce,
        dialler_eph,
        acceptor_eph,
        &card_bytes(dialler_card),
        &card_bytes(acceptor_card),
    ])
}

/// What a link proof signs. Unknown fields are refused when it's checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkProof {
    pub plane: String,
    pub peer: String,
    pub role: Role,
    pub transcript: String,
}

pub fn proof_payload(plane: &str, peer: &str, role: Role, transcript: &[u8; 32]) -> Value {
    json!({"plane": plane, "peer": peer, "role": role, "transcript": b64(transcript)})
}

/// Check the other end's link proof: signed by a key of its card that's live now, for exactly this link (its plane,
/// ours, its role, this transcript). The caller has already checked that the card's history extends the one pinned
/// for this peer.
pub fn check_proof(
    card: &Card,
    proof: &Signed,
    us: &str,
    role: Role,
    transcript: &[u8; 32],
    now: i64,
) -> Result<String, String> {
    verify(DOMAIN_PROOF, proof, &crate::join::live_key(card, &proof.kid, now)?)?;
    let p: LinkProof = serde_json::from_value(proof.payload.clone()).map_err(|e| format!("not a link proof: {e}"))?;
    if p.plane != card.id || p.peer != us || p.role != role || p.transcript != b64(transcript) {
        return Err("the link proof is for another link".into());
    }
    Ok(proof.kid.clone())
}

/// A key wiped from memory when dropped.
pub type SecretKey = zeroize::Zeroizing<[u8; 32]>;

/// The two directions' keys, from the X25519 secret and the transcript, wiped when dropped.
pub fn session_keys(shared: &[u8; 32], transcript: &[u8; 32]) -> (SecretKey, SecretKey) {
    let hk = hkdf::Hkdf::<Sha256>::new(Some(transcript), shared);
    let (mut d2a, mut a2d) = (SecretKey::new([0u8; 32]), SecretKey::new([0u8; 32]));
    hk.expand(INFO_D2A, d2a.as_mut()).expect("32 bytes is a valid HKDF length");
    hk.expand(INFO_A2D, a2d.as_mut()).expect("32 bytes is a valid HKDF length");
    (d2a, a2d)
}

fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::from(n)
}

/// One direction of a link: seals frames in order.
pub struct Sealer {
    aead: ChaCha20Poly1305,
    next: u64,
}

impl Sealer {
    pub fn new(key: &[u8; 32]) -> Sealer {
        Sealer { aead: ChaCha20Poly1305::new(key.into()), next: 0 }
    }

    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>, String> {
        let n = self.next;
        self.next = n.checked_add(1).ok_or("the link has sent all the frames it can: link again")?;
        self.aead.encrypt(&nonce(n), plain).map_err(|_| "sealing a frame failed".to_string())
    }
}

/// The other direction: opens frames only in the order they were sealed.
pub struct Opener {
    aead: ChaCha20Poly1305,
    next: u64,
}

impl Opener {
    pub fn new(key: &[u8; 32]) -> Opener {
        Opener { aead: ChaCha20Poly1305::new(key.into()), next: 0 }
    }

    /// The next frame's plaintext. Any failure (replayed, reordered, forged, cut) means the link must close.
    pub fn open(&mut self, sealed: &[u8]) -> Result<Vec<u8>, String> {
        let plain = self
            .aead
            .decrypt(&nonce(self.next), sealed)
            .map_err(|_| "a frame that doesn't open: replayed, out of order or forged".to_string())?;
        self.next = self.next.checked_add(1).ok_or("the link has had all the frames it can: link again")?;
        Ok(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DOMAIN_CARD, Key};

    fn card_of(g: &Key, r: &Key, now: i64) -> Signed {
        let rh = crate::recovery_hash_b64(&r.public());
        let rh_raw = crate::unb64(&rh).unwrap();
        let c = Card {
            v: 1,
            id: crate::plane_id(&g.public(), &r.public()),
            genesis: crate::public_b64(&g.public()),
            recovery_hash: rh,
            history: vec![],
            keys: crate::replay(&g.public(), &rh_raw, &[], now).unwrap(),
            issued: now,
            expires: now + crate::CARD_LIFE_SECS,
        };
        g.sign(DOMAIN_CARD, &serde_json::to_value(c).unwrap())
    }

    /// Both ends get the same keys from the exchange, frames open only in order and only once, and proofs bind the
    /// link: another transcript, role or peer is refused.
    #[test]
    fn a_handshake_gives_both_ends_the_same_keys_and_binds_the_proofs() {
        let now = 1_800_000_000;
        let (gd, rd, ga, ra) =
            (Key::generate().unwrap(), Key::generate().unwrap(), Key::generate().unwrap(), Key::generate().unwrap());
        let (cd, ca) = (card_of(&gd, &rd, now), card_of(&ga, &ra, now));
        let (card_d, card_a) = (crate::check_card(&cd, now).unwrap(), crate::check_card(&ca, now).unwrap());
        let (ed, ea) = (Ephemeral::generate().unwrap(), Ephemeral::generate().unwrap());
        let (nd, na) = ([1u8; 32], [2u8; 32]);
        let t = transcript(&card_d.id, &card_a.id, &nd, &na, &ed.public(), &ea.public(), &cd, &ca);
        let (sd, sa) = (ed.agree(&ea.public()).unwrap(), ea.agree(&ed.public()).unwrap());
        assert_eq!(sd, sa);
        let (d2a, a2d) = session_keys(&sd, &t);
        assert_ne!(d2a, a2d);
        // Another transcript gives other keys.
        let t2 = transcript(&card_d.id, &card_a.id, &nd, &[3u8; 32], &ed.public(), &ea.public(), &cd, &ca);
        assert_ne!(session_keys(&sd, &t2).0, d2a);

        let mut tx = Sealer::new(&d2a);
        let mut rx = Opener::new(&d2a);
        let (f0, f1, f2) = (tx.seal(b"one").unwrap(), tx.seal(b"two").unwrap(), tx.seal(b"three").unwrap());
        assert_eq!(rx.open(&f0).unwrap(), b"one");
        assert!(rx.open(&f0).is_err(), "replayed");
        assert!(rx.open(&f2).is_err(), "out of order");
        let mut forged = f1.clone();
        forged[0] ^= 1;
        assert!(rx.open(&forged).is_err(), "forged");
        assert_eq!(rx.open(&f1).unwrap(), b"two");
        assert!(Opener::new(&a2d).open(&f0).is_err(), "the other direction's key");

        let p = gd.sign(DOMAIN_PROOF, &proof_payload(&card_d.id, &card_a.id, Role::Dialler, &t));
        assert_eq!(check_proof(&card_d, &p, &card_a.id, Role::Dialler, &t, now).unwrap(), gd.kid());
        assert!(check_proof(&card_d, &p, &card_a.id, Role::Acceptor, &t, now).is_err());
        assert!(check_proof(&card_d, &p, &card_a.id, Role::Dialler, &t2, now).is_err());
        assert!(check_proof(&card_d, &p, &card_d.id, Role::Dialler, &t, now).is_err());
        // A join proof's signature isn't a link proof (another domain).
        let j = gd.sign(crate::join::DOMAIN_JOIN, &proof_payload(&card_d.id, &card_a.id, Role::Dialler, &t));
        assert!(check_proof(&card_d, &j, &card_a.id, Role::Dialler, &t, now).is_err());
        // A low-order ephemeral key is refused.
        assert!(ed.agree(&[0u8; 32]).is_err());
    }
}
