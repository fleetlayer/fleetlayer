//! Apple App Attest: Apple's nine steps from "Validating apps that connect to your server", offline (no receipt or
//! fraud-metric calls), with `clientDataHash` = SHA-256 of the link's bytes.

use ciborium::Value;

use crate::chain::Kind;

use super::der::{CONTEXT, OCTET_STRING, Reader, SEQUENCE};
use super::{Pins, Reason, Subject, Unconfirmed, no, path, sha256};

/// Apple's nonce extension in the credential certificate.
const OID_NONCE: &str = "1.2.840.113635.100.8.2";
const AAGUID_PRODUCTION: &[u8; 16] = b"appattest\0\0\0\0\0\0\0";
const AAGUID_DEVELOPMENT: &[u8; 16] = b"appattestdevelop";

/// An attestation object's authenticator data and its `x5c` certificates (credential first), its CBOR read exactly.
pub(super) fn object(object: &[u8]) -> Result<(Vec<u8>, Vec<Vec<u8>>), Unconfirmed> {
    let malformed = |m: &str| no(Reason::Malformed, m.to_string());
    let mut rest = object;
    let value: Value = ciborium::from_reader(&mut rest).map_err(|e| no(Reason::Malformed, format!("not CBOR: {e}")))?;
    if !rest.is_empty() {
        return Err(malformed("bytes after the attestation"));
    }
    let top = exact_map(&value, &["fmt", "attStmt", "authData"], &[])?;
    if top[0].as_text() != Some("apple-appattest") {
        return Err(malformed("the format isn't apple-appattest"));
    }
    let auth_data = top[2].as_bytes().ok_or_else(|| malformed("authData isn't bytes"))?.clone();
    let statement = exact_map(top[1], &["x5c"], &["receipt"])?;
    let x5c = statement[0].as_array().ok_or_else(|| malformed("x5c isn't an array"))?;
    let chain: Vec<Vec<u8>> = x5c
        .iter()
        .map(|c| c.as_bytes().cloned().ok_or_else(|| malformed("an x5c entry isn't bytes")))
        .collect::<Result<_, _>>()?;
    Ok((auth_data, chain))
}

pub(super) fn verify(object: &[u8], key_id: &[u8], subject: &Subject, pins: &Pins) -> Result<(), Unconfirmed> {
    let malformed = |m: &str| no(Reason::Malformed, m.to_string());
    let (auth_data, chain) = self::object(object)?;
    let auth_data = auth_data.as_slice();

    // 1. The certificates verify to Apple's App Attestation root.
    let certs = path::parse(&chain)?;
    let roots = pins.apple_roots.iter().map(|r| crate::unb64(r)).collect::<Result<Vec<_>, _>>();
    let roots = roots.map_err(|e| no(Reason::Root, format!("a pinned root isn't base64url: {e}")))?;
    path::check(&certs, &roots, false, subject)?;
    let credential = &certs[0];

    // 2–4. The nonce, SHA-256(authData ‖ clientDataHash), is the credential certificate's extension.
    let client_data_hash = sha256(&[subject.link_bytes]);
    let nonce = sha256(&[auth_data, &client_data_hash]);
    let mut found = credential.extensions().iter().filter(|e| e.oid.to_id_string() == OID_NONCE);
    let ext = match (found.next(), found.next()) {
        (Some(e), None) => e,
        _ => return Err(malformed("the credential certificate needs one nonce")),
    };
    if nonce_of(ext.value)? != nonce {
        return Err(no(Reason::Challenge, "the attestation isn't of this link's bytes"));
    }

    // 5. The key ID is the SHA-256 of the credential's public key.
    let public = credential.public_key().subject_public_key.data.as_ref();
    if key_id.len() != 32 || sha256(&[public]) != key_id {
        return Err(no(Reason::Key, "the key ID isn't the attested key's"));
    }

    // authData: rpIdHash (32) ‖ flags (1) ‖ signCount (4) ‖ aaguid (16) ‖ credentialIdLength (2) ‖ credentialId ‖ …
    if auth_data.len() < 55 {
        return Err(malformed("authData is too short"));
    }
    let rp_id_hash = &auth_data[..32];
    let sign_count = u32::from_be_bytes(auth_data[33..37].try_into().expect("4 bytes"));
    let aaguid = &auth_data[37..53];
    let id_len = usize::from(u16::from_be_bytes([auth_data[53], auth_data[54]]));
    let credential_id =
        auth_data.get(55..55 + id_len).ok_or_else(|| malformed("authData's credential ID is cut short"))?;

    // 6. The App ID's hash: our app, for this kind of device.
    let app = pins
        .apple_apps
        .iter()
        .filter(|a| a.kind == subject.kind && matches!(a.kind, Kind::Phone | Kind::Mac))
        .find(|a| sha256(&[a.app_id.as_bytes()]) == rp_id_hash);
    if app.is_none() {
        return Err(no(Reason::App, format!("not our {} app", subject.kind.name())));
    }
    // 7. A fresh key: the counter is 0.
    if sign_count != 0 {
        return Err(malformed("the counter isn't 0"));
    }
    // 8. Production, unless these pins allow development. Only an extra refusal: a development-signed Mac build has
    // been seen to report production, so the App ID pin above is what keeps other builds out.
    if aaguid == AAGUID_DEVELOPMENT {
        if !pins.apple_development {
            return Err(no(Reason::Development, "a development build"));
        }
    } else if aaguid != AAGUID_PRODUCTION {
        return Err(malformed("an unknown environment"));
    }
    // 9. The credential ID is the key ID.
    if credential_id != key_id {
        return Err(no(Reason::Key, "the credential ID isn't the key ID"));
    }
    Ok(())
}

/// A CBOR map with text keys: each of `required` once, each of `optional` at most once, and nothing else. The
/// values in `required`'s order.
fn exact_map<'a>(value: &'a Value, required: &[&str], optional: &[&str]) -> Result<Vec<&'a Value>, Unconfirmed> {
    let map = value.as_map().ok_or_else(|| no(Reason::Malformed, "not a CBOR map"))?;
    let mut seen: Vec<&str> = vec![];
    for (k, _) in map {
        let k = k.as_text().ok_or_else(|| no(Reason::Malformed, "a CBOR key that isn't text"))?;
        if !(required.contains(&k) || optional.contains(&k)) || seen.contains(&k) {
            return Err(no(Reason::Malformed, format!("an unknown or repeated key {k:?}")));
        }
        seen.push(k);
    }
    required
        .iter()
        .map(|name| {
            map.iter()
                .find(|(k, _)| k.as_text() == Some(name))
                .map(|(_, v)| v)
                .ok_or_else(|| no(Reason::Malformed, format!("no {name}")))
        })
        .collect()
}

/// The nonce extension: SEQUENCE { [1] EXPLICIT OCTET STRING (32) }.
pub(super) fn nonce_of(value: &[u8]) -> Result<[u8; 32], Unconfirmed> {
    let mut outer = Reader::new(value);
    let mut seq = Reader::new(outer.expect(SEQUENCE)?);
    outer.finish()?;
    let tagged = seq.any()?;
    seq.finish()?;
    if tagged.class != CONTEXT || tagged.tag != 1 || !tagged.constructed {
        return Err(no(Reason::Malformed, "the nonce isn't [1] EXPLICIT"));
    }
    let mut inner = Reader::new(tagged.value);
    let nonce = inner.expect(OCTET_STRING)?;
    inner.finish()?;
    nonce.try_into().map_err(|_| no(Reason::Malformed, "the nonce isn't 32 bytes"))
}
