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

fn read(pin_file: &Path) -> BTreeMap<String, Entry> {
    let raw: BTreeMap<String, Value> =
        std::fs::read(pin_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    raw.into_iter()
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
        .collect()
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

/// Whether `from` may send `version` of `bundle`, signed by `signer` (the key [`crate::sign::verify`] found, if any):
/// `configured` when the config names the source node, else the node or key pinned in `pin_file`, else this one is
/// pinned now. A version older than the newest already taken is refused whatever its source (a stale bundle replayed
/// to a target that forgot what it had), and that high-water mark outlives `sync/forget`. The error says what
/// happened and what to do; `Ok(Some(change))` when the trusted source changed.
#[allow(clippy::too_many_arguments)]
pub fn check(
    pin_file: &Path,
    bundle: &str,
    from: Option<&str>,
    configured: Option<&str>,
    signer: Option<&str>,
    version: u64,
    trusted_key: Option<&str>,
    rotation: Option<(&str, &str)>,
) -> Result<Option<PinChange>, String> {
    let Some(from) = from else {
        return Err(format!(
            "{bundle} arrived without its sender's name (the node is older than this plugin): update fleetlayer-node"
        ));
    };
    let _held = lock(pin_file)?;
    let mut pins = read(pin_file);
    let entry = pins.get(bundle).cloned().unwrap_or_default();
    if version < entry.version {
        return Err(format!(
            "{bundle} version {version} is older than version {} already taken from its source: refused (a stale \
             copy sent again)",
            entry.version
        ));
    }
    let mut change = None;
    let source = if let Some(c) = configured {
        if c != from {
            return Err(format!(
                "{bundle} came from node {from}, and this plugin takes it only from {c} (its `from:`): refused"
            ));
        }
        entry.source.clone()
    } else {
        // Never "trust this one": the key that just arrived may be the forged one. Its ID is named so the person can
        // compare it with the key the source's own machine prints.
        let name_it = |k: &str| {
            format!(
                "If its source is yours, read its key on the source's own machine (`fleetlayer secrets keys <its key \
                 file>`), and if that's {k}, set `key: {k}` in this plugin's config on this machine; never take the key \
                 from this message alone"
            )
        };
        if let Some(k) = signer.filter(|k| entry.retired.iter().any(|r| r == *k)) {
            return Err(format!(
                "{bundle} came signed by {k}, a key its source has moved away from on this machine: refused, whatever \
                 the config says (a stale `key:`, or a stolen old key)"
            ));
        }
        match (entry.source.clone(), signer) {
            // The key the config names: pinned, whatever was pinned before (the person said so on this machine).
            (p, Some(k)) if trusted_key == Some(k) => {
                if p.as_deref() != Some(k) {
                    change = Some(PinChange { bundle: bundle.into(), was: p, now: k.into() });
                }
                Some(k.to_string())
            }
            (Some(p), Some(k)) if p.starts_with(KEY_PREFIX) && k == p => Some(p),
            // Rotated: the pinned key's own statement names this one as its successor.
            (Some(p), Some(k)) if p.starts_with(KEY_PREFIX) && rotation == Some((p.as_str(), k)) => {
                change = Some(PinChange { bundle: bundle.into(), was: Some(p), now: k.into() });
                Some(k.to_string())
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
                    "{bundle} came from node {from} unsigned, but its source signs it: refused (an older source, or \
                     another node sending a bundle of the same name)"
                ));
            }
            (Some(p), None) if p == from && trusted_key.is_none() => Some(p),
            (Some(p), _) if p != from => {
                return Err(format!(
                    "{bundle} came from node {from}, but it first came from {p}, so only {p} may send it: refused. If \
                     {from} is its new source, set `from: {from}` in this plugin's config, or run `fleetlayer secrets \
                     unpin {bundle}` on this machine"
                ));
            }
            // The pinned node now signs: its key is trusted only once this machine's config names it.
            (Some(_), Some(k)) => {
                return Err(format!(
                    "{bundle} came from {from} signed by {k}, and this machine trusts it by its node so far: refused \
                     until its key is confirmed here. {}",
                    name_it(k)
                ));
            }
            // A first signed bundle: never pinned on sight, since whoever sends first (or a control plane taken over)
            // would decide the key for good.
            (None, Some(k)) => {
                return Err(format!(
                    "{bundle} came signed by {k}, a key this machine hasn't been told to trust: refused. {}",
                    name_it(k)
                ));
            }
            (_, None) if trusted_key.is_some() => {
                return Err(format!(
                    "{bundle} came from node {from} unsigned, and this plugin takes it only signed by its `key:`: refused"
                ));
            }
            (None, None) => Some(from.to_string()),
            (Some(p), None) => Some(p),
        }
    };
    // A key the pin moves away from is retired for good.
    let mut retired = entry.retired.clone();
    if let (Some(old), Some(new)) = (&entry.source, &source)
        && old.starts_with(KEY_PREFIX)
        && old != new
        && !retired.contains(old)
    {
        retired.push(old.clone());
    }
    let updated = Entry { source, version: version.max(entry.version), retired };
    if pins
        .get(bundle)
        .is_none_or(|e| e.source != updated.source || e.version != updated.version || e.retired != updated.retired)
    {
        pins.insert(bundle.to_string(), updated);
        write(pin_file, &pins)?;
    }
    Ok(change)
}

