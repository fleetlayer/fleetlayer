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

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const DOMAIN_ID: &str = "fleetlayer-plane-id/1";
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
fn base32(bytes: &[u8]) -> String {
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
    base32(&Sha256::digest(public))[..16].to_string()
}

/// The plane's ID, from its genesis key and its recovery key.
pub fn plane_id(genesis: &[u8; 32], recovery: &[u8; 32]) -> String {
    let recovery_hash = Sha256::digest(recovery);
    let mut h = Sha256::new();
    h.update(DOMAIN_ID.as_bytes());
    h.update(genesis);
    h.update(recovery_hash);
    format!("fp_{}", &base32(&h.finalize())[..26])
}

/// The plane's ID, from its genesis key and the recovery key's hash (what a card carries).
pub fn plane_id_from_hash(genesis: &[u8; 32], recovery_hash: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(DOMAIN_ID.as_bytes());
    h.update(genesis);
    h.update(recovery_hash);
    format!("fp_{}", &base32(&h.finalize())[..26])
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

/// A public key from base64url: 32 bytes, a valid point, and not weak (small order).
pub fn public_from_b64(s: &str) -> Result<[u8; 32], String> {
    let bytes: [u8; 32] = unb64(s)?.try_into().map_err(|_| "a public key is 32 bytes".to_string())?;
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
    Rotate { seq: u64, old: String, new: String, since: i64, compromised: bool },
    /// Every everyday key replaced by `new`, signed by the recovery key (whose public key comes with it).
    Replace { seq: u64, new: String, recovery: String, since: i64 },
    /// A key revoked, signed by that key itself.
    Revoke { seq: u64, kid: String, since: i64 },
}

impl Change {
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
    if recovery_hash.len() != 32 {
        return Err("a recovery hash is 32 bytes".into());
    }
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
        if let Change::Revoke { seq: 0, kid: gone, .. } = &change {
            if gone != &genesis_kid || s.kid != genesis_kid {
                return Err(bad("a revocation made at setup can only be the genesis key's own"));
            }
            if genesis_revoked {
                return Err(bad("the genesis key's revocation made at setup comes once"));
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
                return Err(bad("brings back a key the plane has had before"));
            }
            keys.push(KeyState { kid: k, ed25519: new.to_string(), since, until: None });
            Ok(())
        };
        match &change {
            Change::Rotate { old, new, compromised, .. } => {
                let signer = keys
                    .iter()
                    .find(|k| &k.kid == old && k.kid == s.kid && k.until.is_none() && k.since <= since)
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
                    return Err(bad("signed by a recovery key this plane wasn't made with"));
                }
                verify(DOMAIN_REPLACE, s, &recovery_key)?;
                for k in keys.iter_mut() {
                    k.until = Some(k.until.map_or(since, |u| u.min(since)));
                }
                add(new, &mut keys)?;
            }
            Change::Revoke { kid: gone, .. } => {
                let k = keys
                    .iter()
                    .find(|k| &k.kid == gone && k.kid == s.kid)
                    .ok_or_else(|| bad("a revocation not signed by the key it revokes"))?;
                verify(DOMAIN_REVOKE, s, &public_from_b64(&k.ed25519)?)?;
                for k in keys.iter_mut().filter(|k| &k.kid == gone) {
                    k.until = Some(k.until.map_or(since, |u| u.min(since)));
                }
            }
        }
    }
    Ok(keys)
}

/// Two statements with the same sequence number that differ: whoever made them is equivocating, and a peer suspends
/// the plane (federation, stage 2).
pub fn equivocates(a: &Signed, b: &Signed) -> bool {
    let seq = |s: &Signed| s.payload["seq"].as_u64().filter(|n| *n > 0);
    seq(a).is_some() && seq(a) == seq(b) && a.payload != b.payload
}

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
    pub history: Vec<Signed>,
    pub keys: Vec<KeyState>,
    pub issued: i64,
    pub expires: i64,
}

/// A card that checks out, and the key that signed it.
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
    if plane_id_from_hash(&genesis, &recovery_hash) != card.id {
        return Err("the card's ID doesn't come from its keys".into());
    }
    let keys = replay(&genesis, &recovery_hash, &card.history, now)?;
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
pub fn rotation(old: &Key, new: &[u8; 32], seq: u64, since: i64, compromised: bool) -> Signed {
    let c = Change::Rotate { seq, old: old.kid(), new: public_b64(new), since, compromised };
    old.sign(DOMAIN_ROTATE, &serde_json::to_value(c).unwrap_or_default())
}

