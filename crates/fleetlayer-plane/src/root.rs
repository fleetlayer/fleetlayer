//! A plane's root document (`docs/plane-root.md`): who administers the plane, and the recovery key that can replace
//! them, made and signed on a person's own device (the Fleetlayer app, or the CLI), never by the plane.
//!
//! The plane signer holds the plane's own key and proves which plane this is. On a plane someone else runs for you,
//! whoever runs it can reach that signer, so the plane's key can't be what decides who its admins are. The root
//! document is: the admins are device keys, and every change to the list is signed by one of them, or by the recovery
//! key when they're all lost. The plane stores the versions and serves them; it can't add a version of its own.
//!
//! - **Versions.** Version 1 lists the first device and the recovery key's hash, and is signed by that device. Each
//!   later version names the one before it by hash and is signed by an admin of the version before it (which can't
//!   change the recovery key), or by the recovery key (which must replace itself: a kit that has been used is spent).
//! - **The root's ID** (`fr_…`) is a hash of version 1. A device or a node pins it once, and from then on accepts only
//!   a chain that starts from it, and never a shorter one than it has seen.
//! - **Keys.** An admin is a P-256 key (ES256, ASN.1 DER signatures, as the Secure Enclave makes them) or an Ed25519
//!   key (EdDSA). The recovery key is Ed25519, given to the person once as a recovery kit.
//!
//! What's signed is lines of `name length:value`, under a header, the same format as an approver's decision, so the
//! apps build the bytes without a JSON library of their own (`apps/mobile/core`, `PlaneRoot.swift`, checked against
//! [`tests::VECTOR`]).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Key, b64, base32, kid_of, public_from_b64, unb64};

pub const HEADER: &str = "fleetlayer plane root v1\n";
pub const DOMAIN_HASH: &str = "fleetlayer-plane-root-hash/1";
pub const DOMAIN_ID: &str = "fleetlayer-plane-root-id/1";
pub const DOMAIN_KIT: &str = "fleetlayer-recovery-kit/1";
/// The most admins a version may list.
pub const MAX_ADMINS: usize = 16;
/// How far ahead of the verifier's clock a version's time may be.
pub const SKEW_SECS: i64 = crate::SKEW_SECS;
/// A recovery code's prefix: the format's version, so a later format can't be mistaken for this one.
pub const KIT_PREFIX: &str = "FLR1";

/// A signature algorithm an admin key uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Alg {
    /// Ed25519: a 32-byte key, 64-byte signatures.
    EdDSA,
    /// ECDSA P-256 with SHA-256: a 65-byte uncompressed point, ASN.1 DER signatures.
    ES256,
}

impl Alg {
    pub fn name(self) -> &'static str {
        match self {
            Alg::EdDSA => "EdDSA",
            Alg::ES256 => "ES256",
        }
    }
}

/// One admin: a device's public key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Admin {
    /// The key's ID: the first 16 base32 characters of the key's SHA-256.
    pub kid: String,
    pub alg: Alg,
    /// The public key, base64url without padding.
    pub key: String,
}

impl Admin {
    /// An admin from a public key, with its ID worked out.
    pub fn new(alg: Alg, public: &[u8]) -> Result<Admin, String> {
        let a = Admin { kid: kid_of(public), alg, key: b64(public) };
        a.public()?;
        Ok(a)
    }

    /// The public key's bytes, checked for the algorithm, and checked against the ID.
    pub fn public(&self) -> Result<Vec<u8>, String> {
        let bytes = match self.alg {
            Alg::EdDSA => public_from_b64(&self.key)?.to_vec(),
            Alg::ES256 => {
                let b = unb64(&self.key)?;
                if b.len() != 65 || b[0] != 4 {
                    return Err("an ES256 key is an uncompressed P-256 point: 65 bytes, starting 0x04".into());
                }
                b
            }
        };
        if kid_of(&bytes) != self.kid {
            return Err(format!("admin {} has another key's ID", self.kid));
        }
        Ok(bytes)
    }

