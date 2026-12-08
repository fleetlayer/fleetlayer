//! A tenant's whole access policy, signed by one of the plane root's admins (sc-9495, `docs/access-control.md`,
//! "Signed policy"). Each version names the one before it by hash, so the policies a tenant has had form a chain the
//! control plane stores and serves but can't make, change, reorder or roll back: a node keeps the newest version it
//! has checked and takes only one that follows it.
//!
//! The bytes are the format the root, envelopes, browser keys and device chains sign: a header line, then
//! `name length:value` lines, signed EdDSA or ES256 (DER).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::envelope::{Signer, line, plain};
use crate::root::{Admin, State};
use crate::{b64, unb64};

pub const HEADER: &str = "fleetlayer policy v1\n";

/// The domain a version's hash is taken under.
pub const DOMAIN_HASH: &str = "fleetlayer-policy-hash/1";

/// The most a policy may be: a policy file, written out.
pub const MAX_POLICY: usize = 256 * 1024;

/// How far ahead of the checker's clock a version may be dated (a device's clock running ahead).
pub const SKEW_S: i64 = 300;

/// One version of a tenant's policy, signed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SignedPolicy {
    /// The plane root it's made for (`fr_…`), so it counts on that plane only.
    pub root: String,
    /// The tenant's ID.
    pub tenant: String,
    /// 1 for the tenant's first signed policy, then one more each time.
    pub version: u64,
    /// The hash of the version before ([`SignedPolicy::hash`]); none for version 1.
    pub prev: Option<String>,
    /// When it was signed, in seconds; never before the version it follows.
    pub at: i64,
    /// The root's version in which the signer was an admin when signing, as device chain links name it.
    pub root_version: u64,
    pub signer: Admin,
    /// The policy file's text, byte for byte.
    pub policy: String,
    /// base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
}

/// Where a tenant's chain of signed policies stands for whoever checked it: what the next version must follow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Head {
    pub tenant: String,
    pub version: u64,
    pub hash: String,
    pub at: i64,
}

/// The fields a version signs, before it's signed.
pub struct Draft<'a> {
    pub root: &'a str,
    pub tenant: &'a str,
    pub version: u64,
    pub prev: Option<&'a str>,
    pub at: i64,
    pub root_version: u64,
    pub policy: &'a str,
}

/// The bytes a version signs. The policy goes last: it's the one field with line breaks, and its length comes first.
pub fn bytes(d: &Draft, signer: &Admin) -> Vec<u8> {
    let mut out = HEADER.to_string();
    line(&mut out, "root", d.root);
    line(&mut out, "tenant", d.tenant);
    line(&mut out, "version", &d.version.to_string());
    line(&mut out, "prev", d.prev.unwrap_or("-"));
    line(&mut out, "at", &d.at.to_string());
    line(&mut out, "by", &format!("admin {} {}", signer.kid, d.root_version));
    line(&mut out, "key", &format!("{} {}", signer.alg.name(), signer.key));
    line(&mut out, "policy", d.policy);
    out.into_bytes()
}

/// A version's hash, hex, over its signed bytes (not its signature): what the next version names as `prev`, and what
/// the key transparency log records.
pub fn hash(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(DOMAIN_HASH.as_bytes());
    h.update([0]);
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn well_formed(d: &Draft) -> Result<(), String> {
    plain("root", d.root)?;
    plain("tenant", d.tenant)?;
    if d.policy.len() > MAX_POLICY {
        return Err(format!("the policy is over {} KiB", MAX_POLICY / 1024));
    }
    match (d.version, d.prev) {
        (0, _) => Err("a policy's versions start at 1".into()),
        (1, Some(_)) => Err("version 1 names no version before it".into()),
        (1, None) => Ok(()),
        (n, None) => Err(format!("version {n} must name the version before it")),
        (_, Some(p)) if p.len() != 64 || !p.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) => {
            Err("prev is a version's hash: 64 lowercase hex characters".into())
        }
        _ => Ok(()),
    }
}

