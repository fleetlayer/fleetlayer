//! The link between two joined planes (federation stage 2, part 2): authenticated, then encrypted, in the SIGMA
//! pattern.
//!
//! 1. The dialler says hello with a nonce, an ephemeral X25519 key and an ephemeral ML-KEM-768 encapsulation key.
//! 2. The acceptor answers with its nonce, ephemeral X25519 key, an ML-KEM ciphertext to the dialler's key, and its
//!    public card.
//! 3. The dialler proves first: its card and a link proof over the transcript, naming the acceptor.
//! 4. The acceptor proves second, only once the dialler's proof checks out against a pinned key of an active peer, so
//!    a stranger who dials in never gets a signature.
//!
//! The transcript covers the protocol and suite, both plane IDs, both nonces, both ephemeral X25519 keys, the ML-KEM
//! encapsulation key and ciphertext, and both cards. Session keys come from HKDF-SHA256 over the X25519 secret and the
//! ML-KEM secret together, salted with the transcript, one per direction: recording a link and later breaking X25519
//! isn't enough to read it, ML-KEM has to fall too. There's no classical fallback: a hello without an ML-KEM key, or
//! another suite, is refused. Every later frame is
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
const INFO_D2A: &[u8] = b"fleetlayer-peer-link/2 dialler to acceptor";
const INFO_A2D: &[u8] = b"fleetlayer-peer-link/2 acceptor to dialler";

/// The link's protocol, said in the hello and bound into the transcript.
pub const PROTOCOL: &str = "fleetlayer-peer-link/2";
/// The one suite a link may use, said in the hello and bound into the transcript: no other is accepted.
pub const SUITE: &str = "x25519+mlkem768/hkdf-sha256/chacha20poly1305";
/// An ML-KEM-768 encapsulation key's length (FIPS 203).
pub const KEM_KEY_LEN: usize = 1184;
/// An ML-KEM-768 ciphertext's length (FIPS 203).
pub const KEM_CT_LEN: usize = 1088;

type Kem = ml_kem::MlKem768;

/// An ephemeral ML-KEM-768 decapsulation key for one link (the dialler's), wiped when dropped.
pub struct KemSecret(ml_kem::DecapsulationKey<Kem>);

impl KemSecret {
    pub fn generate() -> Result<KemSecret, String> {
        let mut seed = zeroize::Zeroizing::new([0u8; 64]);
        getrandom::fill(seed.as_mut()).map_err(|e| format!("no randomness: {e}"))?;
        Ok(KemSecret(ml_kem::DecapsulationKey::<Kem>::from_seed((*seed).into())))
    }

    /// The encapsulation key to send.
    pub fn public(&self) -> Vec<u8> {
        use ml_kem::KeyExport;
        self.0.encapsulation_key().to_bytes().to_vec()
    }

    /// The shared secret from the acceptor's ciphertext. ML-KEM rejects implicitly: a ciphertext that wasn't made for
    /// this key gives a secret the other end doesn't have, so the proofs or the first frame fail.
    pub fn decapsulate(&self, ct: &[u8]) -> Result<SecretKey, String> {
        use ml_kem::Decapsulate;
        let ct = ml_kem::Ciphertext::<Kem>::try_from(ct)
            .map_err(|_| format!("an ML-KEM ciphertext is {KEM_CT_LEN} bytes"))?;
        let mut k = self.0.decapsulate(&ct);
        let mut out = SecretKey::new([0u8; 32]);
        out.copy_from_slice(&k);
        zeroize::Zeroize::zeroize(k.as_mut_slice());
        Ok(out)
    }
}

