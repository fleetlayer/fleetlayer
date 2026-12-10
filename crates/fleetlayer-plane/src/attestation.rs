//! Confirmed phones and Macs (sc-11235): the platform attestation a device's `add` or `rotate` link carries beside
//! its signatures, and the checks that decide whether it confirms the device.
//!
//! A device's kind is a claim in the link its chain signs. An attestation proves it for phones and Macs:
//!
//! - **Android** (Key Attestation) certifies the chain key itself: generated in StrongBox or the TEE, usable only
//!   after the person authenticates, on a locked phone with verified boot, by our app. Its challenge binds it to the
//!   plane, the root and the person ([`android_challenge`]).
//! - **Apple** (App Attest) certifies a genuine build of our app on a genuine device, which attests the link's own
//!   bytes (`clientDataHash` = SHA-256 of them). That the chain key is the app's own Secure Enclave key, with Face ID
//!   per use, rests on the app refusing to attest a link naming any other key: no verifier can see it.
//!
//! Being confirmed is only ever computed, by the plane and by every device replaying a chain, never signed or taken
//! from the plane's word. A link without an attestation, or with one that doesn't verify, is still a valid link: its
//! device is only unconfirmed. Nothing here makes anything valid that wasn't.
//!
//! The certificate paths are checked strictly ([`path`]): a fixed order, at most [`MAX_CHAIN`] certificates, issuer
//! and signature at each step, CA certificates above the leaf, and the root matched by its key's SHA-256 against the
//! pinned set. Design: `Fleetlayer/design/device-attestation.md` in the team vault.

mod android;
mod apple;
mod der;
mod path;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::chain::{Kind, Link, Op, Owner, State};

pub use android::android_challenge;

/// Android's challenge domain, the first line of the bytes it hashes ([`android_challenge`]).
pub const ANDROID_CHALLENGE_DOMAIN: &str = "fleetlayer device attestation v1";
/// How old a revocation list may be before it counts for nothing: a device's rule. The plane may use a shorter one.
pub const MAX_REVOCATION_AGE: i64 = 7 * 24 * 3600;
/// How far a list's fetch time may be ahead of the checker's clock.
pub const CLOCK_SKEW: i64 = 300;
/// The most certificates a path may hold, the root included.
pub const MAX_CHAIN: usize = 6;
/// The largest attestation accepted, in bytes of each base64url field decoded.
pub const MAX_BYTES: usize = 32 * 1024;

/// What a link carries beside its signatures. Byte fields are base64url without padding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "format", deny_unknown_fields)]
pub enum Attestation {
    /// Apple App Attest: the attestation object (CBOR) and the App Attest key's ID (SHA-256 of its public key).
    #[serde(rename = "apple-app-attest")]
    AppleAppAttest {
        object: String,
        #[serde(rename = "keyId")]
        key_id: String,
    },
    /// Android Key Attestation: the chain key's certificate chain, leaf first, root last.
    #[serde(rename = "android-key")]
    AndroidKey { chain: Vec<String> },
}

/// What an attestation is checked against: the link it rides beside.
#[derive(Debug, Clone, Copy)]
pub struct Subject<'a> {
    /// The kind the link claims.
    pub kind: Kind,
    /// The device key the link brings in: an uncompressed P-256 point (65 bytes, starting 0x04).
    pub device_key: &'a [u8],
    /// The link's signed bytes ([`crate::chain::Draft::bytes`]).
    pub link_bytes: &'a [u8],
    /// The plane, root and person the chain belongs to (`person:p_…`).
    pub plane: &'a str,
    pub root: &'a str,
    pub owner: &'a str,
    /// The link's own time, at which every certificate must be valid.
    pub at: i64,
    /// The checker's clock, when it's the plane taking the link: every certificate must be valid then too, so a
    /// backdated `at` can't get an expired certificate accepted. `None` when a device replays a chain.
    pub now: Option<i64>,
    /// The checker's clock for the revocation list's age, always set (the plane's or the device's).
    pub clock: i64,
}

/// One Apple app that may attest: its App ID (`<team ID>.<bundle ID>`) and which kind of device it runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppleApp {
    pub kind: Kind,
    #[serde(rename = "appId")]
    pub app_id: String,
}

/// One Android app that may attest: its package and the SHA-256 digests of its signing certificates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AndroidApp {
    pub package: String,
    /// Lowercase hex.
    pub digests: Vec<String>,
}

