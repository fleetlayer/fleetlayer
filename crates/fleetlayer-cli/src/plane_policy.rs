//! Signing a tenant's access policy on an admin device (`fleetlayer plane root sign-policy`, sc-9495,
//! `docs/access-control.md`, "Signed policy").
//!
//! Each version names the one before it by hash, so whoever signs vouches for everything before. A device therefore
//! builds only on a head it checked itself: the one it last signed, kept here per plane root and tenant in
//! `policy-heads.json` beside the root pins, or one the person confirms by hash (`--on`) after checking it with the
//! admin who signed it. It never builds on whatever head a plane serves: a plane that showed it an invented version
//! would get the device's signature on history the plane wrote.
//!
//! Before it signs on a head it didn't sign, it replays every version since the one it kept ([`fetch`], [`review`]),
//! shows who signed each, and asks before building on one whose signer isn't an admin now (sc-10978): a removed
//! admin's key can still sign a version dated back, and the next signer is who catches it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

/// The head a device last checked for a tenant on one fleet key: one it signed and the control plane took, or one
/// confirmed with `--on` (version 0 and no hash: none yet), and the version it last wrote to a file (`--out`), until
/// the control plane shows it took it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    pub root: String,
    pub tenant: String,
    pub version: u64,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
}

/// A version signed into a file, not yet seen at the control plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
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

/// The newest version a control plane says a tenant has: its number (0 for none) and hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaneHead {
    pub version: u64,
    pub hash: Option<String>,
}