impl SignedPolicy {
    /// Sign `d` with `signer`, an admin of the root's version `d.root_version`.
    pub fn make(d: &Draft, signer: &dyn Signer) -> Result<SignedPolicy, String> {
        well_formed(d)?;
        let sig = signer.sign(&bytes(d, signer.admin()));
        Ok(SignedPolicy {
            root: d.root.to_string(),
            tenant: d.tenant.to_string(),
            version: d.version,
            prev: d.prev.map(str::to_string),
            at: d.at,
            root_version: d.root_version,
            signer: signer.admin().clone(),
            policy: d.policy.to_string(),
            sig: b64(&sig),
        })
    }

    fn draft(&self) -> Draft<'_> {
        Draft {
            root: &self.root,
            tenant: &self.tenant,
            version: self.version,
            prev: self.prev.as_deref(),
            at: self.at,
            root_version: self.root_version,
            policy: &self.policy,
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        bytes(&self.draft(), &self.signer)
    }

    pub fn hash(&self) -> String {
        hash(&self.bytes())
    }

    /// Where the chain stands once this version is taken.
    pub fn head(&self) -> Head {
        Head { tenant: self.tenant.clone(), version: self.version, hash: self.hash(), at: self.at }
    }

    /// Well formed, and signed by the key it names. That says nothing about who that key is: only [`Self::check`]
    /// says an admin signed it.
    fn self_signed(&self) -> Result<(), String> {
        well_formed(&self.draft())?;
        self.signer.verifies(&self.bytes(), &unb64(&self.sig)?)
    }

    /// Check it's `tenant`'s, for the root `s`, signed by one of its admins now (in `s`, the root's newest version
    /// the checker holds), and not dated more than [`SKEW_S`] after `now` (seconds). A policy signed by an admin the
    /// root has since removed doesn't pass: an admin signs it again.
    pub fn check(&self, tenant: &str, s: &State, now: i64) -> Result<(), String> {
        if self.tenant != tenant {
            return Err(format!("the policy is tenant {}'s, not {tenant}'s", self.tenant));
        }
        if self.root != s.root {
            return Err(format!("the policy is signed for root {}, not {}", self.root, s.root));
        }
        if self.root_version > s.version {
            return Err(format!(
                "the policy names fleet key version {}, newer than version {} held here: fetch the fleet key first",
                self.root_version, s.version
            ));
        }
        if !s.admins.contains(&self.signer) {
            return Err(format!(
                "the policy is signed by {}, who isn't one of the fleet key's admins",
                self.signer.kid
            ));
        }
        if self.at > now + SKEW_S {
            return Err("the policy is signed with a time in the future".into());
        }
        self.self_signed()
    }

    /// Whether this version follows `head` (none: the tenant has no signed policy yet): the same tenant, the next
    /// version, naming `head`'s hash, and not dated before it. Signatures aren't checked here.
    pub fn follows(&self, head: Option<&Head>) -> Result<(), String> {
        let Some(h) = head else {
            return if self.version == 1 {
                Ok(())
            } else {
                Err(format!("version {} can't be the first: a tenant's policy starts at version 1", self.version))
            };
        };
        if self.tenant != h.tenant {
            return Err(format!("the policy is for tenant {}, not {}", self.tenant, h.tenant));
        }
        if self.version <= h.version {
            return Err(if self.version == h.version && self.hash() != h.hash {
                format!("another version {} than the one held: the policy's history has forked", self.version)
            } else {
                format!("version {} is older than version {}, held already", self.version, h.version)
            });
        }
        if h.version.checked_add(1) != Some(self.version) {
            return Err(format!(
                "version {} doesn't follow version {}: fetch the ones between",
                self.version, h.version
            ));
        }
        if self.prev.as_deref() != Some(h.hash.as_str()) {
            return Err(format!(
                "version {} names another version {} than the one held: the policy's history has forked",
                self.version, h.version
            ));
        }
        if self.at < h.at {
            return Err(format!("version {} is dated before the version it follows", self.version));
        }
        Ok(())
    }
}

