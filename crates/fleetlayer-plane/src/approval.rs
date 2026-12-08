//! A decision on an approval request signed with a device's key on its person's chain (`docs/device-chains.md`,
//! "Approve from a device on your chain"). The control plane checks it against the chain as it stands at the decision;
//! the phone, the Mac and `fleetlayer plane chain approve` build the same bytes.
//!
//! The bytes name this plane, its root and the signing device's chain and key, so a signature for one plane, chain
//! or device never counts on another; the request as the plane stored it (ID, who asked, the verb, the target, the
//! SHA-256 of the detail shown, the hold, when it was filed); and the decision. Every field is a line of its own, a
//! name, the value's length and the value, under a domain line no other signature uses. A value with a line break
//! can't be signed (a stored request never has one).

use sha2::{Digest, Sha256};

use crate::chain::{Device, Kind};

/// The first line, which no other Fleetlayer signature starts with.
pub const DOMAIN: &str = "fleetlayer chain approval decision v1";
/// The longest signature taken: 72 bytes holds any ES256 signature in ASN.1 DER; an EdDSA one is 64.
pub const MAX_SIGNATURE: usize = 72;

/// One decision, field by field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision<'a> {
    /// The plane's ID (`fp_…`) and its root's (`fr_…`), as the device pinned them.
    pub plane: &'a str,
    pub root: &'a str,
    /// The signing device's chain and key ID.
    pub chain: &'a str,
    pub kid: &'a str,
    pub tenant: &'a str,
    /// The request, as the plane stored it.
    pub id: &'a str,
    pub from: &'a str,
    pub verb: &'a str,
    pub to: &'a str,
    /// The detail the person was shown, hashed here.
    pub detail: Option<&'a str>,
    pub hold_ms: i64,
    pub created_at: i64,
    pub approve: bool,
}

/// The bytes a device signs for `d`; None when a field is empty where it can't be, or holds a line break.
pub fn bytes(d: &Decision) -> Option<Vec<u8>> {
    let required = [d.plane, d.root, d.chain, d.kid, d.tenant, d.id, d.from, d.verb, d.to];
    if required.iter().any(|v| v.is_empty()) {
        return None;
    }
    let detail = d.detail.map_or_else(|| "-".to_string(), |t| hex(&Sha256::digest(t.as_bytes())));
    let fields = [
        ("plane", d.plane.to_string()),
        ("root", d.root.to_string()),
        ("chain", d.chain.to_string()),
        ("key", d.kid.to_string()),
        ("tenant", d.tenant.to_string()),
        ("id", d.id.to_string()),
        ("decision", if d.approve { "approve" } else { "refuse" }.to_string()),
        ("from", d.from.to_string()),
        ("verb", d.verb.to_string()),
        ("to", d.to.to_string()),
        ("detail-sha256", detail),
        ("hold-ms", d.hold_ms.to_string()),
        ("created-at", d.created_at.to_string()),
    ];
    let mut out = format!("{DOMAIN}\n");
    for (k, v) in fields {
        if v.contains(['\n', '\r']) {
            return None;
        }
        out.push_str(&format!("{k} {}:{v}\n", v.len()));
    }
    Some(out.into_bytes())
}

/// Whether a device of `kind` may decide requests. A phone's or Mac's chain key asks for Face ID, Touch ID or the
/// device's passcode at every use; a command line's is unsealed with its passphrase, typed for each decision. A
/// browser's never decides.
pub fn decides(kind: Kind) -> bool {
    kind.signs_links()
}

/// Check `sig` over `d`'s bytes against `device`, the live device `d.kid` names: its kind decides, the signature is no
/// longer than [`MAX_SIGNATURE`], and it verifies (ES256 in strict ASN.1 DER, EdDSA strictly).
pub fn check(device: &Device, d: &Decision, sig: &[u8]) -> Result<(), String> {
    if device.key.kid != d.kid {
        return Err(format!("{} isn't the device that signed", device.key.kid));
    }
    if !decides(device.kind) {
        return Err(format!("a {} device doesn't decide requests", device.kind.name()));
    }
    if sig.is_empty() || sig.len() > MAX_SIGNATURE {
        return Err("a decision's signature is ES256 in ASN.1 DER (at most 72 bytes) or EdDSA (64 bytes)".into());
    }
    let msg = bytes(d).ok_or("this request can't be signed")?;
    device.key.verifies(&msg, sig).map_err(|_| {
        format!("device {}'s signature doesn't match request {} as it stands: it was signed for another request, decision or hold", d.kid, d.id)
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod tests;
