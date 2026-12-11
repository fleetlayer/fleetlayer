//! A phone's messages key (sc-10486 stage 3): a key of its own, in its Secure Enclave or keystore, that signs what its
//! person says without asking for Face ID or a fingerprint each time, as her approver key does. Her approver key vouches
//! for it once ([`MessagesKeyAdd`], one prompt), the phone posts that vouch to the fleet's sign-in service, and a node
//! checks a say signed with it against the vouch itself, with the approver key the sign-in service pins: the sign-in
//! service can withhold a messages key, never make one up. It signs says only ([`crate::sealed_say::DEVICE_SAY_DOMAIN`]);
//! nothing that takes an approver key ever takes it.

use serde::{Deserialize, Serialize};

/// What a device's approver key signs to vouch for its messages key: its own domain, so no other signature of the same
/// key can stand for it.
pub const MESSAGES_KEY_DOMAIN: &[u8] = b"fleetlayer-messages-key/device/1\0";

/// How long after the device signed it a vouch is taken by the sign-in service (ms).
pub const FRESH_MS: i64 = 10 * 60_000;

/// What a person's device signs, with its approver key, to vouch for its messages key: the JSON bytes it sends are what
/// it signs ([`message`]), and the sign-in service serves them as sent, so a node checks the same bytes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessagesKeyAdd {
    /// 1.
    pub v: u32,
    /// The sign-in service's issuer, exactly as its discovery names it: a vouch for one fleet's service is no good at
    /// another's.
    pub issuer: String,
    /// The tenant's ID.
    pub tenant: String,
    /// The person's ID (`p_…`).
    pub person: String,
    /// The ID of the device's approver key, pinned at the sign-in service, which signs this: a newer vouch from the same
    /// approver key replaces its last one.
    pub approver_key: String,
    /// The messages key: the uncompressed P-256 point (65 bytes), standard base64 with padding.
    pub messages_key: String,
    /// When the device signed it (ms since the epoch).
    pub at: i64,
}

impl MessagesKeyAdd {
    /// 1.
    pub const V: u32 = 1;

    /// Whether it's well formed (the signature, whether the key is a point on the curve and the times are for whoever
    /// checks it).
    pub fn validate(&self) -> Result<(), String> {
        if self.v != Self::V {
            return Err(format!("version {} isn't one this understands", self.v));
        }
        for (what, id) in [("tenant", &self.tenant), ("person", &self.person), ("approverKey", &self.approver_key)] {
            if id.is_empty()
                || id.len() > 128
                || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(format!("{what} is an ID: letters, digits, '_' and '-'"));
            }
        }
        if self.issuer.is_empty() || self.issuer.len() > 512 {
            return Err("issuer is the sign-in service's address".into());
        }
        // 65 bytes as standard base64 with padding: 88 characters, starting "BA" (the 0x04 of an uncompressed point).
        let b64 = |c: u8| c.is_ascii_alphanumeric() || c == b'+' || c == b'/';
        let k = self.messages_key.as_bytes();
        if k.len() != 88 || !k.starts_with(b"B") || !k[..87].iter().all(|c| b64(*c)) || k[87] != b'=' {
            return Err("messagesKey is an uncompressed P-256 point, standard base64".into());
        }
        if self.at <= 0 {
            return Err("at is when it was signed, in milliseconds".into());
        }
        Ok(())
    }
}

/// The bytes a device's approver key signs (ECDSA P-256, SHA-256) for a [`MessagesKeyAdd`] sent as `body`.
pub fn message(body: &[u8]) -> Vec<u8> {
    let mut m = MESSAGES_KEY_DOMAIN.to_vec();
    m.extend_from_slice(body);
    m
}

/// What `POST /workload/messages_keys` takes, and `GET /workload/messages_keys/<approver key>` answers with besides who
/// it's for: the vouch exactly as the device signed it, base64url without padding.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Vouch {
    /// A [`MessagesKeyAdd`] as JSON bytes.
    pub body: String,
    /// The approver key's signature over [`message`]`(body)`, DER.
    pub sig: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add() -> MessagesKeyAdd {
        MessagesKeyAdd {
            v: 1,
            issuer: "https://signin.example".into(),
            tenant: "t_acme".into(),
            person: "p_sam".into(),
            approver_key: "ak_1".into(),
            messages_key: format!("BA{}=", "A".repeat(85)),
            at: 1_700_000_000_000,
        }
    }

    #[test]
    fn a_well_formed_vouch_passes_and_a_bad_one_says_why() {
        assert_eq!(add().validate(), Ok(()));
        let bad = |f: fn(&mut MessagesKeyAdd)| {
            let mut a = add();
            f(&mut a);
            a.validate().unwrap_err()
        };
        assert!(bad(|a| a.v = 2).contains("version"));
        assert!(bad(|a| a.person = "p sam".into()).contains("person"));
        assert!(bad(|a| a.approver_key = String::new()).contains("approverKey"));
        assert!(bad(|a| a.issuer = String::new()).contains("issuer"));
        assert!(bad(|a| a.messages_key = format!("BA{}", "A".repeat(86))).contains("messagesKey"));
        assert!(bad(|a| a.messages_key = format!("AA{}=", "A".repeat(85))).contains("messagesKey"));
        assert!(bad(|a| a.messages_key = format!("BA{}=", "A".repeat(84))).contains("messagesKey"));
        assert!(bad(|a| a.at = 0).contains("at"));
    }

    #[test]
    fn the_signed_bytes_are_their_own_domain_then_the_body_as_sent() {
        let body = br#"{"v":1}"#;
        let m = message(body);
        assert!(m.starts_with(MESSAGES_KEY_DOMAIN) && m.ends_with(body));
        for other in [crate::sealed_say::DEVICE_SAY_DOMAIN, crate::seal_key::SEAL_KEY_DOMAIN] {
            assert!(!m.starts_with(other));
        }
        // Unknown fields are refused, so a signed body can't carry something the check ignores.
        let extra = serde_json::to_string(&add()).unwrap().replace("\"v\":1", "\"v\":1,\"x\":1");
        assert!(serde_json::from_str::<MessagesKeyAdd>(&extra).is_err());
    }
}
