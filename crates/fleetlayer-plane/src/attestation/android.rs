//! Android Key Attestation: the chain key's own certificate chain, checked as Google's verification guide says,
//! with Fleetlayer's stricter choices (design: "Android: Key Attestation").

use x509_parser::certificate::X509Certificate;

use super::der::{CONTEXT, NULL, OCTET_STRING, Reader, SEQUENCE, SET};
use super::{ANDROID_CHALLENGE_DOMAIN, Pins, Reason, Revocations, Subject, Unconfirmed, no, path, sha256};

/// The Key Attestation extension: a KeyDescription.
const OID_KEY_DESCRIPTION: &str = "1.3.6.1.4.1.11129.2.1.17";
/// KeyMint's first attestation version. Older Keymaster attestation isn't accepted.
pub const MIN_ATTESTATION_VERSION: i64 = 100;

const SECURITY_TRUSTED_ENVIRONMENT: i64 = 1;
const SECURITY_STRONGBOX: i64 = 2;
const PURPOSE_SIGN: i64 = 2;
const PURPOSE_VERIFY: i64 = 3;
const ALGORITHM_EC: i64 = 3;
const CURVE_P256: i64 = 1;
const ORIGIN_GENERATED: i64 = 0;
/// HardwareAuthenticatorType: a device credential (PIN, pattern, password) or a biometric.
const AUTH_PASSWORD: i64 = 1;
const AUTH_BIOMETRIC: i64 = 2;
const BOOT_VERIFIED: i64 = 0;

/// The challenge the app sets before the key exists: the SHA-256 of the domain line, then one line each for the
/// plane, the root and the owner (`person:p_…`), as `<name> <length>:<value>`, like every other signed field:
///
/// ```text
/// fleetlayer device attestation v1
/// plane 12:fp_testplane
/// root 11:rt_testroot
/// owner 12:person:p_lee
/// ```
pub fn android_challenge(plane: &str, root: &str, owner: &str) -> [u8; 32] {
    let mut out = format!("{ANDROID_CHALLENGE_DOMAIN}\n");
    crate::envelope::line(&mut out, "plane", plane);
    crate::envelope::line(&mut out, "root", root);
    crate::envelope::line(&mut out, "owner", owner);
    sha256(&[out.as_bytes()])
}

pub(super) fn verify(
    chain: &[Vec<u8>],
    subject: &Subject,
    pins: &Pins,
    revocations: &Revocations,
) -> Result<(), Unconfirmed> {
    let certs = path::parse(chain)?;
    let roots = pins.android_roots.iter().map(|r| crate::unb64(r)).collect::<Result<Vec<_>, _>>();
    let roots = roots.map_err(|e| no(Reason::Root, format!("a pinned root isn't base64url: {e}")))?;
    path::check(&certs, &roots, true, subject)?;

    for cert in &certs {
        if revocations.revoked(cert.raw_serial()) {
            return Err(no(Reason::Revoked, format!("certificate {} is revoked", cert.raw_serial_as_string())));
        }
    }

    // The KeyDescription is on the leaf, the certificate that certifies the link's key, and on no other.
    let leaf = &certs[0];
    if certs[1..].iter().any(|c| key_description(c).is_some()) {
        return Err(no(Reason::Path, "the attestation extension is on a certificate other than the leaf"));
    }
    let description = key_description(leaf).ok_or_else(|| no(Reason::Malformed, "the leaf has no attestation"))??;

    if leaf.public_key().subject_public_key.data.as_ref() != subject.device_key {
        return Err(no(Reason::Key, "the attested key isn't the link's device key"));
    }
    let kd = KeyDescription::parse(description)?;
    kd.check(subject, pins)
}

/// The leaf's KeyDescription, if it has the extension; an error if it has it more than once.
fn key_description<'a>(cert: &'a X509Certificate) -> Option<Result<&'a [u8], Unconfirmed>> {
    let mut found = cert.extensions().iter().filter(|e| e.oid.to_id_string() == OID_KEY_DESCRIPTION);
    let first = found.next()?;
    if found.next().is_some() {
        return Some(Err(no(Reason::Malformed, "the attestation extension appears twice")));
    }
    Some(Ok(first.value))
}

