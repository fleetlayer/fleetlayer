//! `fleetlayer plane root init` on a plane that waits for its owner (a hosted cell, `docs/plane-identity.md`): the
//! same set-up the phone app does. Make the recovery kit's seed, derive the plane signer's recovery key from it
//! (`fleetlayer_plane::root::signer_recovery_key`), send its public half with the setup code (`POST /v1/plane/init`),
//! check the card's ID and recovery key against what was sent, and then make the root with the same code and the same
//! kit, so one kit recovers both.
//!
//! The seed is kept on this device (`pending-kits/` in the config folder, readable by its owner alone) from before the
//! set-up until the root is made: a run that stops between the two steps (a lost answer, Ctrl-C) finishes with the same
//! key next time, which the plane requires. Once the root is made the kit file holds it, and the kept copy is deleted.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use fleetlayer_plane::Key;
use fleetlayer_plane::root;
use serde_json::{Value, json};
use sha2::Digest;

/// What a control plane's address shows: its checked card, or that it waits for its owner to set it up.
pub enum Card {
    Ready(fleetlayer_plane::Card),
    Waiting,
}

/// The control plane's card at `base`, checked; or [`Card::Waiting`] for the 503 `{"state": "waiting"}` of a control
/// plane whose signer waits for its owner.
pub async fn card(client: &reqwest::Client, base: &str) -> anyhow::Result<Card> {
    let url = format!("{base}/.well-known/fleetlayer-plane");
    let r = client.get(&url).send().await.with_context(|| url.clone())?;
    let status = r.status().as_u16();
    let v: Value = serde_json::from_str(&r.text().await?).unwrap_or(Value::Null);
    if status == 503 && v["state"] == "waiting" {
        return Ok(Card::Waiting);
    }
    if status != 200 {
        bail!("{base} has no control plane card ({status}): its control plane signer isn't set up yet");
    }
    let signed: fleetlayer_plane::Signed =
        serde_json::from_value(v["card"].clone()).context("the control plane's card")?;
    let card =
        fleetlayer_plane::check_card(&signed, crate_now()).map_err(|e| anyhow!("the control plane's card: {e}"))?;
    Ok(Card::Ready(card))
}

fn crate_now() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// Where the kit seed for a set-up at `base` is kept until the fleet key is made.
pub fn kept_seed_path(dir: &Path, base: &str) -> PathBuf {
    let h = sha2::Sha256::digest(crate::plane_root::address_key(base).as_bytes());
    let name: String = h[..12].iter().map(|b| format!("{b:02x}")).collect();
    dir.join("pending-kits").join(format!("{name}.seed"))
}

/// The kit seed kept for `base`, if there is one.
pub fn kept_seed(dir: &Path, base: &str) -> anyhow::Result<Option<[u8; 32]>> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let path = kept_seed_path(dir, base);
    // Read as it was written: never through a link, and only a file no one else can read or change.
    let mut f = match std::fs::OpenOptions::new().read(true).custom_flags(nix::libc::O_NOFOLLOW).open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(anyhow!("{}: {e} (a kept kit seed is a plain file, never a link)", path.display())),
    };
    let meta = f.metadata()?;
    if !meta.is_file() || meta.mode() & 0o077 != 0 {
        bail!("{}: a kept kit seed must be a file only you can read (mode 600)", path.display());
    }
    let mut text = String::new();
    f.read_to_string(&mut text)?;
    let bytes = hex::decode(text.trim()).map_err(|_| anyhow!("{} isn't a kit seed", path.display()))?;
    let seed: [u8; 32] = bytes.try_into().map_err(|_| anyhow!("{} isn't a kit seed", path.display()))?;
    Ok(Some(seed))
}

/// The kit kept for `base` whose control plane signer key is the one `card` names: a set-up from an earlier run that
/// stopped before the fleet key was made.
pub fn kept_kit_for(dir: &Path, base: &str, card: &fleetlayer_plane::Card) -> anyhow::Result<Option<Key>> {
    let Some(seed) = kept_seed(dir, base)?.filter(|seed| signer_hash(seed) == card.recovery_hash) else {
        return Ok(None);
    };
    require_kit(card)?;
    Ok(Some(Key::from_seed(&seed)))
}

/// A control plane set up around this device's kit must say so, in its card and its ID (`fk_`, sc-10929): a card for
/// the same recovery key that says it was set up by hand would let every other device skip the kit proof.
fn require_kit(card: &fleetlayer_plane::Card) -> anyhow::Result<()> {
    if card.recovery.as_deref() != Some(fleetlayer_plane::RECOVERY_KIT) || !fleetlayer_plane::is_kit_plane_id(&card.id)
    {
        bail!(
            "control plane {} didn't set itself up from your recovery kit (its card doesn't say kit, and its ID isn't \
             an fk_ one): don't use it",
            card.id
        );
    }
    Ok(())
}

/// The card's recovery hash for a control plane set up around `seed`'s signer key.
fn signer_hash(seed: &[u8; 32]) -> String {
    fleetlayer_plane::recovery_hash_b64(&root::signer_recovery_key(seed).public())
}

