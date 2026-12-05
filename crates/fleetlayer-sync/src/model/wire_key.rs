//! Fleetlayer: reading a public key that came over the network or from disk takes only its full 65-byte form, the one
//! libsecp256k1 writes (sc-9986). libsecp256k1's own reader also takes the 33-byte compressed form, and decompressing
//! a point costs about 5µs where checking a full one costs 0.1µs. The server decodes a request before it checks the
//! request's signature, so an unsigned upload packed with compressed keys made it spend tens of seconds of CPU; with
//! full keys only, a body at the server's size cap costs a fraction of a second. Nothing Fleetlayer writes has ever
//! been compressed: every field holding a key reads through here (`#[serde(deserialize_with)]`), and writes as before.

use std::fmt;

use base64::Engine;
use libsecp256k1::{PublicKey, PublicKeyFormat};
use serde::Deserializer;
use serde::de::{self, Visitor};

/// How long a full public key is: a tag byte and the point's two coordinates.
pub const FULL_KEY_LEN: usize = 65;

/// A public key in its full form: raw bytes in a binary format, standard base64 in JSON, as libsecp256k1 writes them.
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PublicKey, D::Error> {
    if deserializer.is_human_readable() {
        deserializer.deserialize_str(FullKey)
    } else {
        deserializer.deserialize_bytes(FullKey)
    }
}

struct FullKey;

impl<'de> Visitor<'de> for FullKey {
    type Value = PublicKey;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "a public key in its full {FULL_KEY_LEN}-byte form")
    }

    fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<PublicKey, E> {
        if bytes.len() != FULL_KEY_LEN {
            return Err(E::invalid_length(bytes.len(), &self));
        }
        PublicKey::parse_slice(bytes, Some(PublicKeyFormat::Full))
            .map_err(|_| E::invalid_value(de::Unexpected::Bytes(bytes), &self))
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<PublicKey, E> {
        // base64 of 65 bytes is 88 characters: anything much longer isn't a key, and isn't worth decoding
        if text.len() > 4 * FULL_KEY_LEN.div_ceil(3) {
            return Err(E::invalid_length(text.len(), &self));
        }
        let bytes = crate::model::b64::STANDARD
            .decode(text)
            .map_err(|_| E::invalid_value(de::Unexpected::Str(text), &self))?;
        self.visit_bytes(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use libsecp256k1::{PublicKey, SecretKey};
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Holder(#[serde(deserialize_with = "super::deserialize")] PublicKey);

    fn key() -> PublicKey {
        PublicKey::from_secret_key(&SecretKey::parse(&[7; 32]).unwrap())
    }

    /// What libsecp256k1 writes reads back, in both formats.
    #[test]
    fn reads_what_it_writes() {
        let held = Holder(key());
        let bin = bincode::serialize(&held).unwrap();
        assert_eq!(bincode::deserialize::<Holder>(&bin).unwrap(), held);
        let json = serde_json::to_string(&held).unwrap();
        assert_eq!(serde_json::from_str::<Holder>(&json).unwrap(), held);
    }

    /// The compressed form, which libsecp256k1 itself reads, is refused in both formats, as is anything not a key.
    #[test]
    fn refuses_compressed_keys() {
        let compressed = key().serialize_compressed();
        let bin = bincode::serialize(&serde_bytes::Bytes::new(&compressed)).unwrap();
        assert!(bincode::deserialize::<Holder>(&bin).is_err());
        let json = serde_json::to_string(&crate::model::b64::STANDARD.encode(compressed)).unwrap();
        assert!(serde_json::from_str::<Holder>(&json).is_err());

        let not_on_curve = [4u8; 65];
        let bin = bincode::serialize(&serde_bytes::Bytes::new(&not_on_curve)).unwrap();
        assert!(bincode::deserialize::<Holder>(&bin).is_err());
        assert!(serde_json::from_str::<Holder>(&format!("\"{}\"", "A".repeat(400))).is_err());
    }
}
