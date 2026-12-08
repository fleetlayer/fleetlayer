//! Short authentication strings: Matrix's `m.sas.v1` (the Matrix specification's "Short Authentication String (SAS)
//! verification"), for enrolling a device on a chain by comparing a short code instead of trusting the plane between
//! the two devices (sc-9493, c3).
//!
//! Exactly the specification's construction, so the phone and Mac apps can use any implementation of it and the vectors
//! here check them (`tests/fixtures/sas-vectors.json`); the tests also check it bit for bit against vodozemac, the
//! Matrix project's own:
//!
//! - **Key agreement** `curve25519-hkdf-sha256`: an X25519 exchange, refused if the shared secret is all zeroes (a key
//!   of small order on the other side).
//! - **Commitment** (`hash: sha256`): the device that accepts commits to its public key before it sees the other's:
//!   unpadded base64 of SHA-256 over its public key (unpadded base64) followed by the canonical JSON of the start
//!   message. The other device checks it once the key arrives, so neither side can pick its key after seeing the
//!   other's to steer the code.
//! - **The code**: HKDF-SHA256 (no salt) over the shared secret, with the specification's info string, expanded to
//!   six bytes: three numbers from 1000 to 9191 (`decimal`), or seven indexes into the specification's 64 emoji
//!   (`emoji`).
//! - **MACs** `hkdf-hmac-sha256.v2`: a 32-byte key from HKDF-SHA256 over the shared secret with the MAC info string,
//!   then HMAC-SHA256 over the input, as unpadded base64; checked in constant time.

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// One side of a verification, before it has the other's key.
pub struct Sas {
    secret: StaticSecret,
    public: PublicKey,
}

impl Sas {
    /// A fresh key pair.
    pub fn new() -> Result<Sas, String> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(seed.as_mut()).map_err(|e| format!("no randomness for a SAS key: {e}"))?;
        Ok(Sas::from_secret(*seed))
    }

    /// From a fixed secret: for the vectors only.
    pub(crate) fn from_secret(secret: [u8; 32]) -> Sas {
        let secret = StaticSecret::from(secret);
        let public = PublicKey::from(&secret);
        Sas { secret, public }
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.public.to_bytes()
    }

    /// The public key as the messages carry it: unpadded base64.
    pub fn public_b64(&self) -> String {
        STANDARD_NO_PAD.encode(self.public.as_bytes())
    }

    /// Agree with the other side's public key (unpadded base64).
    pub fn agree(&self, theirs: &str) -> Result<Established, String> {
        let bytes = STANDARD_NO_PAD.decode(theirs).map_err(|_| "the other device's key isn't base64".to_string())?;
        let theirs: [u8; 32] = bytes.try_into().map_err(|_| "the other device's key isn't 32 bytes".to_string())?;
        let shared = self.secret.diffie_hellman(&PublicKey::from(theirs));
        if !shared.was_contributory() {
            return Err("the other device's key is one that makes no secret: refused".into());
        }
        Ok(Established { shared: Zeroizing::new(shared.to_bytes()) })
    }
}

/// Both sides' keys agreed: the code and the MACs. The shared secret is wiped when it's dropped.
pub struct Established {
    shared: Zeroizing<[u8; 32]>,
}

impl Established {
    fn expand(&self, info: &str, out: &mut [u8]) {
        Hkdf::<Sha256>::new(None, self.shared.as_ref()).expand(info.as_bytes(), out).expect("HKDF expands to 32 bytes");
    }

    /// The six bytes the code comes from, for `info` ([`sas_info`]).
    pub fn bytes(&self, info: &str) -> [u8; 6] {
        let mut out = [0u8; 6];
        self.expand(info, &mut out);
        out
    }

    pub fn decimals(&self, info: &str) -> [u16; 3] {
        decimals(&self.bytes(info))
    }

    pub fn emoji_indices(&self, info: &str) -> [u8; 7] {
        emoji_indices(&self.bytes(info))
    }

    fn mac_of(&self, input: &str, info: &str) -> Hmac<Sha256> {
        let mut key = Zeroizing::new([0u8; 32]);
        self.expand(info, key.as_mut());
        let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key.as_ref()).expect("HMAC takes any key length");
        m.update(input.as_bytes());
        m
    }

    /// `hkdf-hmac-sha256.v2` over `input` with `info` ([`mac_info`]), unpadded base64.
    pub fn mac(&self, input: &str, info: &str) -> String {
        STANDARD_NO_PAD.encode(self.mac_of(input, info).finalize().into_bytes())
    }

    /// Whether `mac` is the other side's MAC over `input`, compared in constant time.
    pub fn check_mac(&self, input: &str, info: &str, mac: &str) -> bool {
        STANDARD_NO_PAD.decode(mac).is_ok_and(|m| self.mac_of(input, info).verify_slice(&m).is_ok())
    }
}

/// Three numbers from 1000 to 9191, from the first five bytes: 13 bits each.
pub fn decimals(b: &[u8; 6]) -> [u16; 3] {
    let b: [u16; 5] = [b[0].into(), b[1].into(), b[2].into(), b[3].into(), b[4].into()];
    [
        ((b[0] << 5) | (b[1] >> 3)) + 1000,
        (((b[1] & 0x7) << 10) | (b[2] << 2) | (b[3] >> 6)) + 1000,
        (((b[3] & 0x3f) << 7) | (b[4] >> 1)) + 1000,
    ]
}

/// Seven indexes into the specification's 64 emoji: the first 42 bits, six at a time.
pub fn emoji_indices(b: &[u8; 6]) -> [u8; 7] {
    let n = b.iter().fold(0u64, |n, &x| (n << 8) | u64::from(x));
    std::array::from_fn(|i| u8::try_from((n >> (42 - 6 * i)) & 0x3f).expect("six bits"))
}

/// The commitment the accepting device sends: unpadded base64 of SHA-256 over its public key (unpadded base64) and the
/// start message's canonical JSON.
pub fn commitment(public_b64: &str, start_canonical_json: &str) -> String {
    let mut h = Sha256::new();
    h.update(public_b64.as_bytes());
    h.update(start_canonical_json.as_bytes());
    STANDARD_NO_PAD.encode(h.finalize())
}

/// Whether `commitment` is the one for `public_b64` and that start message, compared in constant time.
pub fn check_commitment(commitment_b64: &str, public_b64: &str, start_canonical_json: &str) -> bool {
    let want = commitment(public_b64, start_canonical_json);
    want.len() == commitment_b64.len()
        && want.bytes().zip(commitment_b64.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// One side of a verification, as the info strings name it: a user and a device, and for the code its public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Party<'a> {
    pub user: &'a str,
    pub device: &'a str,
    pub key: &'a str,
}

/// The code's info string for `curve25519-hkdf-sha256`: the device that sent the start message first.
pub fn sas_info(starter: &Party, other: &Party, transaction: &str) -> String {
    format!(
        "MATRIX_KEY_VERIFICATION_SAS|{}|{}|{}|{}|{}|{}|{transaction}",
        starter.user, starter.device, starter.key, other.user, other.device, other.key
    )
}

/// A MAC's info string: from the device sending it to the one receiving it, for `key_id` (or `KEY_IDS` for the list).
pub fn mac_info(sender: &Party, receiver: &Party, transaction: &str, key_id: &str) -> String {
    format!(
        "MATRIX_KEY_VERIFICATION_MAC{}{}{}{}{transaction}{key_id}",
        sender.user, sender.device, receiver.user, receiver.device
    )
}

#[cfg(test)]
#[path = "sas_tests.rs"]
mod tests;