/// Forget the kept seed (the fleet key is made: the kit file has it). A copy that can't be deleted is named, never left
/// behind silently: it recovers the control plane as the kit does.
pub fn forget_seed(dir: &Path, base: &str) {
    let path = kept_seed_path(dir, base);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => eprintln!(
            "fleetlayer: couldn't delete {} ({e}): it holds this control plane's recovery kit seed, so delete it \
                yourself",
            path.display()
        ),
    }
}

/// Set the waiting control plane at `base` up with `code`: answers its ID and the kit (the fleet key's recovery key,
/// whose seed the signer's was derived from). Asking again with the same kept seed answers the same control plane.
pub async fn set_up(client: &reqwest::Client, base: &str, dir: &Path, code: &str) -> anyhow::Result<(String, Key)> {
    let seed = match kept_seed(dir, base)? {
        Some(s) => s,
        None => {
            let seed = Key::generate().map_err(|e| anyhow!(e))?.seed();
            crate::plane_root::create_private(&kept_seed_path(dir, base), hex::encode(seed).as_bytes())?;
            seed
        }
    };
    let signer = root::signer_recovery_key(&seed);
    let body = json!({"setup_code": code, "recovery_public": fleetlayer_plane::public_b64(&signer.public())});
    let url = format!("{base}/v1/plane/init");
    let again = "run the same command again: it sends the same key, so it's safe";
    let r = match client.post(&url).json(&body).send().await {
        Ok(r) => r,
        Err(e) => bail!("{url}: {e}; {again}"),
    };
    let status = r.status().as_u16();
    let v: Value = serde_json::from_str(&r.text().await.unwrap_or_default()).unwrap_or(Value::Null);
    let why = v["error"].as_str().map(|e| format!(" ({e})")).unwrap_or_default();
    let plane = match status {
        200..=299 => v["plane_id"]
            .as_str()
            .filter(|p| fleetlayer_plane::is_plane_id(p))
            .ok_or_else(|| anyhow!("the control plane's answer couldn't be read; {again}"))?
            .to_string(),
        401 => bail!("that setup code is wrong, used or expired{why}"),
        409 => bail!(
            "the control plane refused this device's recovery key: someone else may have set it up first. Don't use \
                it{why}"
        ),
        500..=599 => bail!("the control plane isn't ready{why}; {again}"),
        _ => bail!("the control plane refused the set-up ({status}){why}"),
    };
    let card = match card(client, base).await? {
        Card::Ready(c) => c,
        Card::Waiting => bail!("the control plane says it's set up as {plane}, and doesn't show its card yet; {again}"),
    };
    if card.id != plane {
        bail!("the control plane said it's {plane}, and its card says {}: don't use it", card.id);
    }
    if card.recovery_hash != signer_hash(&seed) {
        bail!(
            "control plane {plane} wasn't set up with this device's recovery key: someone else set it up first. Don't \
                use it"
        );
    }
    require_kit(&card)?;
    Ok((plane, Key::from_seed(&seed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key this sends for the kit seed 00 01 … 1f is the one the phone app sends (docs/plane-identity.md).
    #[test]
    fn the_recovery_key_sent_is_the_one_the_apps_send() {
        let seed: [u8; 32] = std::array::from_fn(|i| i as u8);
        let derived: String = root::signer_recovery_key(&seed).seed().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(derived, "907a5da62dd02ff6cb3a256113a675ef9375801f7d21f0fc644cf1b6c9a6582d");
    }

    #[test]
    fn a_kept_seed_is_private_and_per_address() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = ("https://one.example", "https://two.example");
        assert!(kept_seed(dir.path(), a).unwrap().is_none());
        crate::plane_root::create_private(&kept_seed_path(dir.path(), a), hex::encode([7u8; 32]).as_bytes()).unwrap();
        assert_eq!(kept_seed(dir.path(), a).unwrap(), Some([7u8; 32]));
        assert_eq!(kept_seed(dir.path(), "https://ONE.example/").unwrap(), Some([7u8; 32]), "same address");
        assert!(kept_seed(dir.path(), b).unwrap().is_none());
        let mode = std::fs::metadata(kept_seed_path(dir.path(), a)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        crate::plane_root::create_private(&kept_seed_path(dir.path(), b), b"not hex").unwrap();
        assert!(kept_seed(dir.path(), b).is_err());
        // Readable by others, or a link: refused, as it was never written that way.
        let path = kept_seed_path(dir.path(), a);
        std::fs::remove_file(&path).unwrap();
        crate::plane_root::create_private(&path, hex::encode([7u8; 32]).as_bytes()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(kept_seed(dir.path(), a).unwrap_err().to_string().contains("only you can read"));
        std::fs::remove_file(&path).unwrap();
        let elsewhere = dir.path().join("elsewhere.seed");
        crate::plane_root::create_private(&elsewhere, hex::encode([7u8; 32]).as_bytes()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
        assert!(kept_seed(dir.path(), a).unwrap_err().to_string().contains("never a link"));
        std::fs::remove_file(&path).unwrap();
        forget_seed(dir.path(), a);
        assert!(kept_seed(dir.path(), a).unwrap().is_none());
    }
}
