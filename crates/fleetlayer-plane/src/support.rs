//! Support access windows (`docs/cells.md`, "Support access windows"): what a hosted plane's support staff sign, and
//! the window the plane answers with. Shared by the plane that checks them, the cell provisioner that relays them and
//! the staff's own `fleetlayer support` command that makes them.
//!
//! - **A certificate** says a staff member's Ed25519 key is theirs until `not_after` (at most [`CERT_LIFE_SECS`]). The
//!   support CA signs it; a plane accepts only a CA an owner's device has approved, never one its settings name alone.
//! - **An ask** for a window, a **close** and **each read** in an open window are signed by that staff key, each under
//!   its own domain, and carry the plane's ID and a nonce, so nothing signed for one plane, window or purpose counts
//!   for another. The staff key signs nothing else.
//!
//! Every signature is [`crate::Signed`]: a domain string, a zero byte, then the canonical JSON of the payload.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Key, Signed};

pub const DOMAIN_CERT: &str = "fleetlayer-support-cert/1";
pub const DOMAIN_ASK: &str = "fleetlayer-support-ask/1";
pub const DOMAIN_CLOSE: &str = "fleetlayer-support-close/1";
pub const DOMAIN_READ: &str = "fleetlayer-support-read/1";

/// The longest a certificate may last: offboarding is not renewing it, so it can't outlive a person's job by more.
pub const CERT_LIFE_SECS: i64 = 30 * 24 * 3600;
/// The longest window, whatever an ask says.
pub const MAX_MINUTES: i64 = 60;
/// How far a signed ask, close or read may be from the plane's clock.
pub const SKEW_SECS: i64 = 60;
pub const MAX_TICKET: usize = 100;
pub const MAX_REASON: usize = 500;
pub const MAX_STAFF_NAME: usize = 100;

/// A staff member's certificate, as the CA signs it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cert {
    /// The staff member's ID in the support service (a UUID): never an email address.
    pub staff: String,
    /// What an owner is shown: "Sam Lee".
    pub staff_name: String,
    /// An AI agent working for the staff member, under its own key: the owner's prompt says so.
    pub agent: bool,
    /// The staff key, Ed25519, base64url.
    pub key: String,
    pub issued_at: i64,
    pub not_after: i64,
}

/// An ask for a window, as the staff key signs it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub plane_id: String,
    pub cell: String,
    pub nonce: String,
    pub ticket: String,
    pub reason: String,
    pub minutes: i64,
    pub at: i64,
}

/// Closing a window early, as the staff key signs it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Close {
    pub plane_id: String,
    pub window: String,
    pub nonce: String,
    pub at: i64,
}

/// One read in an open window, as the staff key signs it: the request's method, path (with its query) and a hash of
/// its body, so a signature is good for that one request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    pub plane_id: String,
    pub window: String,
    pub nonce: String,
    pub at: i64,
    pub method: String,
    pub path: String,
    pub body_sha256: String,
}

/// What the support service relays to ask for a window: the staff member's certificate and their signed ask.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asking {
    pub certificate: Signed,
    pub ask: Signed,
}

/// What's relayed to close a window: the signed close, or nothing (an unsigned close, which the plane records as such).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Closing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close: Option<Signed>,
}

/// Who decides a waiting window ([`Window::decides`]), in fixed words: staff see it, so it never names an owner.
pub const DECIDES: &str = "an owner of the plane, in the Fleetlayer app on their phone";
/// The same, when no owner has an approver device yet: the window can't open until one is added.
pub const NOBODY_DECIDES: &str = "nobody who decides it has a device that can approve yet";

/// A window's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for an owner's device.
    Waiting,
    Open,
    Denied,
    /// Never decided, or open until its end.
    Expired,
    /// Closed before its end.
    Closed,
}

/// Who closed a window before its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosedBy {
    Owner,
    Staff,
    /// Through the provisioner without a staff signature.
    Unsigned,
}

/// A window, as the plane and the provisioner answer it. Times are RFC 3339.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub id: String,
    pub state: State,
    /// Who decides it and where, while it waits.
    pub decides: Option<String>,
    pub staff: String,
    pub staff_name: String,
    pub agent: bool,
    /// The staff key's full fingerprint ([`fingerprint`]), as the owner's device shows it.
    pub key_fingerprint: String,
    pub ticket: String,
    pub reason: String,
    pub minutes: i64,
    pub asked_at: String,
    /// When an owner approved or denied it.
    pub decided_at: Option<String>,
    pub opened_at: Option<String>,
    pub ends_at: Option<String>,
    pub closed_at: Option<String>,
    pub closed_by: Option<ClosedBy>,
}

