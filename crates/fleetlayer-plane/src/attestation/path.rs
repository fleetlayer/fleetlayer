//! The certificate path, checked strictly: where hand-written verifiers go wrong, so every rule here has a vector.
//!
//! - The chain is leaf first, in order, at most [`MAX_CHAIN`] certificates with the root.
//! - At each step the certificate's issuer is the next one's subject, and its signature verifies under the next
//!   one's key, with SHA-256 or stronger (never SHA-1).
//! - Every certificate above the leaf is a CA (basicConstraints CA:true).
//! - The path ends at a pinned root, matched by the SHA-256 of its SubjectPublicKeyInfo, never by name. A chain that
//!   ends below the root (Apple's `x5c`) is completed with the pinned root that signed its last certificate.
//! - Every certificate is valid at the link's time and, for the plane, at its own clock.
//! - No certificate is DER with bytes after it.

use x509_parser::certificate::X509Certificate;
use x509_parser::oid_registry::{
    OID_PKCS1_SHA256WITHRSA, OID_PKCS1_SHA384WITHRSA, OID_PKCS1_SHA512WITHRSA, OID_SIG_ECDSA_WITH_SHA256,
    OID_SIG_ECDSA_WITH_SHA384,
};
use x509_parser::prelude::{ASN1Time, FromDer};

use super::{MAX_CHAIN, Reason, Subject, Unconfirmed, no, sha256};

/// Parses each certificate, refusing trailing bytes.
pub(super) fn parse(chain: &[Vec<u8>]) -> Result<Vec<X509Certificate<'_>>, Unconfirmed> {
    chain
        .iter()
        .enumerate()
        .map(|(i, der)| match X509Certificate::from_der(der) {
            Ok(([], cert)) => Ok(cert),
            Ok(_) => Err(no(Reason::Malformed, format!("certificate {i} has bytes after it"))),
            Err(e) => Err(no(Reason::Malformed, format!("certificate {i} isn't X.509: {e}"))),
        })
        .collect()
}

/// The SHA-256 of a certificate's SubjectPublicKeyInfo.
pub(super) fn spki_hash(cert: &X509Certificate) -> [u8; 32] {
    sha256(&[cert.public_key().raw])
}

/// Checks `chain` (leaf first) up to one of `roots` (DER). With `root_included`, the chain's last certificate must
/// be a pinned root itself (Android); otherwise a pinned root is found to sign the last one (Apple).
pub(super) fn check(
    chain: &[X509Certificate],
    roots: &[Vec<u8>],
    root_included: bool,
    subject: &Subject,
) -> Result<(), Unconfirmed> {
    let path_error = |m: String| no(Reason::Path, m);
    let pinned = parse(roots).map_err(|e| no(Reason::Root, format!("a pinned root doesn't parse: {e}")))?;
    let pinned_hashes: Vec<[u8; 32]> = pinned.iter().map(spki_hash).collect();

    let min = if root_included { 2 } else { 1 };
    if chain.len() < min || chain.len() + usize::from(!root_included) > MAX_CHAIN {
        return Err(path_error(format!("a certificate path holds 2 to {MAX_CHAIN} certificates")));
    }

    // The anchor: the chain's own last certificate when it's a pinned root, or the pinned root that signed it.
    let mut path: Vec<&X509Certificate> = chain.iter().collect();
    if root_included {
        let top = chain.last().expect("checked non-empty");
        if !pinned_hashes.contains(&spki_hash(top)) {
            return Err(no(Reason::Root, "the chain doesn't end at a pinned root"));
        }
        if top.issuer().as_raw() != top.subject().as_raw() {
            return Err(path_error("the root isn't self-issued".into()));
        }
        signed_by(top, top).map_err(|e| path_error(format!("the root's own signature: {e}")))?;
    } else {
        let last = chain.last().expect("checked non-empty");
        let root = pinned
            .iter()
            .find(|r| r.subject().as_raw() == last.issuer().as_raw() && signed_by(last, r).is_ok())
            .ok_or_else(|| no(Reason::Root, "no pinned root signed the chain"))?;
        path.push(root);
    }

    for (i, pair) in path.windows(2).enumerate() {
        let (cert, issuer) = (pair[0], pair[1]);
        if cert.issuer().as_raw() != issuer.subject().as_raw() {
            return Err(path_error(format!("certificate {i}'s issuer isn't the next one's subject")));
        }
        signed_by(cert, issuer).map_err(|e| path_error(format!("certificate {i}'s signature: {e}")))?;
        match issuer.basic_constraints() {
            Ok(Some(bc)) if bc.value.ca => {}
            _ => return Err(path_error(format!("certificate {} signs another but isn't a CA", i + 1))),
        }
    }

    let at = ASN1Time::from_timestamp(subject.at).map_err(|_| no(Reason::Malformed, "the link's time"))?;
    let now = match subject.now {
        Some(t) => Some(ASN1Time::from_timestamp(t).map_err(|_| no(Reason::Malformed, "the clock"))?),
        None => None,
    };
    for (i, cert) in path.iter().enumerate() {
        if !cert.validity().is_valid_at(at) {
            return Err(no(Reason::Expired, format!("certificate {i} isn't valid at the link's time")));
        }
        if let Some(now) = now
            && !cert.validity().is_valid_at(now)
        {
            return Err(no(Reason::Expired, format!("certificate {i} isn't valid now")));
        }
    }
    Ok(())
}

/// Whether `cert`'s signature verifies under `issuer`'s key, with an algorithm we allow.
fn signed_by(cert: &X509Certificate, issuer: &X509Certificate) -> Result<(), String> {
    let alg = &cert.signature_algorithm.algorithm;
    let allowed = [
        OID_SIG_ECDSA_WITH_SHA256,
        OID_SIG_ECDSA_WITH_SHA384,
        OID_PKCS1_SHA256WITHRSA,
        OID_PKCS1_SHA384WITHRSA,
        OID_PKCS1_SHA512WITHRSA,
    ];
    if !allowed.contains(alg) {
        return Err(format!("signature algorithm {alg} isn't allowed"));
    }
    cert.verify_signature(Some(issuer.public_key())).map_err(|e| e.to_string())
}
