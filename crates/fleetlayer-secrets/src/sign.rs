//! A bundle's own signature, so a target can trust its source by a key that moves with it rather than by the node it
//! runs on. A source keeps an Ed25519 key in its own state (the AI auth hub's folder, which `fleetlayer move` carries),
//! adds an item [`SIGNATURE_ITEM`] to each bundle it publishes, and a target pins that key ([`crate::pin`]): the hub
//! can move to another machine, under another node name, and its targets keep taking its bundles with nothing to
//! change. Any other node publishing a bundle of the same name can't sign it with that key, and is refused.
//!
//! The signature covers the bundle's name, its version and every other item (name, content, mode, link), so a signed
//! bundle can't be replayed under a newer version or with an item changed.

use std::path::Path;

use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

/// The item that carries a bundle's signature: `{"key": "ed25519:<base64>", "sig": "<base64>"}`.
pub const SIGNATURE_ITEM: &str = ".fleetlayer-signature";

/// The item that carries a rotation statement (sc-7970): the old key's word that this bundle's new key replaces it.
pub const ROTATION_ITEM: &str = ".fleetlayer-rotation";

/// How long after a rotation the statement is sent with every bundle, so a target that was off catches up.
pub const ROTATION_OVERLAP_MS: i64 = 30 * 86_400_000;

/// What a key is pinned as: `ed25519:<base64 of the public key>`.
pub const KEY_PREFIX: &str = "ed25519:";

/// One item of a bundle, as the signature sees it.
#[derive(Debug, Clone, Copy)]
pub struct Part<'a> {
    pub name: &'a str,
    pub content: &'a str,
    pub mode: Option<u32>,
    pub link: Option<&'a str>,
}

/// A source's signing key.
pub struct BundleKey(SigningKey);

impl BundleKey {
    /// The key kept at `path` (its 32-byte seed in base64, mode 0600), made there only when there's no file at all.
    /// A file that's there but can't be read or isn't a key is an error, never replaced: a new key would make every
    /// target refuse this source.
    pub fn load_or_create(path: &Path) -> Result<BundleKey, String> {
        finish_rotation(path);
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let b64 = base64::engine::general_purpose::STANDARD;
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let seed: [u8; 32] = b64
                    .decode(text.trim())
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .ok_or_else(|| format!("{} isn't a bundle signing key", path.display()))?;
                return Ok(BundleKey(SigningKey::from_bytes(&seed)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("reading the bundle signing key {}: {e}", path.display())),
        }
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("making a bundle signing key: {e}"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        // create_new: if another process made one meanwhile, its key stands and this one isn't written.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("keeping the bundle signing key at {}: {e}", path.display()))?;
        f.write_all(b64.encode(seed).as_bytes())
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("keeping the bundle signing key at {}: {e}", path.display()))?;
        Ok(BundleKey(SigningKey::from_bytes(&seed)))
    }

    /// The key kept at `path`, which must be there (never made).
    pub fn load_existing(path: &Path) -> Result<BundleKey, String> {
        if !path.exists() {
            return Err(format!("there's no bundle signing key at {}", path.display()));
        }
        BundleKey::load_or_create(path)
    }

    /// The public key, as targets pin it (`ed25519:<base64>`).
    pub fn id(&self) -> String {
        key_id(&self.0.verifying_key())
    }

    /// The signature item's content for `bundle` at `version` with these items.
    pub fn sign(&self, bundle: &str, version: u64, items: &[Part]) -> String {
        let sig = self.0.sign(&message(bundle, version, items));
        serde_json::json!({"key": self.id(), "sig": base64::engine::general_purpose::STANDARD.encode(sig.to_bytes())})
            .to_string()
    }
}