/// What the next version builds on: its number and the hash it names as `prev` (none for version 1), given the head
/// this device kept, the control plane's, and the hash the person confirmed with `--on`.
///
/// A version this device signed into a file counts once the control plane shows it as its head; until then the head
/// checked before it does, so a file that was never applied, or another admin's version that landed first, doesn't
/// leave the device stuck.
pub fn base(
    tenant: &str,
    kept: Option<&Kept>,
    plane: &PlaneHead,
    on: Option<&str>,
) -> anyhow::Result<(u64, Option<String>)> {
    if let (Some(p), Some(h)) = (kept.and_then(|k| k.pending.as_ref()), plane.hash.as_deref())
        && plane.version == p.version
        && h == p.hash
    {
        return Ok((plane.version + 1, Some(p.hash.clone())));
    }
    let kept = kept.filter(|k| k.version > 0);
    let Some(hash) = plane.hash.as_deref().filter(|_| plane.version > 0) else {
        if let Some(k) = kept {
            bail!(
                "the control plane says tenant {tenant} has no signed policy, but this device signed version {} there: \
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
            "the control plane shows tenant {tenant}'s policy at version {} ({hash}), but this device signed version \
             {} ({}) there: its history has been rolled back or forked. Don't sign on top of it; tell the other admins",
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

/// One version replayed before signing on top of it, as the person is shown it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub version: u64,
    pub signer: String,
    pub root_version: u64,
    /// Lines added and removed since the version before (all lines added for version 1, or when the one before
    /// wasn't fetched).
    pub added: usize,
    pub removed: usize,
    /// When its signer isn't an admin of the root now: the root version that removed them, and when it was signed.
    pub signer_removed: Option<(u64, i64)>,
}

/// Replay `versions` (fetched from the control plane, oldest first) from the head this device kept, `kept`, against the
/// root's history `roots` (oldest first, the last the root now), and describe each version after it. They must end at
/// the head the control plane named, `plane`. `kept`, when given, is the first of `versions`: the version this device
/// checked, sent again so the next one's changes can be shown.
pub fn review(
    tenant: &str,
    kept: Option<&Kept>,
    plane: &PlaneHead,
    versions: &[fleetlayer_plane::policy::SignedPolicy],
    roots: &[fleetlayer_plane::root::State],
    now: i64,
) -> anyhow::Result<Vec<Row>> {
    let (before, after) = match kept.filter(|k| k.version > 0) {
        Some(k) => match versions.first() {
            Some(f) if f.version == k.version && f.hash() == k.hash => (Some(f), &versions[1..]),
            Some(f) => bail!(
                "the control plane's version {} of tenant {tenant}'s policy ({}) isn't the one this device checked \
                 ({}): its history has been rewritten. Don't sign on top of it; tell the other admins",
                f.version,
                f.hash(),
                k.hash
            ),
            None => bail!("the control plane served none of tenant {tenant}'s policy versions"),
        },
        None => (None, versions),
    };
    let last = after.last().map(|v| (v.version, v.hash()));
    if last.as_ref().map(|(v, h)| (*v, Some(h.as_str()))) != Some((plane.version, plane.hash.as_deref())) {
        bail!(
            "the control plane named version {} as tenant {tenant}'s newest, but its history ends at {}: try again, \
             and if it keeps happening tell the other admins",
            plane.version,
            last.map_or_else(|| "nothing".to_string(), |(v, h)| format!("version {v} ({h})"))
        );
    }
    let head = before.map(fleetlayer_plane::policy::SignedPolicy::head);
    // Not `replay`: its newest version may be signed by an admin removed since, which is shown and asked about below
    // rather than refused. Signing on top is how such a version is put right.
    fleetlayer_plane::policy::history(tenant, head.as_ref(), after, roots)
        .map_err(|e| anyhow::anyhow!("tenant {tenant}'s policy history doesn't check out: {e}"))?;
    if let Some(last) = after.last()
        && last.at > now + fleetlayer_plane::policy::SKEW_S
    {
        bail!("tenant {tenant}'s newest policy version is dated in the future ({}): not signing on top of it", last.at);
    }
    let now_admins = roots.last().map(|s| s.admins.as_slice()).unwrap_or_default();
    let mut prev_text = before.map(|b| b.policy.as_str());
    let mut rows = Vec::with_capacity(after.len());
    for v in after {
        let (added, removed) = changed_lines(prev_text.unwrap_or(""), &v.policy);
        let signer_removed = if now_admins.contains(&v.signer) {
            None
        } else {
            // The first root version after the one it names without the signer.
            let from = usize::try_from(v.root_version).unwrap_or(usize::MAX);
            roots.iter().skip(from).find(|s| !s.admins.contains(&v.signer)).map(|s| (s.version, s.at))
        };
        rows.push(Row {
            version: v.version,
            signer: v.signer.kid.clone(),
            root_version: v.root_version,
            added,
            removed,
            signer_removed,
        });
        prev_text = Some(&v.policy);
    }
    Ok(rows)
}

/// The most versions fetched for one replay.
const MAX_REPLAY: usize = 10_000;
/// The largest page of versions read: 32 policies of 256 KiB, as JSON, with room to spare.
const MAX_PAGE: usize = 16 << 20;

/// Text a control plane sent, as it's shown in a message: control characters escaped, at most 300 characters.
pub fn shown(text: &str) -> String {
    text.trim().chars().take(300).flat_map(char::escape_debug).collect()
}

/// `tenant`'s signed versions after `after` from the control plane at `base`, oldest first, every page, reading as an
/// admin device with `proof` (`GET /v1/policy/versions`).
pub async fn fetch(
    client: &reqwest::Client,
    base: &str,
    tenant: &str,
    mut after: u64,
    proof: impl Fn() -> anyhow::Result<fleetlayer_plane::policy_read::ReadProof>,
) -> anyhow::Result<Vec<fleetlayer_plane::policy::SignedPolicy>> {
    let mut out = vec![];
    loop {
        let mut url = reqwest::Url::parse(&format!("{base}/v1/policy/versions"))?;
        url.query_pairs_mut().append_pair("tenant", tenant).append_pair("after", &after.to_string());
        // A proof of its own for each page, so a slow history doesn't outlast one.
        let mut r = client
            .get(url.clone())
            .header(fleetlayer_plane::policy_read::HTTP_HEADER, proof()?.to_header())
            .send()
            .await
            .with_context(|| url.to_string())?;
        let status = r.status();
        let mut body = vec![];
        while let Some(chunk) = r.chunk().await.with_context(|| url.to_string())? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_PAGE {
                bail!("{url}: a page larger than {MAX_PAGE} bytes");
            }
        }
        let text = String::from_utf8_lossy(&body);
        if !status.is_success() {
            bail!("{url}: {} {}", status.as_u16(), shown(&text));
        }
        #[derive(Deserialize)]
        struct Page {
            versions: Vec<fleetlayer_plane::policy::SignedPolicy>,
            #[serde(default)]
            more: bool,
        }
        let page: Page = serde_json::from_str(&text).with_context(|| format!("{url}: not a page of versions"))?;
        let Some(last) = page.versions.last().map(|v| v.version) else { break };
        if last <= after {
            bail!("{url}: the control plane went backwards");
        }
        after = last;
        out.extend(page.versions);
        if out.len() > MAX_REPLAY {
            bail!("tenant {tenant}'s policy has more than {MAX_REPLAY} versions to replay");
        }
        if !page.more {
            break;
        }
    }
    Ok(out)
}

/// Lines added and removed from `old` to `new`.
fn changed_lines(old: &str, new: &str) -> (usize, usize) {
    let diff = similar::TextDiff::from_lines(old, new);
    let mut out = (0, 0);
    for c in diff.iter_all_changes() {
        match c.tag() {
            similar::ChangeTag::Insert => out.0 += 1,
            similar::ChangeTag::Delete => out.1 += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    out
}

/// The rows as the person reads them, `me` marking this device's own versions; and whether any signer isn't an admin
/// now.
pub fn describe(tenant: &str, rows: &[Row], me: &str) -> (String, bool) {
    let mut out = format!("Tenant {tenant}'s policy versions since the one this device checked:\n");
    let mut removed_any = false;
    for r in rows {
        let who = if r.signer == me { format!("{} (this device)", r.signer) } else { r.signer.clone() };
        out.push_str(&format!(
            "  version {}: signed by {who} in fleet key version {}, +{} -{} lines\n",
            r.version, r.root_version, r.added, r.removed
        ));
        if let Some((rv, at)) = r.signer_removed {
            removed_any = true;
            let when = jiff::Timestamp::from_second(at).map_or_else(|_| at.to_string(), |t| t.to_string());
            out.push_str(&format!(
                "    WARNING: {} stopped being an admin in fleet key version {rv} ({when}). A removed admin's key can \
                 still sign a version dated back: check this one with the other admins before signing on top of it.\n",
                r.signer
            ));
        }
    }
    (out, removed_any)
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
        let k = Kept { root: "fr_x".into(), tenant: "t".into(), version: 2, hash: h('a'), pending: None };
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
    fn a_version_signed_into_a_file_counts_once_the_plane_took_it_and_never_leaves_the_device_stuck() {
        let k = Kept {
            root: "fr_x".into(),
            tenant: "t".into(),
            version: 2,
            hash: h('a'),
            pending: Some(Pending { version: 3, hash: h('p') }),
        };
        // The plane took it.
        assert_eq!(base("t", Some(&k), &plane(3, Some(h('p'))), None).unwrap(), (4, Some(h('p'))));
        // Not applied yet: build on the head checked before it, replacing the file's version.
        assert_eq!(base("t", Some(&k), &plane(2, Some(h('a'))), None).unwrap(), (3, Some(h('a'))));
        // Another admin's version 3 landed first: --on, as for any version this device didn't sign.
        let other = plane(3, Some(h('o')));
        assert!(base("t", Some(&k), &other, None).unwrap_err().to_string().contains("--on"));
        assert_eq!(base("t", Some(&k), &other, Some(&h('o'))).unwrap(), (4, Some(h('o'))));
        // A first version written to a file, with nothing confirmed before it.
        let first = Kept { version: 0, hash: String::new(), pending: Some(Pending { version: 1, hash: h('p') }), ..k };
        assert_eq!(base("t", Some(&first), &plane(0, None), None).unwrap(), (1, None));
        assert_eq!(base("t", Some(&first), &plane(1, Some(h('p'))), None).unwrap(), (2, Some(h('p'))));
    }

    #[test]
    fn heads_are_kept_per_root_and_tenant() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(kept(dir.path(), "fr_x", "t").unwrap(), None);
        let a = Kept { root: "fr_x".into(), tenant: "t".into(), version: 1, hash: h('a'), pending: None };
        let b = Kept { root: "fr_y".into(), tenant: "t".into(), version: 3, hash: h('b'), pending: None };
        keep(dir.path(), a.clone()).unwrap();
        keep(dir.path(), b.clone()).unwrap();
        assert_eq!(kept(dir.path(), "fr_x", "t").unwrap(), Some(a));
        assert_eq!(kept(dir.path(), "fr_y", "t").unwrap(), Some(b.clone()));
        assert_eq!(kept(dir.path(), "fr_x", "u").unwrap(), None);
        let b2 = Kept { version: 4, hash: h('c'), ..b };
        keep(dir.path(), b2.clone()).unwrap();
        assert_eq!(kept(dir.path(), "fr_y", "t").unwrap(), Some(b2));
    }

    mod replay {
        use fleetlayer_plane::envelope::{EdSigner, Signer};
        use fleetlayer_plane::policy::{Draft, SignedPolicy};
        use fleetlayer_plane::root::{Admin, State};

        use super::super::*;

        fn signer(n: u8) -> EdSigner {
            EdSigner::new(fleetlayer_plane::Key::from_seed(&[n; 32]))
        }

        fn root(version: u64, at: i64, admins: Vec<Admin>) -> State {
            State {
                root: "fr_x".into(),
                plane: "fp_x".into(),
                version,
                hash: format!("{version}"),
                at,
                recovery: "r".into(),
                admins,
                recovered: false,
            }
        }

        fn chain(signers: &[(&EdSigner, u64)]) -> Vec<SignedPolicy> {
            let mut out: Vec<SignedPolicy> = vec![];
            for (i, (s, rv)) in signers.iter().enumerate() {
                let version = i as u64 + 1;
                let text = format!("version: 2\ndefault: allow\n# {version}\n");
                let prev = out.last().map(SignedPolicy::hash);
                let d = Draft {
                    root: "fr_x",
                    tenant: "t",
                    version,
                    prev: prev.as_deref(),
                    at: 100 + version as i64,
                    root_version: *rv,
                    policy: &text,
                };
                out.push(SignedPolicy::make(&d, *s).unwrap());
            }
            out
        }

        fn head_of(p: &SignedPolicy) -> PlaneHead {
            PlaneHead { version: p.version, hash: Some(p.hash()) }
        }

        #[test]
        fn a_device_sees_every_version_since_its_own_and_who_signed_it() {
            let (a, b) = (signer(1), signer(2));
            // b was an admin in root version 1 and removed in version 2.
            let roots =
                vec![root(1, 10, vec![a.admin().clone(), b.admin().clone()]), root(2, 20, vec![a.admin().clone()])];
            let versions = chain(&[(&a, 1), (&b, 1), (&a, 2)]);
            let kept =
                Kept { root: "fr_x".into(), tenant: "t".into(), version: 1, hash: versions[0].hash(), pending: None };
            let rows = review("t", Some(&kept), &head_of(&versions[2]), &versions, &roots, 200).unwrap();
            assert_eq!(rows.iter().map(|r| r.version).collect::<Vec<_>>(), vec![2, 3]);
            assert_eq!(rows[0].signer_removed, Some((2, 20)), "b, removed in fleet key version 2");
            assert_eq!(rows[1].signer_removed, None);
            assert_eq!((rows[0].added, rows[0].removed), (1, 1));
            let (text, warn) = describe("t", &rows, &a.admin().kid);
            assert!(warn);
            assert!(
                text.contains(&format!(
                    "{} stopped being an admin in fleet key version \
                2",
                    b.admin().kid
                )),
                "{text}"
            );
            assert!(text.contains("(this device)"), "{text}");
            // From nothing: every version, the first all added.
            let rows = review("t", None, &head_of(&versions[2]), &versions, &roots, 200).unwrap();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].added, 3);
        }

        #[test]
        fn a_rewritten_or_short_history_is_refused() {
            let a = signer(1);
            let roots = vec![root(1, 10, vec![a.admin().clone()])];
            let versions = chain(&[(&a, 1), (&a, 1)]);
            let kept =
                Kept { root: "fr_x".into(), tenant: "t".into(), version: 1, hash: "e".repeat(64), pending: None };
            let e = review("t", Some(&kept), &head_of(&versions[1]), &versions, &roots, 200).unwrap_err();
            assert!(e.to_string().contains("rewritten"), "{e}");
            let short = PlaneHead { version: 3, hash: Some("f".repeat(64)) };
            let e = review("t", None, &short, &versions, &roots, 200).unwrap_err();
            assert!(e.to_string().contains("ends at version 2"), "{e}");
            // A signer who was never an admin.
            let stranger = chain(&[(&a, 1), (&signer(9), 1)]);
            let e = review("t", None, &head_of(&stranger[1]), &stranger, &roots, 200).unwrap_err();
            assert!(e.to_string().contains("doesn't check out"), "{e}");
        }
    }
}
