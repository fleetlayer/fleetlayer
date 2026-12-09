//! Post-quantum sealing to nodes (sc-9054, `docs/credentials.md`). Every secret sealed to a node carries two layers:
//! inside, an age post-quantum recipient (hybrid ML-KEM-768 + X25519, `age::pq`); outside, the node's pinned age X25519
//! recipient. Opening takes both of the node's keys, so a post-quantum key someone swapped in can't lower today's
//! security, and once the node's own post-quantum key is in use, a recording of the ciphertext stays closed after
//! elliptic curves fall.
//!
//! A source pins a target's post-quantum key the first time it sees it, beside the X25519 one, and seals real secrets
//! only once the target has proven it holds that key: a probe (a challenge, sealed with both layers, checked by access
//! control as the bundle is; an offline target's bundle stays owed and is probed again when it's back) that the target answers with a hash over the source, the target, the
//! key's fingerprint and the challenge. Once pinned, a post-quantum key that's missing or different is a changed key,
//! refused like a changed X25519 key. Nothing is ever sealed with the X25519 layer alone: a target with no post-quantum
//! key is refused, and a copy without the post-quantum layer is refused when it's opened. A target still unproven hours
//! after its key was pinned fails the heartbeat, whatever the control plane says about it being offline.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long a target may stay unproven after its post-quantum key was pinned before the heartbeat fails.
pub const UNPROVEN_SECS: i64 = 6 * 3600;
const PROOF_DOMAIN: &str = "fleetlayer-pq-proof/1";
const AGE_MAGIC: &[u8] = b"age-encryption.org/v1";

/// What a source has pinned for one target.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Pin {
    pub x25519: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq: Option<String>,
    /// When the post-quantum key was first pinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pq_seen: Option<i64>,
    /// When the target proved it holds the post-quantum key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proven: Option<i64>,
    /// The sign-in service's word for these keys, checked once when they were pinned and never again (`Anchor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchored: Option<Anchor>,
    /// The sign-in service's binding named other keys: refused from then on, until a person removes the pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refused>,
}

/// Why a pin is refused, and since when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Refused {
    pub at: i64,
    pub why: String,
}

/// A pin's keys checked against the node's binding at the sign-in service: signed with the workload key a person
/// confirmed there. Recorded once, for the audit trail; never checked again (an Ed25519 signature checked after
/// elliptic curves fall proves nothing).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    /// When this node checked it.
    pub checked: i64,
    /// The binding's own time.
    pub binding_at: i64,
    /// The sign-in service it came from.
    pub issuer: String,
    /// The fingerprint of the workload key that signed it.
    pub key: String,
}

/// What the sign-in service's bindings for a target mean for its pin: anchor it, refuse it (a binding naming other
/// keys), or nothing (no binding: it stays unanchored).
#[derive(Debug, Clone, PartialEq)]
pub enum Anchoring {
    Anchor(Anchor),
    Refuse(String),
    None,
}

/// Decide from the target's binding in this node's tenant (binding, its key's fingerprint), if it has one, whether
/// `pin` gets anchored: both keys match, anchored; either differs, refused; no binding, nothing.
pub fn anchoring(
    pin: &Pin,
    binding: Option<&(fleetlayer_secrets::workload::Binding, String)>,
    issuer: &str,
    now: i64,
) -> Anchoring {
    let Some(pq) = &pin.pq else { return Anchoring::None };
    let Some((b, key)) = binding else { return Anchoring::None };
    if b.x25519 == pin.x25519 && &b.pq == pq {
        Anchoring::Anchor(Anchor { checked: now, binding_at: b.at, issuer: issuer.to_string(), key: key.clone() })
    } else {
        Anchoring::Refuse(
            "the sign-in service's binding for it names other keys than the control plane lists: a swapped key?".into(),
        )
    }
}

/// What the fleet-wide anchoring pass ([`anchor_listed`]) did to one listed node's pin.
#[derive(Debug, Clone, PartialEq)]
pub enum Listed {
    /// Anchored now: an existing pin whose keys the binding names, or a new pin made from the binding's keys, which are
    /// also the ones the plane lists.
    Anchored,
    /// Its existing pin names other keys than the binding: refused from then on, as when sealing finds it.
    Refused(String),
    /// Nothing pinned or changed, and why (no binding, no post-quantum key listed, the plane listing other keys than the
    /// binding while nothing is pinned yet).
    Left(String),
    /// Already anchored or refused: nothing to do.
    Settled,
}