    /// Whether `sig` is this key's signature over `msg`.
    pub fn verifies(&self, msg: &[u8], sig: &[u8]) -> Result<(), String> {
        let public = self.public()?;
        let ok = match self.alg {
            Alg::EdDSA => {
                let raw: [u8; 64] = sig.try_into().map_err(|_| "an EdDSA signature is 64 bytes".to_string())?;
                let key = ed25519_dalek::VerifyingKey::from_bytes(&public.try_into().expect("32 bytes"))
                    .map_err(|e| format!("not an Ed25519 key: {e}"))?;
                key.verify_strict(msg, &ed25519_dalek::Signature::from_bytes(&raw)).is_ok()
            }
            Alg::ES256 => ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, &public)
                .verify(msg, sig)
                .is_ok(),
        };
        if ok { Ok(()) } else { Err(format!("admin {}'s signature doesn't check out", self.kid)) }
    }
}

/// Who signed a version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum By {
    /// An admin of the version before (for version 1, of the version itself), by key ID.
    Admin { kid: String },
    /// The recovery key the version before names, with its public half (Ed25519, base64url).
    Recovery { key: String },
}

/// A version before it's signed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    /// The plane's ID (`fp_…`), from its card.
    pub plane: String,
    pub version: u64,
    /// The version before's hash (hex), none for version 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    /// When it was made, in seconds.
    pub at: i64,
    /// The recovery key's SHA-256, hex.
    pub recovery: String,
    pub admins: Vec<Admin>,
    pub by: By,
}

/// A signed version, as the plane stores and serves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    #[serde(flatten)]
    pub draft: Draft,
    /// The signature over [`Draft::bytes`], base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
}

fn line(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("{name} {}:{value}\n", value.len()));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_plane_id(s: &str) -> bool {
    crate::is_plane_id(s)
}

impl Draft {
    /// The bytes that are signed: a header, then one `name length:value` line per field, admins in their order.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = HEADER.to_string();
        line(&mut out, "plane", &self.plane);
        line(&mut out, "version", &self.version.to_string());
        line(&mut out, "prev", self.prev.as_deref().unwrap_or("-"));
        line(&mut out, "at", &self.at.to_string());
        line(&mut out, "recovery", &self.recovery);
        line(&mut out, "admins", &self.admins.len().to_string());
        for a in &self.admins {
            line(&mut out, "admin", &format!("{} {} {}", a.kid, a.alg.name(), a.key));
        }
        match &self.by {
            By::Admin { kid } => line(&mut out, "by", &format!("admin {kid}")),
            By::Recovery { key } => line(&mut out, "by", &format!("recovery {key}")),
        }
        out.into_bytes()
    }

    /// Sign with an Ed25519 key (a CLI device's, or the recovery key).
    pub fn sign(self, key: &Key) -> Version {
        let sig = key.sign_raw(&self.bytes());
        Version { draft: self, sig: b64(&sig) }
    }

    /// Attach a signature made elsewhere (an app's Secure Enclave key).
    pub fn with_signature(self, sig: &[u8]) -> Version {
        Version { draft: self, sig: b64(sig) }
    }

    /// The fields' own checks, before any signature: the plane's ID, the hashes, the admins.
    fn well_formed(&self) -> Result<(), String> {
        if !is_plane_id(&self.plane) {
            return Err(format!("{:?} isn't a control plane ID", self.plane));
        }
        if !is_hash(&self.recovery) {
            return Err("the recovery key's hash is 64 hex digits".into());
        }
        if let Some(p) = &self.prev
            && !is_hash(p)
        {
            return Err("the version before's hash is 64 hex digits".into());
        }
        if self.admins.is_empty() {
            return Err("a fleet key needs at least one admin".into());
        }
        if self.admins.len() > MAX_ADMINS {
            return Err(format!("a fleet key has at most {MAX_ADMINS} admins"));
        }
        let mut seen = std::collections::HashSet::new();
        for a in &self.admins {
            a.public()?;
            if !seen.insert(a.kid.as_str()) {
                return Err(format!("admin {} is listed twice", a.kid));
            }
        }
        Ok(())
    }
}

/// A version's hash, hex: what the next version names as `prev`.
pub fn hash(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(DOMAIN_HASH.as_bytes());
    h.update([0]);
    h.update(bytes);
    hex(&h.finalize())
}

