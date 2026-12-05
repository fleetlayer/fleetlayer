use crate::model::clock::{TimeGetter, timestamp};
use crate::model::crypto::*;
use crate::model::secret_filename::HmacSha256;
use hmac::{KeyInit, Mac};
use libsecp256k1::{Message, PublicKey, SecretKey, SharedSecret, Signature};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::convert::TryInto;

use super::errors::{LbErrKind, LbResult, SignError, Unexpected};

pub fn generate_key() -> SecretKey {
    secret_key_from(|bytes| getrandom::fill(bytes).expect("the OS has no randomness"))
}

/// What libsecp256k1's `SecretKey::random` does (32 bytes until they're a valid key), over any source of bytes: its
/// own takes a rand 0.8 generator (sc-9724).
pub fn secret_key_from(mut fill: impl FnMut(&mut [u8])) -> SecretKey {
    loop {
        let mut bytes = [0u8; 32];
        fill(&mut bytes);
        if let Ok(key) = SecretKey::parse(&bytes) {
            return key;
        }
    }
}

pub fn derive_key(parent: &SecretKey, counter: u32) -> LbResult<SecretKey> {
    let mut attempt: u32 = 0;
    loop {
        let mut mac = HmacSha256::new_from_slice(&parent.serialize()).map_unexpected()?;
        mac.update(b"lockbook sub-account");
        mac.update(&counter.to_be_bytes());
        mac.update(&attempt.to_be_bytes());
        if let Ok(key) = SecretKey::parse_slice(&mac.finalize().into_bytes()) {
            return Ok(key);
        }
        attempt += 1;
    }
}

pub fn sign<T: Serialize>(
    sk: &SecretKey, pk: &PublicKey, to_sign: T, time_getter: TimeGetter,
) -> LbResult<ECSigned<T>> {
    let timestamped = timestamp(to_sign, time_getter);
    let serialized = bincode::serialize(&timestamped).map_unexpected()?;
    Ok(ECSigned {
        timestamped_value: timestamped,
        signature: sign_bytes(sk, &serialized)?,
        public_key: *pk,
    })
}

/// Fleetlayer: the signature of `bytes` as they are, as [sign] signs a value's bincode (sc-10017).
pub fn sign_bytes(sk: &SecretKey, bytes: &[u8]) -> LbResult<Vec<u8>> {
    let digest = Sha256::digest(bytes);
    let message = &Message::parse_slice(&digest)
        .map_err(|err| LbErrKind::Sign(SignError::SignatureParseError(err)))?;
    let (signature, _) = libsecp256k1::sign(message, sk);
    Ok(signature.serialize().to_vec())
}

pub fn verify<T: Serialize>(
    pk: &PublicKey, signed: &ECSigned<T>, max_delay_ms: u64, max_skew_ms: u64, current_time: i64,
) -> LbResult<()> {
    if &signed.public_key != pk {
        Err(LbErrKind::Sign(SignError::WrongPublicKey))?;
    }
    check_time(signed.timestamped_value.timestamp, max_delay_ms, max_skew_ms, current_time)?;
    let serialized = bincode::serialize(&signed.timestamped_value)?;
    verify_bytes(&signed.public_key, &serialized, &signed.signature)
}

/// Fleetlayer: whether something signed at `auth_time` is still fresh at `current_time`: no older than
/// `max_delay_ms` and no further ahead than `max_skew_ms` (sc-10017, from [verify]).
pub fn check_time(
    auth_time: i64, max_delay_ms: u64, max_skew_ms: u64, current_time: i64,
) -> LbResult<()> {
    let max_skew_ms = max_skew_ms as i64;
    let max_delay_ms = max_delay_ms as i64;

    // Fleetlayer: saturating, since the signer picks auth_time and could pick one that overflows
    if current_time < auth_time.saturating_sub(max_skew_ms) {
        Err(LbErrKind::Sign(SignError::SignatureInTheFuture(
            current_time.saturating_sub(auth_time.saturating_sub(max_delay_ms)) as u64,
        )))?;
    }

    if current_time > auth_time.saturating_add(max_delay_ms) {
        Err(LbErrKind::Sign(SignError::SignatureExpired(
            auth_time
                .saturating_add(max_delay_ms)
                .saturating_sub(current_time) as u64,
        )))?;
    }
    Ok(())
}

/// Fleetlayer: whether `signature` is `pk`'s over `bytes` as they are (sc-10017, from [verify]).
pub fn verify_bytes(pk: &PublicKey, bytes: &[u8], signature: &[u8]) -> LbResult<()> {
    let digest = Sha256::digest(bytes).to_vec();
    let message = &Message::parse_slice(&digest).map_err(|err| {
        LbErrKind::Unexpected(format!(
            "unexpected failure to produce a message after hashing: {err:?}"
        ))
    })?;

    let signature = Signature::parse_standard_slice(signature)
        .map_err(|err| LbErrKind::Sign(SignError::SignatureParseError(err)))?;

    if libsecp256k1::verify(message, &signature, pk) {
        Ok(())
    } else {
        Err(LbErrKind::Sign(SignError::SignatureInvalid))?
    }
}

pub fn get_aes_key(sk: &SecretKey, pk: &PublicKey) -> LbResult<AESKey> {
    SharedSecret::<sha2_09::Sha256>::new(pk, sk)
        .map_unexpected()?
        .as_ref()
        .try_into()
        .map_unexpected()
}

#[cfg(test)]
mod unit_tests {
    use libsecp256k1::PublicKey;

    use crate::model::clock::Timestamp;
    use crate::model::pubkey::*;

    static EARLY_CLOCK: fn() -> Timestamp = || Timestamp(500);

    #[test]
    fn ec_test_sign_verify() {
        let sk = generate_key();
        let pk = PublicKey::from_secret_key(&sk);
        let value = sign(&sk, &pk, "Test", EARLY_CLOCK).unwrap();
        verify(&pk, &value, 20, 20, 520).unwrap();
    }

    #[test]
    fn ec_test_sign_verify_late() {
        let sk = generate_key();
        let pk = PublicKey::from_secret_key(&sk);
        let value = sign(&sk, &pk, "Test", EARLY_CLOCK).unwrap();
        verify(&pk, &value, 10, 10, 520).unwrap_err();
    }

    #[test]
    fn ec_test_shared_secret_one_party() {
        // Just sanity checks

        let key = generate_key();
        let shared_secret1 = get_aes_key(&key, &PublicKey::from_secret_key(&key)).unwrap();

        let shared_secret2 = get_aes_key(&key, &PublicKey::from_secret_key(&key)).unwrap();

        assert_eq!(shared_secret1, shared_secret2);
    }

    #[test]
    fn ec_test_shared_secret_two_parties() {
        // Just sanity checks

        let key1 = generate_key();
        let key2 = generate_key();

        let shared_secret1 = get_aes_key(&key1, &PublicKey::from_secret_key(&key2)).unwrap();

        let shared_secret2 = get_aes_key(&key2, &PublicKey::from_secret_key(&key1)).unwrap();

        assert_eq!(shared_secret1, shared_secret2);
    }

    #[test]
    fn same_sk_same_pk_sanity_check() {
        let key1 = generate_key();
        let key2 = SecretKey::parse(&key1.serialize()).unwrap();

        assert_eq!(key1, key2);

        assert_eq!(PublicKey::from_secret_key(&key1), PublicKey::from_secret_key(&key2));
    }
}