/// The fleet-wide anchoring rule (sc-9685): apply what the sign-in service says about `target` (its binding in this
/// node's tenant, verified, as (binding, the signing key's fingerprint)) to its pin in `pins`, given the keys the plane
/// lists for it now. A node never pins a name on the plane's word alone:
///
/// - An existing pin is anchored only when the binding names exactly its keys, and refused when the binding names
///   others ([`anchoring`], the same rule as when sealing). Its keys never change here.
/// - With no pin yet, one is made only when the binding names both keys and the plane lists those same keys, and it's
///   made anchored: pinned and vouched for at once. A plane listing other keys pins nothing and refuses nothing (a
///   key rotated a moment ago, or a plane lying: either way it's looked at again later).
///
/// The new pin has no `pq_seen` or `proven`: it's a reader of sealed summaries and names, and secrets still go to it
/// only once it proves its post-quantum key ([`decide`] starts that clock the first time one is sealed to it).
pub fn anchor_listed(
    pins: &mut HashMap<String, Value>,
    target: &str,
    offered: &Offered,
    binding: Option<&(fleetlayer_secrets::workload::Binding, String)>,
    issuer: &str,
    now: i64,
) -> Listed {
    let existing = pins.get(target).and_then(Pin::from_value);
    if let Some(p) = &existing
        && (p.anchored.is_some() || p.refused.is_some())
    {
        return Listed::Settled;
    }
    let Some((b, key)) = binding else {
        return Listed::Left(format!(
            "probably waiting for an admin to confirm its key at {}/workload/confirm. Until then the sign-in service \
             has no binding for its sealing keys",
            issuer.trim_end_matches('/')
        ));
    };
    let anchor = || Anchor { checked: now, binding_at: b.at, issuer: issuer.to_string(), key: key.clone() };
    match existing {
        Some(pin @ Pin { pq: Some(_), .. }) => match anchoring(&pin, binding, issuer, now) {
            Anchoring::Anchor(a) => {
                let keys = (pin.x25519.clone(), pin.pq.clone().unwrap_or_default());
                mark_anchored(pins, target, (&keys.0, &keys.1), a);
                Listed::Anchored
            }
            Anchoring::Refuse(why) => {
                mark_refused(pins, target, &why, now);
                Listed::Refused(why)
            }
            Anchoring::None => Listed::Left("no binding".into()),
        },
        // A pin from before post-quantum keys: its X25519 key alone. The binding must name that key, and the plane
        // list the binding's post-quantum key, before that key is pinned beside it.
        Some(mut pin) => {
            if b.x25519 != pin.x25519 {
                let why = "the sign-in service's binding for it names another key than the one pinned: a swapped key?";
                mark_refused(pins, target, why, now);
                return Listed::Refused(why.into());
            }
            if offered.x25519 != b.x25519 || offered.pq.as_deref() != Some(b.pq.as_str()) {
                return Listed::Left(
                    "the control plane lists other keys than its binding at the sign-in service".into(),
                );
            }
            pin.pq = Some(b.pq.clone());
            pin.anchored = Some(anchor());
            pins.insert(target.to_string(), pin.to_value());
            Listed::Anchored
        }
        None => {
            let Some(pq) = &offered.pq else {
                return Listed::Left("the control plane lists no post-quantum key for it".into());
            };
            if offered.x25519 != b.x25519 || *pq != b.pq {
                return Listed::Left(
                    "the control plane lists other keys than its binding at the sign-in service".into(),
                );
            }
            tracing::info!(target, fingerprint = %crate::keys::fingerprint(&b.x25519), "pinned a node's keys as the sign-in service vouches for them");
            let pin = Pin {
                x25519: b.x25519.clone(),
                pq: Some(b.pq.clone()),
                anchored: Some(anchor()),
                ..Default::default()
            };
            pins.insert(target.to_string(), pin.to_value());
            Listed::Anchored
        }
    }
}

/// Record a refusal on `target`'s pin: it's refused from then on, until a person removes the pin.
pub fn mark_refused(pins: &mut HashMap<String, Value>, target: &str, why: &str, now: i64) {
    if let Some(mut pin) = pins.get(target).and_then(Pin::from_value) {
        pin.refused = Some(Refused { at: now, why: why.to_string() });
        pins.insert(target.to_string(), pin.to_value());
    }
}

/// Record the anchor on `target`'s pin, only if its keys are still the ones checked.
pub fn mark_anchored(pins: &mut HashMap<String, Value>, target: &str, keys: (&str, &str), a: Anchor) {
    if let Some(mut pin) = pins.get(target).and_then(Pin::from_value)
        && pin.x25519 == keys.0
        && pin.pq.as_deref() == Some(keys.1)
        && pin.anchored.is_none()
    {
        pin.anchored = Some(a);
        pins.insert(target.to_string(), pin.to_value());
    }
}

impl Pin {
    /// A pin as `known-keys.json` holds it: an object, or the X25519 key alone, the form from before post-quantum keys.
    /// A file may still hold that form for a target nothing was sealed to since, so it's still read: its X25519 key
    /// stays pinned, and the post-quantum key is pinned beside it the next time something is sealed to the target.
    pub fn from_value(v: &Value) -> Option<Pin> {
        match v {
            Value::String(s) => Some(Pin { x25519: s.clone(), ..Default::default() }),
            Value::Object(_) => serde_json::from_value(v.clone()).ok(),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }
}

/// A target's keys as the fleet lists them.
#[derive(Debug, Clone, PartialEq)]
pub struct Offered {
    pub x25519: String,
    pub pq: Option<String>,
    /// Linked to the control plane now.
    pub online: bool,
}

/// How to seal to a target.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Both layers; real secrets only once `proven`.
    Nested { x25519: String, pq: String, proven: bool },
}

