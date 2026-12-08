//! A tenant's rules for single sessions, signed by one of the plane root's admins (sc-10590, `docs/envelopes.md`,
//! "Rules for single sessions"): what the control plane passes on to nodes with each message they decide, and what a
//! node checks before it believes them. The plane stores and serves them but can't make or change one, as with sealing
//! keys' bindings ([`crate::envelope::Binding`]).
//!
//! The rules themselves are opaque here: their canonical JSON (`fleetlayer_protocol::session_rules::Rules`), signed
//! as it is, so the command line, the plane and nodes compare the same bytes.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::envelope::{Signer, line, plain};
use crate::root::{Admin, State};
use crate::{b64, unb64};

pub const HEADER: &str = "fleetlayer session rules v1\n";

/// The most a set of rules may be, signed: a policy's rules for single sessions, written out.
pub const MAX_RULES: usize = 256 * 1024;

/// How far ahead of the checker's clock a signature may be dated (a device's clock running ahead).
pub const SKEW_S: i64 = 300;

/// One tenant's rules for single sessions, signed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRules {
    /// The plane root it's made for (`fr_…`), so it counts on that plane only.
    pub root: String,
    /// The tenant whose policy they're from.
    pub tenant: String,
    /// The rules, as canonical JSON.
    pub rules: String,
    /// When they were signed, in seconds. A node keeps the newest it has seen for each tenant and refuses older ones.
    pub at: i64,
    pub signer: Admin,
    /// base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
}

/// The bytes a set of rules signs.
pub fn bytes(root: &str, tenant: &str, rules: &str, at: i64, signer: &Admin) -> Vec<u8> {
    let mut out = HEADER.to_string();
    line(&mut out, "root", root);
    line(&mut out, "tenant", tenant);
    line(&mut out, "at", &at.to_string());
    line(&mut out, "signer", &format!("{} {} {}", signer.kid, signer.alg.name(), signer.key));
    line(&mut out, "rules", rules);
    out.into_bytes()
}

/// The hash a set of rules is known by (not its signature: rules signed again are the same rules), hex.
pub fn rules_hash(rules: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"fleetlayer-session-rules/1\0");
    h.update(rules.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl SignedRules {
    /// Sign `rules` (canonical JSON) for `tenant` on the plane root `root`.
    pub fn make(root: &str, tenant: &str, rules: &str, signer: &dyn Signer, at: i64) -> Result<SignedRules, String> {
        plain("root", root)?;
        plain("tenant", tenant)?;
        if rules.len() > MAX_RULES {
            return Err(format!("the rules are over {} KiB", MAX_RULES / 1024));
        }
        let sig = signer.sign(&bytes(root, tenant, rules, at, signer.admin()));
        Ok(SignedRules {
            root: root.to_string(),
            tenant: tenant.to_string(),
            rules: rules.to_string(),
            at,
            signer: signer.admin().clone(),
            sig: b64(&sig),
        })
    }

    pub fn hash(&self) -> String {
        rules_hash(&self.rules)
    }

    /// Check they're for the root `s` and signed by one of its admins now, and not dated more than [`SKEW_S`] after
    /// `now` (seconds).
    pub fn check(&self, s: &State, now: i64) -> Result<(), String> {
        if self.root != s.root {
            return Err(format!("the rules are signed for root {}, not {}", self.root, s.root));
        }
        let Some(admin) = s.admins.iter().find(|a| **a == self.signer) else {
            return Err(format!("the rules are signed by {}, who isn't one of the fleet key's admins", self.signer.kid));
        };
        if self.rules.len() > MAX_RULES {
            return Err(format!("the rules are over {} KiB", MAX_RULES / 1024));
        }
        if self.at > now + SKEW_S {
            return Err("the rules are signed with a time in the future".into());
        }
        admin.verifies(&bytes(&self.root, &self.tenant, &self.rules, self.at, admin), &unb64(&self.sig)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::EdSigner;
    use crate::root::Alg;

    fn signer(seed: u8) -> EdSigner {
        EdSigner::new(crate::Key::from_seed(&[seed; 32]))
    }

    fn state(admins: Vec<Admin>) -> State {
        State {
            root: "fr_x".into(),
            plane: "fp_x".into(),
            version: 1,
            hash: "h".into(),
            at: 0,
            recovery: "r".into(),
            admins,
            recovered: false,
        }
    }

    #[test]
    fn rules_count_only_signed_by_an_admin_of_that_root_for_that_tenant() {
        let (a, b) = (signer(1), signer(2));
        let s = state(vec![a.admin().clone()]);
        let r = SignedRules::make("fr_x", "default", r#"{"deny":[]}"#, &a, 100).unwrap();
        assert_eq!(r.check(&s, 100), Ok(()));
        assert!(SignedRules::make("fr_x", "default", "{}", &b, 100).unwrap().check(&s, 100).is_err(), "not an admin");
        assert!(SignedRules::make("fr_y", "default", "{}", &a, 100).unwrap().check(&s, 100).is_err(), "another fleet key");
        assert!(r.check(&s, 100 - SKEW_S - 1).is_err(), "dated ahead");
        for changed in [
            SignedRules { tenant: "other".into(), ..r.clone() },
            SignedRules { rules: r#"{"deny":[{}]}"#.into(), ..r.clone() },
            SignedRules { at: 101, ..r.clone() },
        ] {
            assert!(changed.check(&s, 200).is_err(), "{changed:?}");
        }
        assert_eq!(r.hash(), rules_hash(r#"{"deny":[]}"#));
        assert_eq!(Alg::EdDSA, r.signer.alg);
    }
}
