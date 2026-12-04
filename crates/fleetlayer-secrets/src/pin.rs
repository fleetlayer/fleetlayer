//! Which source a secret bundle may come from. The node lets a plugin publish only bundles named after itself, but any
//! node can run a plugin of the same name: an agent's own node could publish `1password/<your node>` and swap in
//! values or wipe them. So a plugin applying secrets takes each bundle from one source only: the node its config names,
//! or else the first one that sent it (kept in a file, so it holds across restarts), and refuses any other.
//!
//! A source that signs its bundles ([`crate::sign`]) is pinned by its key instead of its node, and from then on only
//! bundles signed by that key are taken, from whichever node, so the source can move to another machine. An unsigned
//! bundle is refused once a key is pinned.
//!
//! A key is pinned only on something the control plane can't forge (sc-7968): the key the target's own config names
//! (`key:`), or a rotation statement signed by the key pinned now (sc-7970, [`crate::sign::verify_rotation`]). The first
//! signed bundle of an unconfigured source, or a node pin's source starting to sign, is refused, saying which key to
//! configure. Pins made before this rule stand as they are.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::sign::KEY_PREFIX;

/// A pin that changed with this delivery: the bundle's trusted source was `was` (None: it had none, and a signing key
/// is pinned on first sight) and is now `now`. Never silent: the plugin logs it and answers it to the node, which
/// publishes it as a `sync.pin` reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinChange {
    pub bundle: String,
    pub was: Option<String>,
    pub now: String,
}

impl PinChange {
    /// What a plugin adds to its `sync/apply` answer (`pinChanged`).
    pub fn to_json(&self) -> Value {
        json!({"bundle": self.bundle, "was": self.was, "now": self.now})
    }
}

/// One bundle's entry: its trusted source (a node, or `ed25519:<key>`) and the newest version taken from it. An entry
/// written before versions were kept is the source alone.
#[derive(Debug, Clone, Default)]
struct Entry {
    source: Option<String>,
    version: u64,
    /// Keys this bundle's pin moved away from (a rotation, or the config naming another key): never pinned again, so
    /// a stale `key:` or a stolen old key can't take the pin back.
    retired: Vec<String>,
}

/// Holds the pin file for one read and write, across processes (each plugin that applies secrets, and `fleetlayer
/// secrets unpin`), so no change is lost to another writer.
fn lock(pin_file: &Path) -> Result<std::fs::File, String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let held = |e: std::io::Error| format!("locking {}: {e}", pin_file.display());
    if let Some(parent) = pin_file.parent().filter(|p| !p.as_os_str().is_empty() && !p.exists()) {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent).map_err(held)?;
    }
    let mut name = pin_file.as_os_str().to_owned();
    name.push(".lock");
    let f =
        std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(name).map_err(held)?;
    f.lock().map_err(held)?;
    Ok(f)
}

/// The pins as they are: empty only when there's no file yet. A file that can't be read or parsed refuses, never
/// starting over: that would forget retired keys and version marks, and pin anew on sight.
fn read(pin_file: &Path) -> Result<BTreeMap<String, Entry>, String> {
    let bytes = match std::fs::read(pin_file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("reading {}: {e}: refused until it can be read", pin_file.display())),
    };
    let raw: BTreeMap<String, Value> = serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "{} can't be parsed ({e}): refused, rather than trusting every source anew. Fix or remove it by hand",
            pin_file.display()
        )
    })?;
    Ok(raw
        .into_iter()
        .map(|(k, v)| {
            let e = match v {
                Value::String(s) => Entry { source: Some(s), version: 0, retired: vec![] },
                v => Entry {
                    source: v["source"].as_str().map(str::to_string),
                    version: v["version"].as_u64().unwrap_or(0),
                    retired: v["retired"]
                        .as_array()
                        .map(|a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect())
                        .unwrap_or_default(),
                },
            };
            (k, e)
        })
        .collect())
}

fn write(pin_file: &Path, pins: &BTreeMap<String, Entry>) -> Result<(), String> {
    let raw: BTreeMap<&String, Value> = pins
        .iter()
        .map(|(k, e)| {
            let mut v = json!({"source": e.source, "version": e.version});
            if !e.retired.is_empty() {
                v["retired"] = json!(e.retired);
            }
            (k, v)
        })
        .collect();
    let text = serde_json::to_string_pretty(&raw).map_err(|e| e.to_string())?;
    crate::write::atomic(pin_file, &text)
        .map_err(|e| format!("keeping the bundles' sources in {}: {e}", pin_file.display()))
}