/// The root's ID, from version 1's signed bytes: `fr_` and 26 base32 characters.
pub fn root_id(first: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(DOMAIN_ID.as_bytes());
    h.update([0]);
    h.update(first);
    format!("fr_{}", &base32(&h.finalize())[..26])
}

/// A recovery key's hash, hex, as a version names it.
pub fn recovery_hash(public: &[u8; 32]) -> String {
    hex(&Sha256::digest(public))
}

/// Where a chain of versions leaves the root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub root: String,
    pub plane: String,
    pub version: u64,
    /// The latest version's hash.
    pub hash: String,
    pub at: i64,
    pub recovery: String,
    pub admins: Vec<Admin>,
    /// Whether the latest version was signed by the recovery key.
    pub recovered: bool,
}

/// Check the next version against where the chain stands (`None` for version 1), and return where it leaves it.
pub fn check(before: Option<&State>, v: &Version, now: i64) -> Result<State, String> {
    let d = &v.draft;
    d.well_formed()?;
    if d.at > now + SKEW_SECS {
        return Err(format!("version {} is dated in the future", d.version));
    }
    let bytes = d.bytes();
    let sig = unb64(&v.sig)?;
    let recovered = matches!(d.by, By::Recovery { .. });
    match before {
        None => {
            if d.version != 1 || d.prev.is_some() {
                return Err("a fleet key starts at version 1, with no version before".into());
            }
            let By::Admin { kid } = &d.by else {
                return Err("version 1 is signed by its first device, not a recovery key".into());
            };
            let admin =
                d.admins.iter().find(|a| &a.kid == kid).ok_or("version 1 is signed by a key it doesn't list")?;
            admin.verifies(&bytes, &sig)?;
        }
        Some(s) => {
            if d.plane != s.plane {
                return Err(format!(
                    "version {} is for control plane {}, and this fleet key is {}'s",
                    d.version, d.plane, s.plane
                ));
            }
            if d.version != s.version + 1 {
                return Err(format!("version {} doesn't follow version {}", d.version, s.version));
            }
            if d.prev.as_deref() != Some(s.hash.as_str()) {
                return Err(format!("version {} names another version before it", d.version));
            }
            if d.at < s.at {
                return Err(format!("version {} is dated before the version it follows", d.version));
            }
            match &d.by {
                By::Admin { kid } => {
                    let admin = s
                        .admins
                        .iter()
                        .find(|a| &a.kid == kid)
                        .ok_or_else(|| format!("version {} is signed by {kid}, who isn't an admin", d.version))?;
                    admin.verifies(&bytes, &sig)?;
                    if d.recovery != s.recovery {
                        return Err("only the recovery key can change the recovery key".into());
                    }
                }
                By::Recovery { key } => {
                    let public = public_from_b64(key)?;
                    if recovery_hash(&public) != s.recovery {
                        return Err(format!(
                            "version {} is signed by a recovery key this fleet key doesn't have",
                            d.version
                        ));
                    }
                    let raw: [u8; 64] = sig.try_into().map_err(|_| "a recovery signature is 64 bytes".to_string())?;
                    ed25519_dalek::VerifyingKey::from_bytes(&public)
                        .map_err(|e| format!("not an Ed25519 key: {e}"))?
                        .verify_strict(&bytes, &ed25519_dalek::Signature::from_bytes(&raw))
                        .map_err(|_| "the recovery key's signature doesn't check out".to_string())?;
                    if d.recovery == s.recovery {
                        return Err("a recovery replaces the recovery key: a kit that has been used is spent".into());
                    }
                }
            }
        }
    }
    Ok(State {
        root: before.map_or_else(|| root_id(&bytes), |s| s.root.clone()),
        plane: d.plane.clone(),
        version: d.version,
        hash: hash(&bytes),
        at: d.at,
        recovery: d.recovery.clone(),
        admins: d.admins.clone(),
        recovered,
    })
}