impl BundleKey {
    fn write_new(path: &Path) -> Result<BundleKey, String> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("making a bundle signing key: {e}"))?;
        let text = base64::engine::general_purpose::STANDARD.encode(seed);
        crate::write::atomic(path, &text)
            .map_err(|e| format!("keeping the bundle signing key at {}: {e}", path.display()))?;
        Ok(BundleKey(SigningKey::from_bytes(&seed)))
    }

    /// The rotation statement for a move from this key to `new` (a key ID) at `at` (ms): signed by this key, it tells a
    /// target that pinned this key to trust `new` from now on.
    pub fn rotation_to(&self, new: &str, at: i64) -> String {
        let sig = self.0.sign(&rotation_message(&self.id(), new, at));
        serde_json::json!({"old": self.id(), "new": new, "at": at,
            "sig": base64::engine::general_purpose::STANDARD.encode(sig.to_bytes())})
        .to_string()
    }
}

/// Rotate the key at `path` (sc-7970): a new key in its place and the statement the old one signs for it
/// (`<path>.rotation`, which [`rotation_for`] hands the source to send for [`ROTATION_OVERLAP_MS`]). No copy of the
/// old private key is kept. Crash-safe: the new key is written beside (`<path>.next`), then the statement, then the
/// new key renamed into place; [`BundleKey::load_or_create`] finishes or drops a rotation a crash cut short. Answers
/// the old and the new key IDs.
pub fn rotate(path: &Path, at: i64) -> Result<(String, String), String> {
    let old = BundleKey::load_or_create(path)?;
    if rotation_for(path, at).is_some() {
        return Err(format!(
            "{} is still being rotated (started earlier): wait for its 30 days to pass, or revoke the key",
            path.display()
        ));
    }
    let next = sibling(path, "next");
    let new = BundleKey::write_new(&next)?;
    crate::write::atomic(&sibling(path, "rotation"), &old.rotation_to(&new.id(), at))
        .map_err(|e| format!("keeping the rotation statement: {e}"))?;
    std::fs::rename(&next, path).map_err(|e| format!("putting the new key at {}: {e}", path.display()))?;
    Ok((old.id(), new.id()))
}

/// Replace a key known to be stolen (sc-7970): a new key, and nothing signed by the old one, so no target moves to it
/// on its own word. Each target's `key:` names the new key instead. Answers the old and the new key IDs.
pub fn revoke(path: &Path) -> Result<(String, String), String> {
    let old = BundleKey::load_or_create(path)?;
    for leftover in [sibling(path, "next"), sibling(path, "rotation"), sibling(path, "old")] {
        let _ = std::fs::remove_file(leftover);
    }
    let new = BundleKey::write_new(path)?;
    Ok((old.id(), new.id()))
}

/// A rotation a crash cut short: with `<path>.next` and its statement written, the new key goes into place; a `.next`
/// without a statement for it is dropped (the old key stays).
fn finish_rotation(path: &Path) {
    let next = sibling(path, "next");
    if !next.exists() {
        return;
    }
    let statement = std::fs::read_to_string(sibling(path, "rotation")).ok();
    let next_id = std::fs::read_to_string(&next)
        .ok()
        .and_then(|t| base64::engine::general_purpose::STANDARD.decode(t.trim()).ok())
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .map(|seed| BundleKey(SigningKey::from_bytes(&seed)).id());
    let named = statement
        .as_deref()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
        .and_then(|v| v["new"].as_str().map(str::to_string));
    if next_id.is_some() && next_id == named {
        let _ = std::fs::rename(&next, path);
    } else {
        let _ = std::fs::remove_file(&next);
    }
}

/// The rotation statement a source sends with its bundles, while its rotation is under [`ROTATION_OVERLAP_MS`] old;
/// past that, the statement is deleted.
pub fn rotation_for(path: &Path, now: i64) -> Option<String> {
    let statement_file = sibling(path, "rotation");
    let text = std::fs::read_to_string(&statement_file).ok()?;
    let at = serde_json::from_str::<serde_json::Value>(&text).ok()?["at"].as_i64().unwrap_or(0);
    if now - at < ROTATION_OVERLAP_MS {
        return Some(text);
    }
    let _ = std::fs::remove_file(&statement_file);
    let _ = std::fs::remove_file(sibling(path, "old"));
    None
}

