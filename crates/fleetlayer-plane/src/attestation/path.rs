//! The certificate path, checked strictly: where hand-written verifiers go wrong, so every rule here has a vector.
//!
//! - The chain is leaf first, in order, at most [`MAX_CHAIN`] certificates with the root.
//! - At each step the certificate's issuer is the next one's subject, and its signature verifies under the next
//!   one's key, with SHA-256 or stronger (never SHA-1).
//! - Every certificate above the leaf is a CA (basicConstraints CA:true, its pathLenConstraint honoured) that may
//!   sign certificates (keyUsage with keyCertSign).
//! - No certificate has a critical extension other than basicConstraints, keyUsage and extendedKeyUsage.
//! - The path ends at a pinned root, matched by the SHA-256 of its SubjectPublicKeyInfo, never by name, and the pinned
//!   certificate stands in for the chain's copy (its validity counts, not a reissue's). A chain that ends below the
//!   root (Apple's `x5c`) is completed with the pinned root that signed its last certificate.
//! - Every certificate is valid at the link's time and, for the plane, at its own clock.
//! - No certificate is DER with bytes after it.

use x509_parser::certificate::X509Certificate;
use x509_parser::der_parser::oid::Oid;
use x509_parser::oid_registry::{
    OID_PKCS1_SHA256WITHRSA, OID_PKCS1_SHA384WITHRSA, OID_PKCS1_SHA512WITHRSA, OID_SIG_ECDSA_WITH_SHA256,
    OID_SIG_ECDSA_WITH_SHA384, OID_X509_EXT_BASIC_CONSTRAINTS, OID_X509_EXT_EXTENDED_KEY_USAGE, OID_X509_EXT_KEY_USAGE,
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

    // The anchor: the pinned root whose key ends the chain, in place of the chain's copy, or the pinned root that
    // signed the chain's last certificate.
    let mut path: Vec<&X509Certificate> = chain.iter().collect();
    if root_included {
        let top = chain.last().expect("checked non-empty");
        let at = pinned_hashes.iter().position(|h| *h == spki_hash(top));
        let root = &pinned[at.ok_or_else(|| no(Reason::Root, "the chain doesn't end at a pinned root"))?];
        if top.issuer().as_raw() != top.subject().as_raw() {
            return Err(path_error("the root isn't self-issued".into()));
        }
        signed_by(top, top).map_err(|e| path_error(format!("the root's own signature: {e}")))?;
        *path.last_mut().expect("checked non-empty") = root;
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
        // `i` CA certificates stand between this issuer and the leaf.
        match issuer.basic_constraints() {
            Ok(Some(bc)) if bc.value.ca && bc.value.path_len_constraint.is_none_or(|n| n as usize >= i) => {}
            _ => return Err(path_error(format!("certificate {} signs another but isn't a CA that may", i + 1))),
        }
        match issuer.key_usage() {
            Ok(Some(ku)) if ku.value.key_cert_sign() => {}
            _ => {
                return Err(path_error(format!("certificate {}'s key usage doesn't allow signing certificates", i + 1)));
            }
        }
    }
    for (i, cert) in path.iter().enumerate() {
        let known = [OID_X509_EXT_BASIC_CONSTRAINTS, OID_X509_EXT_KEY_USAGE, OID_X509_EXT_EXTENDED_KEY_USAGE];
        if cert.extensions().iter().any(|e| e.critical && !known.contains(&e.oid)) {
            return Err(path_error(format!("certificate {i} has a critical extension we don't know")));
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

/// The signature algorithms allowed: ECDSA and RSA PKCS#1 v1.5 with SHA-256 or stronger. Never SHA-1, never PSS.
fn allowed(alg: &Oid) -> bool {
    [
        OID_SIG_ECDSA_WITH_SHA256,
        OID_SIG_ECDSA_WITH_SHA384,
        OID_PKCS1_SHA256WITHRSA,
        OID_PKCS1_SHA384WITHRSA,
        OID_PKCS1_SHA512WITHRSA,
    ]
    .contains(alg)
}

/// Whether `cert`'s signature verifies under `issuer`'s key, with an algorithm we allow, named the same inside the
/// signed part as outside it.
fn signed_by(cert: &X509Certificate, issuer: &X509Certificate) -> Result<(), String> {
    let alg = &cert.signature_algorithm.algorithm;
    if !allowed(alg) {
        return Err(format!("signature algorithm {alg} isn't allowed"));
    }
    if cert.tbs_certificate.signature != cert.signature_algorithm {
        return Err("the signed part names another signature algorithm".into());
    }
    cert.verify_signature(Some(issuer.public_key())).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use x509_parser::oid_registry::{OID_PKCS1_RSASSAPSS, OID_PKCS1_SHA1WITHRSA, OID_SIG_DSA_WITH_SHA1};

    use super::*;

    #[test]
    fn sha1_and_pss_are_never_allowed() {
        assert!(!allowed(&OID_PKCS1_SHA1WITHRSA));
        assert!(!allowed(&OID_SIG_DSA_WITH_SHA1));
        assert!(!allowed(&OID_PKCS1_RSASSAPSS));
        assert!(allowed(&OID_SIG_ECDSA_WITH_SHA256));
    }
}