/// Decide how to seal to `target` from its pin (updated in `pins`) and the keys offered for it now. Refused (the error
/// says why and what to do) when the X25519 key changed, when a pinned post-quantum key is missing or different, and
/// when the target has no post-quantum key.
pub fn decide(
    pins: &mut HashMap<String, Value>,
    pins_file: &std::path::Path,
    target: &str,
    offered: &Offered,
    now: i64,
) -> Result<Plan, String> {
    let changed = |what: &str| {
        format!(
            "node {target}'s {what} changed since it was pinned; if {target} was re-enrolled, remove its pin in {}",
            pins_file.display()
        )
    };
    let mut pin = match pins.get(target).and_then(Pin::from_value) {
        Some(p) => p,
        None => {
            tracing::info!(target, fingerprint = %crate::keys::fingerprint(&offered.x25519), "pinned a node's key");
            Pin { x25519: offered.x25519.clone(), ..Default::default() }
        }
    };
    if let Some(r) = &pin.refused {
        return Err(format!(
            "node {target}'s post-quantum key is refused since {}: {}; if that's wrong, remove its pin in {}",
            jiff::Timestamp::from_second(r.at).map(|t| t.to_string()).unwrap_or_default(),
            r.why,
            pins_file.display()
        ));
    }
    if pin.x25519 != offered.x25519 {
        return Err(changed("key"));
    }
    match (&pin.pq, &offered.pq) {
        // A pin the fleet-wide anchoring made has no `pq_seen`: the proof's clock starts with the first seal to it.
        (Some(pinned), Some(now_offered)) if pinned == now_offered => {
            if pin.pq_seen.is_none() && pin.proven.is_none() {
                pin.pq_seen = Some(now);
            }
        }
        (Some(_), Some(_)) => return Err(changed("post-quantum key")),
        // Once pinned, its absence is a change: a control plane can't strip it to force the X25519 layer alone.
        (Some(_), None) => return Err(changed("post-quantum key (it's missing now)")),
        (None, Some(k)) => {
            tracing::info!(target, fingerprint = %crate::keys::fingerprint(k), "pinned a node's post-quantum key");
            pin.pq = Some(k.clone());
            pin.pq_seen = Some(now);
        }
        (None, None) => {}
    }
    pins.insert(target.to_string(), pin.to_value());
    match &pin.pq {
        Some(pq) => Ok(Plan::Nested { x25519: pin.x25519.clone(), pq: pq.clone(), proven: pin.proven.is_some() }),
        // Asleep or away: nothing a person can do until it's back, so it's tried again quietly.
        None if !offered.online => Err(format!(
            "node {target} is not linked now and has no post-quantum key yet: tried again until it's back on a current \
             version"
        )),
        None => Err(format!("node {target} has no post-quantum key: upgrade it (secrets go only to nodes with one)")),
    }
}

/// Mark `target`'s pinned post-quantum key `pq` proven.
pub fn mark_proven(pins: &mut HashMap<String, Value>, target: &str, pq: &str, now: i64) {
    if let Some(mut pin) = pins.get(target).and_then(Pin::from_value)
        && pin.pq.as_deref() == Some(pq)
    {
        pin.proven = Some(now);
        pins.insert(target.to_string(), pin.to_value());
    }
}

fn age_encrypt(recipient: &dyn age::Recipient, plain: &[u8], armor: bool) -> anyhow::Result<Vec<u8>> {
    let enc = age::Encryptor::with_recipients(std::iter::once(recipient))?;
    let mut out = vec![];
    if armor {
        let a = age::armor::ArmoredWriter::wrap_output(&mut out, age::armor::Format::AsciiArmor)?;
        let mut w = enc.wrap_output(a)?;
        w.write_all(plain)?;
        w.finish()?.finish()?;
    } else {
        let mut w = enc.wrap_output(&mut out)?;
        w.write_all(plain)?;
        w.finish()?;
    }
    Ok(out)
}

/// Seal `plain` to a target with both layers: the post-quantum recipient inside, the X25519 one outside, armored.
pub fn seal_nested(x25519: &str, pq: &str, plain: &[u8]) -> anyhow::Result<String> {
    let inner_to = age::pq::Recipient::from_str(pq).map_err(|e| anyhow::anyhow!("bad post-quantum key: {e}"))?;
    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: the outer layer of the hybrid seal is the node's classic key"
    )]
    let outer_to = age::x25519::Recipient::from_str(x25519).map_err(|e| anyhow::anyhow!("bad key {x25519}: {e}"))?;
    let inner = age_encrypt(&inner_to, plain, false)?;
    Ok(String::from_utf8(age_encrypt(&outer_to, &inner, true)?)?)
}

