//! The key transparency log's key, vouched for by an admin of the plane root (sc-9497).
//!
//! A node checks records against the key log's checkpoints, so it must know the log's key from something other than
//! the plane's word: a plane that picked the key at a node's first contact could show that node a log of its own. An
//! admin signs a [`Binding`] of the key (its note verifier, `<origin>+<id>+<base64 key>`) to the plane's root; a node
//! takes the key only with a binding whose signer is an admin of the root it already pins, **now**: when that admin
//! leaves the root, the binding stops counting until a current admin signs one again, so a removed admin's key can't
//! vouch for a swapped log key.

use serde::{Deserialize, Serialize};

use crate::envelope::{Signer, line, plain};
use crate::root::{Admin, State};
use crate::{b64, unb64};

pub const HEADER: &str = "fleetlayer key log v1\n";
/// The longest key a binding names: a note verifier is a name, an ID and 44 characters of base64.
const MAX_KEY: usize = 512;

/// An admin's statement that `key` is the key log's key on the plane root `root`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// The plane root it's made for (`fr_…`).
    pub root: String,
    /// The key log's note verifier, as the plane serves it.
    pub key: String,
    /// The admin who signed it.
    pub signer: Admin,
    /// When it was signed, in seconds.
    pub at: i64,
    /// base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
}

/// The bytes a binding signs.
pub fn bytes(root: &str, key: &str, signer: &Admin, at: i64) -> Vec<u8> {
    let mut out = HEADER.to_string();
    line(&mut out, "root", root);
    line(&mut out, "key", key);
    line(&mut out, "signer", &format!("{} {} {}", signer.kid, signer.alg.name(), signer.key));
    line(&mut out, "at", &at.to_string());
    out.into_bytes()
}

fn well_formed(root: &str, key: &str) -> Result<(), String> {
    plain("root", root)?;
    plain("key", key)?;
    if key.is_empty() || key.len() > MAX_KEY || key.contains(char::is_whitespace) {
        return Err(format!("the key log's key is a note verifier of at most {MAX_KEY} characters"));
    }
    if key == UNKEYED_KEY {
        return Err("the key log's key is the one a control plane with no key_log_key_file signs with, made from a \
                    public value, so anyone can sign as it: give the control plane a key_log_key_file first"
            .into());
    }
    Ok(())
}

/// The key log key of a control plane with no `key_log_key_file`: derived from a public value, so no binding vouches
/// for it (fleetlayer-control's tests check it against the derivation).
pub const UNKEYED_KEY: &str =
    "fleetlayer-keys-v2/902eae81edb0b367+ca921aae+AcIKoQO5z/VhM16XZFU2HmBxDvL0F8FwKleXbocgTicW";

/// The newest of `bindings` that vouches for `key`: a binding of it to the root `s`, signed by one of `s`'s admins now,
/// and dated no later than `skew` seconds past `now`. Its `at`; none when no binding does. Nodes and the owner's key
/// log monitor both decide a log key this way.
pub fn vouched(key: &str, bindings: &[serde_json::Value], s: &State, now: i64, skew: i64) -> Option<i64> {
    bindings
        .iter()
        .filter_map(|b| serde_json::from_value::<Binding>(b.clone()).ok())
        .filter(|b| b.key == key && b.at <= now.saturating_add(skew) && b.check(s).is_ok())
        .map(|b| b.at)
        .max()
}

impl Binding {
    /// Sign a binding of `key` to `root` with an admin's key.
    pub fn make(root: &str, key: &str, signer: &dyn Signer, at: i64) -> Result<Binding, String> {
        well_formed(root, key)?;
        let sig = signer.sign(&bytes(root, key, signer.admin(), at));
        Ok(Binding { root: root.into(), key: key.into(), signer: signer.admin().clone(), at, sig: b64(&sig) })
    }

