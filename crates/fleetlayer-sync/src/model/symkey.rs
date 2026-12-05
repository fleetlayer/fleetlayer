use crate::model::crypto::*;
use aes_gcm::Aes256Gcm;
use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use rand::RngCore;
use rand::rngs::OsRng;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::errors::{CryptoError, LbErrKind, LbResult, Unexpected};

pub fn generate_key() -> AESKey {
    let mut random_bytes = [0u8; 32];
    OsRng.fill_bytes(&mut random_bytes);
    random_bytes
}

pub fn encrypt<T: Serialize + DeserializeOwned>(
    key: &AESKey, to_encrypt: &T,
) -> LbResult<AESEncrypted<T>> {
    let serialized = bincode::serialize(to_encrypt).map_unexpected()?;
    let nonce = &generate_nonce();
    let encrypted = convert_key(key)
        .encrypt(GenericArray::from_slice(nonce), Payload { msg: &serialized, aad: &[] })
        .map_unexpected()?;
    Ok(AESEncrypted::new(encrypted, nonce.to_vec()))
}

pub fn decrypt<T: DeserializeOwned>(key: &AESKey, to_decrypt: &AESEncrypted<T>) -> LbResult<T> {
    let nonce = GenericArray::from_slice(&to_decrypt.nonce);
    let decrypted = convert_key(key)
        .decrypt(nonce, Payload { msg: &to_decrypt.value, aad: &[] })
        .map_err(|err| LbErrKind::Crypto(CryptoError::Decryption(err)))?;
    let deserialized = bincode::deserialize(&decrypted).map_unexpected()?;
    Ok(deserialized)
}

pub fn convert_key(to_convert: &AESKey) -> Aes256Gcm {
    Aes256Gcm::new(&GenericArray::clone_from_slice(to_convert))
}

pub fn generate_nonce() -> [u8; 12] {
    let mut result = [0u8; 12];
    OsRng.fill_bytes(&mut result);
    result
}

#[cfg(test)]
mod unit_tests {
    use uuid::Uuid;

    use crate::model::symkey::{decrypt, encrypt, generate_key};

    #[test]
    fn test_generate_encrypt_decrypt() {
        let key = generate_key();
        let test_value = Uuid::new_v4().to_string();
        let encrypted = encrypt(&key, &test_value).unwrap();
        let decrypted = decrypt(&key, &encrypted).unwrap();
        assert_eq!(test_value, decrypted)
    }
}

#[cfg(test)]
mod golden {
    //! Bytes stored and sent before an upgrade of the crypto crates must read the same after it (sc-9724): each value
    //! was made with the crates as they were (aes-gcm 0.10, hmac 0.11, sha2 0.9).
    use super::*;
    use crate::model::crypto::AESEncrypted;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    const KEY: [u8; 32] = [7; 32];
    const NONCE: [u8; 12] = [1; 12];
    const SEALED: &str = "67e189b790bfec0eb7b8b944045b1148cd89349377fb5f76363dbbe6bd8e97003f26be72932de97071";

    #[test]
    fn a_value_sealed_before_opens_and_seals_the_same() {
        let stored: AESEncrypted<String> = AESEncrypted::new(unhex(SEALED), NONCE.to_vec());
        assert_eq!(decrypt(&KEY, &stored).unwrap(), "fleetlayer golden");
        let msg = bincode::serialize("fleetlayer golden").unwrap();
        let again = convert_key(&KEY).encrypt(GenericArray::from_slice(&NONCE), Payload { msg: &msg, aad: &[] }).unwrap();
        assert_eq!(again, unhex(SEALED));
    }

    #[test]
    fn hmacs_and_derived_keys_are_the_same() {
        let doc = crate::service::documents::document_hmac(&KEY, b"golden document").unwrap();
        assert_eq!(doc.to_vec(), unhex("eff70aa0cc0f2b9eac5c9e3aa40fc0741f0224fb1fed0c8be46bbaed4e1368a0"));
        let name = crate::model::secret_filename::SecretFileName::from_str("notes.md", &[3; 32], &[4; 32]).unwrap();
        assert_eq!(name.hmac.to_vec(), unhex("6b9a18ae5cc63561993027ebbf1abb03795c088b2332d78fce5d9c06d768cfe7"));
        let sk = libsecp256k1::SecretKey::parse(&[5; 32]).unwrap();
        let derived = crate::model::pubkey::derive_key(&sk, 1).unwrap().serialize();
        assert_eq!(derived.to_vec(), unhex("3699fcda111b01c7fde7a190296bac61888bf4f39e90c623e11a02025ad26f40"));
    }
}