/// Check a whole chain from version 1. With `pinned`, the chain must start from that root.
pub fn replay(versions: &[Version], pinned: Option<&str>, now: i64) -> Result<State, String> {
    let mut state: Option<State> = None;
    for v in versions {
        state = Some(check(state.as_ref(), v, now)?);
    }
    let state = state.ok_or("there's no fleet key yet")?;
    if let Some(p) = pinned
        && p != state.root
    {
        return Err(format!("this chain starts from root {}, and {p} is pinned", state.root));
    }
    Ok(state)
}

/// Check a chain against a device's or node's pin for the plane (`root`, the `version` it had seen and that version's
/// `hash`): the same root, no fewer versions than seen before, and the version seen before still in it with the same
/// hash, so the pinned chain is where the served one starts.
pub fn check_pin((root, version, hash): (&str, u64, &str), versions: &[Version], s: &State) -> Result<(), String> {
    if root != s.root {
        return Err(format!(
            "this control plane now serves root {}, and this device pinned {root}: the control plane may have been \
             taken over. Don't act on it; check with your control plane's other admins",
            s.root
        ));
    }
    if s.version < version {
        return Err(format!(
            "this control plane serves version {} of its fleet key, and this device has seen version {version}: a \
                rolled-back chain",
            s.version
        ));
    }
    let seen = usize::try_from(version).ok().and_then(|n| n.checked_sub(1)).and_then(|i| versions.get(i));
    if seen.map(hash_of) != Some(hash.to_string()) {
        return Err(format!(
            "this control plane's version {version} of its fleet key isn't the one this device saw: a forked chain, \
             which a removed admin key could sign. Don't act on it; check with your control plane's other admins"
        ));
    }
    Ok(())
}

fn hash_of(v: &Version) -> String {
    hash(&v.draft.bytes())
}

/// The first version of a root: one device, a recovery key, signed by the device.
pub fn first(plane: &str, device: &Admin, recovery: &[u8; 32], at: i64) -> Draft {
    Draft {
        plane: plane.to_string(),
        version: 1,
        prev: None,
        at,
        recovery: recovery_hash(recovery),
        admins: vec![device.clone()],
        by: By::Admin { kid: device.kid.clone() },
    }
}

/// The next version after `s`, signed by an admin: a new list of admins, the recovery key unchanged.
pub fn next_by_admin(s: &State, signer: &str, admins: Vec<Admin>, at: i64) -> Draft {
    Draft {
        plane: s.plane.clone(),
        version: s.version + 1,
        prev: Some(s.hash.clone()),
        at,
        recovery: s.recovery.clone(),
        admins,
        by: By::Admin { kid: signer.to_string() },
    }
}

/// The next version after `s`, signed by the recovery key: new admins and a new recovery key.
pub fn next_by_recovery(s: &State, recovery: &Key, admins: Vec<Admin>, new_recovery: &[u8; 32], at: i64) -> Draft {
    Draft {
        plane: s.plane.clone(),
        version: s.version + 1,
        prev: Some(s.hash.clone()),
        at,
        recovery: recovery_hash(new_recovery),
        admins,
        by: By::Recovery { key: b64(&recovery.public()) },
    }
}

/// HKDF info for the plane signer's recovery key, derived from the root's recovery kit, so one kit recovers both.
pub const SIGNER_RECOVERY_INFO: &str = "fleetlayer-plane-signer-recovery/1";

/// The plane signer's recovery key, from the root's recovery kit seed: HKDF-SHA256 with no salt, info
/// [`SIGNER_RECOVERY_INFO`], 32 bytes out as the Ed25519 seed. The owner's phone and Mac apps derive it the same way
/// for a plane set up by its owner (`docs/plane-identity.md`); the test pins the vector they check against.
pub fn signer_recovery_key(kit_seed: &[u8; 32]) -> Key {
    let mut seed = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(None, kit_seed)
        .expand(SIGNER_RECOVERY_INFO.as_bytes(), &mut seed)
        .expect("32 bytes is a valid HKDF-SHA256 length");
    Key::from_seed(&seed)
}

fn kit_check(seed: &[u8; 32]) -> [u8; 2] {
    let mut h = Sha256::new();
    h.update(DOMAIN_KIT.as_bytes());
    h.update([0]);
    h.update(seed);
    let d = h.finalize();
    [d[0], d[1]]
}