/// Take `versions` of `tenant`'s policy (oldest first) onto `head`, and return where they leave the chain. `roots` is
/// the plane root's state after each of its versions, oldest first (`crate::chain::root_states`); the last is the
/// root now. Each version must follow the one before, and be signed by an admin of the root version it names, naming
/// no older root version than the version before it; the last must pass [`SignedPolicy::check`] against the root now.
/// The version `head` names, sent again first, is skipped: nothing to do.
///
/// A version between whose signer the root has since removed is still taken: the last version's signer, a current
/// admin, signed its `prev`, which pins each version before by hash. What the root history adds is that a plane can't
/// put a key that was never an admin into the history. A removed admin's key could still sign one dated back, which
/// is why only the last version's text is enforced; and **whoever signs the next version** must build on a head they
/// checked themselves (one they keep, or a replay from version 1 they've compared with what they meant to sign), never
/// on whatever head a plane serves, or their signature vouches for history the plane wrote.
pub fn replay(
    tenant: &str,
    head: Option<&Head>,
    versions: &[SignedPolicy],
    roots: &[State],
    now: i64,
) -> Result<Head, String> {
    let s = roots.last().ok_or("there's no fleet key to check the policy against")?;
    let Some(last) = history(tenant, head, versions, roots)? else {
        return head.filter(|h| h.tenant == tenant).cloned().ok_or_else(|| "no signed policy to take".to_string());
    };
    last.check(tenant, s, now)?;
    Ok(last.head())
}

/// The part of [`replay`] that holds for a history whose newest version a removed admin signed: each version follows
/// the one before, for this tenant and root, signed by an admin of the root version it names, which never goes back.
/// The newest one, or `None` when there's none after `head`. `sign-policy` uses it to show such a version and ask
/// before signing on top of it; whatever takes a version to enforce uses [`replay`], which also checks the newest
/// against the root now.
pub fn history<'a>(
    tenant: &str,
    head: Option<&Head>,
    versions: &'a [SignedPolicy],
    roots: &[State],
) -> Result<Option<&'a SignedPolicy>, String> {
    let s = roots.last().ok_or("there's no fleet key to check the policy against")?;
    let versions = match (head, versions.first()) {
        (Some(h), Some(f)) if f.version == h.version && f.tenant == h.tenant && f.hash() == h.hash => &versions[1..],
        _ => versions,
    };
    let Some(last) = versions.last() else {
        return Ok(None);
    };
    let mut at = head.cloned();
    let mut root_version = 0;
    for v in versions {
        if v.tenant != tenant {
            return Err(format!("version {} is tenant {}'s, not {tenant}'s", v.version, v.tenant));
        }
        if v.root != s.root {
            return Err(format!("version {} is signed for root {}, not {}", v.version, v.root, s.root));
        }
        v.follows(at.as_ref())?;
        if v.root_version < root_version {
            return Err(format!(
                "version {} names fleet key version {}, older than version {root_version} named before it",
                v.version, v.root_version
            ));
        }
        let named = usize::try_from(v.root_version).ok().and_then(|n| n.checked_sub(1)).and_then(|i| roots.get(i));
        let Some(named) = named else {
            return Err(format!(
                "version {} names fleet key version {}, which this fleet key \
                hasn't",
                v.version, v.root_version
            ));
        };
        if !named.admins.contains(&v.signer) {
            return Err(format!(
                "version {} is signed by {}, who wasn't an admin in version {} of the fleet key",
                v.version, v.signer.kid, v.root_version
            ));
        }
        v.self_signed()?;
        root_version = v.root_version;
        at = Some(v.head());
    }
    Ok(Some(last))
}

/// What a checker that keeps one version per tenant does with a version it's sent ([`advance`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The version it keeps already.
    Same,
    /// A newer version, to keep in place of the one it has.
    Newer,
}

