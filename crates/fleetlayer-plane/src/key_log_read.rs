//! An admin device's proof that it may read one key log route that the control plane keeps from the public (sc-12342).
//!
//! The key log monitor checks every leaf of the fleet key's log against the subjects' heads, which only a fleet key
//! admin may read (`GET /v1/key-log/subjects`). On a hosted control plane the owner never holds its admin token, so
//! their device proves itself instead: it signs a [`ReadProof`] binding the root, the control plane, the request's
//! method and path, a fresh nonce and the moment. The plane takes it only while its signer is an admin of the root now,
//! the moment is within [`SKEW_S`] behind and [`AHEAD_S`] ahead of its own clock, and it hasn't seen the proof before.
//! One proof is good for one request: a copied one is refused as a replay, and at worst reads the same route once
//! more, within the window, if the plane restarted in between. It writes nothing.

use serde::{Deserialize, Serialize};

use crate::envelope::{Signer, line, plain};
use crate::root::{Admin, State};
use crate::{b64, unb64};

pub const HEADER: &str = "fleetlayer key-log read v1\n";
/// What the proof's JSON says it is, so a route taking another kind of proof says so instead of failing to parse it.
pub const KIND: &str = "key-log read";
/// Seconds a proof may be older than the plane's clock: its own window, never shared with another kind of proof.
pub const SKEW_S: i64 = 60;
/// Seconds a proof may be dated ahead of the plane's clock.
pub const AHEAD_S: i64 = 30;
/// The only method a proof may name.
pub const METHOD: &str = "GET";
/// The only path a proof may name.
pub const SUBJECTS: &str = "/v1/key-log/subjects";

/// An admin's request to read `path` on the control plane `plane` of the plane root `root`, at `at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadProof {
    pub kind: String,
    pub root: String,
    pub plane: String,
    pub method: String,
    pub path: String,
    /// 16 random bytes, base64url: two proofs signed in the same second still differ.
    pub nonce: String,
    pub signer: Admin,
    /// When it was signed, in seconds.
    pub at: i64,
    /// base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
}

/// What a request asked for, as the plane saw it: the proof must name exactly these.
pub struct Request<'a> {
    pub plane: &'a str,
    pub method: &'a str,
    pub path: &'a str,
    /// The request's query string, if it had one: a proof covers none.
    pub query: Option<&'a str>,
}

/// The bytes a proof signs.
pub fn bytes(p: &ReadProof) -> Vec<u8> {
    let mut out = HEADER.to_string();
    line(&mut out, "root", &p.root);
    line(&mut out, "plane", &p.plane);
    line(&mut out, "method", &p.method);
    line(&mut out, "path", &p.path);
    line(&mut out, "nonce", &p.nonce);
    line(&mut out, "signer", &format!("{} {} {}", p.signer.kid, p.signer.alg.name(), p.signer.key));
    line(&mut out, "at", &p.at.to_string());
    out.into_bytes()
}

/// The `kind` a proof header's JSON names, if any: proofs from before kinds name none.
pub fn kind_of(raw: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(raw).ok()?;
    v.get("kind")?.as_str().map(str::to_string)
}

impl ReadProof {
    /// Sign a proof for `method path` on the control plane `plane` of `root`, with a fresh nonce.
    pub fn make(
        root: &str,
        plane: &str,
        (method, path): (&str, &str),
        signer: &dyn Signer,
        at: i64,
    ) -> Result<ReadProof, String> {
        let mut n = [0u8; 16];
        getrandom::fill(&mut n).map_err(|e| format!("making a nonce: {e}"))?;
        let mut p = ReadProof {
            kind: KIND.into(),
            root: root.into(),
            plane: plane.into(),
            method: method.into(),
            path: path.into(),
            nonce: b64(&n),
            signer: signer.admin().clone(),
            at,
            sig: String::new(),
        };
        p.fields()?;
        p.sig = b64(&signer.sign(&bytes(&p)));
        Ok(p)
    }

    fn fields(&self) -> Result<(), String> {
        for (name, v) in [
            ("root", &self.root),
            ("plane", &self.plane),
            ("method", &self.method),
            ("path", &self.path),
            ("nonce", &self.nonce),
        ] {
            plain(name, v)?;
        }
        Ok(())
    }

    /// The proof as its HTTP header's value (the same header as a policy read proof: [`crate::policy_read::HTTP_HEADER`]).
    pub fn to_header(&self) -> String {
        b64(serde_json::to_string(self).unwrap_or_default().as_bytes())
    }

    /// A proof from its HTTP header's value: another kind of proof is refused as such.
    pub fn from_header(value: &str) -> Result<ReadProof, String> {
        let raw = unb64(value.trim())?;
        match kind_of(&raw) {
            Some(k) if k == KIND => {}
            Some(k) => return Err(format!("wrong kind of proof: a {k} proof, and this route takes a {KIND} proof")),
            None => {
                return Err(format!(
                    "wrong kind of proof: one with no kind (a policy read proof), and this route takes a {KIND} proof"
                ));
            }
        }
        serde_json::from_slice(&raw).map_err(|e| format!("not a {KIND} proof: {e}"))
    }

    /// Check it names exactly `req` on the root `s` (the root now), with no query, is signed by one of `s`'s admins,
    /// and was signed at most [`SKEW_S`] before `now` and [`AHEAD_S`] after. Every refusal names the signer's kid.
    /// Replays are the caller's to refuse, after this passes.
    pub fn check(&self, req: &Request, s: &State, now: i64) -> Result<(), String> {
        let kid = &self.signer.kid;
        let refuse = |why: String| format!("{kid}'s proof: {why}");
        if self.kind != KIND {
            return Err(refuse(format!("it's a {} proof, not a {KIND} proof", self.kind)));
        }
        self.fields().map_err(refuse)?;
        if self.root != s.root {
            return Err(refuse(format!("it's for root {}, not {}", self.root, s.root)));
        }
        if self.plane != req.plane {
            return Err(refuse(format!("it's for control plane {}, not {}", self.plane, req.plane)));
        }
        if self.method != req.method || self.path != req.path {
            return Err(refuse(format!("it's for {} {}, not {} {}", self.method, self.path, req.method, req.path)));
        }
        if self.method != METHOD || self.path != SUBJECTS {
            return Err(refuse(format!("{} {} can't be read with a proof", self.method, self.path)));
        }
        if req.query.is_some() {
            return Err(refuse("a request read with a proof takes no query".into()));
        }
        if now.saturating_sub(self.at) > SKEW_S || self.at.saturating_sub(now) > AHEAD_S {
            return Err(refuse(format!(
                "it was signed at {}, not within {SKEW_S} seconds before now ({now}) or {AHEAD_S} after: check this \
                 device's clock",
                self.at
            )));
        }
        if !s.admins.contains(&self.signer) {
            return Err(refuse("its signer isn't one of the fleet key's admins now".into()));
        }
        self.signer.verifies(&bytes(self), &unb64(&self.sig).map_err(refuse)?).map_err(refuse)
    }
}

#[cfg(test)]
#[path = "key_log_read_tests.rs"]
mod tests;
