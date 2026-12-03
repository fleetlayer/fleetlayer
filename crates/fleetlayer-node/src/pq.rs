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
//! refused like a changed X25519 key. Sealing with the X25519 layer alone happens only for a target that has never shown
//! a post-quantum key, during a few hours after this node first ran with post-quantum keys (a fleet upgrading together);
//! it raises a reading and fails the heartbeat for that hour. A target still unproven hours after its key was pinned
//! fails the heartbeat too, whatever the control plane says about it being offline.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long after a node first runs with post-quantum keys it still seals to, or opens from, a node that has none.
pub const GRACE_SECS: i64 = 6 * 3600;
/// How long a target may stay unproven after its post-quantum key was pinned before the heartbeat fails.
pub const UNPROVEN_SECS: i64 = 6 * 3600;
/// How long an X25519-only seal or a downgraded bundle keeps failing the heartbeat.
pub const CLASSICAL_SECS: i64 = 3600;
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
    /// A pin as `known-keys.json` holds it: an object, or (from before post-quantum keys) the X25519 key alone.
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
    /// The X25519 layer alone: a target that has never shown a post-quantum key, within the grace.
    Classical { x25519: String },
}

/// Decide how to seal to `target` from its pin (updated in `pins`) and the keys offered for it now. Refused (the error
/// says why and what to do) when the X25519 key changed, when a pinned post-quantum key is missing or different, and
/// when the target has no post-quantum key once the grace is over.
pub fn decide(
    pins: &mut HashMap<String, Value>,
    pins_file: &std::path::Path,
    target: &str,
    offered: &Offered,
    grace: bool,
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
        (Some(pinned), Some(now_offered)) if pinned == now_offered => {}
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
        None if grace => Ok(Plan::Classical { x25519: pin.x25519 }),
        // Asleep or away on an older version: nothing a person can do until it's back, so it's tried again quietly.
        None if !offered.online => Err(format!(
            "node {target} is not linked now and has no post-quantum key yet: tried again until it's back on a current \
             version"
        )),
        None => Err(format!(
            "node {target} has no post-quantum key: upgrade it (secrets go only to nodes with one, after the first {} \
             hours)",
            GRACE_SECS / 3600
        )),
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
    #[allow(deprecated)]
    let outer_to = age::x25519::Recipient::from_str(x25519).map_err(|e| anyhow::anyhow!("bad key {x25519}: {e}"))?;
    let inner = age_encrypt(&inner_to, plain, false)?;
    Ok(String::from_utf8(age_encrypt(&outer_to, &inner, true)?)?)
}

/// Seal `plain` with the X25519 layer alone (a target with no post-quantum key, within the grace).
pub fn seal_classical(x25519: &str, plain: &[u8]) -> anyhow::Result<String> {
    #[allow(deprecated)]
    let to = age::x25519::Recipient::from_str(x25519).map_err(|e| anyhow::anyhow!("bad key {x25519}: {e}"))?;
    Ok(String::from_utf8(age_encrypt(&to, plain, true)?)?)
}

/// What a sealed copy held, and whether it had both layers.
pub struct Opened {
    /// Wiped from memory when dropped.
    pub plain: zeroize::Zeroizing<Vec<u8>>,
    pub nested: bool,
}