/// Open a sealed copy with this node's keys: the X25519 layer, then the post-quantum one inside it. A copy whose inside
/// isn't another age file had the X25519 layer alone and is refused. Any malformed input is an error, never a panic.
/// What it held is wiped from memory when dropped.
pub fn open(
    x25519: &age::x25519::Identity,
    pq: &age::pq::Identity,
    sealed: &str,
) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
    let outer = std::panic::catch_unwind(|| -> anyhow::Result<Vec<u8>> {
        let dec = age::Decryptor::new(age::armor::ArmoredReader::new(sealed.as_bytes()))?;
        let mut r = dec.decrypt(std::iter::once(x25519 as &dyn age::Identity))?;
        let mut plain = vec![];
        r.read_to_end(&mut plain)?;
        Ok(plain)
    })
    .map_err(|_| anyhow::anyhow!("a sealed copy that can't be read"))??;
    let outer = zeroize::Zeroizing::new(outer);
    anyhow::ensure!(
        outer.starts_with(AGE_MAGIC),
        "it came with the X25519 layer alone, and this node takes secrets only with its post-quantum layer"
    );
    let inner = std::panic::catch_unwind(|| -> anyhow::Result<Vec<u8>> {
        let dec = age::Decryptor::new(&outer[..])?;
        let mut r = dec.decrypt(std::iter::once(pq as &dyn age::Identity))?;
        let mut plain = vec![];
        r.read_to_end(&mut plain)?;
        Ok(plain)
    })
    .map_err(|_| anyhow::anyhow!("a sealed copy whose post-quantum layer can't be read"))?
    .map_err(|e| anyhow::anyhow!("its post-quantum layer doesn't open with this node's post-quantum key: {e}"))?;
    Ok(zeroize::Zeroizing::new(inner))
}

/// A probe's challenge, and the answer a target gives: a hash over the source, the target, the target's post-quantum
/// recipient and the challenge.
pub fn answer(source: &str, target: &str, pq: &str, challenge: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    // The whole recipient, not a short fingerprint of it.
    for part in [PROOF_DOMAIN.as_bytes(), source.as_bytes(), target.as_bytes(), pq.as_bytes()] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part);
    }
    h.update((challenge.len() as u64).to_be_bytes());
    h.update(challenge);
    hex::encode(h.finalize())
}

/// Whether a probe's answer is the one expected, compared in constant time.
pub fn answer_matches(got: &str, expected: &str) -> bool {
    use subtle::ConstantTimeEq;
    got.len() == expected.len() && bool::from(got.as_bytes().ct_eq(expected.as_bytes()))
}

/// A fresh challenge for a probe from `source` to `target`, and the probe's plaintext: the challenge and both names,
/// inside both layers, which the target's answer covers.
pub fn challenge(source: &str, target: &str) -> anyhow::Result<([u8; 32], Vec<u8>)> {
    let mut c = [0u8; 32];
    getrandom::fill(&mut c).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    Ok((c, serde_json::to_vec(&serde_json::json!({"challenge": hex::encode(c), "source": source, "target": target}))?))
}

/// What a probe's plaintext holds: the challenge, the source's name and the target's.
pub fn challenge_of(plain: &[u8]) -> anyhow::Result<(Vec<u8>, String, String)> {
    let v: Value = serde_json::from_slice(plain)?;
    let c = hex::decode(v["challenge"].as_str().ok_or_else(|| anyhow::anyhow!("a probe without a challenge"))?)?;
    anyhow::ensure!(c.len() == 32, "a probe's challenge is 32 bytes");
    let name = |k: &str| v[k].as_str().map(str::to_string).ok_or_else(|| anyhow::anyhow!("a probe without its {k}"));
    Ok((c, name("source")?, name("target")?))
}