/// The fields of a KeyDescription the checks read.
#[derive(Debug, Default)]
pub(super) struct KeyDescription<'a> {
    attestation_version: i64,
    attestation_security: i64,
    keymint_security: i64,
    challenge: &'a [u8],
    hardware: Authorizations<'a>,
    software: Authorizations<'a>,
}

#[derive(Debug, Default)]
struct Authorizations<'a> {
    purpose: Option<Vec<i64>>,
    algorithm: Option<i64>,
    ec_curve: Option<i64>,
    no_auth_required: bool,
    user_auth_type: Option<i64>,
    auth_timeout: Option<i64>,
    origin: Option<i64>,
    root_of_trust: Option<RootOfTrust>,
    application_id: Option<&'a [u8]>,
}

#[derive(Debug, Clone, Copy)]
struct RootOfTrust {
    device_locked: bool,
    verified_boot_state: i64,
}

impl<'a> KeyDescription<'a> {
    /// KeyDescription ::= SEQUENCE { attestationVersion INTEGER, attestationSecurityLevel ENUMERATED,
    /// keyMintVersion INTEGER, keyMintSecurityLevel ENUMERATED, attestationChallenge OCTET STRING, uniqueId OCTET
    /// STRING, softwareEnforced AuthorizationList, hardwareEnforced AuthorizationList }
    pub(super) fn parse(bytes: &'a [u8]) -> Result<KeyDescription<'a>, Unconfirmed> {
        let mut outer = Reader::new(bytes);
        let mut r = Reader::new(outer.expect(SEQUENCE)?);
        outer.finish()?;
        let attestation_version = r.integer()?;
        let attestation_security = r.enumerated()?;
        let _keymint_version = r.integer()?;
        let keymint_security = r.enumerated()?;
        let challenge = r.expect(OCTET_STRING)?;
        let _unique_id = r.expect(OCTET_STRING)?;
        let software = Authorizations::parse(r.expect(SEQUENCE)?)?;
        let hardware = Authorizations::parse(r.expect(SEQUENCE)?)?;
        r.finish()?;
        Ok(KeyDescription {
            attestation_version,
            attestation_security,
            keymint_security,
            challenge,
            hardware,
            software,
        })
    }

    pub(super) fn check(&self, subject: &Subject, pins: &Pins) -> Result<(), Unconfirmed> {
        if self.attestation_version < MIN_ATTESTATION_VERSION {
            return Err(no(
                Reason::SecurityLevel,
                format!("attestation version {} is older than KeyMint", self.attestation_version),
            ));
        }
        let hardware = [SECURITY_TRUSTED_ENVIRONMENT, SECURITY_STRONGBOX];
        if !hardware.contains(&self.attestation_security) || !hardware.contains(&self.keymint_security) {
            return Err(no(Reason::SecurityLevel, "the key isn't in StrongBox or the TEE"));
        }
        if self.challenge.len() != 32 || self.challenge != android_challenge(subject.plane, subject.root, subject.owner)
        {
            return Err(no(Reason::Challenge, "the challenge isn't this plane's, root's and person's"));
        }

        let hw = &self.hardware;
        let bad = |m: &str| Err(no(Reason::Authorizations, m.to_string()));
        match &hw.purpose {
            Some(p) if p.contains(&PURPOSE_SIGN) && p.iter().all(|x| [PURPOSE_SIGN, PURPOSE_VERIFY].contains(x)) => {}
            _ => return bad("the key's purpose isn't signing"),
        }
        if hw.algorithm != Some(ALGORITHM_EC) || hw.ec_curve != Some(CURVE_P256) {
            return bad("the key isn't P-256");
        }
        if hw.origin != Some(ORIGIN_GENERATED) {
            return bad("the key wasn't generated in the hardware");
        }
        if hw.no_auth_required || self.software.no_auth_required {
            return bad("the key needs no authentication");
        }
        match hw.user_auth_type {
            Some(t) if t & (AUTH_PASSWORD | AUTH_BIOMETRIC) != 0 => {}
            _ => return bad("the key needs no biometric or device credential"),
        }
        if hw.auth_timeout.is_some_and(|t| t != 0) {
            return bad("the key stays usable after one authentication");
        }

        let rot = hw.root_of_trust.ok_or_else(|| no(Reason::Boot, "no root of trust"))?;
        if !rot.device_locked || rot.verified_boot_state != BOOT_VERIFIED {
            return Err(no(Reason::Boot, "the bootloader is unlocked or verified boot didn't pass"));
        }

        // Keystore, not KeyMint, knows the calling app, so the application ID is usually in the software list.
        let ids: Vec<&[u8]> = [hw.application_id, self.software.application_id].into_iter().flatten().collect();
        if ids.is_empty() {
            return Err(no(Reason::App, "no application ID"));
        }
        for id in ids {
            app_matches(id, pins)?;
        }
        Ok(())
    }
}

impl<'a> Authorizations<'a> {
    /// AuthorizationList ::= SEQUENCE of [n] EXPLICIT fields, in tag order; unknown tags are skipped.
    fn parse(bytes: &'a [u8]) -> Result<Authorizations<'a>, Unconfirmed> {
        let mut a = Authorizations::default();
        let mut r = Reader::new(bytes);
        let mut last_tag = 0;
        while !r.is_empty() {
            let field = r.any()?;
            if field.class != CONTEXT || !field.constructed {
                return Err(no(Reason::Malformed, "an authorization that isn't [n] EXPLICIT"));
            }
            if field.tag <= last_tag {
                return Err(no(Reason::Malformed, "authorizations out of order or repeated"));
            }
            last_tag = field.tag;
            let mut v = Reader::new(field.value);
            match field.tag {
                1 => {
                    let mut set = Reader::new(v.expect(SET)?);
                    let mut purposes = vec![];
                    while !set.is_empty() {
                        purposes.push(set.integer()?);
                    }
                    a.purpose = Some(purposes);
                }
                2 => a.algorithm = Some(v.integer()?),
                10 => a.ec_curve = Some(v.integer()?),
                503 => {
                    v.expect(NULL)?;
                    a.no_auth_required = true;
                }
                504 => a.user_auth_type = Some(v.integer()?),
                505 => a.auth_timeout = Some(v.integer()?),
                702 => a.origin = Some(v.integer()?),
                704 => {
                    let mut s = Reader::new(v.expect(SEQUENCE)?);
                    let _verified_boot_key = s.expect(OCTET_STRING)?;
                    let device_locked = s.boolean()?;
                    let verified_boot_state = s.enumerated()?;
                    // verifiedBootHash follows from version 3; read past whatever's left.
                    a.root_of_trust = Some(RootOfTrust { device_locked, verified_boot_state });
                    continue;
                }
                709 => a.application_id = Some(v.expect(OCTET_STRING)?),
                _ => continue,
            }
            v.finish()?;
        }
        Ok(a)
    }
}

/// AttestationApplicationId ::= SEQUENCE { packageInfos SET OF SEQUENCE { packageName OCTET STRING, version INTEGER
/// }, signatureDigests SET OF OCTET STRING }. Exactly one package (a shared user ID names several), ours, and every
/// signing digest one we pinned for it.
pub(super) fn app_matches(id: &[u8], pins: &Pins) -> Result<(), Unconfirmed> {
    let mut outer = Reader::new(id);
    let mut r = Reader::new(outer.expect(SEQUENCE)?);
    outer.finish()?;
    let mut packages = Reader::new(r.expect(SET)?);
    let mut info = Reader::new(packages.expect(SEQUENCE)?);
    if !packages.is_empty() {
        return Err(no(Reason::App, "the key's app shares its user ID with other packages"));
    }
    let name = info.expect(OCTET_STRING)?;
    let _version = info.integer()?;
    info.finish()?;
    let mut digests = Reader::new(r.expect(SET)?);
    r.finish()?;
    let mut seen = vec![];
    while !digests.is_empty() {
        let d = digests.expect(OCTET_STRING)?;
        seen.push(d.iter().map(|b| format!("{b:02x}")).collect::<String>());
    }

    let app = pins
        .android_apps
        .iter()
        .find(|a| a.package.as_bytes() == name)
        .ok_or_else(|| no(Reason::App, format!("{} isn't our app", String::from_utf8_lossy(name))))?;
    if seen.is_empty() || !seen.iter().all(|d| app.digests.iter().any(|p| p.eq_ignore_ascii_case(d))) {
        return Err(no(Reason::App, "the app isn't signed with our certificate"));
    }
    Ok(())
}