/// What's trusted: the roots, the apps, and whether App Attest's development environment counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pins {
    /// Apple App Attestation roots, as DER (base64url).
    #[serde(rename = "appleRoots")]
    pub apple_roots: Vec<String>,
    #[serde(rename = "appleApps")]
    pub apple_apps: Vec<AppleApp>,
    /// Accept the development environment's `appattestdevelop`. Only ever in a test's own pins.
    #[serde(rename = "appleDevelopment", default)]
    pub apple_development: bool,
    /// Android hardware attestation roots, as DER (base64url).
    #[serde(rename = "androidRoots")]
    pub android_roots: Vec<String>,
    #[serde(rename = "androidApps")]
    pub android_apps: Vec<AndroidApp>,
}

const APPLE_ROOT: &str = include_str!("attestation/roots/apple-app-attestation-root.pem");
const GOOGLE_ROOT_RSA: &str = include_str!("attestation/roots/google-hardware-attestation-root-rsa.pem");
const GOOGLE_ROOT_EC: &str = include_str!("attestation/roots/google-key-attestation-ca1.pem");

impl Pins {
    /// Production: Apple's App Attestation Root CA and Google's two hardware attestation roots. The apps are
    /// pinned when they first attest (sc-11243); until then no device is confirmed.
    pub fn production() -> Pins {
        let der = |pem: &str| crate::b64(&pem_der(pem).expect("a pinned root is PEM"));
        Pins {
            apple_roots: vec![der(APPLE_ROOT)],
            apple_apps: vec![],
            apple_development: false,
            android_roots: vec![der(GOOGLE_ROOT_RSA), der(GOOGLE_ROOT_EC)],
            android_apps: vec![],
        }
    }
}

/// One certificate's PEM body as DER.
fn pem_der(pem: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD.decode(body.trim()).map_err(|e| e.to_string())
}

/// Google's attestation status list (`https://android.googleapis.com/attestation/status`) as fetched at a time: the
/// serials, in lowercase hex without leading zeros, of the certificates it lists. Any status counts as revoked
/// (REVOKED, SUSPENDED or one Google adds later). An empty list, or one older than its maximum age
/// ([`MAX_REVOCATION_AGE`] unless [`Revocations::max_age`] sets a shorter one) at the checker's clock, confirms nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revocations {
    serials: BTreeSet<String>,
    fetched_at: i64,
    max_age: i64,
}

/// Why a fetched list doesn't replace the one kept ([`Revocations::replaces`]): a fetch that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// It lists nothing.
    Empty,
    /// It doesn't say when it was published (no Last-Modified), so whether it's older than the kept one can't be
    /// told. The response's Date doesn't count: it's when the answer was sent, so it always looks newer.
    Undated,
    /// It says it was published after the checker's clock (past [`CLOCK_SKEW`]): kept, it would refuse every real
    /// list after it as older.
    Future { published: i64 },
    /// It was published before the kept one (by Last-Modified, or Date): a stale cache or a wrong mirror, which would
    /// bring revoked keys back.
    Older { published: i64, kept: i64 },
    /// It holds fewer than half the kept list's entries: far more likely cut short or wrong than real.
    Shrunk { entries: usize, kept: usize },
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Empty => write!(f, "the list was empty"),
            Refused::Undated => write!(f, "the list didn't say when it was published (no Last-Modified)"),
            Refused::Future { published } => {
                write!(f, "the list says it was published at {}, ahead of now", shown(*published))
            }
            Refused::Older { published, kept } => {
                write!(f, "the list was published at {}, before the kept one ({})", shown(*published), shown(*kept))
            }
            Refused::Shrunk { entries, kept } => write!(f, "the list had {entries} entries against {kept}"),
        }
    }
}

/// A time as the messages show it, in UTC.
fn shown(t: i64) -> String {
    x509_parser::prelude::ASN1Time::from_timestamp(t).map_or_else(|_| t.to_string(), |a| a.to_string())
}

impl Revocations {
    /// From Google's JSON, `{"entries": {"<serial>": {"status": "REVOKED", …}}}`, fetched at `fetched_at`.
    pub fn from_json(json: &str, fetched_at: i64) -> Result<Revocations, String> {
        #[derive(Deserialize)]
        struct List {
            entries: std::collections::BTreeMap<String, serde_json::Value>,
        }
        let list: List = serde_json::from_str(json).map_err(|e| format!("not a status list: {e}"))?;
        Ok(Revocations {
            serials: list.entries.into_keys().map(|s| normal_serial(&s)).collect(),
            fetched_at,
            max_age: MAX_REVOCATION_AGE,
        })
    }

