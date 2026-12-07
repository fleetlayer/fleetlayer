//! Signing a tenant's access policy on an admin device (`fleetlayer plane root sign-policy`, sc-9495,
//! `docs/access-control.md`, "Signed policy").
//!
//! Each version names the one before it by hash, so whoever signs vouches for everything before. A device therefore
//! builds only on a head it checked itself: the one it last signed, kept here per plane root and tenant in
//! `policy-heads.json` beside the root pins, or one the person confirms by hash (`--on`) after checking it with the
//! admin who signed it. It never builds on whatever head a plane serves: a plane that showed it an invented version
//! would get the device's signature on history the plane wrote.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

/// The head a device last signed for a tenant on one plane root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    pub root: String,
    pub tenant: String,
    pub version: u64,
    pub hash: String,
}

type Heads = BTreeMap<String, Kept>;

fn path(dir: &Path) -> PathBuf {
    dir.join("policy-heads.json")
}

fn key(root: &str, tenant: &str) -> String {
    format!("{root} {tenant}")
}

fn read(dir: &Path) -> anyhow::Result<Heads> {
    match std::fs::read_to_string(path(dir)) {
        Ok(s) => serde_json::from_str(&s).with_context(|| path(dir).display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Heads::new()),
        Err(e) => Err(e.into()),
    }
}

/// The head this device last signed for `tenant` on `root`.
pub fn kept(dir: &Path, root: &str, tenant: &str) -> anyhow::Result<Option<Kept>> {
    Ok(read(dir)?.remove(&key(root, tenant)))
}

/// Keep `k` as the head this device signed last.
pub fn keep(dir: &Path, k: Kept) -> anyhow::Result<()> {
    let mut heads = read(dir)?;
    heads.insert(key(&k.root, &k.tenant), k);
    let tmp = dir.join(format!(".policy-heads.json.{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(&heads)?)?;
    std::fs::rename(&tmp, path(dir))?;
    Ok(())
}

/// The newest version a plane says a tenant has: its number (0 for none) and hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaneHead {
    pub version: u64,
    pub hash: Option<String>,
}

/// What the next version builds on: its number and the hash it names as `prev` (none for version 1), given the head
/// this device kept, the plane's, and the hash the person confirmed with `--on`.
pub fn base(tenant: &str, kept: Option<&Kept>, plane: &PlaneHead, on: Option<&str>) -> anyhow::Result<(u64, Option<String>)> {
    let Some(hash) = plane.hash.as_deref().filter(|_| plane.version > 0) else {
        if let Some(k) = kept {
            bail!(
                "the plane says tenant {tenant} has no signed policy, but this device signed version {} there: \
                 it has lost or is hiding the policy's history. Don't sign on top of it; tell the other admins",
                k.version
            );
        }
        return Ok((1, None));
    };
    let confirm = |why: String| -> anyhow::Result<(u64, Option<String>)> {
        if on == Some(hash) {
            Ok((plane.version + 1, Some(hash.to_string())))
        } else {
            bail!(
                "{why}. Check that version {} ({hash}) is the policy you expect with the admin who signed it, then \
                 sign again with --on {hash}",
                plane.version
            )
        }
    };
    match kept {
        Some(k) if plane.version == k.version && hash == k.hash => Ok((plane.version + 1, Some(hash.to_string()))),
        Some(k) if plane.version <= k.version => bail!(
            "the plane shows tenant {tenant}'s policy at version {} ({hash}), but this device signed version {} ({}) \
             there: its history has been rolled back or forked. Don't sign on top of it; tell the other admins",
            plane.version,
            k.version,
            k.hash
        ),
        Some(k) => confirm(format!(
            "tenant {tenant}'s policy has been signed {} more time(s) since this device signed version {}",
            plane.version - k.version,
            k.version
        )),
        None => confirm(format!("this device hasn't signed tenant {tenant}'s policy before")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn plane(version: u64, hash: Option<String>) -> PlaneHead {
        PlaneHead { version, hash }
    }

    #[test]
    fn a_device_builds_only_on_a_head_it_signed_or_one_confirmed_by_hash() {
        let k = Kept { root: "fr_x".into(), tenant: "t".into(), version: 2, hash: h('a') };
        // Nothing anywhere: version 1.
        assert_eq!(base("t", None, &plane(0, None), None).unwrap(), (1, None));
        // The plane lost what this device signed.
        assert!(base("t", Some(&k), &plane(0, None), None).unwrap_err().to_string().contains("hiding"));
        // The head it signed.
        assert_eq!(base("t", Some(&k), &plane(2, Some(h('a'))), None).unwrap(), (3, Some(h('a'))));
        // Rolled back, or forked at the same version: never, --on or not.
        for p in [plane(1, Some(h('b'))), plane(2, Some(h('b')))] {
            let e = base("t", Some(&k), &p, p.hash.as_deref()).unwrap_err().to_string();
            assert!(e.contains("rolled back or forked"), "{e}");
        }
        // Signed since by another admin, or never signed here: only with --on naming that head.
        for kept in [Some(&k), None] {
            let p = plane(4, Some(h('c')));
            let e = base("t", kept, &p, None).unwrap_err().to_string();
            assert!(e.contains(&format!("--on {}", h('c'))), "{e}");
            assert!(base("t", kept, &p, Some(&h('d'))).is_err(), "--on another head");
            assert_eq!(base("t", kept, &p, Some(&h('c'))).unwrap(), (5, Some(h('c'))));
        }
    }

    #[test]
    fn heads_are_kept_per_root_and_tenant() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(kept(dir.path(), "fr_x", "t").unwrap(), None);
        let a = Kept { root: "fr_x".into(), tenant: "t".into(), version: 1, hash: h('a') };
        let b = Kept { root: "fr_y".into(), tenant: "t".into(), version: 3, hash: h('b') };
        keep(dir.path(), a.clone()).unwrap();
        keep(dir.path(), b.clone()).unwrap();
        assert_eq!(kept(dir.path(), "fr_x", "t").unwrap(), Some(a));
        assert_eq!(kept(dir.path(), "fr_y", "t").unwrap(), Some(b.clone()));
        assert_eq!(kept(dir.path(), "fr_x", "u").unwrap(), None);
        let b2 = Kept { version: 4, hash: h('c'), ..b };
        keep(dir.path(), b2.clone()).unwrap();
        assert_eq!(kept(dir.path(), "fr_y", "t").unwrap(), Some(b2));
    }
}