/// What the post-quantum sealing needs a person for, for the heartbeat: targets unproven too long.
pub fn problems(pins: &HashMap<String, Value>, now: i64) -> Vec<String> {
    let mut out = vec![];
    for (t, v) in pins {
        if let Some(p) = Pin::from_value(v)
            && p.pq.is_some()
            && p.proven.is_none()
            && p.pq_seen.is_some_and(|s| now - s >= UNPROVEN_SECS)
        {
            out.push(format!(
                "node {t} hasn't proven its post-quantum key since it was pinned {} hours ago: nothing secret goes to it \
                 until it does (is it running this version?)",
                (now - p.pq_seen.unwrap_or(now)) / 3600
            ));
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(
        deprecated,
        reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: a node's classic key beside its post-quantum one, as nodes have"
    )]
    fn keys() -> (age::x25519::Identity, age::pq::Identity) {
        (age::x25519::Identity::generate(), age::pq::Identity::generate())
    }

    /// A copy with the X25519 layer alone, as nodes from before post-quantum keys sealed them.
    fn seal_x25519_only(x25519: &str, plain: &[u8]) -> String {
        #[allow(
            deprecated,
            reason = "age's classic X25519 keys, deprecated in favour of post-quantum ones: what an older sender sealed, to test it still opens"
        )]
        let to = age::x25519::Recipient::from_str(x25519).unwrap();
        String::from_utf8(age_encrypt(&to, plain, true).unwrap()).unwrap()
    }

    /// Both layers: opens only with both keys, and an X25519-only copy is refused.
    #[test]
    fn nested_seals_need_both_keys() {
        let (x, q) = keys();
        let (x2, q2) = keys();
        let (xr, qr) = (x.to_public().to_string(), q.to_public().to_string());
        let sealed = seal_nested(&xr, &qr, b"secret").unwrap();
        assert_eq!(open(&x, &q, &sealed).unwrap().as_slice(), b"secret");
        assert!(answer_matches("abc", "abc") && !answer_matches("abc", "abd") && !answer_matches("ab", "abc"));
        assert!(open(&x2, &q, &sealed).is_err(), "another X25519 key");
        assert!(open(&x, &q2, &sealed).is_err(), "another post-quantum key");
        let x25519_only = seal_x25519_only(&xr, b"secret");
        assert!(open(&x, &q, &x25519_only).unwrap_err().to_string().contains("X25519 layer alone"));
        // Garbage of every kind is an error, never a panic.
        for junk in [
            "",
            "-----BEGIN AGE ENCRYPTED FILE-----\nAAAA\n-----END AGE ENCRYPTED FILE-----\n",
            "age-encryption.org/v1\n",
        ] {
            assert!(open(&x, &q, junk).is_err());
        }
        // A copy whose inside claims to be age but isn't sealed to this node's post-quantum key.
        let fake = seal_x25519_only(&xr, b"age-encryption.org/v1\n-> X25519 nope\n");
        assert!(open(&x, &q, &fake).is_err());
    }

    /// Pins: first sight pins both keys; a target with no post-quantum key is refused (quietly while it's away); a
    /// changed or missing post-quantum key is refused once pinned; proven marks only the pinned key.
    #[test]
    fn pins_refuse_changed_and_stripped_keys() {
        let (x, q) = keys();
        let (_, q2) = keys();
        let (xr, qr, qr2) = (x.to_public().to_string(), q.to_public().to_string(), q2.to_public().to_string());
        let f = std::path::Path::new("/known-keys.json");
        let mut pins = HashMap::from([("t".to_string(), Value::String(xr.clone()))]);
        // An old pin (a string) still holds its X25519 key.
        let no_pq = Offered { x25519: xr.clone(), pq: None, online: true };
        assert!(decide(&mut pins, f, "t", &no_pq, 1).unwrap_err().contains("no post-quantum key: upgrade it"));
        let away = Offered { online: false, ..no_pq.clone() };
        assert!(decide(&mut pins, f, "t", &away, 1).unwrap_err().contains("not linked now"));
        let both = Offered { x25519: xr.clone(), pq: Some(qr.clone()), online: true };
        let plan = decide(&mut pins, f, "t", &both, 5).unwrap();
        assert_eq!(plan, Plan::Nested { x25519: xr.clone(), pq: qr.clone(), proven: false });
        assert_eq!(Pin::from_value(&pins["t"]).unwrap().pq_seen, Some(5));
        // Stripped or swapped: refused.
        assert!(decide(&mut pins, f, "t", &no_pq, 6).unwrap_err().contains("missing"));
        let swapped = Offered { x25519: xr.clone(), pq: Some(qr2.clone()), online: true };
        assert!(decide(&mut pins, f, "t", &swapped, 6).unwrap_err().contains("post-quantum key changed"));
        let other_x = Offered { x25519: "age1other".into(), pq: Some(qr.clone()), online: true };
        assert!(decide(&mut pins, f, "t", &other_x, 6).unwrap_err().contains("key changed"));
        mark_proven(&mut pins, "t", &qr2, 7);
        assert_eq!(Pin::from_value(&pins["t"]).unwrap().proven, None, "only the pinned key");
        mark_proven(&mut pins, "t", &qr, 7);
        assert!(matches!(decide(&mut pins, f, "t", &both, 8).unwrap(), Plan::Nested { proven: true, .. }));
    }

    /// The proof covers source, target, key and challenge; the heartbeat names targets unproven too long.
    #[test]
    fn proofs_bind_everything_and_unproven_targets_are_problems() {
        let (_, q) = keys();
        let qr = q.to_public().to_string();
        let c = [7u8; 32];
        let a = answer("src", "tgt", &qr, &c);
        assert_ne!(a, answer("other", "tgt", &qr, &c));
        assert_ne!(a, answer("src", "other", &qr, &c));
        assert_ne!(a, answer("src", "tgt", "age1pq1other", &c));
        assert_ne!(a, answer("src", "tgt", &qr, &[8u8; 32]));
        let (raw, plain) = challenge("src", "tgt").unwrap();
        assert_eq!(challenge_of(&plain).unwrap(), (raw.to_vec(), "src".to_string(), "tgt".to_string()));
        assert!(challenge_of(b"{}").is_err());

        let pin = Pin { x25519: "x".into(), pq: Some(qr.clone()), pq_seen: Some(0), ..Default::default() };
        let pins = HashMap::from([("t".to_string(), pin.to_value())]);
        assert!(problems(&pins, UNPROVEN_SECS - 1).is_empty());
        assert_eq!(problems(&pins, UNPROVEN_SECS).len(), 1);
    }

    /// The control plane can hand a node any ciphertext: thousands of mangled copies of a real one (bits flipped,
    /// bytes cut, lines dropped, junk added) open as an error or as the original, never a panic or anything else.
    #[test]
    fn mangled_copies_never_panic() {
        let (x, q) = keys();
        let sealed = seal_nested(&x.to_public().to_string(), &q.to_public().to_string(), b"secret").unwrap();
        let bytes = sealed.as_bytes().to_vec();
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for i in 0..3000 {
            let mut m = bytes.clone();
            match i % 4 {
                0 => {
                    let at = (next() as usize) % m.len();
                    m[at] ^= 1 << (next() % 8);
                }
                1 => m.truncate((next() as usize) % m.len()),
                2 => {
                    let lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
                    let drop = (next() as usize) % lines.len();
                    m = lines
                        .iter()
                        .enumerate()
                        .filter(|(j, _)| *j != drop)
                        .flat_map(|(_, l)| l.iter().copied().chain(*b"\n"))
                        .collect();
                }
                _ => {
                    let at = (next() as usize) % m.len();
                    m.splice(at..at, (0..(next() % 64)).map(|_| next() as u8));
                }
            }
            let text = String::from_utf8_lossy(&m).into_owned();
            let r = std::panic::catch_unwind(|| open(&x, &q, &text));
            let r = r.unwrap_or_else(|_| panic!("open panicked on mangled copy {i}"));
            if let Ok(plain) = r {
                assert_eq!(plain.as_slice(), b"secret", "a mangled copy {i} opened to something else");
            }
        }
    }

    /// The target's binding in this tenant anchors a pin when both keys match, refuses it when either differs, and
    /// leaves it when there's none; a refusal is kept on the pin and refuses it from then on.
    #[test]
    fn bindings_anchor_or_refuse_a_pin() {
        use fleetlayer_secrets::workload::Binding;
        let pin = Pin { x25519: "age1x".into(), pq: Some("age1pq1y".into()), ..Default::default() };
        let b = |x: &str, q: &str, at: i64| {
            (
                Binding { tenant: "t".into(), node: "t".into(), kid: "k".into(), x25519: x.into(), pq: q.into(), at },
                "SHA256:k".to_string(),
            )
        };
        match anchoring(&pin, Some(&b("age1x", "age1pq1y", 7)), "https://signin", 9) {
            Anchoring::Anchor(a) => assert_eq!((a.binding_at, a.key.as_str(), a.checked), (7, "SHA256:k", 9)),
            other => panic!("{other:?}"),
        }
        assert!(matches!(anchoring(&pin, Some(&b("age1x", "age1pq1other", 7)), "i", 9), Anchoring::Refuse(_)), "pq");
        assert!(
            matches!(anchoring(&pin, Some(&b("age1other", "age1pq1y", 7)), "i", 9), Anchoring::Refuse(_)),
            "x25519"
        );
        assert_eq!(anchoring(&pin, None, "i", 9), Anchoring::None);
        // A refusal is kept and refuses the pin from then on, whatever's offered.
        let f = std::path::Path::new("/known-keys.json");
        let mut refused = HashMap::from([("t".to_string(), pin.to_value())]);
        mark_refused(&mut refused, "t", "a swapped key?", 5);
        let offered = Offered { x25519: "age1x".into(), pq: Some("age1pq1y".into()), online: true };
        assert!(decide(&mut refused, f, "t", &offered, 6).unwrap_err().contains("refused since"));
        // Marking: only on the keys checked, and never over an anchor already there.
        let mut pins = HashMap::from([("t".to_string(), pin.to_value())]);
        let a = Anchor { checked: 1, binding_at: 1, issuer: "i".into(), key: "k".into() };
        mark_anchored(&mut pins, "t", ("age1x", "age1pq1other"), a.clone());
        assert!(Pin::from_value(&pins["t"]).unwrap().anchored.is_none());
        mark_anchored(&mut pins, "t", ("age1x", "age1pq1y"), a.clone());
        assert_eq!(Pin::from_value(&pins["t"]).unwrap().anchored, Some(a.clone()));
        mark_anchored(&mut pins, "t", ("age1x", "age1pq1y"), Anchor { checked: 2, ..a.clone() });
        assert_eq!(Pin::from_value(&pins["t"]).unwrap().anchored.unwrap().checked, 1, "never re-anchored");
    }

    fn binding(x: &str, q: &str) -> (fleetlayer_secrets::workload::Binding, String) {
        use fleetlayer_secrets::workload::Binding;
        (
            Binding { tenant: "t".into(), node: "n".into(), kid: "k".into(), x25519: x.into(), pq: q.into(), at: 3 },
            "SHA256:k".into(),
        )
    }

    /// The fleet-wide rule: a new pin only from a binding the plane's listing agrees with, made anchored; an existing pin
    /// anchored or refused by its own keys, never changed; nothing without a binding.
    #[test]
    fn listed_nodes_are_pinned_only_as_the_sign_in_service_vouches() {
        let offer = |x: &str, q: Option<&str>| Offered { x25519: x.into(), pq: q.map(str::to_string), online: true };
        let mut pins = HashMap::new();
        // No binding: nothing pinned.
        assert!(matches!(anchor_listed(&mut pins, "n", &offer("x", Some("q")), None, "i", 9), Listed::Left(_)));
        assert!(pins.is_empty());
        // The plane lists other keys than the binding: nothing pinned, nothing refused.
        let b = binding("x", "q");
        assert!(matches!(anchor_listed(&mut pins, "n", &offer("x", Some("q2")), Some(&b), "i", 9), Listed::Left(_)));
        assert!(matches!(anchor_listed(&mut pins, "n", &offer("x2", Some("q")), Some(&b), "i", 9), Listed::Left(_)));
        assert!(matches!(anchor_listed(&mut pins, "n", &offer("x", None), Some(&b), "i", 9), Listed::Left(_)));
        assert!(pins.is_empty());
        // Both agree: pinned and anchored at once, with no proof clock started.
        assert_eq!(anchor_listed(&mut pins, "n", &offer("x", Some("q")), Some(&b), "i", 9), Listed::Anchored);
        let p = Pin::from_value(&pins["n"]).unwrap();
        assert_eq!((p.x25519.as_str(), p.pq.as_deref(), p.pq_seen, p.proven), ("x", Some("q"), None, None));
        assert_eq!(p.anchored.as_ref().map(|a| (a.checked, a.binding_at, a.key.as_str())), Some((9, 3, "SHA256:k")));
        assert!(problems(&pins, 1_000_000).is_empty(), "a reader isn't an unproven secrets target");
        assert_eq!(anchor_listed(&mut pins, "n", &offer("x", Some("q")), Some(&b), "i", 10), Listed::Settled);
        // The first seal to it starts the proof's clock.
        let f = std::path::Path::new("/known-keys.json");
        assert!(matches!(
            decide(&mut pins, f, "n", &offer("x", Some("q")), 20).unwrap(),
            Plan::Nested { proven: false, .. }
        ));
        assert_eq!(Pin::from_value(&pins["n"]).unwrap().pq_seen, Some(20));

        // An existing pin: anchored by its own keys, whatever the plane lists now; refused when the binding names others.
        let unanchored = Pin { x25519: "x".into(), pq: Some("q".into()), pq_seen: Some(1), ..Default::default() };
        let mut pins = HashMap::from([("n".to_string(), unanchored.to_value())]);
        assert_eq!(anchor_listed(&mut pins, "n", &offer("x9", Some("q9")), Some(&b), "i", 9), Listed::Anchored);
        assert_eq!(Pin::from_value(&pins["n"]).unwrap().x25519, "x");
        let mut pins = HashMap::from([("n".to_string(), unanchored.to_value())]);
        let other = binding("x", "q2");
        assert!(matches!(
            anchor_listed(&mut pins, "n", &offer("x", Some("q2")), Some(&other), "i", 9),
            Listed::Refused(_)
        ));
        let p = Pin::from_value(&pins["n"]).unwrap();
        assert!(p.refused.is_some() && p.anchored.is_none() && p.pq.as_deref() == Some("q"), "kept, refused");
        assert_eq!(anchor_listed(&mut pins, "n", &offer("x", Some("q")), Some(&b), "i", 10), Listed::Settled);

        // A pin from before post-quantum keys: the binding must name its X25519 key, and the plane list the binding's.
        let mut pins = HashMap::from([("n".to_string(), Value::String("x".into()))]);
        assert!(matches!(anchor_listed(&mut pins, "n", &offer("x", Some("q2")), Some(&b), "i", 9), Listed::Left(_)));
        assert_eq!(pins["n"], Value::String("x".into()));
        assert_eq!(anchor_listed(&mut pins, "n", &offer("x", Some("q")), Some(&b), "i", 9), Listed::Anchored);
        assert_eq!(Pin::from_value(&pins["n"]).unwrap().pq.as_deref(), Some("q"));
        let mut pins = HashMap::from([("n".to_string(), Value::String("x2".into()))]);
        assert!(matches!(anchor_listed(&mut pins, "n", &offer("x", Some("q")), Some(&b), "i", 9), Listed::Refused(_)));
    }

    /// Every interleaving, up to four steps, of what touches one target's pin: a seal pinning what the plane lists
    /// (`decide`), a seal's anchoring check (`sync::anchor`) and the fleet-wide pass (`anchor_listed`), each with any of
    /// a few listings and bindings (a plane lying, a key rotated between steps, a binding missing), from no pin or a
    /// pin from before post-quantum keys. After every step:
    ///
    /// - a pin becomes anchored only in a step whose binding names exactly its keys;
    /// - an anchor, once there, never changes or goes; a refusal never goes;
    /// - the fleet-wide pass never changes a pin's keys, and makes a new pin only when its binding and the plane's
    ///   listing agree, and only anchored.
    #[test]
    fn anchoring_holds_in_every_interleaving() {
        #[derive(Clone, Copy, Debug)]
        enum Op {
            Decide(usize),
            Seal(Option<usize>),
            Fleet(usize, usize),
        }
        let keys = [("xa", Some("qa")), ("xa", Some("qb")), ("xb", Some("qa")), ("xa", None)];
        let bindings = [("xa", "qa"), ("xa", "qb"), ("xb", "qb")];
        let offer = |i: usize| Offered { x25519: keys[i].0.into(), pq: keys[i].1.map(str::to_string), online: true };
        let mut ops = vec![];
        for o in 0..keys.len() {
            ops.push(Op::Decide(o));
            // No binding changes nothing: the unit test above covers it, and leaving it out keeps this under seconds.
            for b in 0..bindings.len() {
                ops.push(Op::Fleet(o, b));
            }
        }
        ops.push(Op::Seal(None));
        for b in 0..bindings.len() {
            ops.push(Op::Seal(Some(b)));
        }
        let f = std::path::Path::new("/known-keys.json");
        let n = ops.len();
        let mut checked = 0u64;
        for start in [None, Some(Value::String("xa".into()))] {
            for code in 0..n.pow(4) {
                let mut pins: HashMap<String, Value> = start.iter().map(|v| ("t".to_string(), v.clone())).collect();
                let mut c = code;
                for _ in 0..4 {
                    let op = ops[c % n];
                    c /= n;
                    let before = pins.get("t").and_then(Pin::from_value);
                    let bound = match op {
                        Op::Decide(o) => {
                            let _ = decide(&mut pins, f, "t", &offer(o), 1);
                            None
                        }
                        Op::Seal(b) => {
                            // As `sync::anchor`: only a pin with both keys that isn't anchored yet is checked.
                            let bd = b.map(|b| binding(bindings[b].0, bindings[b].1));
                            if let Some(pin) = before.clone().filter(|p| p.pq.is_some() && p.anchored.is_none()) {
                                match anchoring(&pin, bd.as_ref(), "i", 2) {
                                    Anchoring::Anchor(a) => {
                                        mark_anchored(&mut pins, "t", (&pin.x25519, pin.pq.as_deref().unwrap()), a)
                                    }
                                    Anchoring::Refuse(w) => mark_refused(&mut pins, "t", &w, 2),
                                    Anchoring::None => {}
                                }
                            }
                            b
                        }
                        Op::Fleet(o, b) => {
                            let bd = binding(bindings[b].0, bindings[b].1);
                            let _ = anchor_listed(&mut pins, "t", &offer(o), Some(&bd), "i", 3);
                            let after = pins.get("t").and_then(Pin::from_value);
                            match (&before, &after) {
                                (Some(p), Some(a)) => {
                                    assert_eq!(p.x25519, a.x25519, "{op:?} changed a pinned key");
                                    if p.pq.is_some() {
                                        assert_eq!(p.pq, a.pq, "{op:?} changed a pinned post-quantum key");
                                    }
                                }
                                (None, Some(a)) => {
                                    let (bx, bq) = bindings[b];
                                    assert_eq!((a.x25519.as_str(), a.pq.as_deref()), (bx, Some(bq)));
                                    assert_eq!(keys[o], (bx, Some(bq)), "pinned what the control plane doesn't list");
                                    assert!(a.anchored.is_some(), "a new pin from the fleet pass is anchored");
                                }
                                (Some(_), None) => panic!("{op:?} removed a pin"),
                                (None, None) => {}
                            }
                            Some(b)
                        }
                    };
                    let after = pins.get("t").and_then(Pin::from_value);
                    let was = before.as_ref().and_then(|p| p.anchored.clone());
                    let now = after.as_ref().and_then(|p| p.anchored.clone());
                    if let Some(a) = &was {
                        assert_eq!(now.as_ref(), Some(a), "{op:?} changed or removed an anchor");
                    }
                    if before.as_ref().is_some_and(|p| p.refused.is_some()) {
                        assert!(after.as_ref().is_some_and(|p| p.refused.is_some()), "{op:?} cleared a refusal");
                    }
                    if was.is_none() && now.is_some() {
                        let a = after.as_ref().unwrap();
                        let (bx, bq) = bindings[bound.expect("anchored without a binding")];
                        assert_eq!((a.x25519.as_str(), a.pq.as_deref()), (bx, Some(bq)), "{op:?} anchored other keys");
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked > 1_000_000, "{checked}");
    }
}