fn sibling(path: &Path, ext: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{ext}"));
    std::path::PathBuf::from(name)
}

fn rotation_message(old: &str, new: &str, at: i64) -> Vec<u8> {
    let at = at.to_string();
    format!(
        "fleetlayer bundle key rotation v1\nold {}:{old}\nnew {}:{new}\nat {}:{at}\n",
        old.len(),
        new.len(),
        at.len()
    )
    .into_bytes()
}

/// A rotation statement's old and new key IDs, when it's signed by the old key it names and made within the last
/// [`ROTATION_OVERLAP_MS`] by `now` (this machine's clock), not ahead of it; an error otherwise.
pub fn verify_rotation_at(statement: &str, now: i64) -> Result<(String, String), String> {
    let at = serde_json::from_str::<serde_json::Value>(statement).ok().and_then(|v| v["at"].as_i64()).unwrap_or(0);
    if at > now + 10 * 60_000 || now - at >= ROTATION_OVERLAP_MS {
        return Err("the rotation statement is dated in the future, or more than 30 days ago".into());
    }
    verify_rotation(statement)
}

/// A rotation statement's old and new key IDs, when it's signed by the old key it names; an error otherwise.
pub fn verify_rotation(statement: &str) -> Result<(String, String), String> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let v: serde_json::Value = serde_json::from_str(statement).map_err(|_| "the rotation statement isn't readable")?;
    let (old, new, at) =
        (v["old"].as_str().unwrap_or_default(), v["new"].as_str().unwrap_or_default(), v["at"].as_i64());
    let key = |id: &str| -> Option<VerifyingKey> {
        let raw: [u8; 32] =
            id.strip_prefix(KEY_PREFIX).and_then(|k| b64.decode(k).ok()).and_then(|b| b.try_into().ok())?;
        VerifyingKey::from_bytes(&raw).ok()
    };
    let (Some(vk), Some(_), Some(at)) = (key(old), key(new), at) else {
        return Err("the rotation statement names no valid keys".into());
    };
    let sig: [u8; 64] = v["sig"]
        .as_str()
        .and_then(|s| b64.decode(s).ok())
        .and_then(|b| b.try_into().ok())
        .ok_or("the rotation statement's signature isn't readable")?;
    vk.verify_strict(&rotation_message(old, new, at), &Signature::from_bytes(&sig))
        .map_err(|_| "the rotation statement isn't signed by the key it replaces".to_string())?;
    Ok((old.to_string(), new.to_string()))
}

fn key_id(k: &VerifyingKey) -> String {
    format!("{KEY_PREFIX}{}", base64::engine::general_purpose::STANDARD.encode(k.to_bytes()))
}

/// The signed bytes: a fixed header, the bundle's name and version, then every item but the signature, by name.
fn message(bundle: &str, version: u64, items: &[Part]) -> Vec<u8> {
    let mut parts: Vec<(&str, &str, Option<u32>, Option<&str>)> =
        items.iter().filter(|p| p.name != SIGNATURE_ITEM).map(|p| (p.name, p.content, p.mode, p.link)).collect();
    parts.sort();
    // Arrays and strings only: their JSON is the same whatever serde_json's features.
    let body = serde_json::to_string(&(bundle, version, parts)).unwrap_or_default();
    format!("fleetlayer bundle signature v1\n{body}").into_bytes()
}

