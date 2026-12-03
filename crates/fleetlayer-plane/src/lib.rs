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

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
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
    let key = VerifyingKey::from_bytes(public).map_err(|e| format!("not an Ed25519 key: {e}"))?;
    let raw: [u8; 64] = unb64(&s.sig)?.try_into().map_err(|_| "a signature is 64 bytes".to_string())?;
    key.verify(&signed_bytes(domain, &s.payload), &Signature::from_bytes(&raw))
        .map_err(|_| "the signature doesn't check out".to_string())
}

pub fn public_from_b64(s: &str) -> Result<[u8; 32], String> {
    unb64(s)?.try_into().map_err(|_| "a public key is 32 bytes".to_string())
}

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

    fn domain(&self) -> &'static str {
        match self {
            Change::Rotate { .. } => DOMAIN_ROTATE,
            Change::Replace { .. } => DOMAIN_REPLACE,
            Change::Revoke { .. } => DOMAIN_REVOKE,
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

/// The keys a history leaves, replayed from the genesis key. Every statement must carry the next sequence number and
/// be signed as its kind requires; anything else is refused, naming the statement.
pub fn replay(genesis: &[u8; 32], recovery_hash: &[u8], history: &[Signed]) -> Result<Vec<KeyState>, String> {
    let mut keys = vec![KeyState { kid: kid(genesis), ed25519: public_b64(genesis), since: 0, until: None }];
    let mut next = 1u64;
    for (i, s) in history.iter().enumerate() {
        let change: Change =
            serde_json::from_value(s.payload.clone()).map_err(|e| format!("history entry {i}: {e}"))?;
        // A key's revocation of itself made ahead of time (at setup, kept offline) carries seq 0 and is taken
        // wherever it comes: it must work even when the key is in an attacker's hands.
        let out_of_band = matches!(change, Change::Revoke { seq: 0, .. });
        if !out_of_band {
            if change.seq() != next {
                return Err(format!(
                    "history entry {i} has seq {}, not {next}: rolled back or out of order",
                    change.seq()
                ));
            }
            next += 1;
        }
        let live = |k: &KeyState, at: i64| k.until.is_none_or(|u| u > at);
        match &change {
            Change::Rotate { old, new, since, compromised, .. } => {
                let signer = keys
                    .iter()
                    .find(|k| &k.kid == old && k.kid == s.kid && live(k, *since))
                    .ok_or_else(|| format!("history entry {i}: rotated by a key that isn't current"))?;
                verify(change.domain(), s, &public_from_b64(&signer.ed25519)?)?;
                let new_key = public_from_b64(new)?;
                let until = if *compromised { *since } else { since + OVERLAP_SECS };
                for k in keys.iter_mut().filter(|k| &k.kid == old) {
                    k.until = Some(k.until.map_or(until, |u| u.min(until)));
                }
                keys.push(KeyState { kid: kid(&new_key), ed25519: new.clone(), since: *since, until: None });
            }
            Change::Replace { new, recovery, since, .. } => {
                let recovery_key = public_from_b64(recovery)?;
                if Sha256::digest(recovery_key).as_slice() != recovery_hash {
                    return Err(format!("history entry {i}: signed by a recovery key this plane wasn't made with"));
                }
                verify(change.domain(), s, &recovery_key)?;
                for k in keys.iter_mut() {
                    k.until = Some(k.until.map_or(*since, |u| u.min(*since)));
                }
                let new_key = public_from_b64(new)?;
                keys.push(KeyState { kid: kid(&new_key), ed25519: new.clone(), since: *since, until: None });
            }
            Change::Revoke { kid: gone, since, .. } => {
                let k = keys
                    .iter()
                    .find(|k| &k.kid == gone && k.kid == s.kid)
                    .ok_or_else(|| format!("history entry {i}: a revocation not signed by the key it revokes"))?;
                verify(change.domain(), s, &public_from_b64(&k.ed25519)?)?;
                for k in keys.iter_mut().filter(|k| &k.kid == gone) {
                    k.until = Some(k.until.map_or(*since, |u| u.min(*since)));
                }
            }
        }
    }
    Ok(keys)
}

/// Two statements with the same sequence number that differ: whoever made them is equivocating, and a peer suspends
/// the plane (federation, stage 2).
pub fn equivocates(a: &Signed, b: &Signed) -> bool {
    let seq = |s: &Signed| s.payload["seq"].as_u64();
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
    if plane_id_from_hash(&genesis, &recovery_hash) != card.id {
        return Err("the card's ID doesn't come from its keys".into());
    }
    let keys = replay(&genesis, &recovery_hash, &card.history)?;
    if keys != card.keys {
        return Err("the card's keys aren't what its history leaves".into());
    }
    if card.expires <= now {
        return Err("the card has expired".into());
    }
    if card.issued > now + 300 || card.expires - card.issued > CARD_LIFE_SECS {
        return Err("the card's times are wrong".into());
    }
    let signer = keys
        .iter()
        .find(|k| k.kid == signed.kid && k.until.is_none_or(|u| u > now))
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

    fn card_for(genesis: &Key, recovery: &[u8; 32], history: Vec<Signed>, signer: &Key, now: i64) -> Signed {
        let rh = Sha256::digest(recovery).to_vec();
        let keys = replay(&genesis.public(), &rh, &history).unwrap();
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

    #[test]
    fn the_id_comes_from_the_keys_and_a_card_checks_out() {
        let (g, r) = (Key::generate().unwrap(), Key::generate().unwrap());
        let id = plane_id(&g.public(), &r.public());
        assert!(id.starts_with("fp_") && id.len() == 29, "{id}");
        assert_eq!(id, plane_id_from_hash(&g.public(), &Sha256::digest(r.public())));
        let now = 1_800_000_000;
        let card = card_for(&g, &r.public(), vec![], &g, now);
        assert_eq!(check_card(&card, now).unwrap().id, id);
        assert!(check_card(&card, now + CARD_LIFE_SECS).unwrap_err().contains("expired"));
        let mut forged = card.clone();
        forged.payload["issued"] = serde_json::json!(now + 1);
        assert!(check_card(&forged, now).is_err(), "a changed card doesn't verify");
        // Canonical bytes don't depend on key order.
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":[1,2],"c":"x"}}"#).unwrap();
        assert_eq!(canonical(&a), r#"{"a":{"c":"x","d":[1,2]},"b":1}"#);
    }

    #[test]
    fn rotation_replacement_and_revocation_replay_in_order() {
        let (g, r) = (Key::generate().unwrap(), Key::generate().unwrap());
        let rh = Sha256::digest(r.public()).to_vec();
        let k2 = Key::generate().unwrap();
        let rot = rotation(&g, &k2.public(), 1, 100, false);
        let keys = replay(&g.public(), &rh, std::slice::from_ref(&rot)).unwrap();
        assert_eq!((keys[0].until, keys[1].kid.clone()), (Some(100 + OVERLAP_SECS), k2.kid()));
        // A rotation signed by a key that isn't current is refused, and so is a repeated or skipped seq.
        let stranger = Key::generate().unwrap();
        assert!(replay(&g.public(), &rh, &[rotation(&stranger, &k2.public(), 1, 100, false)]).is_err());
        let again = rotation(&k2, &Key::generate().unwrap().public(), 1, 200, false);
        assert!(replay(&g.public(), &rh, &[rot.clone(), again]).unwrap_err().contains("rolled back"));
        // Compromised: the old key ends at once.
        let comp = rotation(&g, &k2.public(), 1, 100, true);
        assert_eq!(replay(&g.public(), &rh, &[comp]).unwrap()[0].until, Some(100));
        // The recovery key replaces every key; a key revokes only itself.
        let k3 = Key::generate().unwrap();
        let rep = replacement(&r, &k3.public(), 2, 300);
        let keys = replay(&g.public(), &rh, &[rot.clone(), rep]).unwrap();
        assert!(keys[..2].iter().all(|k| k.until.is_some_and(|u| u <= 300)) && keys[2].until.is_none());
        let fake_recovery = Key::generate().unwrap();
        assert!(
            replay(&g.public(), &rh, &[rot.clone(), replacement(&fake_recovery, &k3.public(), 2, 300)])
                .unwrap_err()
                .contains("recovery key")
        );
        let rev = revocation(&g, 1, 50);
        assert_eq!(replay(&g.public(), &rh, &[rev]).unwrap()[0].until, Some(50));
        // A self-revocation made at setup (seq 0) is taken after other statements too.
        let ahead = revocation(&g, 0, 0);
        let keys = replay(&g.public(), &rh, &[rot.clone(), ahead]).unwrap();
        assert_eq!(keys[0].until, Some(0), "the genesis key is revoked");
        // Equivocation: two different statements with one seq.
        let other = rotation(&g, &Key::generate().unwrap().public(), 1, 100, false);
        assert!(equivocates(&rot, &other) && !equivocates(&rot, &rot));
    }

    #[test]
    fn a_card_signed_by_a_retired_key_is_refused() {
        let (g, r) = (Key::generate().unwrap(), Key::generate().unwrap());
        let k2 = Key::generate().unwrap();
        let now = 1_800_000_000;
        let comp = rotation(&g, &k2.public(), 1, now - 10, true);
        let by_old = card_for(&g, &r.public(), vec![comp.clone()], &g, now);
        assert!(check_card(&by_old, now).unwrap_err().contains("current keys"));
        let by_new = card_for(&g, &r.public(), vec![comp], &k2, now);
        assert!(check_card(&by_new, now).is_ok());
    }
}