/// The acceptor's half of the ML-KEM exchange: a ciphertext to the dialler's encapsulation key and the shared secret.
/// The key is checked as FIPS 203 §7.2 says (its length, and that every coefficient is below q) before it's used.
pub fn encapsulate(ek: &[u8]) -> Result<(Vec<u8>, SecretKey), String> {
    let key = ml_kem::Key::<ml_kem::EncapsulationKey<Kem>>::try_from(ek)
        .map_err(|_| format!("an ML-KEM encapsulation key is {KEM_KEY_LEN} bytes"))?;
    let ek = ml_kem::EncapsulationKey::<Kem>::new(&key)
        .map_err(|_| "the ML-KEM encapsulation key fails FIPS 203's check".to_string())?;
    let mut m = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::fill(m.as_mut()).map_err(|e| format!("no randomness: {e}"))?;
    let (ct, mut k) = ek.encapsulate_deterministic(&(*m).into());
    let mut out = SecretKey::new([0u8; 32]);
    out.copy_from_slice(&k);
    zeroize::Zeroize::zeroize(k.as_mut_slice());
    Ok((ct.to_vec(), out))
}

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
        let mut b = zeroize::Zeroizing::new([0u8; 32]);
        getrandom::fill(b.as_mut()).map_err(|e| format!("no randomness: {e}"))?;
        // StaticSecret wipes itself on drop (x25519-dalek's default `zeroize`); the seed copy is wiped here.
        Ok(Ephemeral(x25519_dalek::StaticSecret::from(*b)))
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

/// What one handshake said, in order: the protocol and suite, the dialler's and acceptor's plane IDs, nonces and
/// ephemeral X25519 keys, the dialler's ML-KEM encapsulation key and the acceptor's ciphertext, and both cards.
pub fn transcript(
    dialler: &str,
    acceptor: &str,
    dialler_nonce: &[u8; 32],
    acceptor_nonce: &[u8; 32],
    dialler_eph: &[u8; 32],
    acceptor_eph: &[u8; 32],
    kem_key: &[u8],
    kem_ct: &[u8],
    dialler_card: &Signed,
    acceptor_card: &Signed,
) -> [u8; 32] {
    h(&[
        PROTOCOL.as_bytes(),
        SUITE.as_bytes(),
        dialler.as_bytes(),
        acceptor.as_bytes(),
        dialler_nonce,
        acceptor_nonce,
        dialler_eph,
        acceptor_eph,
        kem_key,
        kem_ct,
        &card_bytes(dialler_card),
        &card_bytes(acceptor_card),
    ])
}