/// The source `bundle` is pinned to in `pin_file` (a node, or `ed25519:<key>`), if any. Read only: for a bundle that
/// must come from the same source as another, never pinned on its own.
pub fn pinned(pin_file: &Path, bundle: &str) -> Result<Option<String>, String> {
    let _held = lock(pin_file)?;
    Ok(read(pin_file).get(bundle).and_then(|e| e.source.clone()))
}

/// Forget `bundle`'s trusted source in `pin_file`, so the next sender is trusted from scratch (`fleetlayer secrets
/// unpin`). Its newest version is kept, so a stale copy is still refused. Answers what it was pinned to.
pub fn unpin(pin_file: &Path, bundle: &str) -> Result<Option<String>, String> {
    let _held = lock(pin_file)?;
    let mut pins = read(pin_file);
    let Some(e) = pins.get_mut(bundle) else { return Ok(None) };
    let Some(was) = e.source.take() else { return Ok(None) };
    write(pin_file, &pins)?;
    Ok(Some(was))
}

/// The bundles pinned in `pin_file`, with their sources.
pub fn list(pin_file: &Path) -> Vec<(String, String)> {
    read(pin_file).into_iter().filter_map(|(b, e)| Some((b, e.source?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Today's rules for a source that doesn't sign (or a check with no configured key and no rotation).
    fn c(
        pin: &Path,
        b: &str,
        from: Option<&str>,
        conf: Option<&str>,
        signer: Option<&str>,
        v: u64,
    ) -> Result<Option<PinChange>, String> {
        check(pin, b, from, conf, signer, v, None, None)
    }

    #[test]
    fn the_configured_source_or_the_first_sender_is_the_only_one_accepted() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("state/sources.json");
        assert!(c(&pin, "cookies/x", Some("laptop"), Some("laptop"), None, 1).is_ok());
        let e = c(&pin, "cookies/x", Some("agents"), Some("laptop"), None, 1).unwrap_err();
        assert!(e.contains("only from laptop"), "{e}");
        // No configured source: the first sender is pinned, and holds.
        assert!(c(&pin, "cookies/x", Some("laptop"), None, None, 1).is_ok());
        assert!(c(&pin, "cookies/x", Some("laptop"), None, None, 1).is_ok());
        let e = c(&pin, "cookies/x", Some("agents"), None, None, 1).unwrap_err();
        assert!(e.contains("first came from laptop") && e.contains("from: agents"), "{e}");
        // Each bundle has its own pin.
        assert!(c(&pin, "cookies/y", Some("agents"), None, None, 1).is_ok());
        assert!(c(&pin, "cookies/x", None, None, None, 1).unwrap_err().contains("update fleetlayer-node"));
    }

    /// A signing key is pinned only on the target's own word (`key:`), never on sight (sc-7968); once pinned, the
    /// source may move to any node; pins made before stay.
    #[test]
    fn a_signing_key_is_pinned_only_when_configured() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let (k, other) = ("ed25519:AAAA", "ed25519:BBBB");
        // A first signed bundle: refused, naming the key to configure; nothing pinned.
        let e = c(&pin, "fresh", Some("x"), None, Some(k), 1).unwrap_err();
        assert!(e.contains("hasn't been told to trust") && e.contains(&format!("key: {k}")), "{e}");
        assert_eq!(pinned(&pin, "fresh").unwrap(), None);
        // With the key configured: pinned, and said so.
        let first = check(&pin, "fresh", Some("x"), None, Some(k), 1, Some(k), None).unwrap().unwrap();
        assert_eq!((first.was, first.now.as_str()), (None, k));
        // From then on, from any node, without the config too (a pin made before this rule is the same).
        assert!(c(&pin, "fresh", Some("moved"), None, Some(k), 2).is_ok());
        assert!(c(&pin, "fresh", Some("agents"), None, Some(other), 3).unwrap_err().contains("not the key"));
        assert!(c(&pin, "fresh", Some("moved"), None, None, 3).unwrap_err().contains("unsigned"));
        // A configured key that the source doesn't sign with: its bundles refused, unsigned ones too.
        let e = check(&pin, "cfg", Some("x"), None, Some(other), 1, Some(k), None).unwrap_err();
        assert!(e.contains("hasn't been told to trust"), "{e}");
        let e = check(&pin, "cfg", Some("x"), None, None, 1, Some(k), None).unwrap_err();
        assert!(e.contains("only signed by its `key:`"), "{e}");
        // A node pin whose source starts signing: refused until its key is configured, then moved.
        assert!(c(&pin, "claude-tokens", Some("laptop"), None, None, 1).is_ok());
        let e = c(&pin, "claude-tokens", Some("laptop"), None, Some(k), 2).unwrap_err();
        assert!(e.contains("trusts it by its node") && e.contains(&format!("key: {k}")), "{e}");
        let moved = check(&pin, "claude-tokens", Some("laptop"), None, Some(k), 2, Some(k), None).unwrap().unwrap();
        assert_eq!((moved.was.as_deref(), moved.now.as_str()), (Some("laptop"), k));
        // A node pin and another node's signed bundle: still refused (it isn't the pinned source).
        assert!(c(&pin, "cookies/x", Some("laptop"), None, None, 1).is_ok());
        assert!(c(&pin, "cookies/x", Some("agents"), None, Some(k), 1).unwrap_err().contains("first came from laptop"));
    }

    /// A rotation statement from the pinned key moves the pin to the key it names (sc-7970); any other doesn't, and
    /// the old key is refused afterwards.
    #[test]
    fn a_rotation_signed_by_the_pinned_key_moves_the_pin() {
        use crate::sign::{BundleKey, rotate, verify_rotation};
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        let key_file = d.path().join("hub/signing-key");
        let old = BundleKey::load_or_create(&key_file).unwrap().id();
        assert!(check(&pin, "t", Some("hub"), None, Some(&old), 1, Some(&old), None).is_ok());
        let (was, new) = rotate(&key_file, 1_000).unwrap();
        assert_eq!(was, old);
        let statement = crate::sign::rotation_for(&key_file, 2_000).expect("sent within 30 days");
        let (o, n) = verify_rotation(&statement).unwrap();
        assert_eq!((o.as_str(), n.as_str()), (old.as_str(), new.as_str()));
        // Without the statement, refused; with it, moved.
        assert!(c(&pin, "t", Some("hub"), None, Some(&new), 2).unwrap_err().contains("no statement from that key"));
        let change = check(&pin, "t", Some("hub"), None, Some(&new), 2, None, Some((&o, &n))).unwrap().unwrap();
        assert_eq!((change.was.as_deref(), change.now.as_str()), (Some(old.as_str()), new.as_str()));
        // The old key is refused now, even with a stale `key:` still naming it; a statement from it moves nothing.
        assert!(c(&pin, "t", Some("hub"), None, Some(&old), 3).is_err());
        let e = check(&pin, "t", Some("hub"), None, Some(&old), 3, Some(&old), None).unwrap_err();
        assert!(e.contains("moved away from"), "{e}");
        let thief = BundleKey::load_or_create(&d.path().join("thief")).unwrap().id();
        assert!(check(&pin, "t", Some("x"), None, Some(&thief), 3, None, Some((&old, &thief))).is_err());
        // A statement for another new key, or a forged one, isn't taken.
        assert!(check(&pin, "t", Some("x"), None, Some(&thief), 3, None, Some((&new, "ed25519:ELSE"))).is_err());
        let forged = statement.replace(&new, &thief);
        assert!(verify_rotation(&forged).is_err(), "a statement changed after signing doesn't verify");
        // Only one rotation at a time; past 30 days the statement and the old key go.
        assert!(rotate(&key_file, 3_000).unwrap_err().contains("still being rotated"));
        assert!(crate::sign::rotation_for(&key_file, 1_000 + crate::sign::ROTATION_OVERLAP_MS).is_none());
        assert!(rotate(&key_file, 1_000 + crate::sign::ROTATION_OVERLAP_MS).is_ok());
        // Revoking makes a key with no statement: targets follow only their `key:`.
        let (_, fresh) = crate::sign::revoke(&key_file).unwrap();
        assert!(crate::sign::rotation_for(&key_file, 5_000).is_none());
        assert!(c(&pin, "t", Some("hub"), None, Some(&fresh), 4).is_err());
        assert!(check(&pin, "t", Some("hub"), None, Some(&fresh), 4, Some(&fresh), None).is_ok());
    }

    #[test]
    fn unpin_starts_afresh_and_old_pin_files_still_read() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        // A pin file from before versions were kept.
        std::fs::write(&pin, r#"{"claude-tokens": "ed25519:K"}"#).unwrap();
        assert_eq!(
            c(&pin, "claude-tokens", Some("server"), None, Some("ed25519:K"), 7),
            Ok(None),
            "no change, no report"
        );
        assert_eq!(list(&pin), [("claude-tokens".to_string(), "ed25519:K".to_string())]);
        assert_eq!(unpin(&pin, "claude-tokens").unwrap().as_deref(), Some("ed25519:K"));
        assert_eq!(unpin(&pin, "claude-tokens").unwrap(), None);
        assert!(c(&pin, "claude-tokens", Some("new"), None, Some("ed25519:N"), 8).is_err(), "not trusted on sight");
        assert!(check(&pin, "claude-tokens", Some("new"), None, Some("ed25519:N"), 8, Some("ed25519:N"), None).is_ok());
    }

    #[test]
    fn an_older_version_is_refused_even_after_forgetting() {
        let d = tempfile::tempdir().unwrap();
        let pin = d.path().join("sources.json");
        assert!(c(&pin, "b", Some("hub"), None, None, 10).is_ok());
        assert!(c(&pin, "b", Some("hub"), None, None, 10).is_ok(), "the same version again (after a forget)");
        assert!(c(&pin, "b", Some("hub"), None, None, 9).unwrap_err().contains("older than version 10"));
        assert!(c(&pin, "b", Some("hub"), Some("hub"), None, 9).is_err(), "with from: too");
        unpin(&pin, "b").unwrap();
        assert!(c(&pin, "b", Some("other"), None, None, 9).is_err(), "unpinning keeps the high-water mark");
    }
}