/// How far ahead of this machine's clock a bundle's version may be (versions are milliseconds since 1970): one far
/// ahead, signed by a stolen key, would otherwise hold back every real one for good.
pub const MAX_AHEAD_MS: u64 = 10 * 60_000;

/// What decides a bundle's source besides its sender and signer.
#[derive(Debug, Clone, Copy, Default)]
pub struct Rules<'a> {
    /// The plugin's `from:`: the only node it's taken from.
    pub from_node: Option<&'a str>,
    /// The plugin's `key:`: the key trusted for it, which this machine's config names (sc-7968).
    pub key: Option<&'a str>,
    /// A rotation statement the bundle carries, checked already (signed by its old key, and fresh): `(old, new)`.
    pub rotation: Option<(&'a str, &'a str)>,
    /// Another bundle whose pinned key this one must be signed by (the AI auth hub's Codex bundle, by its tokens
    /// bundle's): read under the same lock, so a rotation can't slip between.
    pub vouched_by: Option<&'a str>,
}

/// Whether `from` may send `version` of `bundle`, signed by `signer` (the key [`crate::sign::verify`] found, if any).
/// In order:
/// 1. the pin file is read (a missing one is empty; one that can't be read refuses);
/// 2. `from:` refuses any other node;
/// 3. a key the pin moved away from (retired) is refused, whatever the config says;
/// 4. a key the config names (`key:`) that isn't retired becomes the pin, retiring the one before and resetting the
///    version mark (the way back from a stolen key: `--revoke`, then `key:`);
/// 5. the version: never older than the newest taken, never far ahead of this machine's clock;
/// 6. the signer against the pin: a key pin takes its key, or a rotation statement from it naming the signer; a node
///    pin (or none, for a source that doesn't sign) takes that node unsigned; a key is never pinned on sight.
///
/// The error says what happened and what to do; `Ok(Some(change))` when the trusted source changed.
pub fn check(
    pin_file: &Path,
    bundle: &str,
    from: Option<&str>,
    signer: Option<&str>,
    version: u64,
    rules: &Rules,
) -> Result<Option<PinChange>, String> {
    let Some(from) = from else {
        return Err(format!(
            "{bundle} arrived without its sender's name (the node is older than this plugin): update fleetlayer-node"
        ));
    };
    let _held = lock(pin_file)?;
    let mut pins = read(pin_file)?;
    let mut entry = pins.get(bundle).cloned().unwrap_or_default();
    let before = entry.clone();
    let retire = |e: &mut Entry| {
        if let Some(old) = e.source.clone().filter(|o| o.starts_with(KEY_PREFIX))
            && !e.retired.contains(&old)
        {
            e.retired.push(old);
        }
    };
    if let Some(c) = rules.from_node
        && c != from
    {
        return Err(format!(
            "{bundle} came from node {from}, and this plugin takes it only from {c} (its `from:`): refused"
        ));
    }
    // The key this machine's config names: the pin, once it isn't one this machine moved away from.
    if let Some(t) = rules.key.filter(|t| !entry.retired.iter().any(|r| r == *t))
        && entry.source.as_deref() != Some(t)
    {
        retire(&mut entry);
        entry.source = Some(t.to_string());
        // The mark stays (the new key's real bundles are newer than the old one's last, and older copies mustn't
        // replay), unless it's impossibly far ahead of this machine's clock: then a stolen key put it there (before
        // such versions were refused), and it starts again.
        let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
        if entry.version > now + MAX_AHEAD_MS {
            entry.version = 0;
        }
    }
    if let Some(k) = signer.filter(|k| entry.retired.iter().any(|r| r == *k)) {
        return Err(format!(
            "{bundle} came signed by {k}, a key its source has moved away from on this machine: refused, whatever \
             the config says (a stale `key:`, or a stolen old key)"
        ));
    }
    // Another bundle's pinned key vouches for this one: the signer must be it, read under this same lock.
    if let Some(v) = rules.vouched_by {
        let voucher = pins.get(v).and_then(|e| e.source.clone()).filter(|s| s.starts_with(KEY_PREFIX));
        match (voucher, signer) {
            (Some(vk), Some(k)) if vk == k => {
                if entry.source.as_deref() != Some(k) {
                    retire(&mut entry);
                    entry.source = Some(k.to_string());
                }
            }
            (None, _) => {
                return Err(format!(
                    "{bundle} is taken only from the source that signs {v}, and none is trusted here yet: refused \
                     until {v} has arrived"
                ));
            }
            _ => {
                return Err(format!(
                    "{bundle} came signed by another key than the one this machine trusts for {v}: refused"
                ));
            }
        }
    }
    if version < entry.version {
        return Err(format!(
            "{bundle} version {version} is older than version {} already taken from its source: refused (a stale \
             copy sent again)",
            entry.version
        ));
    }
    let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
    // Signed sources date their versions (milliseconds since 1970); an unsigned source's may be a counter.
    if version > now + MAX_AHEAD_MS && (signer.is_some() || version > 1_000_000_000_000) {
        return Err(format!(
            "{bundle} version {version} is dated more than ten minutes ahead of this machine's clock: refused (a \
             version that far ahead would hold back every real one)"
        ));
    }
    // Never "trust this one": the key that just arrived may be the forged one. Its ID is named so the person can
    // compare it with the key the source's own machine prints.
    let name_it = |k: &str| {
        format!(
            "If its source is yours, read its key on the source's own machine (`fleetlayer secrets keys <its key \
             file>`), and if that's {k}, set `key: {k}` in this plugin's config on this machine; never take the key \
             from this message alone"
        )
    };
    match (entry.source.clone(), signer) {
        (Some(p), Some(k)) if p.starts_with(KEY_PREFIX) && k == p => {}
        // Rotated: the pinned key's own statement names the signer as its successor.
        (Some(p), Some(k)) if p.starts_with(KEY_PREFIX) && rules.rotation == Some((p.as_str(), k)) => {
            retire(&mut entry);
            entry.source = Some(k.to_string());
        }
        (Some(p), Some(k)) if p.starts_with(KEY_PREFIX) => {
            return Err(format!(
                "{bundle} came from node {from} signed by {k}, not the key its source signs with here, and with no \
                 statement from that key handing over to it: refused. If its source really has a new key, {}",
                name_it(k)
            ));
        }
        (Some(p), None) if p.starts_with(KEY_PREFIX) => {
            return Err(format!(
                "{bundle} came from node {from} unsigned, but its source signs it here: refused (an older source, or \
                 another node sending a bundle of the same name)"
            ));
        }
        (Some(p), _) if p != from && rules.from_node.is_none() => {
            return Err(format!(
                "{bundle} came from node {from}, but it first came from {p}, so only {p} may send it: refused. If \
                 {from} is its new source, set `from: {from}` in this plugin's config, or run `fleetlayer secrets \
                 unpin {bundle}` on this machine"
            ));
        }
        // A source trusted by its node (or by `from:`) that now signs: its key is trusted once the config names it.
        (_, Some(k)) => {
            return Err(format!(
                "{bundle} came signed by {k}, a key this machine hasn't been told to trust: refused. {}",
                name_it(k)
            ));
        }
        // An unsigned source: trusted by its node, the first sender's unless `from:` names it.
        (None, None) => {
            if rules.from_node.is_none() {
                entry.source = Some(from.to_string());
            }
        }
        (Some(_), None) => {}
    }
    let change = (entry.source != before.source).then(|| PinChange {
        bundle: bundle.into(),
        was: before.source.clone(),
        now: entry.source.clone().unwrap_or_default(),
    });
    // A first node pin isn't a change worth reporting: only moves, and keys.
    let change = change.filter(|c| c.was.is_some() || c.now.starts_with(KEY_PREFIX));
    entry.version = version.max(entry.version);
    if pins
        .get(bundle)
        .is_none_or(|e| e.source != entry.source || e.version != entry.version || e.retired != entry.retired)
    {
        pins.insert(bundle.to_string(), entry);
        write(pin_file, &pins)?;
    }
    Ok(change)
}

