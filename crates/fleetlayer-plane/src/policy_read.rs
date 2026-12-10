//! An admin device's proof that it may read a tenant's signed policy versions (sc-10978).
//!
//! Whoever signs a policy version on top of one they didn't sign must first check every version since the head they
//! kept (`fleetlayer plane root sign-policy`), so the plane serves the history, to the plane root's admins only: only
//! they sign, so only they need it. An admin device signs a [`ReadProof`] naming the root, the tenant and the moment;
//! the plane takes it only while its signer is an admin of the root now and the moment is within [`SKEW_S`] of its own
//! clock. A copied proof reads the same tenant's history for a few minutes at most, and writes nothing.

use serde::{Deserialize, Serialize};

use crate::envelope::{Signer, line, plain};
use crate::policy::SKEW_S;
use crate::root::{Admin, State};
use crate::{b64, unb64};

pub const HEADER: &str = "fleetlayer policy read v1\n";
/// Seconds a proof may be dated ahead of the plane's clock: clocks a little apart, never a proof made to last.
pub const AHEAD_S: i64 = 60;
/// The HTTP header a proof travels in, as base64url JSON.
pub const HTTP_HEADER: &str = "fleetlayer-admin-proof";

/// An admin's request to read `tenant`'s signed policy versions on the plane root `root`, at `at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadProof {
    pub root: String,
    pub tenant: String,
    pub signer: Admin,
    /// When it was signed, in seconds.
    pub at: i64,
    /// base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
}

/// The bytes a proof signs.
pub fn bytes(root: &str, tenant: &str, signer: &Admin, at: i64) -> Vec<u8> {
    let mut out = HEADER.to_string();
    line(&mut out, "root", root);
    line(&mut out, "tenant", tenant);
    line(&mut out, "signer", &format!("{} {} {}", signer.kid, signer.alg.name(), signer.key));
    line(&mut out, "at", &at.to_string());
    out.into_bytes()
}

impl ReadProof {
    /// Sign a proof for `tenant` on `root` with an admin's key.
    pub fn make(root: &str, tenant: &str, signer: &dyn Signer, at: i64) -> Result<ReadProof, String> {
        plain("root", root)?;
        plain("tenant", tenant)?;
        let sig = signer.sign(&bytes(root, tenant, signer.admin(), at));
        Ok(ReadProof { root: root.into(), tenant: tenant.into(), signer: signer.admin().clone(), at, sig: b64(&sig) })
    }

    /// The proof as its HTTP header's value.
    pub fn to_header(&self) -> String {
        b64(serde_json::to_string(self).unwrap_or_default().as_bytes())
    }

    /// A proof from its HTTP header's value.
    pub fn from_header(value: &str) -> Result<ReadProof, String> {
        let raw = unb64(value.trim())?;
        if let Some(k) = crate::key_log_read::kind_of(&raw) {
            return Err(format!("wrong kind of proof: a {k} proof, and this route takes a policy read proof"));
        }
        serde_json::from_slice(&raw).map_err(|e| format!("not an admin proof: {e}"))
    }

    /// Check it asks for `tenant` on the root `s` (the root now), is signed by one of `s`'s admins, and was signed at
    /// most [`SKEW_S`] before `now` and [`AHEAD_S`] after.
    pub fn check(&self, tenant: &str, s: &State, now: i64) -> Result<(), String> {
        plain("root", &self.root)?;
        plain("tenant", &self.tenant)?;
        if self.root != s.root {
            return Err(format!("the proof is for root {}, not {}", self.root, s.root));
        }
        if self.tenant != tenant {
            return Err(format!("the proof is for tenant {}, not {tenant}", self.tenant));
        }
        if now.saturating_sub(self.at) > SKEW_S || self.at.saturating_sub(now) > AHEAD_S {
            return Err(format!(
                "the proof was signed at {}, not within {SKEW_S} seconds before now ({now}) or {AHEAD_S} after: check \
                 this device's clock",
                self.at
            ));
        }
        if !s.admins.contains(&self.signer) {
            return Err(format!("{} isn't one of the fleet key's admins now", self.signer.kid));
        }
        self.signer.verifies(&bytes(&self.root, &self.tenant, &self.signer, self.at), &unb64(&self.sig)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::envelope::EdSigner;

    fn state(admins: Vec<Admin>) -> State {
        State {
            root: "fr_x".into(),
            plane: "fp_x".into(),
            version: 2,
            hash: "h".into(),
            at: 0,
            recovery: "r".into(),
            admins,
            recovered: false,
        }
    }

    #[test]
    fn only_a_current_admin_reads_and_only_for_a_few_minutes() {
        let (a, b) = (EdSigner::new(crate::Key::from_seed(&[1; 32])), EdSigner::new(crate::Key::from_seed(&[2; 32])));
        let s = state(vec![a.admin().clone()]);
        let p = ReadProof::make("fr_x", "t", &a, 1_000).unwrap();
        assert_eq!(p.check("t", &s, 1_000 + SKEW_S), Ok(()));
        assert_eq!(p.check("t", &s, 1_000 - AHEAD_S), Ok(()));
        assert_eq!(ReadProof::from_header(&p.to_header()), Ok(p.clone()));
        // Too old, from the future, another tenant, another root.
        assert!(p.check("t", &s, 1_001 + SKEW_S).unwrap_err().contains("clock"));
        assert!(p.check("t", &s, 999 - AHEAD_S).unwrap_err().contains("clock"));
        assert!(p.check("u", &s, 1_000).unwrap_err().contains("tenant t"));
        assert!(ReadProof::make("fr_y", "t", &a, 1_000).unwrap().check("t", &s, 1_000).unwrap_err().contains("fr_y"));
        // Its signer removed, a stranger, a tampered moment.
        assert!(p.check("t", &state(vec![b.admin().clone()]), 1_000).unwrap_err().contains("admins now"));
        assert!(ReadProof::make("fr_x", "t", &b, 1_000).unwrap().check("t", &s, 1_000).is_err());
        let mut moved = p.clone();
        moved.at += 1;
        assert!(moved.check("t", &s, 1_000).is_err());
        assert!(ReadProof::from_header("not base64!").is_err());
    }
}