pub fn replacement(recovery: &Key, new: &[u8; 32], seq: u64, since: i64) -> Signed {
    let c = Change::Replace { seq, new: public_b64(new), recovery: public_b64(&recovery.public()), since };
    recovery.sign(DOMAIN_REPLACE, &serde_json::to_value(c).unwrap_or_default())
}

pub fn revocation(key: &Key, seq: u64, since: i64) -> Signed {
    let c = Change::Revoke { seq, kid: key.kid(), since };
    key.sign(DOMAIN_REVOKE, &serde_json::to_value(c).unwrap_or_default())
}

pub fn recovery_hash_b64(recovery: &[u8; 32]) -> String {
    b64(&Sha256::digest(recovery))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn card_for(genesis: &Key, recovery: &[u8; 32], history: Vec<Signed>, signer: &Key, now: i64) -> Signed {
        let rh = Sha256::digest(recovery).to_vec();
        let keys = replay(&genesis.public(), &rh, &history, now).unwrap();
        let card = Card {
            v: 1,
            id: plane_id(&genesis.public(), recovery),
            genesis: public_b64(&genesis.public()),
            recovery_hash: recovery_hash_b64(recovery),
            history,
            keys,
            issued: now,
            expires: now + CARD_LIFE_SECS,
        };
        signer.sign(DOMAIN_CARD, &serde_json::to_value(card).unwrap())
    }

    fn keys() -> (Key, Key, Vec<u8>) {
        let (g, r) = (Key::generate().unwrap(), Key::generate().unwrap());
        let rh = Sha256::digest(r.public()).to_vec();
        (g, r, rh)
    }

    #[test]
    fn the_id_comes_from_the_keys_and_a_card_checks_out() {
        let (g, r, _) = keys();
        let id = plane_id(&g.public(), &r.public());
        assert!(id.starts_with("fp_") && id.len() == 29, "{id}");
        let card = card_for(&g, &r.public(), vec![], &g, NOW);
        assert_eq!(check_card(&card, NOW).unwrap().id, id);
        assert!(check_card(&card, NOW + CARD_LIFE_SECS).unwrap_err().contains("expired"));
        let mut forged = card.clone();
        forged.payload["issued"] = serde_json::json!(NOW + 1);
        assert!(check_card(&forged, NOW).is_err(), "a changed card doesn't verify");
        let mut other_kid = card.clone();
        other_kid.kid = "aaaaaaaaaaaaaaaa".into();
        assert!(check_card(&other_kid, NOW).is_err(), "the kid is bound to the key");
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":[1,2],"c":"x"}}"#).unwrap();
        assert_eq!(canonical(&a), r#"{"a":{"c":"x","d":[1,2]},"b":1}"#);
        // A weak key and a short recovery hash are refused.
        assert!(public_from_b64(&public_b64(&[0u8; 32])).is_err());
        assert!(replay(&g.public(), &[0u8; 16], &[], NOW).is_err());
    }

    #[test]
    fn rotation_replacement_and_revocation_replay_in_order() {
        let (g, r, rh) = keys();
        let k2 = Key::generate().unwrap();
        let rot = rotation(&g, &k2.public(), 1, 100, false);
        let ks = replay(&g.public(), &rh, std::slice::from_ref(&rot), NOW).unwrap();
        assert_eq!((ks[0].until, ks[1].kid.clone()), (Some(100 + OVERLAP_SECS), k2.kid()));
        let stranger = Key::generate().unwrap();
        assert!(replay(&g.public(), &rh, &[rotation(&stranger, &k2.public(), 1, 100, false)], NOW).is_err());
        let again = rotation(&k2, &Key::generate().unwrap().public(), 1, 200, false);
        assert!(replay(&g.public(), &rh, &[rot.clone(), again], NOW).unwrap_err().contains("rolled back"));
        let k3 = Key::generate().unwrap();
        let ks = replay(&g.public(), &rh, &[rot.clone(), replacement(&r, &k3.public(), 2, 300)], NOW).unwrap();
        assert!(ks[..2].iter().all(|k| k.until.is_some_and(|u| u <= 300)) && ks[2].until.is_none());
        let fake = Key::generate().unwrap();
        assert!(
            replay(&g.public(), &rh, &[rot.clone(), replacement(&fake, &k3.public(), 2, 300)], NOW)
                .unwrap_err()
                .contains("recovery key")
        );
        assert_eq!(replay(&g.public(), &rh, &[revocation(&g, 1, 50)], NOW).unwrap()[0].until, Some(50));
        let other = rotation(&g, &Key::generate().unwrap().public(), 1, 100, false);
        assert!(equivocates(&rot, &other) && !equivocates(&rot, &rot));
        assert!(!equivocates(&revocation(&g, 0, 0), &revocation(&k2, 0, 0)), "seq 0 isn't equivocation");
    }

    /// The review's critical finding: a stolen old key signing a rotation dated just before its own end must never
    /// become current again, after --compromised, after the setup revocation, or after a recovery replacement.
    #[test]
    fn a_stolen_old_key_cant_rotate_itself_back() {
        let (g, r, rh) = keys();
        let (k2, evil) = (Key::generate().unwrap(), Key::generate().unwrap());
        // After --compromised at 1000: g signs a rotation dated 999.
        let comp = rotation(&g, &k2.public(), 1, 1000, true);
        let back = rotation(&g, &evil.public(), 2, 999, false);
        assert!(replay(&g.public(), &rh, &[comp.clone(), back], NOW).is_err(), "dated before the one before it");
        let later = rotation(&g, &evil.public(), 2, 1001, false);
        assert!(replay(&g.public(), &rh, &[comp, later], NOW).is_err(), "g has an end: it can't rotate");
        // After the setup revocation of g (seq 0): g signs a rotation dated -1, or any time.
        let setup = revocation(&g, 0, 0);
        assert!(replay(&g.public(), &rh, &[setup.clone(), rotation(&g, &evil.public(), 1, -1, false)], NOW).is_err());
        assert!(replay(&g.public(), &rh, &[setup.clone(), rotation(&g, &evil.public(), 1, 5, false)], NOW).is_err());
        // After a recovery replacement at 2000: the old key k2 signs a rotation dated 1999, or 2001.
        let rot = rotation(&g, &k2.public(), 1, 100, false);
        let rep = replacement(&r, &Key::generate().unwrap().public(), 2, 2000);
        for t in [1999, 2001] {
            let h = [rot.clone(), rep.clone(), rotation(&k2, &evil.public(), 3, t, false)];
            assert!(replay(&g.public(), &rh, &h, NOW).is_err(), "at {t}");
        }
        // During a normal overlap the old key can't rotate either (it has an end).
        let during = rotation(&g, &evil.public(), 2, 200, false);
        assert!(replay(&g.public(), &rh, &[rot.clone(), during], NOW).is_err());
        // Times: negative, before the signing key's own start, or in the future are refused.
        assert!(replay(&g.public(), &rh, &[rotation(&g, &k2.public(), 1, -5, false)], NOW).is_err());
        assert!(replay(&g.public(), &rh, &[rotation(&g, &k2.public(), 1, NOW + 3600, false)], NOW).is_err());
        let k3 = Key::generate().unwrap();
        let early = rotation(&k2, &k3.public(), 2, 50, false);
        assert!(replay(&g.public(), &rh, &[rot.clone(), early], NOW).is_err(), "k2 started at 100");
    }

    #[test]
    fn the_setup_revocation_is_the_genesis_keys_once_and_keys_never_come_back() {
        let (g, _, rh) = keys();
        let k2 = Key::generate().unwrap();
        let rot = rotation(&g, &k2.public(), 1, 100, false);
        assert!(replay(&g.public(), &rh, &[rot.clone(), revocation(&k2, 0, 0)], NOW).is_err(), "only genesis");
        let setup = revocation(&g, 0, 0);
        assert!(replay(&g.public(), &rh, &[rot.clone(), setup.clone(), setup.clone()], NOW).is_err(), "once");
        assert_eq!(replay(&g.public(), &rh, &[rot.clone(), setup], NOW).unwrap()[0].until, Some(0));
        // A rotation back to a key the plane had (genesis included) is refused.
        let k3 = Key::generate().unwrap();
        let to3 = rotation(&k2, &k3.public(), 2, 200, true);
        let back_to_g = rotation(&k3, &g.public(), 3, 300, false);
        assert!(replay(&g.public(), &rh, &[rot.clone(), to3.clone(), back_to_g], NOW).unwrap_err().contains("before"));
        let back_to_2 = rotation(&k3, &k2.public(), 3, 300, false);
        assert!(replay(&g.public(), &rh, &[rot, to3, back_to_2], NOW).is_err());
    }

    #[test]
    fn a_card_signed_by_a_retired_key_is_refused() {
        let (g, r, _) = keys();
        let k2 = Key::generate().unwrap();
        let comp = rotation(&g, &k2.public(), 1, NOW - 10, true);
        let by_old = card_for(&g, &r.public(), vec![comp.clone()], &g, NOW);
        assert!(check_card(&by_old, NOW).unwrap_err().contains("current keys"));
        assert!(check_card(&card_for(&g, &r.public(), vec![comp], &k2, NOW), NOW).is_ok());
    }
}