/// Open a sealed copy with this node's keys: the X25519 layer, then the post-quantum one when it's there. A copy
/// whose inside isn't another age file had the X25519 layer alone. Any malformed input is an error, never a panic.
pub fn open(x25519: &age::x25519::Identity, pq: &age::pq::Identity, sealed: &str) -> anyhow::Result<Opened> {
    let outer = std::panic::catch_unwind(|| -> anyhow::Result<Vec<u8>> {
        let dec = age::Decryptor::new(age::armor::ArmoredReader::new(sealed.as_bytes()))?;
        let mut r = dec.decrypt(std::iter::once(x25519 as &dyn age::Identity))?;
        let mut plain = vec![];
        r.read_to_end(&mut plain)?;
        Ok(plain)
    })
    .map_err(|_| anyhow::anyhow!("a sealed copy that can't be read"))??;
    let outer = zeroize::Zeroizing::new(outer);
    if !outer.starts_with(AGE_MAGIC) {
        return Ok(Opened { plain: outer, nested: false });
    }
    let inner = std::panic::catch_unwind(|| -> anyhow::Result<Vec<u8>> {
        let dec = age::Decryptor::new(&outer[..])?;
        let mut r = dec.decrypt(std::iter::once(pq as &dyn age::Identity))?;
        let mut plain = vec![];
        r.read_to_end(&mut plain)?;
        Ok(plain)
    })
    .map_err(|_| anyhow::anyhow!("a sealed copy whose post-quantum layer can't be read"))?
    .map_err(|e| anyhow::anyhow!("its post-quantum layer doesn't open with this node's post-quantum key: {e}"))?;
    Ok(Opened { plain: zeroize::Zeroizing::new(inner), nested: true })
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

/// The start of this node's grace (`pq-since` in its state folder), set once when the node starts: the moment an
/// existing node first ran with post-quantum keys (it had an X25519 key before it made its post-quantum one), or 0, no
/// grace at all, for a node made with both keys. Written whole (a temporary file renamed over), and moved with the node.
/// A file that's there but can't be read is an error: the node doesn't start rather than guess.
pub fn init_since(state: &std::path::Path, now: i64, upgrading: bool) -> anyhow::Result<i64> {
    let path = state.join("pq-since");
    match std::fs::read_to_string(&path) {
        Ok(text) => text.trim().parse().map_err(|e| {
            anyhow::anyhow!("{} can't be read ({e}): fix it, or write 0 (no grace) into it", path.display())
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let at = if upgrading { now } else { 0 };
            std::fs::create_dir_all(state)?;
            let tmp = state.join("pq-since.tmp");
            std::fs::write(&tmp, at.to_string())?;
            std::fs::rename(&tmp, &path)?;
            Ok(at)
        }
        Err(e) => Err(anyhow::anyhow!("reading {}: {e}", path.display())),
    }
}

/// Whether the grace (sealing to, or opening from, a node with no post-quantum key) holds now. Anything unreadable, and
/// a node made with both keys (0), has none.
pub fn in_grace(state: &std::path::Path, now: i64) -> bool {
    std::fs::read_to_string(state.join("pq-since"))
        .ok()
        .and_then(|t| t.trim().parse::<i64>().ok())
        .is_some_and(|since| since > 0 && now - since < GRACE_SECS)
}

/// What the post-quantum sealing needs a person for, for the heartbeat: targets unproven too long, and X25519-only
/// seals or downgraded bundles in the last hour (`events`: target or source → when).
pub fn problems(
    pins: &HashMap<String, Value>,
    classical: &HashMap<String, i64>,
    downgraded: &HashMap<String, i64>,
    now: i64,
) -> Vec<String> {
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
    for (t, at) in classical {
        if now - at < CLASSICAL_SECS {
            out.push(format!(
                "secrets went to node {t} with the X25519 layer alone (it has no post-quantum key): upgrade it"
            ));
        }
    }
    for (s, at) in downgraded {
        if now - at < CLASSICAL_SECS {
            out.push(format!(
                "node {s} sent this node secrets with the X25519 layer alone: upgrade it, or a control plane stripped \
                 this node's post-quantum key"
            ));
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(deprecated)]
    fn keys() -> (age::x25519::Identity, age::pq::Identity) {
        (age::x25519::Identity::generate(), age::pq::Identity::generate())
    }

    /// Both layers: opens only with both keys, and an X25519-only copy says so.
    #[test]
    fn nested_seals_need_both_keys() {
        let (x, q) = keys();
        let (x2, q2) = keys();
        let (xr, qr) = (x.to_public().to_string(), q.to_public().to_string());
        let sealed = seal_nested(&xr, &qr, b"secret").unwrap();
        let o = open(&x, &q, &sealed).unwrap();
        assert_eq!((o.plain.as_slice(), o.nested), (&b"secret"[..], true));
        assert!(answer_matches("abc", "abc") && !answer_matches("abc", "abd") && !answer_matches("ab", "abc"));
        assert!(open(&x2, &q, &sealed).is_err(), "another X25519 key");
        assert!(open(&x, &q2, &sealed).is_err(), "another post-quantum key");
        let classical = seal_classical(&xr, b"secret").unwrap();
        let o = open(&x, &q, &classical).unwrap();
        assert_eq!((o.plain.as_slice(), o.nested), (&b"secret"[..], false));
        // Garbage of every kind is an error, never a panic.
        for junk in [
            "",
            "-----BEGIN AGE ENCRYPTED FILE-----\nAAAA\n-----END AGE ENCRYPTED FILE-----\n",
            "age-encryption.org/v1\n",
        ] {
            assert!(open(&x, &q, junk).is_err());
        }
        // A copy whose inside claims to be age but isn't sealed to this node's post-quantum key.
        let fake = seal_classical(&xr, b"age-encryption.org/v1\n-> X25519 nope\n").unwrap();
        assert!(open(&x, &q, &fake).is_err());
    }

    /// Pins: first sight pins both keys; a changed or missing post-quantum key is refused once pinned; X25519 alone only
    /// within the grace; proven marks only the pinned key.
    #[test]
    fn pins_refuse_changed_and_stripped_keys() {
        let (x, q) = keys();
        let (_, q2) = keys();
        let (xr, qr, qr2) = (x.to_public().to_string(), q.to_public().to_string(), q2.to_public().to_string());
        let f = std::path::Path::new("/known-keys.json");
        let mut pins = HashMap::from([("t".to_string(), Value::String(xr.clone()))]);
        // An old pin (a string) still holds its X25519 key.
        let classical = Offered { x25519: xr.clone(), pq: None, online: true };
        assert_eq!(decide(&mut pins, f, "t", &classical, true, 1).unwrap(), Plan::Classical { x25519: xr.clone() });
        assert!(decide(&mut pins, f, "t", &classical, false, 1).unwrap_err().contains("no post-quantum key"));
        let away = Offered { online: false, ..classical.clone() };
        assert!(decide(&mut pins, f, "t", &away, false, 1).unwrap_err().contains("not linked now"));
        let both = Offered { x25519: xr.clone(), pq: Some(qr.clone()), online: true };
        let plan = decide(&mut pins, f, "t", &both, false, 5).unwrap();
        assert_eq!(plan, Plan::Nested { x25519: xr.clone(), pq: qr.clone(), proven: false });
        assert_eq!(Pin::from_value(&pins["t"]).unwrap().pq_seen, Some(5));
        // Stripped or swapped: refused, even within the grace.
        assert!(decide(&mut pins, f, "t", &classical, true, 6).unwrap_err().contains("missing"));
        let swapped = Offered { x25519: xr.clone(), pq: Some(qr2.clone()), online: true };
        assert!(decide(&mut pins, f, "t", &swapped, true, 6).unwrap_err().contains("post-quantum key changed"));
        let other_x = Offered { x25519: "age1other".into(), pq: Some(qr.clone()), online: true };
        assert!(decide(&mut pins, f, "t", &other_x, true, 6).unwrap_err().contains("key changed"));
        mark_proven(&mut pins, "t", &qr2, 7);
        assert_eq!(Pin::from_value(&pins["t"]).unwrap().proven, None, "only the pinned key");
        mark_proven(&mut pins, "t", &qr, 7);
        assert!(matches!(decide(&mut pins, f, "t", &both, false, 8).unwrap(), Plan::Nested { proven: true, .. }));
    }

    /// The proof covers source, target, key and challenge; the heartbeat names unproven targets and recent X25519-only
    /// seals or downgrades, and forgets them after their time.
    #[test]
    fn proofs_bind_everything_and_problems_expire() {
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
        assert!(problems(&pins, &HashMap::new(), &HashMap::new(), UNPROVEN_SECS - 1).is_empty());
        assert_eq!(problems(&pins, &HashMap::new(), &HashMap::new(), UNPROVEN_SECS).len(), 1);
        let recent = HashMap::from([("t".to_string(), 100)]);
        assert_eq!(problems(&HashMap::new(), &recent, &recent, 100 + CLASSICAL_SECS - 1).len(), 2);
        assert!(problems(&HashMap::new(), &recent, &recent, 100 + CLASSICAL_SECS).is_empty());
    }

    /// The grace is set once at start: from then for an existing node gaining its post-quantum key, none for a node
    /// made with both keys; it's kept as written; an unreadable file is an error and gives no grace.
    #[test]
    fn the_grace_is_set_at_start_and_only_for_an_upgrade() {
        let (up, new, bad) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert_eq!(init_since(up.path(), 1000, true).unwrap(), 1000);
        assert_eq!(init_since(up.path(), 5000, false).unwrap(), 1000, "kept as written");
        assert!(in_grace(up.path(), 1000 + GRACE_SECS - 1));
        assert!(!in_grace(up.path(), 1000 + GRACE_SECS));
        assert_eq!(init_since(new.path(), 1000, false).unwrap(), 0);
        assert!(!in_grace(new.path(), 1000), "a new node has none");
        std::fs::write(bad.path().join("pq-since"), "garbage").unwrap();
        assert!(init_since(bad.path(), 1000, true).is_err());
        assert!(!in_grace(bad.path(), 1000), "unreadable: none");
        assert!(!in_grace(tempfile::tempdir().unwrap().path(), 1000), "missing: none");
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
            if let Ok(o) = r {
                assert_eq!(o.plain.as_slice(), b"secret", "a mangled copy {i} opened to something else");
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
        assert!(decide(&mut refused, f, "t", &offered, true, 6).unwrap_err().contains("refused since"));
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
}