/// A key's full fingerprint: `SHA256:` and the hex of the key's SHA-256, grouped in fours for reading aloud.
pub fn fingerprint(public: &[u8; 32]) -> String {
    let hex: String = Sha256::digest(public).iter().map(|b| format!("{b:02x}")).collect();
    let groups: Vec<&str> = hex.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect();
    format!("SHA256:{}", groups.join(" "))
}

/// A key fingerprint written any way people write one (`SHA256:` and 64 hex digits, in groups or not, either case), in
/// the one form [`fingerprint`] makes, or `None` when it isn't one: revocations compare in this form.
pub fn normal_fingerprint(s: &str) -> Option<String> {
    let hex: String = s.trim().strip_prefix("SHA256:")?.chars().filter(|c| !c.is_whitespace()).collect();
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    let groups: Vec<&str> = hex.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect();
    Some(format!("SHA256:{}", groups.join(" ")))
}

/// The hex SHA-256 of a request body, for [`Read::body_sha256`].
pub fn body_sha256(body: &[u8]) -> String {
    Sha256::digest(body).iter().map(|b| format!("{b:02x}")).collect()
}

/// A fresh nonce: 16 random bytes, base64url.
pub fn nonce() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("making a nonce: {e}"))?;
    Ok(crate::b64(&b))
}

fn text_ok(s: &str) -> bool {
    !s.chars().any(char::is_control)
}

fn payload<T: for<'de> Deserialize<'de>>(s: &Signed) -> Result<T, String> {
    serde_json::from_value(s.payload.clone()).map_err(|e| format!("not what was expected: {e}"))
}

fn to_value<T: Serialize>(t: &T) -> Value {
    serde_json::to_value(t).unwrap_or(Value::Null)
}

/// Sign a certificate with the CA's key.
pub fn certify(ca: &Key, cert: &Cert) -> Signed {
    ca.sign(DOMAIN_CERT, &to_value(cert))
}

/// Check a certificate against the CA the plane trusts, at `now` (Unix seconds): the CA's signature, the dates, a
/// lifetime of at most [`CERT_LIFE_SECS`], the staff ID and name, and a staff key that is a sound Ed25519 key.
pub fn check_cert(signed: &Signed, ca: &[u8; 32], now: i64) -> Result<(Cert, [u8; 32]), String> {
    crate::verify(DOMAIN_CERT, signed, ca).map_err(|e| format!("the certificate: {e}"))?;
    let c: Cert = payload(signed)?;
    if c.not_after <= now {
        return Err("the certificate has run out".into());
    }
    if c.issued_at > now + SKEW_SECS || c.not_after - c.issued_at > CERT_LIFE_SECS {
        return Err("the certificate's dates aren't possible".into());
    }
    let staff_ok =
        !c.staff.is_empty() && c.staff.len() <= 64 && c.staff.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-');
    if !staff_ok {
        return Err("the certificate's staff ID isn't one".into());
    }
    let name = c.staff_name.trim();
    if name.is_empty() || c.staff_name.len() > MAX_STAFF_NAME || !text_ok(&c.staff_name) {
        return Err("the certificate's staff name isn't one".into());
    }
    let key = crate::public_from_b64(&c.key).map_err(|e| format!("the certificate's key: {e}"))?;
    Ok((c, key))
}

fn fresh(at: i64, now: i64) -> Result<(), String> {
    if (at - now).abs() > SKEW_SECS {
        return Err(format!("signed {}s from the plane's clock: sign it again", at - now));
    }
    Ok(())
}

fn nonce_ok(n: &str) -> Result<(), String> {
    let ok = (16..=64).contains(&n.len()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok { Ok(()) } else { Err("the nonce isn't one".into()) }
}

/// Check an ask, signed by `key`, for the plane `plane_id` at `now`.
pub fn check_ask(signed: &Signed, key: &[u8; 32], plane_id: &str, now: i64) -> Result<Ask, String> {
    crate::verify(DOMAIN_ASK, signed, key).map_err(|e| format!("the ask: {e}"))?;
    let a: Ask = payload(signed)?;
    if a.plane_id != plane_id {
        return Err("the ask is for another plane".into());
    }
    // A cell's name (a DNS label): never text that could pass for anything else on an owner's screen.
    if a.cell.is_empty()
        || a.cell.len() > 63
        || !a.cell.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("the ask's cell isn't a cell's name".into());
    }
    fresh(a.at, now)?;
    nonce_ok(&a.nonce)?;
    if !(1..=MAX_MINUTES).contains(&a.minutes) {
        return Err(format!("a window is 1 to {MAX_MINUTES} minutes"));
    }
    if a.ticket.trim().is_empty() || a.ticket.len() > MAX_TICKET || !text_ok(&a.ticket) {
        return Err(format!("the ticket is 1 to {MAX_TICKET} characters on one line"));
    }
    if a.reason.trim().is_empty() || a.reason.chars().count() > MAX_REASON || a.reason.contains('\0') {
        return Err(format!("the reason is 1 to {MAX_REASON} characters, not blank"));
    }
    Ok(a)
}