/// Why `key` (a plugin's `key:`) isn't the one deciding `bundle` here, or None: it names a key this machine moved away
/// from (after a rotation, or another `key:`). Such a `key:` is ignored; going back to that key means removing the
/// pin file by hand, since `unpin` keeps the keys a pin moved away from.
pub fn retired_key(pin_file: &Path, bundle: &str, key: &str) -> Result<Option<String>, String> {
    let _held = lock(pin_file)?;
    let pins = read(pin_file)?;
    let Some(e) = pins.get(bundle) else { return Ok(None) };
    Ok(e.retired.iter().any(|r| r == key).then(|| {
        format!(
            "`key:` names {key}, which {bundle} moved away from on this machine, so it's ignored: the pin is {}. Set \
             `key:` to that, or remove it",
            e.source.as_deref().unwrap_or("none")
        )
    }))
}

/// The source `bundle` is pinned to in `pin_file` (a node, or `ed25519:<key>`), if any. Read only: for a bundle that
/// must come from the same source as another, never pinned on its own.
pub fn pinned(pin_file: &Path, bundle: &str) -> Result<Option<String>, String> {
    let _held = lock(pin_file)?;
    Ok(read(pin_file)?.get(bundle).and_then(|e| e.source.clone()))
}

/// Forget `bundle`'s trusted source in `pin_file`, so the next sender is trusted from scratch (`fleetlayer secrets
/// unpin`). Its newest version is kept, so a stale copy is still refused. Answers what it was pinned to.
pub fn unpin(pin_file: &Path, bundle: &str) -> Result<Option<String>, String> {
    let _held = lock(pin_file)?;
    let mut pins = read(pin_file)?;
    let Some(e) = pins.get_mut(bundle) else { return Ok(None) };
    let Some(was) = e.source.take() else { return Ok(None) };
    write(pin_file, &pins)?;
    Ok(Some(was))
}

