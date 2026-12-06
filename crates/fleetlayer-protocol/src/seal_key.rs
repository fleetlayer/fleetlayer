//! A person's own devices as readers of what her machines seal for her (sc-10321): a phone adds its age recipient at the
//! fleet's sign-in service, signed by its approver key and confirmed there with her passkey, and her machines ask the
//! sign-in service (never the control plane) which devices she has. The phone signs [`SealKeyAdd`]; nodes read
//! [`SealDevices`].

use serde::{Deserialize, Serialize};

/// What a device signs to add its sealing key: its own domain, so no other signature of the same key can stand for it.
pub const SEAL_KEY_DOMAIN: &[u8] = b"fleetlayer-seal-key/device/1\0";

/// The longest recipient taken (an `age1pq1…` recipient is about 2,000 characters).
pub const MAX_RECIPIENT: usize = 4096;

/// The most devices a person has in one fleet.
pub const MAX_DEVICES: usize = 10;

/// The longest device name, in characters.
pub const MAX_NAME: usize = 64;

/// What a person's device signs, with its approver key, to add its sealing key: the JSON bytes it sends are what it
/// signs ([`message`]), so nothing is re-encoded before the check.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealKeyAdd {
    /// 1.
    pub v: u32,
    /// The sign-in service's issuer, exactly as its discovery names it: a signature for one fleet's service is no
    /// good at another's.
    pub issuer: String,
    /// The tenant's ID.
    pub tenant: String,
    /// The person's ID (`p_…`).
    pub person: String,
    /// The ID of the device's approver key, pinned at the sign-in service: the device is this key, and a new sealing
    /// key from the same approver key replaces its last one.
    pub approver_key: String,
    /// The device's age recipient: post-quantum only (`age1pq1…`).
    pub recipient: String,
    /// What she'll see it listed as (`Sam's iPhone`).
    pub name: String,
    /// When the device signed it (ms since the epoch): her passkey confirms it at most ten minutes later.
    pub at: i64,
}

impl SealKeyAdd {
    /// Whether it's well formed (the signature, the key and the times are the sign-in service's to check).
    pub fn validate(&self) -> Result<(), String> {
        if self.v != 1 {
            return Err(format!("version {} isn't one this understands", self.v));
        }
        for (what, id) in [("tenant", &self.tenant), ("person", &self.person), ("approverKey", &self.approver_key)] {
            if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
                return Err(format!("{what} is an ID: letters, digits, '_' and '-'"));
            }
        }
        if !valid_recipient(&self.recipient) {
            return Err("recipient is a post-quantum age recipient (age1pq1…)".into());
        }
        if !valid_name(&self.name) {
            return Err(format!("name is 1 to {MAX_NAME} characters, with no control characters"));
        }
        if self.at <= 0 {
            return Err("at is when it was signed, in milliseconds".into());
        }
        Ok(())
    }
}

/// A post-quantum age recipient: `age1pq1` and Bech32 characters, at most [`MAX_RECIPIENT`] long.
pub fn valid_recipient(r: &str) -> bool {
    const BECH32: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    r.len() <= MAX_RECIPIENT
        && r.strip_prefix("age1pq1").is_some_and(|rest| rest.len() >= 32 && rest.chars().all(|c| BECH32.contains(c)))
}

/// A device's name: 1 to [`MAX_NAME`] characters, none of them control or invisible formatting characters.
pub fn valid_name(n: &str) -> bool {
    let count = n.chars().count();
    (1..=MAX_NAME).contains(&count)
        && n.trim() == n
        && !n.chars().any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
}

/// The bytes a device's approver key signs (ECDSA P-256, SHA-256) for a [`SealKeyAdd`] sent as `body`.
pub fn message(body: &[u8]) -> Vec<u8> {
    let mut m = SEAL_KEY_DOMAIN.to_vec();
    m.extend_from_slice(body);
    m
}

/// One of a person's devices, as her machines are told of it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SealDevice {
    pub recipient: String,
    pub name: String,
    /// When she added it (ms).
    pub at: i64,
}

/// `POST /workload/devices`' answer: a person's devices in the asking node's fleet. `version` goes up with every
/// change (an add, a removal), so a node can refuse an older answer than one it has seen.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SealDevices {
    pub owner: String,
    pub version: u64,
    pub devices: Vec<SealDevice>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add() -> SealKeyAdd {
        SealKeyAdd {
            v: 1,
            issuer: "https://signin.example".into(),
            tenant: "t_acme".into(),
            person: "p_sam".into(),
            approver_key: "ak_1".into(),
            recipient: format!("age1pq1{}", "q".repeat(1900)),
            name: "Sam's iPhone".into(),
            at: 1_700_000_000_000,
        }
    }

    #[test]
    fn a_well_formed_add_passes_and_a_bad_one_says_why() {
        assert_eq!(add().validate(), Ok(()));
        let bad = |f: fn(&mut SealKeyAdd)| {
            let mut a = add();
            f(&mut a);
            a.validate().unwrap_err()
        };
        assert!(bad(|a| a.v = 2).contains("version"));
        assert!(bad(|a| a.recipient = "age1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq".into()).contains("post-quantum"));
        assert!(bad(|a| a.recipient = format!("age1pq1{}", "q".repeat(MAX_RECIPIENT))).contains("post-quantum"));
        assert!(bad(|a| a.recipient = format!("age1pq1{}B", "q".repeat(40))).contains("post-quantum"));
        assert!(bad(|a| a.name = "x\u{202e}y".into()).contains("name"));
        assert!(bad(|a| a.name = String::new()).contains("name"));
        assert!(bad(|a| a.person = "p sam".into()).contains("person"));
        assert!(bad(|a| a.at = 0).contains("at"));
    }

    #[test]
    fn the_signed_bytes_are_the_domain_then_the_body_as_sent() {
        let body = br#"{"v":1}"#;
        let m = message(body);
        assert!(m.starts_with(SEAL_KEY_DOMAIN) && m.ends_with(body));
        // Unknown fields are refused, so a signed body can't carry something the check ignores.
        assert!(serde_json::from_str::<SealKeyAdd>(&serde_json::to_string(&add()).unwrap().replace("\"v\":1", "\"v\":1,\"x\":1")).is_err());
    }
}