    /// From Google's JSON as fetched, read strictly: only `entries`, each keyed by a serial in hex and holding a
    /// `status` string. What a fetcher takes; [`Revocations::from_json`] reads a list already taken.
    pub fn from_google(json: &str, fetched_at: i64) -> Result<Revocations, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct List {
            entries: std::collections::BTreeMap<String, Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            #[expect(dead_code, reason = "read only to require it: any status counts as revoked")]
            status: String,
        }
        let list: List = serde_json::from_str(json).map_err(|e| format!("not Google's status list: {e}"))?;
        if let Some(bad) = list.entries.keys().find(|k| k.is_empty() || !k.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(format!("not Google's status list: {bad:?} isn't a serial in hex"));
        }
        Ok(Revocations {
            serials: list.entries.into_keys().map(|s| normal_serial(&s)).collect(),
            fetched_at,
            max_age: MAX_REVOCATION_AGE,
        })
    }

    /// The same list, counting for nothing once older than `secs` (never longer than [`MAX_REVOCATION_AGE`]): the
    /// plane, which is the gate, holds its list to a shorter age than devices do.
    pub fn max_age(mut self, secs: i64) -> Revocations {
        self.max_age = secs.min(MAX_REVOCATION_AGE);
        self
    }

    pub fn fetched_at(&self) -> i64 {
        self.fetched_at
    }

    pub fn len(&self) -> usize {
        self.serials.len()
    }

    pub fn is_empty(&self) -> bool {
        self.serials.is_empty()
    }

    /// Whether this list, published at `published` (its Last-Modified), may replace `kept`, published at
    /// `kept_published`, at `clock`: never empty, never undated or dated ahead of the clock, never published before
    /// the kept one, never less than half its size. On success, the serials that left the list (keys Google
    /// un-revoked, which it rarely does: worth a line in an audit log).
    pub fn replaces(
        &self,
        published: Option<i64>,
        kept: Option<(&Revocations, i64)>,
        clock: i64,
    ) -> Result<Vec<String>, Refused> {
        if self.serials.is_empty() {
            return Err(Refused::Empty);
        }
        let published = published.ok_or(Refused::Undated)?;
        if published > clock + CLOCK_SKEW {
            return Err(Refused::Future { published });
        }
        let Some((kept, kept_published)) = kept else { return Ok(vec![]) };
        if published < kept_published {
            return Err(Refused::Older { published, kept: kept_published });
        }
        if self.serials.len() * 2 < kept.serials.len() {
            return Err(Refused::Shrunk { entries: self.serials.len(), kept: kept.serials.len() });
        }
        Ok(kept.serials.difference(&self.serials).cloned().collect())
    }

    /// Whether this list may be used at `clock`: not empty, not older than its maximum age, not from the future.
    fn current(&self, clock: i64) -> Result<(), Unconfirmed> {
        if self.serials.is_empty() {
            return Err(no(Reason::Revoked, "Android confirmations paused: the revocation list is empty"));
        }
        if clock - self.fetched_at > self.max_age || self.fetched_at > clock + CLOCK_SKEW {
            return Err(no(
                Reason::Revoked,
                format!(
                    "Android confirmations paused: Google's revocation list hasn't been fetched since {}",
                    shown(self.fetched_at)
                ),
            ));
        }
        Ok(())
    }

    fn revoked(&self, serial: &[u8]) -> bool {
        let hex: String = serial.iter().map(|b| format!("{b:02x}")).collect();
        self.serials.contains(&normal_serial(&hex))
    }
}

fn normal_serial(s: &str) -> String {
    let t = s.trim().to_ascii_lowercase();
    let t = t.trim_start_matches('0');
    if t.is_empty() { "0".into() } else { t.into() }
}

/// Why a device isn't confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// The link carries no attestation.
    Missing,
    /// This kind is never confirmed (command lines, browsers), or the format doesn't fit the kind.
    Kind,
    /// Not well formed: base64, DER, CBOR or a field.
    Malformed,
    /// The certificate path: order, length, issuer, signature or CA constraints.
    Path,
    /// The path doesn't end at a pinned root.
    Root,
    /// A certificate isn't valid at the link's time or the checker's clock.
    Expired,
    /// A certificate's serial is on the revocation list, or no list was given for Android.
    Revoked,
    /// The challenge (Android) or nonce (Apple) doesn't match.
    Challenge,
    /// The attested key isn't the link's device key (Android), or the key ID doesn't match (Apple).
    Key,
    /// Software-only keys, or KeyMint older than version 100.
    SecurityLevel,
    /// The key's authorizations: purpose, algorithm, curve, origin, or no authentication per use.
    Authorizations,
    /// Not our app: package and signing digests, or App ID.
    App,
    /// The bootloader is unlocked or verified boot didn't pass.
    Boot,
    /// App Attest's development environment, under pins that don't allow it.
    Development,
}