/// The bundles pinned in `pin_file`, with their sources.
pub fn list(pin_file: &Path) -> Vec<(String, String)> {
    read(pin_file).unwrap_or_default().into_iter().filter_map(|(b, e)| Some((b, e.source?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sign::{BundleKey, revoke, rotate, rotation_for, verify_rotation_at};

    fn c(pin: &Path, b: &str, from: &str, signer: Option<&str>, v: u64, r: Rules) -> Result<Option<PinChange>, String> {
        check(pin, b, Some(from), signer, v, &r)
    }
    fn none() -> Rules<'static> {
        Rules::default()
    }
    fn key(k: &str) -> Rules<'_> {
        Rules { key: Some(k), ..Default::default() }
    }

    #[test]
    fn the_configured_source_or_the_first_sender_is_the_only_one_accepted() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("state/sources.json");
        let from_laptop = Rules { from_node: Some("laptop"), ..Default::default() };
        assert!(c(&pin, "cookies/x", "laptop", None, 1, from_laptop).is_ok());
        assert!(c(&pin, "cookies/x", "agents", None, 1, from_laptop).unwrap_err().contains("only from laptop"));
        // No configured source: the first sender is pinned, and holds.
        assert!(c(&pin, "cookies/x", "laptop", None, 1, none()).is_ok());
        assert!(c(&pin, "cookies/x", "laptop", None, 1, none()).is_ok());
        let e = c(&pin, "cookies/x", "agents", None, 1, none()).unwrap_err();
        assert!(e.contains("first came from laptop") && e.contains("from: agents"), "{e}");
        assert!(c(&pin, "cookies/y", "agents", None, 1, none()).is_ok());
        assert!(check(&pin, "cookies/x", None, None, 1, &none()).unwrap_err().contains("update fleetlayer-node"));
    }

    /// A key is pinned only on this machine's config (sc-7968); once pinned, from any node; never on sight.
    #[test]
    fn a_signing_key_is_pinned_only_when_configured() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let (k, other) = ("ed25519:AAAA", "ed25519:BBBB");
        let e = c(&pin, "fresh", "x", Some(k), 1, none()).unwrap_err();
        assert!(e.contains("hasn't been told to trust") && e.contains(&format!("key: {k}")), "{e}");
        assert!(e.contains("never take the key from this message alone"), "{e}");
        assert_eq!(pinned(&pin, "fresh").unwrap(), None);
        let first = c(&pin, "fresh", "x", Some(k), 1, key(k)).unwrap().unwrap();
        assert_eq!((first.was, first.now.as_str()), (None, k));
        assert!(c(&pin, "fresh", "moved", Some(k), 2, none()).is_ok(), "from any node");
        assert!(c(&pin, "fresh", "agents", Some(other), 3, none()).unwrap_err().contains("not the key"));
        assert!(c(&pin, "fresh", "moved", None, 3, none()).unwrap_err().contains("unsigned"));
        // A node pin whose source starts signing: refused until its key is configured, then moved.
        assert!(c(&pin, "tok", "laptop", None, 1, none()).is_ok());
        assert!(c(&pin, "tok", "laptop", Some(k), 2, none()).unwrap_err().contains("hasn't been told to trust"));
        let moved = c(&pin, "tok", "laptop", Some(k), 2, key(k)).unwrap().unwrap();
        assert_eq!((moved.was.as_deref(), moved.now.as_str()), (Some("laptop"), k));
        assert!(c(&pin, "cookies/x", "laptop", None, 1, none()).is_ok());
        assert!(c(&pin, "cookies/x", "agents", Some(k), 1, none()).unwrap_err().contains("first came from laptop"));
    }

    /// `from:` never skips the key rules (review H1): with a key pinned or configured, an unsigned or wrongly signed
    /// bundle from that very node is refused, and a key pin is never downgraded to a node.
    #[test]
    fn from_still_checks_the_signature() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let (k, other) = ("ed25519:AAAA", "ed25519:BBBB");
        let both = Rules { from_node: Some("hub"), key: Some(k), ..Default::default() };
        assert!(c(&pin, "t", "hub", None, 1, both).unwrap_err().contains("unsigned"));
        assert!(c(&pin, "t", "hub", Some(other), 1, both).unwrap_err().contains("not the key"));
        assert!(c(&pin, "t", "hub", Some(k), 1, both).is_ok());
        // `from:` alone, after the key is pinned: still the key only.
        let from_only = Rules { from_node: Some("hub"), ..Default::default() };
        assert!(c(&pin, "t", "hub", None, 2, from_only).unwrap_err().contains("unsigned"));
        assert!(c(&pin, "t", "hub", Some(other), 2, from_only).unwrap_err().contains("not the key"));
        assert_eq!(pinned(&pin, "t").unwrap().as_deref(), Some(k), "never downgraded");
        // `from:` and an unsigned source: as before.
        assert!(c(&pin, "u", "hub", None, 1, from_only).is_ok());
    }

    /// A rotation from the pinned key moves the pin (sc-7970); nothing else does, and the old key never comes back.
    #[test]
    fn a_rotation_signed_by_the_pinned_key_moves_the_pin() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let key_file = d.path().join("hub/signing-key");
        let now = jiff::Timestamp::now().as_millisecond();
        let old = BundleKey::load_or_create(&key_file).unwrap().id();
        assert!(c(&pin, "t", "hub", Some(&old), 1, key(&old)).is_ok());
        let (was, new) = rotate(&key_file, now).unwrap();
        assert_eq!(was, old);
        assert!(!d.path().join("hub/signing-key.old").exists(), "no copy of the old private key");
        let statement = rotation_for(&key_file, now).expect("sent within 30 days");
        let (o, n) = verify_rotation_at(&statement, now).unwrap();
        assert!(c(&pin, "t", "hub", Some(&new), 2, none()).unwrap_err().contains("no statement from that key"));
        let rot = Rules { rotation: Some((&o, &n)), ..Default::default() };
        let change = c(&pin, "t", "hub", Some(&new), 2, rot).unwrap().unwrap();
        assert_eq!((change.was.as_deref(), change.now.as_str()), (Some(old.as_str()), new.as_str()));
        // The old key is refused now, even with a stale `key:` naming it.
        assert!(c(&pin, "t", "hub", Some(&old), 3, none()).is_err());
        assert!(c(&pin, "t", "hub", Some(&old), 3, key(&old)).unwrap_err().contains("moved away from"));
        assert!(c(&pin, "t", "hub", Some(&new), 3, key(&old)).is_ok(), "a stale key: doesn't move the pin back");
        // A statement for another new key, or one dated too long ago or ahead, isn't taken.
        let thief = BundleKey::load_or_create(&d.path().join("thief")).unwrap().id();
        let fake = Rules { rotation: Some((&new, "ed25519:ELSE")), ..Default::default() };
        assert!(c(&pin, "t", "x", Some(&thief), 4, fake).is_err());
        assert!(verify_rotation_at(&statement, now + crate::sign::ROTATION_OVERLAP_MS).is_err(), "too old");
        assert!(verify_rotation_at(&statement, now - 3_600_000).is_err(), "dated ahead of this clock");
        assert!(verify_rotation_at(&statement.replace(&new, &thief), now).is_err(), "changed after signing");
        // One rotation at a time; past 30 days the statement goes.
        assert!(rotate(&key_file, now + 1).unwrap_err().contains("still being rotated"));
        assert!(rotation_for(&key_file, now + crate::sign::ROTATION_OVERLAP_MS).is_none());
    }

    /// After `--revoke` and `key:` naming the new key, the stolen key is refused at once, signing or rotating (review
    /// H2), and a version it sent far ahead doesn't hold back the new key's (M1).
    #[test]
    fn a_revoked_key_loses_everything_once_key_names_the_new_one() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let key_file = d.path().join("hub/signing-key");
        let now = jiff::Timestamp::now().as_millisecond() as u64;
        let stolen = BundleKey::load_or_create(&key_file).unwrap();
        let k = stolen.id();
        assert!(c(&pin, "t", "hub", Some(&k), now - 1000, key(&k)).is_ok());
        // The thief sends a version as far ahead as it may, holding back the real hub's, and one further is refused.
        assert!(c(&pin, "t", "thief", Some(&k), now + 5 * 60_000, none()).is_ok());
        assert!(
            c(&pin, "t", "thief", Some(&k), u64::MAX, none()).unwrap_err().contains("ahead of this machine's clock")
        );
        // The person revokes and names the new key here.
        let (_, k3) = revoke(&key_file).unwrap();
        let after = key(&k3);
        assert!(c(&pin, "t", "thief", Some(&k), now + 6 * 60_000, after).unwrap_err().contains("moved away from"));
        let t = BundleKey::load_or_create(&d.path().join("thief-next")).unwrap().id();
        let replay = Rules { key: Some(&k3), rotation: Some((&k, &t)), ..Default::default() };
        assert!(c(&pin, "t", "thief", Some(&t), now + 6 * 60_000, replay).is_err(), "a thief's statement after revoke");
        // The new key's bundle goes through once past what the thief sent (at most ten minutes ahead).
        assert!(c(&pin, "t", "hub", Some(&k3), now + 6 * 60_000, after).is_ok());
        assert_eq!(pinned(&pin, "t").unwrap().as_deref(), Some(k3.as_str()));
    }

    /// Moving the pin by config keeps the version mark (an old copy of the new key's bundle can't replay), and
    /// resets one impossibly far ahead (a stolen key's, from before such versions were refused); a signed version far ahead of the clock is refused whatever its
    /// size; a `key:` naming a retired key is ignored, and said.
    #[test]
    fn versions_and_a_retired_key_after_config_moves_the_pin() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let now = jiff::Timestamp::now().as_millisecond() as u64;
        let (k, k3) = ("ed25519:AAAA", "ed25519:CCCC");
        assert!(c(&pin, "t", "hub", Some(k), now - 10_000, key(k)).is_ok());
        assert!(c(&pin, "t", "hub", Some(k3), now - 20_000, key(k3)).unwrap_err().contains("older than"), "no replay");
        assert!(c(&pin, "t", "hub", Some(k3), now - 5_000, key(k3)).is_ok());
        assert!(c(&pin, "t", "hub", Some(k3), now + 3_600_000, key(k3)).unwrap_err().contains("ahead of this machine"));
        assert!(c(&pin, "u", "hub", None, 7, none()).is_ok(), "an unsigned source's counter");
        // `key:` still naming the key moved away from: ignored, and said.
        assert!(c(&pin, "t", "hub", Some(k3), now, key(k)).is_ok());
        let w = retired_key(&pin, "t", k).unwrap().unwrap();
        assert!(w.contains("ignored") && w.contains(k3), "{w}");
        assert_eq!(retired_key(&pin, "t", k3).unwrap(), None);
        // A mark a stolen key put far ahead (a pin file from before the clock check) starts again when `key:` moves.
        std::fs::write(&pin, format!(r#"{{"p": {{"source": "{k}", "version": {}}}}}"#, u64::MAX - 1)).unwrap();
        assert!(c(&pin, "p", "hub", Some(k3), now, key(k3)).is_ok());
    }

    /// The pin file fails closed (review M2): one that can't be parsed refuses, and isn't overwritten.
    #[test]
    fn a_corrupt_pin_file_refuses_and_stays() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        std::fs::write(&pin, "{ not json").unwrap();
        assert!(c(&pin, "t", "hub", None, 1, none()).unwrap_err().contains("can't be parsed"));
        assert!(pinned(&pin, "t").is_err());
        assert_eq!(std::fs::read_to_string(&pin).unwrap(), "{ not json");
    }

    /// A bundle another one vouches for (the Codex bundle, by the tokens bundle's pin) is checked against that pin
    /// in the same locked step: after the tokens rotate, the old key's Codex bundle is refused (review L3).
    #[test]
    fn a_vouched_bundle_follows_its_vouchers_pin() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let (k, k2) = ("ed25519:AAAA", "ed25519:BBBB");
        let v = Rules { vouched_by: Some("tokens"), ..Default::default() };
        assert!(c(&pin, "codex", "hub", Some(k), 1, v).unwrap_err().contains("none is trusted here yet"));
        assert!(c(&pin, "tokens", "hub", Some(k), 1, key(k)).is_ok());
        assert!(c(&pin, "codex", "hub", Some(k), 1, v).is_ok());
        let rot = Rules { rotation: Some((k, k2)), ..Default::default() };
        assert!(c(&pin, "tokens", "hub", Some(k2), 2, rot).is_ok());
        assert!(c(&pin, "codex", "hub", Some(k), 2, v).unwrap_err().contains("another key"));
        assert!(c(&pin, "codex", "hub", Some(k2), 2, v).is_ok());
    }

    /// A rotation a crash cut short is finished (the statement written) or dropped (none): never a half-made key.
    #[test]
    fn a_rotation_cut_short_is_finished_or_dropped() {
        let d = tempfile::tempdir().unwrap();
        let key_file = d.path().join("signing-key");
        let first = BundleKey::load_or_create(&key_file).unwrap().id();
        // A `.next` with no statement for it: dropped, the old key stays.
        std::fs::write(d.path().join("signing-key.next"), "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap();
        assert_eq!(BundleKey::load_or_create(&key_file).unwrap().id(), first);
        assert!(!d.path().join("signing-key.next").exists());
    }

    #[test]
    fn unpin_starts_afresh_and_old_pin_files_still_read() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        std::fs::write(&pin, r#"{"claude-tokens": "ed25519:K"}"#).unwrap();
        assert_eq!(c(&pin, "claude-tokens", "server", Some("ed25519:K"), 7, none()), Ok(None), "no change, no report");
        assert_eq!(list(&pin), [("claude-tokens".to_string(), "ed25519:K".to_string())]);
        assert_eq!(unpin(&pin, "claude-tokens").unwrap().as_deref(), Some("ed25519:K"));
        assert_eq!(unpin(&pin, "claude-tokens").unwrap(), None);
        assert!(c(&pin, "claude-tokens", "new", Some("ed25519:N"), 8, none()).is_err(), "not trusted on sight");
        assert!(c(&pin, "claude-tokens", "new", Some("ed25519:N"), 8, key("ed25519:N")).is_ok());
    }

    #[test]
    fn an_older_version_is_refused_even_after_forgetting() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        assert!(c(&pin, "b", "hub", None, 10, none()).is_ok());
        assert!(c(&pin, "b", "hub", None, 10, none()).is_ok(), "the same version again (after a forget)");
        assert!(c(&pin, "b", "hub", None, 9, none()).unwrap_err().contains("older than version 10"));
        let from_hub = Rules { from_node: Some("hub"), ..Default::default() };
        assert!(c(&pin, "b", "hub", None, 9, from_hub).is_err(), "with from: too");
        unpin(&pin, "b").unwrap();
        assert!(c(&pin, "b", "other", None, 9, none()).is_err(), "unpinning keeps the high-water mark");
    }
}
