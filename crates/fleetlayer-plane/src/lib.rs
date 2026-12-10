//! A control plane's identity, for federation (`docs/plane-identity.md`): its ID, its keys, the statements that
//! change them, and its signed card. Shared by the signer that holds the keys (`fleetlayer-plane-signer`), the control
//! plane that serves the card, and every peer or phone that checks one.
//!
//! - **The ID** comes from the genesis key and the recovery key's hash, so it never changes: `fp_` and 26 base32
//!   characters of `SHA-256("fleetlayer-plane-id/1" ‖ genesis key ‖ SHA-256(recovery key))`.
//! - **Statements** change the keys, each with a sequence number one more than the last: a rotation (signed by a
//!   current key), a replacement (signed by the recovery key, when every everyday key is lost) and a revocation
//!   (signed by the key it revokes). A peer replays them from the genesis key to know the current keys.
//! - **The public card** carries only the ID, the keys and the history, and lives 24 hours.
//!
//! Everything signed is a domain string, a zero byte, then the canonical JSON of the payload (keys sorted, no spaces,
//! integers only): the same bytes on every side.

pub mod approval;
pub mod attestation;
pub mod chain;
pub mod chain_invite;
pub mod enrol;
pub mod envelope;
pub mod guest;
pub mod hosted;
pub mod join;
pub mod key_log;
pub mod key_log_monitor;
pub mod key_log_read;
pub mod kit;
pub mod link;
pub mod policy;
pub mod policy_read;
pub mod root;
pub mod sas;
pub mod storage;
pub mod support;
pub mod view;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const DOMAIN_ID: &str = "fleetlayer-plane-id/1";
/// The ID's domain on a plane whose recovery key came from its owner's recovery kit (a card that says
/// [`RECOVERY_KIT`]): the mode is part of the ID, so a card can't drop it without failing the ID check (sc-10929).
pub const DOMAIN_ID_KIT: &str = "fleetlayer-plane-id-kit/1";
pub const DOMAIN_CARD: &str = "fleetlayer-plane-card/1";
pub const DOMAIN_ROTATE: &str = "fleetlayer-plane-rotate/1";
pub const DOMAIN_REPLACE: &str = "fleetlayer-plane-replace/1";
pub const DOMAIN_REVOKE: &str = "fleetlayer-plane-revoke/1";
/// How long a card lives.
pub const CARD_LIFE_SECS: i64 = 24 * 3600;
/// How long an old key stays beside its successor after a rotation (none after `--compromised`).
pub const OVERLAP_SECS: i64 = 7 * 24 * 3600;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    B64.encode(bytes)
}

fn unb64(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    B64.decode(s).map_err(|e| format!("not base64url: {e}"))
}