/// A device that isn't confirmed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unconfirmed {
    pub reason: Reason,
    pub message: String,
}

impl std::fmt::Display for Unconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

pub(crate) fn no(reason: Reason, message: impl Into<String>) -> Unconfirmed {
    Unconfirmed { reason, message: message.into() }
}

/// Whether `attestation` confirms the device `subject` brings in. Android needs the revocation list: without one,
/// nothing Android is confirmed.
pub fn confirm(
    attestation: Option<&Attestation>,
    subject: &Subject,
    pins: &Pins,
    revocations: Option<&Revocations>,
) -> Result<(), Unconfirmed> {
    let attestation = attestation.ok_or_else(|| no(Reason::Missing, "added without proof it's a phone or Mac"))?;
    if subject.device_key.len() != 65 || subject.device_key[0] != 4 {
        return Err(no(Reason::Kind, "only a P-256 device key can be confirmed"));
    }
    match (attestation, subject.kind) {
        (Attestation::AndroidKey { chain }, Kind::Phone) => {
            let revocations = revocations.ok_or_else(|| {
                no(Reason::Revoked, "Android confirmations paused: Google's revocation list hasn't been fetched yet")
            })?;
            revocations.current(subject.clock)?;
            let chain = decode_all(chain)?;
            android::verify(&chain, subject, pins, revocations)
        }
        (Attestation::AppleAppAttest { object, key_id }, Kind::Phone | Kind::Mac) => {
            apple::verify(&decode(object)?, &decode(key_id)?, subject, pins)
        }
        (_, Kind::Cli | Kind::Browser) => Err(no(Reason::Kind, "command lines and browsers are never confirmed")),
        (_, kind) => Err(no(Reason::Kind, format!("that attestation doesn't fit a {}", kind.name()))),
    }
}

/// Whether a live device on a chain is confirmed, and why not when it isn't.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    /// The device's signing key ID.
    pub kid: String,
    pub confirmed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// Whether each live device on a chain is confirmed, in the order of `state.devices`: by the attestation beside the
/// link that added it or rotated it in, checked at that link's own time. `links` are the links `state` was replayed
/// from. What a device shows and what the plane's gate checks, each with its own pins and its newest revocation list
/// at its own `clock`, so the answer is a function of the chain, the root and that list.
pub fn of_chain(
    links: &[Link],
    state: &State,
    pins: &Pins,
    revocations: Option<&Revocations>,
    clock: i64,
) -> Vec<Confirmation> {
    state
        .devices
        .iter()
        .map(|live| {
            let r = live_device(links, state, live, pins, revocations, clock);
            Confirmation {
                kid: live.device.key.kid.clone(),
                confirmed: r.is_ok(),
                reason: r.as_ref().err().map(|e| e.reason),
                why: r.err().map(|e| e.message),
            }
        })
        .collect()
}

fn live_device(
    links: &[Link],
    state: &State,
    live: &crate::chain::Live,
    pins: &Pins,
    revocations: Option<&Revocations>,
    clock: i64,
) -> Result<(), Unconfirmed> {
    let kind = live.device.kind;
    if !matches!(kind, Kind::Phone | Kind::Mac) {
        return Err(no(Reason::Kind, format!("a {} is never confirmed: only phones and Macs are", kind.name())));
    }
    let Owner::Person { id } = &state.owner else {
        return Err(no(Reason::Kind, "only a person's devices are confirmed"));
    };
    // The link at the device's sequence number, which must be the one that brought this very device in.
    let link = usize::try_from(live.seq)
        .ok()
        .and_then(|seq| seq.checked_sub(1))
        .and_then(|i| links.get(i))
        .filter(|l| l.link.seq == live.seq && l.link.chain.as_deref().is_none_or(|c| c == state.chain))
        .ok_or_else(|| no(Reason::Malformed, "the link that added the device isn't among the links given"))?;
    match &link.link.op {
        Op::Add { device } | Op::Rotate { device, .. } if *device == live.device => {}
        _ => return Err(no(Reason::Malformed, "the link at the device's place didn't bring it in")),
    }
    let key = live.device.key.public().map_err(|e| no(Reason::Kind, e))?;
    let bytes = link.link.bytes();
    let owner = format!("person:{id}");
    let subject = Subject {
        kind,
        device_key: &key,
        link_bytes: &bytes,
        plane: &state.plane,
        root: &state.root,
        owner: &owner,
        at: link.link.at,
        now: None,
        clock,
    };
    confirm(link.attestation.as_ref(), &subject, pins, revocations)
}