/// Whether a checker that keeps `held` (`tenant`'s newest version it has taken, if any) takes `p`, sent by a plane
/// that may be lying, with `between`, the versions from the one after `held` up to the one before `p`, given the
/// root's history `roots` (oldest first, the last the root now): `p` must pass [`SignedPolicy::check`], and every version from `held` on must follow the one before it ([`replay`]). An older
/// version is refused, and so is another version with the same number or one that names another before it (a fork).
///
/// A version further ahead is never taken on its own (sc-10962): a plane that hid a version from one admin could have
/// them sign a fork on the version they last saw, and a checker that skipped the versions between would take it. So a
/// gap is refused ("fetch the ones between") until the versions between come with it.
pub fn advance(
    tenant: &str,
    held: Option<&Head>,
    between: &[SignedPolicy],
    p: &SignedPolicy,
    roots: &[State],
    now: i64,
) -> Result<Step, String> {
    let s = roots.last().ok_or("there's no fleet key to check the policy against")?;
    p.check(tenant, s, now)?;
    let Some(h) = held else { return Ok(Step::Newer) };
    if h.tenant != tenant {
        return Err(format!("the version kept is tenant {}'s, not {tenant}'s", h.tenant));
    }
    if p.version == h.version && p.hash() == h.hash {
        return Ok(Step::Same);
    }
    if between.is_empty() {
        return p.follows(Some(h)).map(|()| Step::Newer);
    }
    let mut all = between.to_vec();
    all.push(p.clone());
    replay(tenant, Some(h), &all, roots, now).map(|_| Step::Newer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::EdSigner;

    const NOW: i64 = 1_765_000_000;

    fn signer(seed: u8) -> EdSigner {
        EdSigner::new(crate::Key::from_seed(&[seed; 32]))
    }

    fn state(admins: Vec<Admin>) -> State {
        State {
            root: "fr_x".into(),
            plane: "fp_x".into(),
            version: 3,
            hash: "h".into(),
            at: 0,
            recovery: "r".into(),
            admins,
            recovered: false,
        }
    }

    /// The root's state after each version up to `s`'s, every one with `s`'s admins.
    fn history(s: &State) -> Vec<State> {
        (1..=s.version).map(|version| State { version, ..s.clone() }).collect()
    }

    fn draft<'a>(version: u64, prev: Option<&'a str>, policy: &'a str, at: i64) -> Draft<'a> {
        Draft { root: "fr_x", tenant: "t_1", version, prev, at, root_version: 3, policy }
    }

    /// Three versions, each following the one before, signed by `a`.
    fn chain(a: &EdSigner) -> Vec<SignedPolicy> {
        let v1 = SignedPolicy::make(&draft(1, None, "version: 2\ndefault: allow\n", NOW), a).unwrap();
        let h1 = v1.hash();
        let v2 = SignedPolicy::make(&draft(2, Some(&h1), "version: 2\ndefault: deny\n", NOW + 10), a).unwrap();
        let h2 = v2.hash();
        let v3 = SignedPolicy::make(&draft(3, Some(&h2), "version: 2\ndefault: allow\n", NOW + 20), a).unwrap();
        vec![v1, v2, v3]
    }

    #[test]
    fn a_policy_counts_only_signed_by_an_admin_of_that_root() {
        let (a, b) = (signer(1), signer(2));
        let s = state(vec![a.admin().clone()]);
        let p = SignedPolicy::make(&draft(1, None, "version: 2\n", NOW), &a).unwrap();
        assert_eq!(p.check("t_1", &s, NOW), Ok(()));
        let by_b = SignedPolicy::make(&draft(1, None, "version: 2\n", NOW), &b).unwrap();
        assert!(by_b.check("t_1", &s, NOW).unwrap_err().contains("isn't one of the fleet key's admins"));
        let other_root = SignedPolicy::make(&Draft { root: "fr_y", ..draft(1, None, "version: 2\n", NOW) }, &a);
        assert!(other_root.unwrap().check("t_1", &s, NOW).unwrap_err().contains("root fr_y"));
        let newer_root = SignedPolicy::make(&Draft { root_version: 4, ..draft(1, None, "x", NOW) }, &a).unwrap();
        assert!(newer_root.check("t_1", &s, NOW).unwrap_err().contains("fetch the fleet key"));
        assert!(p.check("t_1", &s, NOW - SKEW_S - 1).unwrap_err().contains("future"));
    }

    #[test]
    fn every_signed_field_is_covered_by_the_signature() {
        let a = signer(1);
        let s = state(vec![a.admin().clone()]);
        let c = chain(&a);
        let p = &c[1];
        assert_eq!(p.check("t_1", &s, NOW + 10), Ok(()));
        for changed in [
            SignedPolicy { tenant: "t_2".into(), ..p.clone() },
            SignedPolicy { version: 3, ..p.clone() },
            SignedPolicy { prev: Some(c[2].hash()), ..p.clone() },
            SignedPolicy { at: p.at - 1, ..p.clone() },
            SignedPolicy { root_version: 2, ..p.clone() },
            SignedPolicy { policy: "version: 2\ndefault: allow\n".into(), ..p.clone() },
        ] {
            assert!(changed.check("t_1", &s, NOW + 100).is_err(), "{changed:?}");
        }
        // The signer swapped for another admin, with the first one's signature.
        let b = signer(2);
        let s2 = state(vec![a.admin().clone(), b.admin().clone()]);
        let swapped = SignedPolicy { signer: b.admin().clone(), ..p.clone() };
        assert!(swapped.check("t_1", &s2, NOW + 100).is_err());
    }

    #[test]
    fn badly_formed_versions_are_refused_before_signing() {
        let a = signer(1);
        let h = "a".repeat(64);
        assert!(SignedPolicy::make(&draft(0, None, "", NOW), &a).is_err());
        assert!(SignedPolicy::make(&draft(1, Some(&h), "", NOW), &a).is_err());
        assert!(SignedPolicy::make(&draft(2, None, "", NOW), &a).is_err());
        assert!(SignedPolicy::make(&draft(2, Some("ABC"), "", NOW), &a).is_err());
        assert!(SignedPolicy::make(&draft(2, Some(&"A".repeat(64)), "", NOW), &a).is_err());
        assert!(SignedPolicy::make(&Draft { tenant: "a\nb", ..draft(1, None, "", NOW) }, &a).is_err());
        let big = "x".repeat(MAX_POLICY + 1);
        assert!(SignedPolicy::make(&draft(1, None, &big, NOW), &a).is_err());
        assert!(SignedPolicy::make(&draft(2, Some(&h), "version: 2\n", NOW), &a).is_ok());
    }

    #[test]
    fn versions_follow_only_the_head_they_name() {
        let a = signer(1);
        let c = chain(&a);
        assert_eq!(c[0].follows(None), Ok(()));
        assert!(c[1].follows(None).unwrap_err().contains("starts at version 1"));
        let h1 = c[0].head();
        assert_eq!(c[1].follows(Some(&h1)), Ok(()));
        assert!(c[2].follows(Some(&h1)).unwrap_err().contains("fetch the ones between"), "a gap");
        assert!(c[0].follows(Some(&c[1].head())).unwrap_err().contains("older"), "a rollback");
        assert!(c[1].follows(Some(&c[1].head())).unwrap_err().contains("older"), "the same version again");
        // A fork: another version 2 after the same version 1.
        let fork = SignedPolicy::make(&draft(2, Some(&h1.hash), "version: 2\nother: 1\n", NOW + 10), &a).unwrap();
        assert!(fork.follows(Some(&c[1].head())).unwrap_err().contains("forked"));
        // A version 3 that names a version 2 the checker doesn't hold.
        let fork3 = SignedPolicy::make(&draft(3, Some(&fork.hash()), "x", NOW + 20), &a).unwrap();
        assert!(fork3.follows(Some(&c[1].head())).unwrap_err().contains("forked"));
        let back = SignedPolicy::make(&draft(2, Some(&h1.hash), "x", NOW - 1), &a).unwrap();
        assert!(back.follows(Some(&h1)).unwrap_err().contains("dated before"));
        let other = Head { tenant: "t_2".into(), ..h1.clone() };
        assert!(c[1].follows(Some(&other)).unwrap_err().contains("tenant"));
    }

    #[test]
    fn replay_takes_a_run_of_versions_vouched_for_by_the_last() {
        let (a, b) = (signer(1), signer(2));
        let c = chain(&a);
        let s = state(vec![a.admin().clone()]);
        let r = history(&s);
        assert_eq!(replay("t_1", None, &c, &r, NOW + 20), Ok(c[2].head()));
        assert_eq!(replay("t_1", Some(&c[0].head()), &c[1..], &r, NOW + 20), Ok(c[2].head()));
        assert_eq!(replay("t_1", Some(&c[2].head()), &[], &r, NOW), Ok(c[2].head()));
        assert!(replay("t_1", None, &[], &r, NOW).is_err());
        // The head sent again is nothing to do, alone or before the versions after it.
        assert_eq!(replay("t_1", Some(&c[2].head()), &c[2..], &r, NOW + 20), Ok(c[2].head()));
        assert_eq!(replay("t_1", Some(&c[1].head()), &c[1..], &r, NOW + 20), Ok(c[2].head()));
        assert!(replay("t_1", Some(&c[2].head()), &c[1..], &r, NOW + 20).unwrap_err().contains("older"));
        // Another tenant's chain, under the same root, for a node with no head yet (or with one).
        assert!(replay("t_2", None, &c, &r, NOW + 20).unwrap_err().contains("tenant t_1's"));
        assert!(replay("t_2", Some(&c[2].head()), &[], &r, NOW + 20).is_err());
        assert!(c[0].check("t_2", &s, NOW).unwrap_err().contains("tenant t_1's"));
        assert!(replay("t_1", None, &c[1..], &r, NOW).is_err(), "not from version 1");
        assert!(replay("t_1", None, &[c[0].clone(), c[2].clone()], &r, NOW + 20).is_err(), "a gap");
        // `a` removed from the root in its version 4, `b` added: the old versions still count once `b` signs the next.
        let s2 = State { version: 4, admins: vec![b.admin().clone()], ..s.clone() };
        let mut r2 = r.clone();
        r2.push(s2.clone());
        assert!(replay("t_1", None, &c, &r2, NOW + 20).unwrap_err().contains("isn't one of the fleet key's admins"));
        let h3 = c[2].hash();
        let v4 = SignedPolicy::make(&Draft { root_version: 4, ..draft(4, Some(&h3), "version: 2\n", NOW + 30) }, &b)
            .unwrap();
        let mut all = c.clone();
        all.push(v4.clone());
        assert_eq!(replay("t_1", None, &all, &r2, NOW + 30), Ok(v4.head()));
        // A version between with a broken signature is refused, though the last is good.
        let mut broken = all.clone();
        broken[1].sig = broken[0].sig.clone();
        assert!(replay("t_1", None, &broken, &r2, NOW + 30).is_err());
        // A version between for another root.
        let mut moved = all;
        moved[1].root = "fr_y".into();
        assert!(replay("t_1", None, &moved, &r2, NOW + 30).is_err());
    }

    #[test]
    fn a_keeper_takes_the_same_or_a_newer_version_and_refuses_older_and_forked_ones() {
        let a = signer(1);
        let s = state(vec![a.admin().clone()]);
        let r = history(&s);
        let c = chain(&a);
        let at = NOW + 20;
        assert_eq!(advance("t_1", None, &[], &c[1], &r, at), Ok(Step::Newer), "nothing kept yet");
        assert_eq!(advance("t_1", Some(&c[1].head()), &[], &c[1], &r, at), Ok(Step::Same));
        assert_eq!(advance("t_1", Some(&c[0].head()), &[], &c[1], &r, at), Ok(Step::Newer));
        assert!(advance("t_1", Some(&c[0].head()), &[], &c[2], &r, at).unwrap_err().contains("fetch the ones between"));
        assert_eq!(
            advance("t_1", Some(&c[0].head()), &c[1..2], &c[2], &r, at),
            Ok(Step::Newer),
            "with the one between"
        );
        assert!(advance("t_1", Some(&c[2].head()), &[], &c[0], &r, at).unwrap_err().contains("older"));
        let fork = SignedPolicy::make(&draft(2, Some(&c[0].hash()), "x", NOW + 10), &a).unwrap();
        assert!(advance("t_1", Some(&c[1].head()), &[], &fork, &r, at).unwrap_err().contains("forked"));
        let fork3 = SignedPolicy::make(&draft(3, Some(&fork.hash()), "x", NOW + 20), &a).unwrap();
        assert!(advance("t_1", Some(&c[1].head()), &[], &fork3, &r, at).unwrap_err().contains("forked"));
        assert!(advance("t_2", None, &[], &c[1], &r, at).is_err(), "another tenant's");
        assert!(advance("t_2", Some(&c[0].head()), &[], &c[1], &r, at).is_err());
        let stranger = SignedPolicy::make(&draft(4, Some(&c[2].hash()), "x", at), &signer(2)).unwrap();
        assert!(advance("t_1", Some(&c[2].head()), &[], &stranger, &r, at).unwrap_err().contains("admins"));
    }

    /// sc-10962: a plane hides version 2 from an admin, who signs 2', 3' and 4' on version 1. A keeper holding 2 takes
    /// none of them: not 4' on its own, and not with the versions between, which don't follow the one it holds.
    #[test]
    fn a_fork_signed_on_a_hidden_version_is_refused_across_a_gap() {
        let a = signer(1);
        let s = state(vec![a.admin().clone()]);
        let r = history(&s);
        let c = chain(&a);
        let at = NOW + 40;
        let f2 =
            SignedPolicy::make(&draft(2, Some(&c[0].hash()), "version: 2\ndefault: allow\n", NOW + 21), &a).unwrap();
        let f3 = SignedPolicy::make(&draft(3, Some(&f2.hash()), "version: 2\ndefault: allow\n", NOW + 22), &a).unwrap();
        let f4 = SignedPolicy::make(&draft(4, Some(&f3.hash()), "version: 2\ndefault: allow\n", NOW + 23), &a).unwrap();
        let held = c[1].head();
        assert!(advance("t_1", Some(&held), &[], &f4, &r, at).unwrap_err().contains("fetch the ones between"));
        assert!(advance("t_1", Some(&held), std::slice::from_ref(&f3), &f4, &r, at).unwrap_err().contains("forked"));
        assert!(advance("t_1", Some(&held), &[f2, f3], &f4, &r, at).is_err());
    }

    /// A version between is signed by an admin of the root version it names: never by a key the root never had, a
    /// root version it hasn't got, or one older than a version before it named.
    #[test]
    fn a_version_between_is_signed_by_an_admin_of_the_root_version_it_names() {
        let (a, b) = (signer(1), signer(2));
        // Version 1 of the root has `b` alone, versions 2 and 3 `a` alone.
        let s = state(vec![a.admin().clone()]);
        let mut r = history(&s);
        r[0].admins = vec![b.admin().clone()];
        let at = NOW + 40;
        let v1 = SignedPolicy::make(&draft(1, None, "version: 2\n", NOW), &a).unwrap();
        let ok2 = SignedPolicy::make(&draft(2, Some(&v1.hash()), "version: 2\n", NOW + 1), &a).unwrap();
        let last = |prev: &SignedPolicy| SignedPolicy::make(&draft(3, Some(&prev.hash()), "version: 2\n", NOW + 2), &a);
        assert_eq!(
            advance("t_1", Some(&v1.head()), std::slice::from_ref(&ok2), &last(&ok2).unwrap(), &r, at),
            Ok(Step::Newer)
        );
        // Signed by a key that was never an admin, vouched for by `a`'s version 3 all the same.
        let never = SignedPolicy::make(&draft(2, Some(&v1.hash()), "version: 2\n", NOW + 1), &signer(3)).unwrap();
        let why = advance("t_1", Some(&v1.head()), std::slice::from_ref(&never), &last(&never).unwrap(), &r, at);
        assert!(why.unwrap_err().contains("wasn't an admin in version 3"));
        // `b`, an admin in root version 1 only, naming version 1: taken; naming version 3: refused.
        let by_b1 =
            SignedPolicy::make(&Draft { root_version: 1, ..draft(2, Some(&v1.hash()), "version: 2\n", NOW + 1) }, &b)
                .unwrap();
        assert_eq!(
            advance("t_1", Some(&v1.head()), std::slice::from_ref(&by_b1), &last(&by_b1).unwrap(), &r, at),
            Ok(Step::Newer)
        );
        let by_b3 = SignedPolicy::make(&draft(2, Some(&v1.hash()), "version: 2\n", NOW + 1), &b).unwrap();
        let why = advance("t_1", Some(&v1.head()), std::slice::from_ref(&by_b3), &last(&by_b3).unwrap(), &r, at);
        assert!(why.unwrap_err().contains("wasn't an admin in version 3"));
        // A root version the root hasn't got.
        let ahead =
            SignedPolicy::make(&Draft { root_version: 9, ..draft(2, Some(&v1.hash()), "version: 2\n", NOW + 1) }, &a)
                .unwrap();
        let why = advance("t_1", Some(&v1.head()), std::slice::from_ref(&ahead), &last(&ahead).unwrap(), &r, at);
        assert!(why.unwrap_err().contains("hasn't"));
        // Root versions named go forwards: version 1 named after version 3 is refused, whoever signed it.
        let v2 = ok2;
        let back =
            SignedPolicy::make(&Draft { root_version: 1, ..draft(3, Some(&v2.hash()), "version: 2\n", NOW + 2) }, &b)
                .unwrap();
        let v4 = SignedPolicy::make(&draft(4, Some(&back.hash()), "version: 2\n", NOW + 3), &a).unwrap();
        let why = advance("t_1", Some(&v1.head()), &[v2, back], &v4, &r, at);
        assert!(why.unwrap_err().contains("older than version 3"));
        // No root at all.
        assert!(advance("t_1", None, &[], &v1, &[], at).is_err());
    }

    #[test]
    fn versions_round_trip_through_json() {
        let c = chain(&signer(1));
        let text = serde_json::to_string(&c[1]).unwrap();
        assert!(text.contains("\"rootVersion\":3"), "{text}");
        let back: SignedPolicy = serde_json::from_str(&text).unwrap();
        assert_eq!(back, c[1]);
        assert!(serde_json::from_str::<SignedPolicy>(&text.replace("\"sig\"", "\"extra\":1,\"sig\"")).is_err());
    }

    /// The shared test vector: the apps build the same bytes and hash when they sign a policy. Change both together.
    pub const VECTOR: &str = "fleetlayer policy v1\n\
root 4:fr_x\n\
tenant 3:t_1\n\
version 1:2\n\
prev 64:PREV\n\
at 10:1765000010\n\
by 24:admin KID 3\n\
key 49:EdDSA KEY\n\
policy 25:version: 2\ndefault: deny\n\n";

    #[test]
    fn the_shared_vector_holds() {
        let a = signer(1);
        let c = chain(&a);
        let admin = a.admin();
        let expected = VECTOR
            .replace("PREV", &c[0].hash())
            .replace("by 24:admin KID 3", &format!("by 24:admin {} 3", admin.kid))
            .replace("key 49:EdDSA KEY", &format!("key 49:EdDSA {}", admin.key));
        assert_eq!(String::from_utf8(c[1].bytes()).unwrap(), expected);
        // Checked independently with Python's hashlib once.
        assert_eq!(admin.kid, "gr2q7gf5lh6pzfdn");
        assert_eq!(c[0].hash(), "1e16bd78d14e7138bdadeb7502db6e22f244f6f03b19df5687f9a3f6f1080a06");
        assert_eq!(c[1].hash(), "c6799486858644aaaa94f21514f506b3afa237bc54cbf6872670a1327ae62b4d");
    }
}