/// RFC 4648 base32, lower case, no padding.
pub fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0u32);
    for b in bytes {
        buf = (buf << 8) | u32::from(*b);
        bits += 8;
        while bits >= 5 {
            out.push(ALPHABET[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

/// A key's ID: the first 16 base32 characters of its SHA-256.
pub fn kid(public: &[u8; 32]) -> String {
    kid_of(public)
}

/// A key's ID for a key of any length (a P-256 point as well as an Ed25519 key): the same rule as [`kid`].
pub fn kid_of(public: &[u8]) -> String {
    base32(&Sha256::digest(public))[..16].to_string()
}

/// The plane's ID, from its genesis key and its recovery key, for a plane set up by hand.
pub fn plane_id(genesis: &[u8; 32], recovery: &[u8; 32]) -> String {
    plane_id_for(genesis, &Sha256::digest(recovery), false)
}

/// The ID of a plane whose recovery key came from its owner's recovery kit (a signer that awaited its owner).
pub fn plane_id_kit(genesis: &[u8; 32], recovery: &[u8; 32]) -> String {
    plane_id_for(genesis, &Sha256::digest(recovery), true)
}

/// The plane's ID, from its genesis key and the recovery key's hash (what a card carries), for a plane set up by hand.
pub fn plane_id_from_hash(genesis: &[u8; 32], recovery_hash: &[u8]) -> String {
    plane_id_for(genesis, recovery_hash, false)
}

/// The plane's ID, from its genesis key, the recovery key's hash and whether that key came from a recovery kit.
pub fn plane_id_for(genesis: &[u8; 32], recovery_hash: &[u8], kit: bool) -> String {
    let mut h = Sha256::new();
    h.update(if kit { DOMAIN_ID_KIT } else { DOMAIN_ID }.as_bytes());
    h.update(genesis);
    h.update(recovery_hash);
    format!("{}{}", if kit { KIT_ID_PREFIX } else { ID_PREFIX }, &base32(&h.finalize())[..26])
}

/// A plane ID's prefix on a plane set up by hand.
pub const ID_PREFIX: &str = "fp_";
/// A plane ID's prefix on a plane whose recovery key came from its owner's recovery kit (sc-10929): the mode shows in
/// the ID, so a reader holding only the ID (an invite, a pin, a device chain) knows to ask for the kit proof.
pub const KIT_ID_PREFIX: &str = "fk_";

/// Whether `s` is shaped like a plane ID, of either kind: its prefix and 26 base32 letters.
pub fn is_plane_id(s: &str) -> bool {
    (s.starts_with(ID_PREFIX) || s.starts_with(KIT_ID_PREFIX))
        && s.len() == 29
        && s[3..].bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

/// Whether `s` is a kit plane's ID ([`KIT_ID_PREFIX`]).
pub fn is_kit_plane_id(s: &str) -> bool {
    is_plane_id(s) && s.starts_with(KIT_ID_PREFIX)
}

/// The bytes signed for a payload under a domain.
pub fn signed_bytes(domain: &str, payload: &Value) -> Vec<u8> {
    let mut out = domain.as_bytes().to_vec();
    out.push(0);
    out.extend(canonical(payload).into_bytes());
    out
}

/// Canonical JSON: object keys sorted, no whitespace. Only integers, strings, booleans, null, arrays and objects are
/// allowed (no floats), so the encoding is the same everywhere.
pub fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let items: Vec<String> =
                keys.iter().map(|k| format!("{}:{}", Value::String((*k).clone()), canonical(&m[k.as_str()]))).collect();
            format!("{{{}}}", items.join(","))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// A key pair the signer holds.
pub struct Key(SigningKey);

impl Key {
    pub fn generate() -> Result<Key, String> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("making a key: {e}"))?;
        Ok(Key(SigningKey::from_bytes(&seed)))
    }

    pub fn from_seed(seed: &[u8; 32]) -> Key {
        Key(SigningKey::from_bytes(seed))
    }

    pub fn seed(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    pub fn kid(&self) -> String {
        kid(&self.public())
    }

    /// A signature over raw bytes, for formats that carry their own domain (a root document's version).
    pub fn sign_raw(&self, msg: &[u8]) -> [u8; 64] {
        self.0.sign(msg).to_bytes()
    }

    pub fn sign(&self, domain: &str, payload: &Value) -> Signed {
        let sig = self.0.sign(&signed_bytes(domain, payload));
        Signed { payload: payload.clone(), kid: self.kid(), sig: b64(&sig.to_bytes()) }
    }
}

/// A payload with its signature and the ID of the key that made it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signed {
    pub payload: Value,
    pub kid: String,
    pub sig: String,
}

/// Check `s` was signed under `domain` by `public`.
pub fn verify(domain: &str, s: &Signed, public: &[u8; 32]) -> Result<(), String> {
    // The key ID it names must be this key's: a signature never stands for another key.
    if s.kid != kid(public) {
        return Err("signed under another key's ID".into());
    }
    let key = VerifyingKey::from_bytes(public).map_err(|e| format!("not an Ed25519 key: {e}"))?;
    let raw: [u8; 64] = unb64(&s.sig)?.try_into().map_err(|_| "a signature is 64 bytes".to_string())?;
    key.verify_strict(&signed_bytes(domain, &s.payload), &Signature::from_bytes(&raw))
        .map_err(|_| "the signature doesn't check out".to_string())
}

/// A public key from base64url: 32 bytes, a valid point written the one way (y below p, as RFC 8032 decodes; dalek
/// alone would take y + p too, which Bouncy Castle and the apps refuse), and not weak (small order).
pub fn public_from_b64(s: &str) -> Result<[u8; 32], String> {
    let bytes: [u8; 32] = unb64(s)?.try_into().map_err(|_| "a public key is 32 bytes".to_string())?;
    let y_at_or_above_p = bytes[31] & 0x7f == 0x7f && bytes[1..31].iter().all(|b| *b == 0xff) && bytes[0] >= 0xed;
    if y_at_or_above_p {
        return Err("not an Ed25519 key: y isn't below p".into());
    }
    let key = VerifyingKey::from_bytes(&bytes).map_err(|e| format!("not an Ed25519 key: {e}"))?;
    if key.is_weak() {
        return Err("a weak (small-order) key".into());
    }
    Ok(bytes)
}

/// How far ahead of the verifier's clock a statement's time may be.
pub const SKEW_SECS: i64 = 300;

pub fn public_b64(p: &[u8; 32]) -> String {
    b64(p)
}

/// One change to the plane's keys, in its history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// A new key, signed by a current key (`old`): the old one stays for the overlap, or none when compromised.
    Rotate { plane: String, seq: u64, old: String, new: String, since: i64, compromised: bool },
    /// Every everyday key replaced by `new`, signed by the recovery key (whose public key comes with it).
    Replace { plane: String, seq: u64, new: String, recovery: String, since: i64 },
    /// A key revoked, signed by that key itself.
    Revoke { plane: String, seq: u64, kid: String, since: i64 },
}

impl Change {
    /// The plane the statement is about: a statement never counts for another plane.
    pub fn plane(&self) -> &str {
        match self {
            Change::Rotate { plane, .. } | Change::Replace { plane, .. } | Change::Revoke { plane, .. } => plane,
        }
    }

    pub fn seq(&self) -> u64 {
        match self {
            Change::Rotate { seq, .. } | Change::Replace { seq, .. } | Change::Revoke { seq, .. } => *seq,
        }
    }
}

/// One of the plane's keys, as the history leaves it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyState {
    pub kid: String,
    pub ed25519: String,
    pub since: i64,
    /// When it stops being accepted: the end of a rotation's overlap, or at once (compromised, revoked, replaced).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

/// The keys a history leaves, replayed from the genesis key, as a verifier sees it at `now`. Every statement must carry
/// the next sequence number, a time no earlier than the one before it and no later than `now` plus [`SKEW_SECS`], and
/// be signed as its kind requires:
/// - a rotation only by a key with no end at all (never one that's overlapping, retired or revoked, whatever time the
///   rotation claims), whose own start is no later than the rotation's;
/// - a replacement only by the recovery key the plane was made with;
/// - a revocation only by the key it revokes. The genesis key's revocation made at setup (seq 0) is taken once,
///   wherever it comes, and ends that key from the start.
///
/// A key brought back (any key ID seen before, the genesis key included) is refused. Anything else is refused,
/// naming the statement.
pub fn replay(genesis: &[u8; 32], recovery_hash: &[u8], history: &[Signed], now: i64) -> Result<Vec<KeyState>, String> {
    replay_for(genesis, recovery_hash, false, history, now)
}

/// [`replay`], for a plane whose recovery key came from a recovery kit when `kit` (its ID is [`plane_id_for`]'s).
pub fn replay_for(
    genesis: &[u8; 32],
    recovery_hash: &[u8],
    kit: bool,
    history: &[Signed],
    now: i64,
) -> Result<Vec<KeyState>, String> {
    if recovery_hash.len() != 32 {
        return Err("a recovery hash is 32 bytes".into());
    }
    let plane = plane_id_for(genesis, recovery_hash, kit);
    let genesis_kid = kid(genesis);
    let mut keys = vec![KeyState { kid: genesis_kid.clone(), ed25519: public_b64(genesis), since: 0, until: None }];
    let mut seen: std::collections::HashSet<String> = [genesis_kid.clone()].into();
    let mut next = 1u64;
    let mut last_since = 0i64;
    let mut genesis_revoked = false;
    for (i, s) in history.iter().enumerate() {
        let change: Change =
            serde_json::from_value(s.payload.clone()).map_err(|e| format!("history entry {i}: {e}"))?;
        let bad = |why: &str| format!("history entry {i}: {why}");
        if change.plane() != plane {
            return Err(bad("a statement about another control plane"));
        }
        if let Change::Revoke { seq: 0, kid: gone, .. } = &change {
            if gone != &genesis_kid || s.kid != genesis_kid {
                return Err(bad("a revocation made at setup can only be the genesis key's own"));
            }
            if genesis_revoked {
                return Err(bad("the genesis key's revocation made at setup comes once"));
            }
            // Its place is fixed, first in the history, so a history that once had it can't drop it unnoticed by a
            // verifier that pinned it (`extends`).
            if i != 0 {
                return Err(bad("the genesis key's revocation made at setup goes first in the history"));
            }
            verify(DOMAIN_REVOKE, s, genesis)?;
            genesis_revoked = true;
            keys[0].until = Some(0);
            continue;
        }
        if change.seq() != next {
            return Err(bad(&format!("seq {}, not {next}: rolled back or out of order", change.seq())));
        }
        next += 1;
        let since = match &change {
            Change::Rotate { since, .. } | Change::Replace { since, .. } | Change::Revoke { since, .. } => *since,
        };
        if since < 0 || since < last_since || since > now + SKEW_SECS {
            return Err(bad("its time is before the statement before it, negative, or in the future"));
        }
        last_since = since;
        let mut add = |new: &str, keys: &mut Vec<KeyState>| -> Result<(), String> {
            let public = public_from_b64(new)?;
            let k = kid(&public);
            if !seen.insert(k.clone()) {
                return Err(bad("brings back a key the control plane has had before"));
            }
            keys.push(KeyState { kid: k, ed25519: new.to_string(), since, until: None });
            Ok(())
        };
        match &change {
            Change::Rotate { old, new, compromised, .. } => {
                if &s.kid != old {
                    return Err(bad("a rotation signed by a key other than the one it rotates"));
                }
                let signer = keys
                    .iter()
                    .find(|k| &k.kid == old && k.until.is_none() && k.since <= since)
                    .ok_or_else(|| bad("rotated by a key that isn't current with no end"))?;
                verify(DOMAIN_ROTATE, s, &public_from_b64(&signer.ed25519)?)?;
                let until = if *compromised { since } else { since + OVERLAP_SECS };
                for k in keys.iter_mut().filter(|k| &k.kid == old) {
                    k.until = Some(until);
                }
                add(new, &mut keys)?;
            }
            Change::Replace { new, recovery, .. } => {
                let recovery_key = public_from_b64(recovery)?;
                if Sha256::digest(recovery_key).as_slice() != recovery_hash {
                    return Err(bad("signed by a recovery key this control plane wasn't made with"));
                }
                verify(DOMAIN_REPLACE, s, &recovery_key)?;
                for k in keys.iter_mut() {
                    k.until = Some(k.until.map_or(since, |u| u.min(since)));
                }
                add(new, &mut keys)?;
            }
            Change::Revoke { kid: gone, .. } => {
                if &s.kid != gone {
                    return Err(bad("a revocation not signed by the key it revokes"));
                }
                // Only a key still live then: an ended key can't burn a sequence number.
                let k = keys
                    .iter()
                    .find(|k| &k.kid == gone && k.since <= since && k.until.is_none_or(|u| u > since))
                    .ok_or_else(|| bad("a revocation by a key that had already ended"))?;
                verify(DOMAIN_REVOKE, s, &public_from_b64(&k.ed25519)?)?;
                for k in keys.iter_mut().filter(|k| &k.kid == gone) {
                    k.until = Some(k.until.map_or(since, |u| u.min(since)));
                }
            }
        }
    }
    Ok(keys)
}

/// Two statements that both follow `prefix` (each replays after it, signatures checked) with the same sequence
/// number and different contents: whoever made them is equivocating, and a peer suspends the plane (federation, stage
/// 2). The setup revocation (seq 0) is never equivocation.
pub fn equivocates(
    genesis: &[u8; 32],
    recovery_hash: &[u8],
    prefix: &[Signed],
    a: &Signed,
    b: &Signed,
    now: i64,
) -> bool {
    let seq = |s: &Signed| s.payload["seq"].as_u64().filter(|n| *n > 0);
    if seq(a).is_none() || seq(a) != seq(b) || a.payload == b.payload {
        return false;
    }
    let after = |s: &Signed| {
        let mut h = prefix.to_vec();
        h.push(s.clone());
        replay(genesis, recovery_hash, &h, now).is_ok()
    };
    after(a) && after(b)
}

/// Whether `new` extends `pinned`: the same statements in the same order, then more. A verifier keeps the whole
/// history it accepted (never only its highest seq) and takes a new one only when it extends it, so a history cut back
/// to before a `--compromised` rotation, a replacement or a revocation is refused. The one allowed difference: the
/// genesis key's revocation made at setup arriving first, in front of a history pinned without it.
pub fn extends(pinned: &[Signed], new: &[Signed]) -> bool {
    let is_setup_revoke = |s: &Signed| s.payload["kind"] == "revoke" && s.payload["seq"] == 0;
    let new = match (new.first(), pinned.first()) {
        (Some(f), p) if is_setup_revoke(f) && !p.is_some_and(is_setup_revoke) => &new[1..],
        _ => new,
    };
    new.len() >= pinned.len() && new[..pinned.len()] == pinned[..]
}

/// A card's `recovery` on a plane whose recovery key came from its owner's recovery kit.
pub const RECOVERY_KIT: &str = "kit";

/// The public card: the plane's ID, its genesis key and recovery hash (from which the ID is checked), its history and
/// the keys that leaves, and when it was issued and expires. Nothing else: names, addresses and the sign-in issuer go
/// only over an authenticated link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub v: u32,
    pub id: String,
    pub genesis: String,
    pub recovery_hash: String,
    /// `Some("kit")` ([`RECOVERY_KIT`]) on a plane its owner's app set up (a signer that awaited its owner): the
    /// recovery key behind `recovery_hash` came from the owner's recovery kit, so the root's version 1 must come with
    /// a kit proof that checks against this card ([`kit::check_served`]). Left out on a plane set up by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    pub history: Vec<Signed>,
    pub keys: Vec<KeyState>,
    pub issued: i64,
    pub expires: i64,
}

/// A card that checks out, and the key that signed it. On its own this is no protection against rollback: a thief
/// holding an old key can serve a card with the history as it stood before that key was retired. A verifier must also
/// keep the history it accepted and take only one that [`extends`] it.
pub fn check_card(signed: &Signed, now: i64) -> Result<Card, String> {
    let card: Card = serde_json::from_value(signed.payload.clone()).map_err(|e| format!("not a card: {e}"))?;
    if card.v != 1 {
        return Err(format!("a card of version {}, and this side reads version 1", card.v));
    }
    let genesis = public_from_b64(&card.genesis)?;
    let recovery_hash = unb64(&card.recovery_hash)?;
    if recovery_hash.len() != 32 {
        return Err("a recovery hash is 32 bytes".into());
    }
    if let Some(r) = &card.recovery
        && r != RECOVERY_KIT
    {
        return Err(format!("a card whose recovery is {r:?}, and this side knows only {RECOVERY_KIT:?}"));
    }
    let kit = card.recovery.is_some();
    if plane_id_for(&genesis, &recovery_hash, kit) != card.id {
        return Err("the card's ID doesn't come from its keys".into());
    }
    let keys = replay_for(&genesis, &recovery_hash, kit, &card.history, now)?;
    if keys != card.keys {
        return Err("the card's keys aren't what its history leaves".into());
    }
    if card.expires <= now {
        return Err("the card has expired".into());
    }
    if card.issued < 0 || card.issued > now + SKEW_SECS || card.expires - card.issued > CARD_LIFE_SECS {
        return Err("the card's times are wrong".into());
    }
    let signer = keys
        .iter()
        .find(|k| k.kid == signed.kid && k.since <= now + SKEW_SECS && k.until.is_none_or(|u| u > now))
        .ok_or_else(|| "the card wasn't signed by one of its current keys".to_string())?;
    verify(DOMAIN_CARD, signed, &public_from_b64(&signer.ed25519)?)?;
    Ok(card)
}

/// Make a signed change of `kind` with the next sequence number.
pub fn rotation(plane: &str, old: &Key, new: &[u8; 32], seq: u64, since: i64, compromised: bool) -> Signed {
    let c = Change::Rotate { plane: plane.into(), seq, old: old.kid(), new: public_b64(new), since, compromised };
    old.sign(DOMAIN_ROTATE, &serde_json::to_value(c).unwrap_or_default())
}

pub fn replacement(plane: &str, recovery: &Key, new: &[u8; 32], seq: u64, since: i64) -> Signed {
    let c = Change::Replace {
        plane: plane.into(),
        seq,
        new: public_b64(new),
        recovery: public_b64(&recovery.public()),
        since,
    };
    recovery.sign(DOMAIN_REPLACE, &serde_json::to_value(c).unwrap_or_default())
}

pub fn revocation(plane: &str, key: &Key, seq: u64, since: i64) -> Signed {
    let c = Change::Revoke { plane: plane.into(), seq, kid: key.kid(), since };
    key.sign(DOMAIN_REVOKE, &serde_json::to_value(c).unwrap_or_default())
}

pub fn recovery_hash_b64(recovery: &[u8; 32]) -> String {
    b64(&Sha256::digest(recovery))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// A plane's ID from its card's genesis key and recovery hash: the apps check a card's ID the same way
    /// (apps/mobile/shared PlaneRootTests), against this value.
    #[test]
    fn a_plane_id_from_fixed_keys() {
        assert_eq!(plane_id_from_hash(&[1; 32], &[2; 32]), "fp_6xivncmyupqlp7upwdevwlwkg4");
        // A kit plane's ID, from the same keys: another ID, so its card can't pass for a plane set up by hand.
        let kit = plane_id_for(&[1; 32], &[2; 32], true);
        assert_eq!(kit, KIT_ID_VECTOR);
        assert!(is_plane_id(&kit) && is_kit_plane_id(&kit) && !is_kit_plane_id("fp_6xivncmyupqlp7upwdevwlwkg4"));
        assert!(is_plane_id("fp_6xivncmyupqlp7upwdevwlwkg4") && !is_plane_id("fx_6xivncmyupqlp7upwdevwlwkg4"));
    }

    /// For the apps: the kit-mode ID of genesis 01…01 and recovery hash 02…02.
    const KIT_ID_VECTOR: &str = "fk_wojf2lwywkuu6tc4pp6jmtjgti";

    /// The vectors the phone checks its IDs against (tests/fixtures/plane-id-vectors.json) are this side's IDs.
    #[test]
    fn the_plane_id_vectors_are_this_sides() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/plane-id-vectors.json")).unwrap();
        let cases = v["cases"].as_array().unwrap();
        assert!(cases.iter().any(|c| c["kit"] == true) && cases.iter().any(|c| c["kit"] == false));
        for c in cases {
            let genesis: [u8; 32] = unb64(c["genesis"].as_str().unwrap()).unwrap().try_into().unwrap();
            let rh = unb64(c["recovery_hash"].as_str().unwrap()).unwrap();
            assert_eq!(plane_id_for(&genesis, &rh, c["kit"].as_bool().unwrap()), c["id"].as_str().unwrap(), "{c}");
        }
    }

    struct P {
        g: Key,
        r: Key,
        rh: Vec<u8>,
        id: String,
    }

    fn plane() -> P {
        let (g, r) = (Key::generate().unwrap(), Key::generate().unwrap());
        let rh = Sha256::digest(r.public()).to_vec();
        let id = plane_id(&g.public(), &r.public());
        P { g, r, rh, id }
    }

    impl P {
        fn replay(&self, h: &[Signed]) -> Result<Vec<KeyState>, String> {
            replay(&self.g.public(), &self.rh, h, NOW)
        }
        fn rot(&self, old: &Key, new: &Key, seq: u64, since: i64, comp: bool) -> Signed {
            rotation(&self.id, old, &new.public(), seq, since, comp)
        }
        fn card(&self, history: Vec<Signed>, signer: &Key) -> Signed {
            let keys = self.replay(&history).unwrap();
            let card = Card {
                v: 1,
                id: self.id.clone(),
                genesis: public_b64(&self.g.public()),
                recovery_hash: recovery_hash_b64(&self.r.public()),
                recovery: None,
                history,
                keys,
                issued: NOW,
                expires: NOW + CARD_LIFE_SECS,
            };
            signer.sign(DOMAIN_CARD, &serde_json::to_value(card).unwrap())
        }
    }

    /// sc-10929: a card's kit mode is part of its plane's ID, so neither dropping `recovery` from a kit plane's card
    /// nor adding it to a hand-set-up one passes, even signed with the plane's own key.
    #[test]
    fn a_cards_kit_mode_is_bound_into_its_id() {
        let p = plane();
        let with = |id: &str, recovery: Option<&str>| {
            let card = Card {
                v: 1,
                id: id.into(),
                genesis: public_b64(&p.g.public()),
                recovery_hash: recovery_hash_b64(&p.r.public()),
                recovery: recovery.map(str::to_string),
                history: vec![],
                keys: replay_for(&p.g.public(), &p.rh, recovery.is_some(), &[], NOW).unwrap(),
                issued: NOW,
                expires: NOW + CARD_LIFE_SECS,
            };
            check_card(&p.g.sign(DOMAIN_CARD, &serde_json::to_value(card).unwrap()), NOW)
        };
        let kit_id = plane_id_kit(&p.g.public(), &p.r.public());
        assert_ne!(kit_id, p.id);
        assert_eq!(with(&kit_id, Some(RECOVERY_KIT)).unwrap().id, kit_id);
        assert!(with(&kit_id, None).unwrap_err().contains("doesn't come from its keys"), "the kit mode dropped");
        assert!(with(&p.id, Some(RECOVERY_KIT)).unwrap_err().contains("doesn't come from its keys"), "kit added");
        assert!(with(&p.id, None).is_ok());
        assert!(with(&kit_id, Some("other")).unwrap_err().contains("knows only"));
        // A kit plane's history names its kit ID: a rotation signed for the hand-set-up ID doesn't replay there.
        let k2 = Key::generate().unwrap();
        let hand_rot = p.rot(&p.g, &k2, 1, NOW, false);
        assert!(
            replay_for(&p.g.public(), &p.rh, true, &[hand_rot], NOW).unwrap_err().contains("another control plane")
        );
    }

    fn refused(r: Result<Vec<KeyState>, String>, says: &str) {
        let e = r.expect_err("refused");
        assert!(e.contains(says), "expected {says:?}, got {e:?}");
    }

    fn key() -> Key {
        Key::generate().unwrap()
    }

    #[test]
    fn the_id_comes_from_the_keys_and_a_card_checks_out() {
        let p = plane();
        assert!(p.id.starts_with("fp_") && p.id.len() == 29, "{}", p.id);
        let card = p.card(vec![], &p.g);
        assert_eq!(check_card(&card, NOW).unwrap().id, p.id);
        assert!(check_card(&card, NOW + CARD_LIFE_SECS).unwrap_err().contains("expired"));
        let mut forged = card.clone();
        forged.payload["issued"] = serde_json::json!(NOW + 1);
        assert!(check_card(&forged, NOW).unwrap_err().contains("doesn't check out"));
        let mut other_kid = card.clone();
        other_kid.kid = "aaaaaaaaaaaaaaaa".into();
        assert!(check_card(&other_kid, NOW).unwrap_err().contains("current keys"));
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":[1,2],"c":"x"}}"#).unwrap();
        assert_eq!(canonical(&a), r#"{"a":{"c":"x","d":[1,2]},"b":1}"#);
        assert!(public_from_b64(&public_b64(&[0u8; 32])).unwrap_err().contains("weak"));
        // y + p for a point dalek would decode (y = 3): refused, as Bouncy Castle and the apps refuse it.
        let mut over = [0xffu8; 32];
        over[0] = 0xf0;
        over[31] = 0x7f;
        assert!(VerifyingKey::from_bytes(&over).is_ok());
        assert!(public_from_b64(&public_b64(&over)).unwrap_err().contains("below p"));
        refused(replay(&p.g.public(), &[0u8; 16], &[], NOW), "32 bytes");
    }

    #[test]
    fn rotation_replacement_and_revocation_replay_in_order() {
        let p = plane();
        let (k2, k3) = (key(), key());
        let rot = p.rot(&p.g, &k2, 1, 100, false);
        let ks = p.replay(std::slice::from_ref(&rot)).unwrap();
        assert_eq!((ks[0].until, ks[1].kid.clone()), (Some(100 + OVERLAP_SECS), k2.kid()));
        refused(p.replay(&[rot.clone(), p.rot(&k2, &k3, 1, 200, false)]), "rolled back");
        let ks = p.replay(&[rot.clone(), replacement(&p.id, &p.r, &k3.public(), 2, 300)]).unwrap();
        assert!(ks[..2].iter().all(|k| k.until.is_some_and(|u| u <= 300)) && ks[2].until.is_none());
        refused(p.replay(&[rot.clone(), replacement(&p.id, &key(), &k3.public(), 2, 300)]), "recovery key");
        assert_eq!(p.replay(&[revocation(&p.id, &p.g, 1, 50)]).unwrap()[0].until, Some(50));
        // A statement about another plane doesn't count here.
        let other = plane();
        refused(p.replay(&[rotation(&other.id, &p.g, &k2.public(), 1, 100, false)]), "another control plane");
    }

    /// A stolen old key can't rotate itself back after --compromised, the setup revocation or a recovery
    /// replacement, whatever date it puts on the rotation, and can't rotate during an overlap.
    #[test]
    fn a_stolen_old_key_cant_rotate_itself_back() {
        let p = plane();
        let (k2, evil) = (key(), key());
        let comp = p.rot(&p.g, &k2, 1, 1000, true);
        refused(p.replay(&[comp.clone(), p.rot(&p.g, &evil, 2, 999, false)]), "time is before");
        refused(p.replay(&[comp, p.rot(&p.g, &evil, 2, 1001, false)]), "isn't current with no end");
        let setup = revocation(&p.id, &p.g, 0, 0);
        refused(p.replay(&[setup.clone(), p.rot(&p.g, &evil, 1, -1, false)]), "negative");
        refused(p.replay(&[setup, p.rot(&p.g, &evil, 1, 5, false)]), "isn't current with no end");
        let rot = p.rot(&p.g, &k2, 1, 100, false);
        let rep = replacement(&p.id, &p.r, &key().public(), 2, 2000);
        refused(p.replay(&[rot.clone(), rep.clone(), p.rot(&k2, &evil, 3, 1999, false)]), "time is before");
        refused(p.replay(&[rot.clone(), rep, p.rot(&k2, &evil, 3, 2001, false)]), "isn't current with no end");
        refused(p.replay(&[rot.clone(), p.rot(&p.g, &evil, 2, 200, false)]), "isn't current with no end");
        refused(p.replay(&[p.rot(&p.g, &k2, 1, NOW + 3600, false)]), "future");
        refused(p.replay(&[rot, p.rot(&k2, &key(), 2, 50, false)]), "time is before");
    }

    #[test]
    fn signers_must_be_the_keys_the_statements_name() {
        let p = plane();
        let (k2, k3) = (key(), key());
        let rot = p.rot(&p.g, &k2, 1, 100, true);
        // A rotation of `old` signed by another (live) key.
        let mut wrong = rotation(&p.id, &k2, &k3.public(), 2, 200, false);
        wrong.payload["old"] = serde_json::json!(p.g.kid());
        refused(p.replay(&[rot.clone(), wrong]), "other than the one it rotates");
        // A revocation naming one key, signed by another.
        let mut not_its_own = revocation(&p.id, &k2, 2, 200);
        not_its_own.payload["kid"] = serde_json::json!(k3.kid());
        refused(p.replay(&[rot.clone(), not_its_own]), "not signed by the key it revokes");
        // A revocation by a key that had ended: it can't burn a sequence number.
        refused(p.replay(&[rot.clone(), revocation(&p.id, &p.g, 2, 200)]), "already ended");
        // The setup revocation: only genesis's own, only once, only first.
        let mut names_other = revocation(&p.id, &p.g, 0, 0);
        names_other.payload["kid"] = serde_json::json!(k2.kid());
        refused(p.replay(&[names_other]), "genesis key's own");
        let setup = revocation(&p.id, &p.g, 0, 0);
        refused(p.replay(&[setup.clone(), setup.clone()]), "comes once");
        refused(p.replay(&[rot.clone(), setup.clone()]), "goes first");
        assert_eq!(p.replay(std::slice::from_ref(&setup)).unwrap()[0].until, Some(0));
        // Once revoked at setup, the genesis key can't rotate at all.
        refused(p.replay(&[setup, rot]), "isn't current with no end");
    }

    #[test]
    fn keys_never_come_back() {
        let p = plane();
        let (k2, k3) = (key(), key());
        let rot = p.rot(&p.g, &k2, 1, 100, false);
        let to3 = p.rot(&k2, &k3, 2, 200, true);
        refused(p.replay(&[rot.clone(), to3.clone(), p.rot(&k3, &p.g, 3, 300, false)]), "had before");
        refused(p.replay(&[rot, to3, p.rot(&k3, &k2, 3, 300, false)]), "had before");
    }

    /// Rollback by cutting the history back is caught only by keeping the history accepted (`extends`); equivocation
    /// is two statements both valid after the same prefix.
    #[test]
    fn a_pinned_history_refuses_cut_backs_and_forks() {
        let p = plane();
        let (k2, k3, evil) = (key(), key(), key());
        let rot = p.rot(&p.g, &k2, 1, 100, false);
        let comp = p.rot(&k2, &k3, 2, 200, true);
        let pinned = vec![rot.clone(), comp.clone()];
        assert!(
            extends(&pinned, &pinned)
                && extends(&pinned, &[rot.clone(), comp.clone(), p.rot(&k3, &key(), 3, 300, false)])
        );
        assert!(!extends(&pinned, std::slice::from_ref(&rot)), "cut back to before --compromised");
        // An equal-length fork: same seq 2, another statement.
        let fork = vec![rot.clone(), p.rot(&k2, &evil, 2, 200, false)];
        assert!(!extends(&pinned, &fork));
        assert!(equivocates(&p.g.public(), &p.rh, std::slice::from_ref(&rot), &comp, &fork[1], NOW));
        // The same statement signed again (same contents) isn't equivocation.
        assert!(!equivocates(&p.g.public(), &p.rh, std::slice::from_ref(&rot), &comp, &comp, NOW));
        // A statement that doesn't replay after the prefix (an ended key's) isn't equivocation either.
        let by_ended = revocation(&p.id, &p.g, 2, 100 + OVERLAP_SECS + 10);
        assert!(!equivocates(&p.g.public(), &p.rh, std::slice::from_ref(&rot), &comp, &by_ended, NOW));
        // The setup revocation may arrive first, in front of a history pinned without it, and can't be dropped later.
        let setup = revocation(&p.id, &p.g, 0, 0);
        let with = vec![setup.clone(), rot.clone(), comp.clone()];
        assert!(extends(&pinned, &with));
        assert!(!extends(&with, &pinned), "dropping it is refused");
    }

    #[test]
    fn a_card_signed_by_a_retired_key_is_refused() {
        let p = plane();
        let k2 = key();
        let comp = p.rot(&p.g, &k2, 1, NOW - 10, true);
        assert!(check_card(&p.card(vec![comp.clone()], &p.g), NOW).unwrap_err().contains("current keys"));
        assert!(check_card(&p.card(vec![comp], &k2), NOW).is_ok());
    }
}