/// A recovery key as people write it down: `FLR1-` and the seed with a two-byte check, in base32, in groups of five.
pub fn recovery_code(key: &Key) -> String {
    let seed = key.seed();
    let mut bytes = seed.to_vec();
    bytes.extend(kit_check(&seed));
    let letters = base32(&bytes).to_uppercase();
    let groups: Vec<String> = letters.as_bytes().chunks(5).map(|c| String::from_utf8_lossy(c).into_owned()).collect();
    format!("{KIT_PREFIX}-{}", groups.join("-"))
}

/// A recovery key from its code, as typed or pasted: case, spaces and dashes don't matter; the check must hold.
pub fn parse_recovery_code(code: &str) -> Result<Key, String> {
    let squashed: String =
        code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>().to_ascii_lowercase();
    let body = squashed
        .strip_prefix(&KIT_PREFIX.to_ascii_lowercase())
        .ok_or_else(|| format!("a recovery code starts with {KIT_PREFIX}-"))?;
    let bytes = unbase32(body).ok_or("a recovery code is letters A to Z and digits 2 to 7")?;
    if bytes.len() != 34 {
        return Err("that recovery code is too short or too long: check it was copied whole".into());
    }
    let seed: [u8; 32] = bytes[..32].try_into().expect("32 bytes");
    if kit_check(&seed) != bytes[32..] {
        return Err("that recovery code doesn't check out: a character is wrong or missing".into());
    }
    Ok(Key::from_seed(&seed))
}

/// RFC 4648 base32 (lower case, no padding) back to bytes; trailing bits must be zero.
fn unbase32(s: &str) -> Option<Vec<u8>> {
    let (mut buf, mut bits, mut out) = (0u32, 0u32, Vec::new());
    for c in s.bytes() {
        let v = match c {
            b'a'..=b'z' => c - b'a',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        buf = (buf << 5) | u32::from(v);
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
            buf &= (1 << bits) - 1;
        }
    }
    if buf != 0 {
        return None;
    }
    Some(out)
}