/// The transcript of a handshake that agreed the peer-link contract (docs/compatibility.md): the plain transcript with
/// the dialler's offer and the acceptor's answer (each as canonical JSON: keys sorted, no whitespace, UTF-8, no floats)
/// folded in under their own label, every part length-prefixed. A man in the middle who strips or changes either one
/// makes the two sides' transcripts differ, so the proofs fail; a handshake without a contract keeps the plain
/// transcript, unchanged.
pub fn bind_contract(transcript: &[u8; 32], offer: &Value, answer: &Value) -> [u8; 32] {
    h(&[b"fleetlayer-peer-link contract", transcript, canonical(offer).as_bytes(), canonical(answer).as_bytes()])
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

/// The two directions' keys, from the X25519 secret and the ML-KEM secret together, salted with the transcript, wiped
/// when dropped. The caller drops its ephemeral and decapsulation keys right after.
pub fn session_keys(x25519: &[u8; 32], mlkem: &[u8; 32], transcript: &[u8; 32]) -> (SecretKey, SecretKey) {
    session_keys_for((INFO_D2A, INFO_A2D), x25519, mlkem, transcript)
}

/// [`session_keys`] under another protocol's labels (dialler to acceptor, acceptor to dialler), so two protocols that
/// share the exchange never share keys (a browser view, [`crate::view`]).
pub fn session_keys_for(
    (d2a_info, a2d_info): (&[u8], &[u8]),
    x25519: &[u8; 32],
    mlkem: &[u8; 32],
    transcript: &[u8; 32],
) -> (SecretKey, SecretKey) {
    let mut ikm = zeroize::Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(x25519);
    ikm[32..].copy_from_slice(mlkem);
    let hk = hkdf::Hkdf::<Sha256>::new(Some(transcript), ikm.as_ref());
    let (mut d2a, mut a2d) = (SecretKey::new([0u8; 32]), SecretKey::new([0u8; 32]));
    hk.expand(d2a_info, d2a.as_mut()).expect("32 bytes is a valid HKDF length");
    hk.expand(a2d_info, a2d.as_mut()).expect("32 bytes is a valid HKDF length");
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
            recovery: None,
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
        let kem = KemSecret::generate().unwrap();
        let ek = kem.public();
        assert_eq!(ek.len(), KEM_KEY_LEN);
        let (ct, ka) = encapsulate(&ek).unwrap();
        assert_eq!(ct.len(), KEM_CT_LEN);
        let kd = kem.decapsulate(&ct).unwrap();
        assert_eq!(kd, ka, "both ends get the ML-KEM secret");
        let (nd, na) = ([1u8; 32], [2u8; 32]);
        let t = transcript(&card_d.id, &card_a.id, &nd, &na, &ed.public(), &ea.public(), &ek, &ct, &cd, &ca);
        let (sd, sa) = (ed.agree(&ea.public()).unwrap(), ea.agree(&ed.public()).unwrap());
        assert_eq!(sd, sa);
        let (d2a, a2d) = session_keys(&sd, &kd, &t);
        assert_ne!(d2a, a2d);
        assert_eq!(session_keys(&sa, &ka, &t).0, d2a, "the acceptor derives the same keys");
        // Another transcript gives other keys.
        let t2 = transcript(&card_d.id, &card_a.id, &nd, &[3u8; 32], &ed.public(), &ea.public(), &ek, &ct, &cd, &ca);
        assert_ne!(session_keys(&sd, &kd, &t2).0, d2a);
        // Knowing the X25519 secret alone (a recorded link, X25519 broken later) doesn't give the keys.
        assert_ne!(session_keys(&sd, &[0u8; 32], &t).0, d2a);
        // Another ciphertext is another transcript, and another secret on the dialler's side (implicit rejection).
        let (ct2, _) = encapsulate(&ek).unwrap();
        // A contract folded in changes it, and so does a different offer or answer.
        let offer = json!({"name": "peer-link", "versions": [2, 2], "capabilities": []});
        let answer = json!({"name": "peer-link", "version": 2, "capabilities": []});
        let bound = bind_contract(&t, &offer, &answer);
        assert_ne!(bound, t);
        assert_eq!(bound, bind_contract(&t, &offer, &answer));
        assert_ne!(
            bound,
            bind_contract(&t, &json!({"name": "peer-link", "versions": [1, 2], "capabilities": []}), &answer)
        );
        let t3 = transcript(&card_d.id, &card_a.id, &nd, &na, &ed.public(), &ea.public(), &ek, &ct2, &cd, &ca);
        assert_ne!(t3, t);
        let mut bad_ct = ct.clone();
        bad_ct[0] ^= 1;
        assert_ne!(kem.decapsulate(&bad_ct).unwrap(), ka);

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

    /// The ML-KEM half refuses what FIPS 203 does: an encapsulation key of the wrong length, one with a coefficient
    /// that isn't below q (the modulus check), and a ciphertext of the wrong length.
    #[test]
    fn an_ml_kem_key_or_ciphertext_that_isnt_valid_is_refused() {
        let ek = KemSecret::generate().unwrap().public();
        assert!(encapsulate(&ek[..KEM_KEY_LEN - 1]).is_err(), "short");
        let mut too_long = ek.clone();
        too_long.push(0);
        assert!(encapsulate(&too_long).is_err(), "long");
        // The first coefficient set to 0xFFF (12 bits, above q = 3329): fails the modulus check.
        let mut bad = ek.clone();
        bad[0] = 0xFF;
        bad[1] |= 0x0F;
        assert!(encapsulate(&bad).unwrap_err().contains("FIPS 203"));
        assert!(KemSecret::generate().unwrap().decapsulate(&[0u8; KEM_CT_LEN - 1]).is_err());
        assert_ne!(PROTOCOL, "fleetlayer-peer-link/1", "the hybrid link is a new protocol");
    }
}

#[cfg(test)]
mod golden {
    //! A link's frames seal to the same bytes across crypto crate upgrades (sc-9724; made with chacha20poly1305 0.10).
    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn frames_seal_and_open_the_same() {
        let (one, two) = (
            "f876df95f6fa3b2a10c22e445b0245dc90a2c2fd8b0951c38f",
            "9a410482a54ee202c3455e3f1cb2d3f14156fcc3afd061047d",
        );
        let mut s = super::Sealer::new(&[9; 32]);
        assert_eq!(s.seal(b"frame one").unwrap(), unhex(one));
        assert_eq!(s.seal(b"frame two").unwrap(), unhex(two));
        let mut o = super::Opener::new(&[9; 32]);
        assert_eq!(o.open(&unhex(one)).unwrap(), b"frame one");
        assert_eq!(o.open(&unhex(two)).unwrap(), b"frame two");
    }
}