    /// Check it binds a key to the root `s` and is signed by one of `s`'s admins (the root now, as the checker holds
    /// it), and return the key.
    pub fn check(&self, s: &State) -> Result<&str, String> {
        well_formed(&self.root, &self.key)?;
        if self.root != s.root {
            return Err(format!("the key log's key is bound for root {}, not {}", self.root, s.root));
        }
        if !s.admins.contains(&self.signer) {
            return Err(format!(
                "the key log's key is vouched for by {}, who isn't one of the root's admins now: an admin signs it again \
                 (fleetlayer plane root key-log)",
                self.signer.kid
            ));
        }
        self.signer.verifies(&bytes(&self.root, &self.key, &self.signer, self.at), &unb64(&self.sig)?)?;
        Ok(&self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::EdSigner;

    const KEY: &str = "fleetlayer-keys/0123456789abcdef+1a2b3c4d+AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/AbCdEfG=";

    fn state(admins: Vec<Admin>) -> State {
        State {
            root: "fr_x".into(),
            plane: "fp_x".into(),
            version: 2,
            hash: "h".into(),
            at: 0,
            recovery: "r".into(),
            admins,
            recovered: false,
        }
    }

    /// The key of a control plane with no key_log_key_file is made from a public value: an admin can't vouch for it,
    /// and a binding for it (made by hand) counts for nothing.
    #[test]
    fn no_binding_vouches_for_the_unkeyed_key() {
        let a = EdSigner::new(crate::Key::from_seed(&[1; 32]));
        let why = Binding::make("fr_x", UNKEYED_KEY, &a, 100).unwrap_err();
        assert!(why.contains("key_log_key_file"), "{why}");
        let mut forged = Binding::make("fr_x", KEY, &a, 100).unwrap();
        forged.key = UNKEYED_KEY.into();
        forged.sig = b64(&a.sign(&bytes("fr_x", UNKEYED_KEY, a.admin(), 100)));
        assert!(forged.check(&state(vec![a.admin().clone()])).unwrap_err().contains("key_log_key_file"));
    }

    #[test]
    fn a_binding_counts_while_its_signer_is_an_admin() {
        let (a, b) = (EdSigner::new(crate::Key::from_seed(&[1; 32])), EdSigner::new(crate::Key::from_seed(&[2; 32])));
        let s = state(vec![a.admin().clone()]);
        let bound = Binding::make("fr_x", KEY, &a, 100).unwrap();
        assert_eq!(bound.check(&s), Ok(KEY));
        // Its signer removed from the root: it no longer counts.
        let why = bound.check(&state(vec![b.admin().clone()])).unwrap_err();
        assert!(why.contains("isn't one of the root's admins now"), "{why}");
        // Another root, another key, a stranger's signature.
        assert!(Binding::make("fr_y", KEY, &a, 100).unwrap().check(&s).unwrap_err().contains("root fr_y"));
        let mut swapped = bound.clone();
        swapped.key = KEY.replace("0123", "3210");
        assert!(swapped.check(&s).is_err());
        assert!(Binding::make("fr_x", KEY, &b, 100).unwrap().check(&s).is_err());
        // Not a key at all.
        assert!(Binding::make("fr_x", "two words", &a, 100).is_err());
        assert!(Binding::make("fr_x", "a\nkey", &a, 100).is_err());
    }

    /// The bytes the phone app signs too (apps/mobile KeyLogTests checks the same hex), so the two can't drift.
    #[test]
    fn the_signed_bytes_match_the_phone_apps() {
        // The envelope vector's admin (seed 01 01 …, kid gr2q7gf5lh6pzfdn), which the phone app's tests name too
        let signer = EdSigner::new(crate::Key::from_seed(&[1; 32])).admin().clone();
        assert_eq!(signer.kid, "gr2q7gf5lh6pzfdn");
        let key = "fleetlayer-keys-v2/0123456789abcdef+1a2b3c4d+AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/AbCdEfG=";
        let hex: String = bytes("fr_kxcqjhl3luc6xztrkjyuf2hvuh", key, &signer, 1_765_000_000)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex,
            "666c6565746c61796572206b6579206c6f672076310a726f6f742032393a66725f6b7863716a686c336c756336787a74726b6a79756632687675680a6b65792039313a666c6565746c617965722d6b6579732d76322f303132333435363738396162636465662b31613262336334642b4162436445664768496a4b6c4d6e4f705172537455765778597a303132333435363738392b2f416243644566473d0a7369676e65722036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a61742031303a313736353030303030300a"
        );
    }

    /// A phone's admin key is ES256 (its secure hardware's P-256): a binding it signs counts like a command line
    /// device's (sc-12411), and one with its signature altered doesn't.
    #[test]
    fn a_phones_es256_binding_counts() {
        struct P256(ring::signature::EcdsaKeyPair, Admin);
        impl Signer for P256 {
            fn admin(&self) -> &Admin {
                &self.1
            }
            fn sign(&self, msg: &[u8]) -> Vec<u8> {
                self.0.sign(&ring::rand::SystemRandom::new(), msg).unwrap().as_ref().to_vec()
            }
        }
        let rng = ring::rand::SystemRandom::new();
        let alg = &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING;
        let pkcs8 = ring::signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
        let pair = ring::signature::EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap();
        let admin = Admin::new(crate::root::Alg::ES256, ring::signature::KeyPair::public_key(&pair).as_ref()).unwrap();
        let phone = P256(pair, admin.clone());
        let s = state(vec![admin]);
        let bound = Binding::make("fr_x", KEY, &phone, 100).unwrap();
        assert_eq!(bound.check(&s), Ok(KEY));
        assert_eq!(vouched(KEY, &[serde_json::to_value(&bound).unwrap()], &s, 100, 300), Some(100));
        let mut altered = bound.clone();
        altered.at = 101;
        assert!(altered.check(&s).is_err());
    }

    #[test]
    fn bindings_round_trip_through_json() {
        let a = EdSigner::new(crate::Key::from_seed(&[1; 32]));
        let bound = Binding::make("fr_x", KEY, &a, 100).unwrap();
        let back: Binding = serde_json::from_str(&serde_json::to_string(&bound).unwrap()).unwrap();
        assert_eq!(back, bound);
    }
}