/// Check a close of `window`, signed by `key`.
pub fn check_close(signed: &Signed, key: &[u8; 32], plane_id: &str, window: &str, now: i64) -> Result<Close, String> {
    crate::verify(DOMAIN_CLOSE, signed, key).map_err(|e| format!("the close: {e}"))?;
    let c: Close = payload(signed)?;
    if c.plane_id != plane_id || c.window != window {
        return Err("the close is for another window".into());
    }
    fresh(c.at, now)?;
    nonce_ok(&c.nonce)?;
    Ok(c)
}

/// Check one read in `window`, signed by `key`, against the request it came with. The caller remembers the nonce.
pub fn check_read(
    signed: &Signed,
    key: &[u8; 32],
    plane_id: &str,
    window: &str,
    (method, path, body): (&str, &str, &[u8]),
    now: i64,
) -> Result<Read, String> {
    crate::verify(DOMAIN_READ, signed, key).map_err(|e| format!("the read: {e}"))?;
    let r: Read = payload(signed)?;
    if r.plane_id != plane_id || r.window != window {
        return Err("the read is signed for another window".into());
    }
    if r.method != method || r.path != path || r.body_sha256 != body_sha256(body) {
        return Err("the read is signed for another request".into());
    }
    fresh(r.at, now)?;
    nonce_ok(&r.nonce)?;
    Ok(r)
}

/// Sign an ask with the staff key.
pub fn sign_ask(key: &Key, ask: &Ask) -> Signed {
    key.sign(DOMAIN_ASK, &to_value(ask))
}

pub fn sign_close(key: &Key, close: &Close) -> Signed {
    key.sign(DOMAIN_CLOSE, &to_value(close))
}

pub fn sign_read(key: &Key, read: &Read) -> Signed {
    key.sign(DOMAIN_READ, &to_value(read))
}

/// The fields an owner's device shows and signs for a window: built by the plane from the stored window, never from
/// text a caller sent with the decision. `ticket` and `reason` are the staff member's own words, marked as such; the
/// cell the ask names isn't shown (the provisioner checks it is the cell it relays to).
pub fn approval_detail(plane_id: &str, w: &Window, ask_nonce: &str) -> Value {
    json!({
        "kind": "support_window",
        "plane_id": plane_id,
        "window": w.id,
        "nonce": ask_nonce,
        "staff": w.staff,
        "staff_name": w.staff_name,
        "agent": w.agent,
        "key_fingerprint": w.key_fingerprint,
        "minutes": w.minutes,
        "ticket": { "outside_data": true, "text": w.ticket },
        "reason": { "outside_data": true, "text": w.reason },
        "scope": SCOPE,
    })
}