/// The recovery kit as a page to print or save: the code, what it's for, and what it can't do.
pub fn kit_text(plane: &str, root: &str, address: &str, key: &Key, made: &str) -> String {
    format!(
        "Fleetlayer recovery kit\n\
         \n\
         Control plane: {plane}\n\
         Address:       {address}\n\
         Fleet key:     {root}\n\
         Made:          {made}\n\
         \n\
         Recovery code: {code}\n\
         \n\
         Lost every admin device, or one was stolen? This code makes a new admin device and replaces all the old \
         ones.\n\
         \n\
         On your phone: in the Fleetlayer app, open Settings, then Recovery kit.\n\
         On a computer, run:\n\
         \n\
         fleetlayer recover --url {address} --kit-out new-recovery-kit.txt\n\
         \n\
         Either way you get a new recovery kit (on a computer, in new-recovery-kit.txt), and this one stops working.\n\
         \n\
         Keep it where only you can reach it: printed, or in your own password manager. Not anywhere an agent can \
         read. Nobody can recover the fleet without it or one of its admin devices, not even whoever runs its control \
         plane.\n",
        code = recovery_code(key),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
    const NOW: i64 = 1_765_000_000;

    fn key(n: u8) -> Key {
        Key::from_seed(&[n; 32])
    }

    fn ed(k: &Key) -> Admin {
        Admin::new(Alg::EdDSA, &k.public()).unwrap()
    }

    /// A P-256 key from a fixed PKCS#8 document, as an app's key would sign.
    fn p256() -> (ring::signature::EcdsaKeyPair, Admin) {
        use ring::signature::KeyPair;
        let rng = ring::rand::SystemRandom::new();
        let doc = ring::signature::EcdsaKeyPair::generate_pkcs8(&ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .unwrap();
        let pair = ring::signature::EcdsaKeyPair::from_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_ASN1_SIGNING,
            doc.as_ref(),
            &rng,
        )
        .unwrap();
        let admin = Admin::new(Alg::ES256, pair.public_key().as_ref()).unwrap();
        (pair, admin)
    }

    fn started() -> (Vec<Version>, State) {
        let v1 = first(PLANE, &ed(&key(1)), &key(9).public(), NOW).sign(&key(1));
        let s = check(None, &v1, NOW).unwrap();
        (vec![v1], s)
    }

    /// The vector the phone app checks too (seed 00 01 … 1f), so the two can't drift.
    #[test]
    fn the_signers_recovery_key_comes_from_the_kit_as_the_apps_derive_it() {
        let kit: [u8; 32] = std::array::from_fn(|i| i as u8);
        let seed: String = signer_recovery_key(&kit).seed().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(seed, "907a5da62dd02ff6cb3a256113a675ef9375801f7d21f0fc644cf1b6c9a6582d");
    }

    #[test]
    fn a_root_starts_from_its_first_device() {
        let (chain, s) = started();
        assert_eq!(s.version, 1);
        assert!(s.root.starts_with("fr_") && s.root.len() == 29);
        assert_eq!(replay(&chain, Some(&s.root), NOW).unwrap(), s);
        assert!(replay(&chain, Some("fr_aaaaaaaaaaaaaaaaaaaaaaaaaa"), NOW).unwrap_err().contains("pinned"));
    }

    #[test]
    fn version_1_must_be_signed_by_a_device_it_lists() {
        let v1 = first(PLANE, &ed(&key(1)), &key(9).public(), NOW).sign(&key(2));
        assert!(check(None, &v1, NOW).unwrap_err().contains("doesn't check out"));
        let mut d = first(PLANE, &ed(&key(1)), &key(9).public(), NOW);
        d.by = By::Admin { kid: key(2).kid() };
        assert!(check(None, &d.sign(&key(2)), NOW).unwrap_err().contains("doesn't list"));
        let mut d = first(PLANE, &ed(&key(1)), &key(9).public(), NOW);
        d.by = By::Recovery { key: b64(&key(9).public()) };
        assert!(check(None, &d.sign(&key(9)), NOW).unwrap_err().contains("first device"));
    }

    #[test]
    fn an_admin_adds_a_device_but_cant_touch_the_recovery_key() {
        let (mut chain, s) = started();
        let (pair, phone) = p256();
        let d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1)), phone.clone()], NOW + 1);
        let v2 = d.sign(&key(1));
        let s2 = check(Some(&s), &v2, NOW).unwrap();
        assert_eq!(s2.admins.len(), 2);
        chain.push(v2);
        // The phone, now an admin, signs version 3 with its P-256 key.
        let d3 = next_by_admin(&s2, &phone.kid, vec![phone.clone()], NOW + 2);
        let sig = pair.sign(&ring::rand::SystemRandom::new(), &d3.bytes()).unwrap();
        chain.push(d3.with_signature(sig.as_ref()));
        assert_eq!(replay(&chain, Some(&s.root), NOW + 2).unwrap().admins, vec![phone]);
        // An admin changing the recovery key is refused.
        let mut d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1))], NOW);
        d.recovery = recovery_hash(&key(8).public());
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("only the recovery key"));
    }

    #[test]
    fn someone_who_isnt_an_admin_cant_sign_a_version() {
        let (_, s) = started();
        let d = next_by_admin(&s, &key(2).kid(), vec![ed(&key(2))], NOW);
        assert!(check(Some(&s), &d.sign(&key(2)), NOW).unwrap_err().contains("isn't an admin"));
        // The plane's own key can't either, whatever it calls itself.
        let d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(2))], NOW);
        assert!(check(Some(&s), &d.sign(&key(2)), NOW).unwrap_err().contains("doesn't check out"));
    }

    #[test]
    fn the_recovery_key_replaces_every_admin_and_itself() {
        let (mut chain, s) = started();
        let d = next_by_recovery(&s, &key(9), vec![ed(&key(3))], &key(10).public(), NOW + 5);
        let v2 = d.sign(&key(9));
        let s2 = check(Some(&s), &v2, NOW + 5).unwrap();
        assert!(s2.recovered);
        assert_eq!(s2.admins, vec![ed(&key(3))]);
        chain.push(v2);
        assert_eq!(replay(&chain, Some(&s.root), NOW + 5).unwrap().version, 2);
        // The spent kit no longer works.
        let d = next_by_recovery(&s2, &key(9), vec![ed(&key(4))], &key(11).public(), NOW + 6);
        assert!(check(Some(&s2), &d.sign(&key(9)), NOW + 6).unwrap_err().contains("doesn't have"));
        // A recovery that keeps the same recovery key is refused.
        let d = next_by_recovery(&s2, &key(10), vec![ed(&key(4))], &key(10).public(), NOW + 6);
        assert!(check(Some(&s2), &d.sign(&key(10)), NOW + 6).unwrap_err().contains("spent"));
        // The old admin is gone.
        let d = next_by_admin(&s2, &key(1).kid(), vec![ed(&key(1))], NOW + 6);
        assert!(check(Some(&s2), &d.sign(&key(1)), NOW + 6).unwrap_err().contains("isn't an admin"));
    }

    #[test]
    fn a_version_must_follow_the_one_before() {
        let (_, s) = started();
        let mut d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1))], NOW);
        d.version = 3;
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("doesn't follow"));
        let mut d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1))], NOW);
        d.prev = Some("0".repeat(64));
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("another version"));
        let d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1))], NOW - 1);
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("dated before"));
        let d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1))], NOW + 3600);
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("future"));
        let mut d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1))], NOW);
        d.plane = "fp_bbbbbbbbbbbbbbbbbbbbbbbbbb".into();
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("for control plane"));
    }

    #[test]
    fn admins_are_checked() {
        let (_, s) = started();
        let d = next_by_admin(&s, &key(1).kid(), vec![], NOW);
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("at least one"));
        let d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1)), ed(&key(1))], NOW);
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("twice"));
        let mut wrong = ed(&key(2));
        wrong.kid = key(3).kid();
        let d = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1)), wrong], NOW);
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("another key's ID"));
        let many: Vec<Admin> = (1..=17).map(|n| ed(&key(n))).collect();
        let d = next_by_admin(&s, &key(1).kid(), many, NOW);
        assert!(check(Some(&s), &d.sign(&key(1)), NOW).unwrap_err().contains("at most"));
    }

    #[test]
    fn a_signature_covers_every_field() {
        let (_, s) = started();
        let v2 = next_by_admin(&s, &key(1).kid(), vec![ed(&key(1)), ed(&key(2))], NOW).sign(&key(1));
        let mut changed = v2.clone();
        changed.draft.admins.reverse();
        assert!(check(Some(&s), &changed, NOW).is_err());
        let mut changed = v2.clone();
        changed.draft.at += 1;
        assert!(check(Some(&s), &changed, NOW).is_err());
        assert!(check(Some(&s), &v2, NOW).is_ok());
    }

    #[test]
    fn recovery_codes_round_trip_and_catch_typos() {
        let k = key(42);
        let code = recovery_code(&k);
        assert!(code.starts_with("FLR1-"));
        assert_eq!(parse_recovery_code(&code).map(|k| k.public()).unwrap(), k.public());
        assert_eq!(
            parse_recovery_code(&code.to_lowercase().replace('-', " ")).map(|k| k.public()).unwrap(),
            k.public()
        );
        let mut typo: Vec<char> = code.chars().collect();
        let i = 12; // inside the second group, not a dash
        typo[i] = if typo[i] == 'A' { 'B' } else { 'A' };
        assert!(parse_recovery_code(&typo.iter().collect::<String>()).err().unwrap().contains("check out"));
        assert!(parse_recovery_code(&code[..code.len() - 5]).is_err());
        assert!(parse_recovery_code("hello").err().unwrap().contains("FLR1"));
    }

    #[test]
    fn versions_round_trip_through_json() {
        let (chain, _) = started();
        let text = serde_json::to_string(&chain[0]).unwrap();
        let back: Version = serde_json::from_str(&text).unwrap();
        assert_eq!(back, chain[0]);
        assert!(serde_json::from_str::<Version>(&text.replace("\"sig\"", "\"extra\":1,\"sig\"")).is_err());
    }

    /// The shared test vector: `apps/mobile/core` builds the same bytes and the same hashes and IDs from these fields
    /// (`PlaneRootTests.swift`). Change both together.
    pub const VECTOR: &str = "fleetlayer plane root v1\n\
plane 29:fp_abcdefghijklmnopqrstuvwxyz\n\
version 1:2\n\
prev 64:PREV\n\
at 10:1765000060\n\
recovery 64:RECOVERY\n\
admins 1:2\n\
admin 22:KIDA EdDSA KEYA\n\
admin 22:KIDB ES256 KEYB\n\
by 22:admin KIDA\n";

    #[test]
    fn the_shared_vector_holds() {
        // Fixed keys, so the vector's values are stable.
        let (_, s) = started();
        let es: Vec<u8> = std::iter::once(4u8).chain((0..64u8).map(|n| n.wrapping_mul(7).wrapping_add(1))).collect();
        let b = Admin { kid: kid_of(&es), alg: Alg::ES256, key: b64(&es) };
        let a = ed(&key(1));
        let d = next_by_admin(&s, &a.kid, vec![a.clone(), b.clone()], NOW + 60);
        let expected = VECTOR
            .replace("PREV", &s.hash)
            .replace("RECOVERY", &s.recovery)
            .replace("admin 22:KIDA EdDSA KEYA", &format!("admin {}:{} EdDSA {}", 16 + 7 + a.key.len(), a.kid, a.key))
            .replace("admin 22:KIDB ES256 KEYB", &format!("admin {}:{} ES256 {}", 16 + 7 + b.key.len(), b.kid, b.key))
            .replace("by 22:admin KIDA", &format!("by 22:admin {}", a.kid));
        assert_eq!(String::from_utf8(d.bytes()).unwrap(), expected);
        // The same constants as `PlaneRootTests.swift`, checked independently with Python's hashlib once.
        assert_eq!(s.hash, "0100879a1483f46ce5d7a2a80d1647522bd92ff8ecb22f96e04ac24a0ac46455");
        assert_eq!(s.root, "fr_kxcqjhl3luc6xztrkjyuf2hvuh");
        assert_eq!(s.recovery, "dbc298251c51321b7266e78d1c151c2b62aff8cb95b293096d3463018544face");
        assert_eq!(
            (a.kid.as_str(), a.key.as_str()),
            ("gr2q7gf5lh6pzfdn", "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w")
        );
        assert_eq!(b.kid, "wcpglst7mhjkj7um");
        assert_eq!(hash(&d.bytes()), "ee09a3ff8bcf3cedc98bb3f8590d4686028a44691dc7de37c1e43d43be1f8220");
        assert_eq!(recovery_code(&key(42)), "FLR1-FIVCU-KRKFI-VCUKR-KFIVC-UKRKF-IVCUK-RKFIV-CUKRK-FIVCU-KRKFI-VBDUA");
    }

    /// The apps refuse these Ed25519 keys as small order (`PlaneRoot.ed25519SmallOrder` in apps/mobile), either sign
    /// bit: each must be weak or undecodable here too, so the apps and Rust refuse the same keys.
    #[test]
    fn the_apps_small_order_keys_are_weak() {
        let unhex = |h: &str| -> [u8; 32] {
            let v: Vec<u8> = (0..32).map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap()).collect();
            v.try_into().unwrap()
        };
        let show = |k: &[u8; 32]| k.iter().map(|b| format!("{b:02x}")).collect::<String>();
        for hex in [
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0100000000000000000000000000000000000000000000000000000000000000",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        ] {
            for top in [0u8, 0x80] {
                let mut k = unhex(hex);
                k[31] = (k[31] & 0x7f) | top;
                if let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(&k) {
                    assert!(key.is_weak(), "{}", show(&k));
                }
                assert!(Admin::new(Alg::EdDSA, &k).is_err(), "{}", show(&k));
            }
        }
        // And every point of small order is in that list.
        let listed: Vec<[u8; 32]> = [
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0100000000000000000000000000000000000000000000000000000000000000",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        ]
        .iter()
        .map(|h| unhex(h))
        .collect();
        for p in curve25519_dalek::constants::EIGHT_TORSION {
            let mut c = p.compress().to_bytes();
            c[31] &= 0x7f;
            assert!(listed.contains(&c), "{}", show(&c));
        }
    }
}