/// The key that signed a bundle: None when it carries no signature, an error when it carries one that doesn't hold.
pub fn verify(bundle: &str, version: u64, items: &[Part]) -> Result<Option<String>, String> {
    // Names are unique, the signature's included: two items of one name (or two signatures) could be read one way here
    // and another way by the plugin that applies them.
    let mut names = std::collections::BTreeSet::new();
    if let Some(dup) = items.iter().find(|p| !names.insert(p.name)) {
        return Err(format!("{bundle} has two items called {:?}: refused", dup.name));
    }
    let Some(item) = items.iter().find(|p| p.name == SIGNATURE_ITEM) else { return Ok(None) };
    let b64 = base64::engine::general_purpose::STANDARD;
    let v: serde_json::Value =
        serde_json::from_str(item.content).map_err(|_| format!("{bundle}'s signature isn't readable"))?;
    let key = v["key"].as_str().unwrap_or_default();
    let raw: [u8; 32] = key
        .strip_prefix(KEY_PREFIX)
        .and_then(|k| b64.decode(k).ok())
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("{bundle}'s signature names no Ed25519 key"))?;
    let vk =
        VerifyingKey::from_bytes(&raw).map_err(|_| format!("{bundle}'s signature names a key that isn't valid"))?;
    let sig: [u8; 64] = v["sig"]
        .as_str()
        .and_then(|s| b64.decode(s).ok())
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("{bundle}'s signature isn't readable"))?;
    vk.verify_strict(&message(bundle, version, items), &Signature::from_bytes(&sig))
        .map_err(|_| format!("{bundle}'s signature doesn't match its contents: refused"))?;
    Ok(Some(key_id(&vk)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part<'a>(name: &'a str, content: &'a str) -> Part<'a> {
        Part { name, content, mode: None, link: None }
    }

    #[test]
    fn a_signed_bundle_verifies_and_any_change_breaks_it() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("hub/signing-key");
        let key = BundleKey::load_or_create(&path).unwrap();
        assert_eq!(BundleKey::load_or_create(&path).unwrap().id(), key.id(), "kept, not made again");
        let items = [part("accounts.json", "[1]")];
        let sig = key.sign("claude-tokens", 7, &items);
        let signed = [part("accounts.json", "[1]"), part(SIGNATURE_ITEM, &sig)];
        assert_eq!(verify("claude-tokens", 7, &signed), Ok(Some(key.id())));
        assert!(verify("claude-tokens", 8, &signed).is_err(), "a newer version");
        assert!(verify("other", 7, &signed).is_err(), "another bundle");
        let changed = [part("accounts.json", "[2]"), part(SIGNATURE_ITEM, &sig)];
        assert!(verify("claude-tokens", 7, &changed).is_err(), "a changed item");
        let added = [part("accounts.json", "[1]"), part("extra", "x"), part(SIGNATURE_ITEM, &sig)];
        assert!(verify("claude-tokens", 7, &added).is_err(), "an added item");
        assert_eq!(verify("claude-tokens", 7, &items), Ok(None), "unsigned");
        let other = BundleKey::load_or_create(&d.path().join("other")).unwrap();
        assert_ne!(other.id(), key.id());
        let twice = [part("accounts.json", "[1]"), part(SIGNATURE_ITEM, &sig), part(SIGNATURE_ITEM, &sig)];
        assert!(verify("claude-tokens", 7, &twice).unwrap_err().contains("two items"));
        let dup = [part("accounts.json", "[1]"), part("accounts.json", "[2]")];
        assert!(verify("claude-tokens", 7, &dup).is_err(), "duplicate names, signed or not");
    }

    #[test]
    fn an_unreadable_key_is_an_error_never_replaced() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("signing-key");
        std::fs::write(&path, "not a key").unwrap();
        assert!(BundleKey::load_or_create(&path).err().unwrap().contains("isn't a bundle signing key"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a key", "left as it was");
        let dir = d.path().join("a-directory");
        std::fs::create_dir(&dir).unwrap();
        assert!(BundleKey::load_or_create(&dir).is_err());
        let made = d.path().join("new/signing-key");
        BundleKey::load_or_create(&made).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&made).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