/// Whether every certificate an attestation carries is valid at `t`: what a plane checks against its own clock when
/// it takes a link, since the link's `at` is the signer's to choose (a backdated one could otherwise get an expired
/// certificate counted). The pinned roots, which stand in for the chains' copies, are checked by [`confirm`] at the
/// link's time, and outlive any link: replacing one is a release.
pub fn current_at(attestation: &Attestation, t: i64) -> Result<(), Unconfirmed> {
    let chain = match attestation {
        Attestation::AndroidKey { chain } => decode_all(chain)?,
        Attestation::AppleAppAttest { object, .. } => apple::object(&decode(object)?)?.1,
    };
    if chain.is_empty() || chain.len() > MAX_CHAIN {
        return Err(no(Reason::Path, format!("a certificate chain holds at most {MAX_CHAIN} certificates")));
    }
    let at = x509_parser::prelude::ASN1Time::from_timestamp(t).map_err(|_| no(Reason::Malformed, "the clock"))?;
    for (i, cert) in path::parse(&chain)?.iter().enumerate() {
        if !cert.validity().is_valid_at(at) {
            return Err(no(Reason::Expired, format!("certificate {i} isn't valid at the control plane's clock")));
        }
    }
    Ok(())
}

fn decode(s: &str) -> Result<Vec<u8>, Unconfirmed> {
    if s.len() > MAX_BYTES * 4 / 3 + 4 {
        return Err(no(Reason::Malformed, "the attestation is too large"));
    }
    crate::unb64(s).map_err(|e| no(Reason::Malformed, e))
}

fn decode_all(chain: &[String]) -> Result<Vec<Vec<u8>>, Unconfirmed> {
    if chain.is_empty() || chain.len() > MAX_CHAIN {
        return Err(no(Reason::Path, format!("a certificate chain holds at most {MAX_CHAIN} certificates")));
    }
    chain.iter().map(|c| decode(c)).collect()
}

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

/// The parsers on any bytes, for the fuzz targets (`crates/fleetlayer-plane/fuzz`, `scripts/on-dev fuzz`). Each
/// runs every check it can reach and must never panic; none can confirm anything, since nothing here is pinned. Built
/// only under cargo-fuzz (`cfg(fuzzing)`), never into what ships.
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzz {
    use super::*;

    const KEY: [u8; 65] = {
        let mut k = [0u8; 65];
        k[0] = 4;
        k
    };

    fn subject(kind: Kind) -> Subject<'static> {
        Subject {
            kind,
            device_key: &KEY,
            link_bytes: b"link",
            plane: "fp_fuzz",
            root: "rt_fuzz",
            owner: "person:p_fuzz",
            at: 1_796_774_400,
            now: Some(1_796_774_400),
            clock: 1_796_774_400,
        }
    }

    /// A KeyDescription, then its checks, and an AttestationApplicationId.
    pub fn key_description(bytes: &[u8]) {
        let pins =
            Pins { android_apps: vec![AndroidApp { package: "a".into(), digests: vec![] }], ..Pins::production() };
        if let Ok(kd) = android::KeyDescription::parse(bytes) {
            assert!(kd.check(&subject(Kind::Phone), &pins).is_err());
        }
        assert!(android::app_matches(bytes, &pins).is_err());
        let _ = apple::nonce_of(bytes);
    }

    /// An App Attest object.
    pub fn apple_object(bytes: &[u8]) {
        let a = Attestation::AppleAppAttest { object: crate::b64(bytes), key_id: crate::b64(&[0; 32]) };
        assert!(confirm(Some(&a), &subject(Kind::Phone), &Pins::production(), None).is_err());
    }

    /// A certificate chain: the bytes cut into certificates at each 0xff 0x00 0xff.
    pub fn android_chain(bytes: &[u8]) {
        let mut chain = vec![];
        let mut rest = bytes;
        while let Some(i) = rest.windows(3).position(|w| w == [0xff, 0x00, 0xff]) {
            chain.push(crate::b64(&rest[..i]));
            rest = &rest[i + 3..];
        }
        chain.push(crate::b64(rest));
        let a = Attestation::AndroidKey { chain };
        let list = Revocations::from_json(r#"{"entries": {"1": {"status": "REVOKED"}}}"#, 1_796_774_400);
        let list = list.expect("a status list");
        assert!(confirm(Some(&a), &subject(Kind::Phone), &Pins::production(), Some(&list)).is_err());
    }
}

#[cfg(test)]
#[path = "attestation_tests.rs"]
mod tests;