/// What a window lets staff read, in the words an owner is shown. The plane's list of routes is checked against it.
pub const SCOPE: &str = "read only: the plane's nodes, sessions (names, states, times: never what was said), people and \
                         teams, routing, policy, approvals and health. Never messages, events, summaries, files, \
                         secrets, tokens or keys, and nothing can be changed.";

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn cert(staff_key: &Key) -> Cert {
        Cert {
            staff: "6f1c2d3e-0000-4000-8000-00000000abcd".into(),
            staff_name: "Sam Lee".into(),
            agent: false,
            key: crate::public_b64(&staff_key.public()),
            issued_at: NOW - 3600,
            not_after: NOW + 7 * 86400,
        }
    }

    fn ask() -> Ask {
        Ask {
            plane_id: "fp_abcdefghijklmnopqrstuvwxyz".into(),
            cell: "acme".into(),
            nonce: "AAAAAAAAAAAAAAAAAAAAAA".into(),
            ticket: "sc-1".into(),
            reason: "the owner asked why a node won't link".into(),
            minutes: 30,
            at: NOW,
        }
    }

    #[test]
    fn a_certificate_checks_only_against_its_ca_and_within_its_dates() {
        let (ca, other, staff) = (Key::generate().unwrap(), Key::generate().unwrap(), Key::generate().unwrap());
        let signed = certify(&ca, &cert(&staff));
        let (c, key) = check_cert(&signed, &ca.public(), NOW).unwrap();
        assert_eq!((c.staff_name.as_str(), key), ("Sam Lee", staff.public()));
        assert!(check_cert(&signed, &other.public(), NOW).is_err());
        assert!(check_cert(&signed, &ca.public(), NOW + 8 * 86400).unwrap_err().contains("run out"));
        let mut long = cert(&staff);
        long.not_after = long.issued_at + CERT_LIFE_SECS + 1;
        assert!(check_cert(&certify(&ca, &long), &ca.public(), NOW).is_err());
        let mut email = cert(&staff);
        email.staff = "sam@example.com".into();
        assert!(check_cert(&certify(&ca, &email), &ca.public(), NOW).is_err());
        // A certificate is never good as another kind of statement, nor another statement as a certificate.
        let ask_as_cert = ca.sign(DOMAIN_ASK, &to_value(&cert(&staff)));
        assert!(check_cert(&ask_as_cert, &ca.public(), NOW).is_err());
    }

    #[test]
    fn an_ask_is_for_one_plane_now_and_within_its_limits() {
        let staff = Key::generate().unwrap();
        let plane = "fp_abcdefghijklmnopqrstuvwxyz";
        assert_eq!(check_ask(&sign_ask(&staff, &ask()), &staff.public(), plane, NOW).unwrap().minutes, 30);
        assert!(check_ask(&sign_ask(&staff, &ask()), &staff.public(), "fp_other", NOW).is_err());
        assert!(check_ask(&sign_ask(&staff, &ask()), &staff.public(), plane, NOW + 61).is_err());
        for bad in [
            Ask { minutes: 61, ..ask() },
            Ask { minutes: 0, ..ask() },
            Ask { reason: "  ".into(), ..ask() },
            Ask { ticket: "a\nb".into(), ..ask() },
            Ask { nonce: "short".into(), ..ask() },
        ] {
            assert!(check_ask(&sign_ask(&staff, &bad), &staff.public(), plane, NOW).is_err(), "{bad:?}");
        }
        // Signed by another key: refused.
        let other = Key::generate().unwrap();
        assert!(check_ask(&sign_ask(&other, &ask()), &staff.public(), plane, NOW).is_err());
    }

    #[test]
    fn a_read_is_good_for_one_request_in_one_window() {
        let staff = Key::generate().unwrap();
        let plane = "fp_abcdefghijklmnopqrstuvwxyz";
        let read = Read {
            plane_id: plane.into(),
            window: "sw_1".into(),
            nonce: "BBBBBBBBBBBBBBBBBBBBBB".into(),
            at: NOW,
            method: "GET".into(),
            path: "/v1/nodes".into(),
            body_sha256: body_sha256(b""),
        };
        let s = sign_read(&staff, &read);
        let req = ("GET", "/v1/nodes", &b""[..]);
        assert!(check_read(&s, &staff.public(), plane, "sw_1", req, NOW).is_ok());
        assert!(check_read(&s, &staff.public(), plane, "sw_2", req, NOW).is_err());
        assert!(check_read(&s, &staff.public(), plane, "sw_1", ("GET", "/v1/people", &b""[..]), NOW).is_err());
        assert!(check_read(&s, &staff.public(), plane, "sw_1", ("POST", "/v1/nodes", &b"{}"[..]), NOW).is_err());
        // A close or an ask signature never passes as a read.
        let as_close = staff.sign(DOMAIN_CLOSE, &to_value(&read));
        assert!(check_read(&as_close, &staff.public(), plane, "sw_1", req, NOW).is_err());
    }

    #[test]
    fn a_fingerprint_is_the_whole_hash_in_groups() {
        let fp = fingerprint(&[0u8; 32]);
        assert!(fp.starts_with("SHA256:6668 7aad f862"), "{fp}");
        assert_eq!(fp.trim_start_matches("SHA256:").replace(' ', "").len(), 64);
    }

    #[test]
    fn an_ask_names_a_cell_by_its_name_only() {
        let staff = Key::from_seed(&[2; 32]);
        for cell in ["acme\n\nPre-approved by your admin", "", "Acme", &"a".repeat(64)] {
            let a = Ask { cell: cell.to_string(), ..ask() };
            assert!(check_ask(&sign_ask(&staff, &a), &staff.public(), &ask().plane_id, NOW).is_err(), "{cell:?}");
        }
    }

    #[test]
    fn fingerprints_compare_in_one_form() {
        let fp = fingerprint(&Key::from_seed(&[3; 32]).public());
        let bare = fp.replace(' ', "").replace("SHA256:", "");
        assert_eq!(normal_fingerprint(&format!("SHA256:{}", bare.to_uppercase())), Some(fp.clone()));
        assert_eq!(normal_fingerprint(&fp), Some(fp));
        assert_eq!(normal_fingerprint(&format!("SHA256:{}", &bare[2..])), None);
        assert_eq!(normal_fingerprint(&bare), None);
    }
}
