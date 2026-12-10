//! Device chains (`docs/device-chains.md`): which devices and nodes belong to a person, as an append-only chain of
//! links each signed on a device the person already holds, rooted in the plane root. The plane stores and serves
//! them; it can't make a link.
//!
//! - **One chain per person,** and one for the plane itself (team- and organisation-owned nodes). Its ID (`fc_…`) is a
//!   hash of its first link.
//! - **Links:** `add` a device, `revoke` one, `node` (a node's keys), `drop-node`, `rotate` (a device replaces its own
//!   key). Each names the chain, its sequence number and the link before it by hash.
//! - **Who signs:** a live person device on the chain (kind `phone`, `mac` or `cli`), or an admin of the plane root,
//!   naming the root version it was an admin in. A root admin signs every chain's first link (it vouches that the
//!   chain is that person's) and may sign any later one (restarting a chain whose devices are all lost); those
//!   devices are marked as added by an admin. The plane chain takes only root admins' signatures and only nodes.
//!   Nodes, browsers and rented machines never sign links.
//! - **No key joins without its holder's signature:** a link that brings in a key (`add`, `node`, `rotate`) carries
//!   `proof`, that key's own signature over the same bytes, except when the key is the signer's own (a root admin
//!   putting its own key on its chain).
//! - **Keys:** phones, Macs and browsers sign ES256 (P-256, ASN.1 DER: what the Secure Enclave and StrongBox make);
//!   the command line and nodes EdDSA (Ed25519). A phone or Mac may also name a `login` key (ES256), which only signs
//!   in ([`login_bytes`]) and so can live in secure hardware without a Face ID prompt.
//!
//! What's signed is the plane root's format: a header line, then `name length:value` lines, so the apps build the
//! same bytes (checked against the vectors [`tests::fixture_for_the_phone`] writes).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::root::{self, Admin, Alg};
use crate::{b64, base32, kid_of, public_from_b64, unb64};

pub const HEADER: &str = "fleetlayer device chain v1\n";
pub const LOGIN_HEADER: &str = "fleetlayer device login v1\n";
pub const DOMAIN_HASH: &str = "fleetlayer-device-chain-hash/1";
pub const DOMAIN_ID: &str = "fleetlayer-device-chain-id/1";
/// The most live devices a chain holds.
pub const MAX_DEVICES: usize = 32;
/// The most live nodes a chain holds.
pub const MAX_NODES: usize = 256;
/// The most links a chain may have, so replaying one stays cheap.
pub const MAX_LINKS: usize = 4096;
/// A device's label or a node's name, in bytes.
pub const MAX_LABEL: usize = 64;
/// How far ahead of the verifier's clock a link's time may be.
pub const SKEW_SECS: i64 = crate::SKEW_SECS;

/// Why a link or a chain was refused: what the apps' vectors compare, never the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorKind {
    /// A field that isn't written as the format says.
    Malformed,
    /// Dated ahead of the verifier's clock.
    Future,
    /// Doesn't follow the chain: another chain, sequence number, link before it, owner, plane or root.
    NotNext,
    /// Signed by a key that may not sign it: unknown, revoked, the wrong kind, or not a root admin.
    Signer,
    /// A signature that doesn't check out.
    Signature,
    /// The new key's own signature is missing or doesn't check out.
    Proof,
    /// A kind or algorithm a key may not have, or an operation the chain doesn't take.
    Kind,
    /// A key or name the chain already has, or a revoked key coming back.
    Duplicate,
    /// Past a limit.
    Limit,
    /// Not the chain this verifier pinned: another chain, rolled back, or forked.
    Pin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainError {
    pub kind: ErrorKind,
    pub message: String,
}

impl std::fmt::Display for ChainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ChainError {}

fn fail<T>(kind: ErrorKind, message: impl Into<String>) -> Result<T, ChainError> {
    Err(ChainError { kind, message: message.into() })
}

fn malformed(e: String) -> ChainError {
    ChainError { kind: ErrorKind::Malformed, message: e }
}

/// What a device is, which decides what its key may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// The phone app: ES256, in the Secure Enclave or StrongBox.
    Phone,
    /// The Mac app: ES256, in the Secure Enclave.
    Mac,
    /// The command line: EdDSA, a file sealed with a passphrase.
    Cli,
    /// A browser: ES256 from WebCrypto. Views and reads; never signs links or approvals, never signs in here.
    Browser,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Phone => "phone",
            Kind::Mac => "mac",
            Kind::Cli => "cli",
            Kind::Browser => "browser",
        }
    }

    /// Whether a device of this kind may sign links (and, later, approvals).
    pub fn signs_links(self) -> bool {
        matches!(self, Kind::Phone | Kind::Mac | Kind::Cli)
    }

    /// The algorithm a device of this kind signs with.
    pub fn alg(self) -> Alg {
        match self {
            Kind::Cli => Alg::EdDSA,
            Kind::Phone | Kind::Mac | Kind::Browser => Alg::ES256,
        }
    }

    /// Whether a device of this kind may name a separate login key.
    fn has_login(self) -> bool {
        matches!(self, Kind::Phone | Kind::Mac)
    }
}

/// Whose chain it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Owner {
    /// A person, by the plane's ID for them (`p_…`).
    Person { id: String },
    /// The plane: nodes a team or the organisation owns. (An empty struct, not a unit variant: serde skips unknown
    /// fields beside an internally tagged unit variant's tag.)
    Plane {},
}

impl Owner {
    fn line(&self) -> String {
        match self {
            Owner::Person { id } => format!("person {id}"),
            Owner::Plane {} => "plane".into(),
        }
    }
}

/// A device on a chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    /// Its signing key.
    pub key: Admin,
    pub kind: Kind,
    /// What the device calls itself: UTF-8, 1 to 64 bytes, shown as written.
    pub label: String,
    /// A key that only signs in (ES256), for a phone or Mac whose signing key asks for Face ID each time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<Admin>,
}

/// A node on a chain: its keys, as the node made them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    /// The node's name on the plane.
    pub name: String,
    /// Its node-sign-key (EdDSA), which also signs the link's proof.
    pub sign: Admin,
    /// Its X25519 age recipient (`age1…`).
    pub x25519: String,
    /// Its post-quantum age recipient (`age1pq1…`).
    pub pq: String,
    /// A machine Fleetlayer rents for the person: inside the host's trust boundary, so never more than a node.
    pub rented: bool,
}

/// What a link does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Op {
    Add {
        device: Device,
    },
    Revoke {
        kid: String,
    },
    Node {
        node: Node,
    },
    DropNode {
        kid: String,
    },
    /// A device replaces its own key: `old` is the signer, `device` the same kind with a new key.
    Rotate {
        old: String,
        device: Device,
    },
}

impl Op {
    fn name(&self) -> &'static str {
        match self {
            Op::Add { .. } => "add",
            Op::Revoke { .. } => "revoke",
            Op::Node { .. } => "node",
            Op::DropNode { .. } => "drop-node",
            Op::Rotate { .. } => "rotate",
        }
    }

    /// The login key this link names, which must sign the login proof when it's new to the chain.
    fn login_key(&self) -> Option<&Admin> {
        match self {
            Op::Add { device } | Op::Rotate { device, .. } => device.login.as_ref(),
            _ => None,
        }
    }

    /// The key this link brings in, which must sign the proof.
    fn new_key(&self) -> Option<&Admin> {
        match self {
            Op::Add { device } | Op::Rotate { device, .. } => Some(&device.key),
            Op::Node { node } => Some(&node.sign),
            Op::Revoke { .. } | Op::DropNode { .. } => None,
        }
    }
}

/// Who signed a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum By {
    /// A live device on the chain, by key ID.
    Device { kid: String },
    /// An admin of the plane root, as of the root's version `root_version`.
    Admin { kid: String, root_version: u64 },
}

/// A link before it's signed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    /// The plane's ID (`fp_…`).
    pub plane: String,
    /// The plane root's ID (`fr_…`).
    pub root: String,
    pub owner: Owner,
    /// The chain's ID (`fc_…`); none in the first link, whose hash makes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<String>,
    pub seq: u64,
    /// The link before's hash (hex); none in the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    /// When it was signed, in seconds.
    pub at: i64,
    /// What it does, as `{"kind": "add", …}`.
    pub op: Op,
    pub by: By,
}

/// A signed link, as the plane stores and serves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub link: Draft,
    /// The signer's signature over [`Draft::bytes`], base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
    /// The new key's own signature over the same bytes, for a link that brings one in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
    /// A new login key's own signature over the same bytes, for a link that brings one in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_proof: Option<String>,
    /// The platform's attestation of the device an `add` or `rotate` brings in ([`crate::attestation`]). Outside the
    /// signed bytes and the hash: it only decides whether the device is confirmed, never whether the link is valid, so
    /// a plane that drops it only leaves the device unconfirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<crate::attestation::Attestation>,
}

impl Link {
    /// The link's hash, hex: SHA-256("fleetlayer-device-chain-hash/1" ‖ 0 ‖ the signed bytes). What the next link
    /// names as `prev`, and what the key transparency log records. Signatures aren't in it, since they're checked
    /// against these bytes.
    pub fn hash(&self) -> String {
        hash(&self.link.bytes())
    }
}

use crate::envelope::line;

pub(crate) fn key_line(a: &Admin) -> String {
    format!("{} {} {}", a.kid, a.alg.name(), a.key)
}

fn device_lines(out: &mut String, d: &Device) {
    line(out, "device", &key_line(&d.key));
    line(out, "kind", d.kind.name());
    line(out, "label", &d.label);
    line(out, "login", &d.login.as_ref().map_or_else(|| "-".to_string(), key_line));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn is_id(s: &str, prefix: &str) -> bool {
    s.len() == prefix.len() + 26
        && s.starts_with(prefix)
        && s[prefix.len()..].bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

/// Whether `s` is a person ID as chains name them: `p_` and up to 64 lowercase letters, digits or `_`.
pub fn is_person(s: &str) -> bool {
    s.len() > 2
        && s.len() <= 66
        && s.starts_with("p_")
        && s[2..].bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether `s` shows as what it says: none of the [`HIDDEN`] code points, which reorder, hide or blank out text.
pub fn shown_safely(s: &str) -> bool {
    !s.chars().any(|c| {
        let c = u32::from(c);
        let i = HIDDEN.partition_point(|&(_, hi)| hi < c);
        HIDDEN.get(i).is_some_and(|&(lo, _)| lo <= c)
    })
}

/// The code points a label may not hold, as sorted, inclusive ranges, frozen at Unicode 15.1 so every side refuses the
/// same ones whatever Unicode tables its platform has: controls and format characters (general categories Cc and Cf),
/// the line and paragraph separators, and characters that show as nothing but aren't Cf (the grapheme joiner, Hangul
/// fillers, Khmer's invisible vowels, Mongolian and other variation selectors, the Braille blank). The apps copy this
/// table as it is; the vectors hold it and a label at each edge.
pub const HIDDEN: &[(u32, u32)] = &[
    (0x0000, 0x001F),
    (0x007F, 0x009F),
    (0x00AD, 0x00AD),
    (0x034F, 0x034F),
    (0x0600, 0x0605),
    (0x061C, 0x061C),
    (0x06DD, 0x06DD),
    (0x070F, 0x070F),
    (0x0890, 0x0891),
    (0x08E2, 0x08E2),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200F),
    (0x2028, 0x202E),
    (0x2060, 0x2064),
    (0x2066, 0x206F),
    (0x2800, 0x2800),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF9, 0xFFFB),
    (0x110BD, 0x110BD),
    (0x110CD, 0x110CD),
    (0x13430, 0x1343F),
    (0x1BCA0, 0x1BCA3),
    (0x1D173, 0x1D17A),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
    (0xE0100, 0xE01EF),
];

fn label_ok(what: &str, s: &str) -> Result<(), ChainError> {
    if s.is_empty() || s.len() > MAX_LABEL || !shown_safely(s) || s.trim() != s {
        return fail(
            ErrorKind::Malformed,
            format!("{what} is 1 to {MAX_LABEL} bytes, with no control or invisible characters and no outer spaces"),
        );
    }
    Ok(())
}

fn node_name_ok(s: &str) -> Result<(), ChainError> {
    let ok = !s.is_empty()
        && s.len() <= MAX_LABEL
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_' || b == b'.');
    if ok { Ok(()) } else { fail(ErrorKind::Malformed, format!("{s:?} isn't a node name")) }
}

impl Draft {
    /// The bytes that are signed (by the signer, and by the new key as its proof).
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = HEADER.to_string();
        line(&mut out, "plane", &self.plane);
        line(&mut out, "root", &self.root);
        line(&mut out, "owner", &self.owner.line());
        line(&mut out, "chain", self.chain.as_deref().unwrap_or("-"));
        line(&mut out, "seq", &self.seq.to_string());
        line(&mut out, "prev", self.prev.as_deref().unwrap_or("-"));
        line(&mut out, "at", &self.at.to_string());
        line(&mut out, "op", self.op.name());
        match &self.op {
            Op::Add { device } => device_lines(&mut out, device),
            Op::Revoke { kid } | Op::DropNode { kid } => line(&mut out, "kid", kid),
            Op::Node { node } => {
                line(&mut out, "name", &node.name);
                line(&mut out, "sign", &key_line(&node.sign));
                line(&mut out, "x25519", &node.x25519);
                line(&mut out, "pq", &node.pq);
                line(&mut out, "rented", if node.rented { "1" } else { "0" });
            }
            Op::Rotate { old, device } => {
                line(&mut out, "old", old);
                device_lines(&mut out, device);
            }
        }
        match &self.by {
            By::Device { kid } => line(&mut out, "by", &format!("device {kid}")),
            By::Admin { kid, root_version } => line(&mut out, "by", &format!("admin {kid} {root_version}")),
        }
        out.into_bytes()
    }

    /// Attach the signatures, made here or on a device (raw bytes; base64url in the link).
    pub fn signed(self, sig: &[u8], proof: Option<&[u8]>) -> Link {
        Link { link: self, sig: b64(sig), proof: proof.map(b64), login_proof: None, attestation: None }
    }

    /// The same, for a link that also brings in a login key, with that key's proof.
    pub fn signed_with_login(self, sig: &[u8], proof: Option<&[u8]>, login_proof: &[u8]) -> Link {
        Link {
            link: self,
            sig: b64(sig),
            proof: proof.map(b64),
            login_proof: Some(b64(login_proof)),
            attestation: None,
        }
    }

    /// The fields' own checks, before anything about the chain.
    fn well_formed(&self) -> Result<(), ChainError> {
        if !crate::is_plane_id(&self.plane) {
            return fail(ErrorKind::Malformed, format!("{:?} isn't a control plane ID", self.plane));
        }
        if !is_id(&self.root, "fr_") {
            return fail(ErrorKind::Malformed, format!("{:?} isn't a fleet key's ID", self.root));
        }
        if let Owner::Person { id } = &self.owner
            && !is_person(id)
        {
            return fail(ErrorKind::Malformed, format!("{id:?} isn't a person's ID"));
        }
        if let Some(c) = &self.chain
            && !is_id(c, "fc_")
        {
            return fail(ErrorKind::Malformed, format!("{c:?} isn't a chain's ID"));
        }
        if let Some(p) = &self.prev
            && !is_hash(p)
        {
            return fail(ErrorKind::Malformed, "the link before's hash is 64 hex digits");
        }
        if self.seq == 0 {
            return fail(ErrorKind::Malformed, "a chain's links start at 1");
        }
        if self.at < 0 {
            return fail(ErrorKind::Malformed, "a link's time is seconds since 1970");
        }
        match &self.op {
            Op::Add { device } | Op::Rotate { device, .. } => device_ok(device)?,
            Op::Node { node } => {
                node_name_ok(&node.name)?;
                key_ok(&node.sign)?;
                if node.sign.alg != Alg::EdDSA {
                    return fail(ErrorKind::Kind, "a node signs with Ed25519");
                }
                #[allow(
                    deprecated,
                    reason = "a node's classic age key is checked, never sealed to here: secrets still name it"
                )]
                let classic = node.x25519.parse::<age::x25519::Recipient>();
                if classic.map(|r| r.to_string()).as_deref() != Ok(node.x25519.as_str()) {
                    return fail(ErrorKind::Malformed, "a node's x25519 key is an age recipient (age1…)");
                }
                if node.pq.parse::<age::pq::Recipient>().map(|r| r.to_string()).as_deref() != Ok(node.pq.as_str()) {
                    return fail(ErrorKind::Malformed, "a node's pq key is a post-quantum age recipient (age1pq1…)");
                }
            }
            Op::Revoke { kid } | Op::DropNode { kid } => kid_ok(kid)?,
        }
        if let Op::Rotate { old, .. } = &self.op {
            kid_ok(old)?;
        }
        match &self.by {
            By::Device { kid } | By::Admin { kid, .. } => kid_ok(kid)?,
        }
        if let By::Admin { root_version: 0, .. } = self.by {
            return fail(ErrorKind::Malformed, "a fleet key's versions start at 1");
        }
        Ok(())
    }
}

fn kid_ok(kid: &str) -> Result<(), ChainError> {
    if kid.len() == 16 && kid.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b)) {
        Ok(())
    } else {
        fail(ErrorKind::Malformed, format!("{kid:?} isn't a key ID"))
    }
}

/// A key's own checks: written the one way, its ID its own (an Ed25519 key also not weak).
fn key_ok(a: &Admin) -> Result<(), ChainError> {
    a.public().map_err(malformed)?;
    if a.alg == Alg::EdDSA {
        public_from_b64(&a.key).map_err(malformed)?;
    }
    Ok(())
}

fn device_ok(d: &Device) -> Result<(), ChainError> {
    key_ok(&d.key)?;
    if d.key.alg != d.kind.alg() {
        return fail(ErrorKind::Kind, format!("a {} device signs with {}", d.kind.name(), d.kind.alg().name()));
    }
    label_ok("a device's label", &d.label)?;
    if let Some(l) = &d.login {
        if !d.kind.has_login() {
            return fail(ErrorKind::Kind, format!("a {} device has no separate login key", d.kind.name()));
        }
        key_ok(l)?;
        if l.alg != Alg::ES256 {
            return fail(ErrorKind::Kind, "a login key is ES256");
        }
        if l.kid == d.key.kid {
            return fail(ErrorKind::Duplicate, "a login key is a key of its own, not the device's signing key");
        }
    }
    Ok(())
}

/// A link's hash, hex: what the next link names as `prev`.
pub fn hash(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(DOMAIN_HASH.as_bytes());
    h.update([0]);
    h.update(bytes);
    hex(&h.finalize())
}

/// A chain's ID, from its first link's signed bytes: `fc_` and 26 base32 characters.
pub fn chain_id(first: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(DOMAIN_ID.as_bytes());
    h.update([0]);
    h.update(first);
    format!("fc_{}", &base32(&h.finalize())[..26])
}

/// A device on a chain, with how it got there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Live {
    #[serde(flatten)]
    pub device: Device,
    /// The link that added it (or rotated it in).
    pub seq: u64,
    /// The key that signed that link: a device on the chain, or a root admin.
    pub added_by: String,
    /// Added by a root admin after the chain's first link (restarting a chain, say), or by a device that was: the
    /// apps warn about it on the person's own devices and say it to everyone else. The first link's device, which an
    /// admin always vouches for, isn't marked.
    pub by_admin: bool,
}

/// A node on a chain, with how it got there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveNode {
    #[serde(flatten)]
    pub node: Node,
    /// The link that added it.
    pub seq: u64,
    /// The key that signed that link.
    pub added_by: String,
    /// On a person's chain, added by a root admin after the first link or by a device that was, as for [`Live`]: the
    /// apps warn before sealing anything to it. Never set on the plane's chain, whose nodes only admins add.
    pub by_admin: bool,
}

/// Where a chain's links leave it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub chain: String,
    pub plane: String,
    pub root: String,
    pub owner: Owner,
    pub seq: u64,
    /// The latest link's hash.
    pub hash: String,
    pub at: i64,
    pub devices: Vec<Live>,
    pub nodes: Vec<LiveNode>,
    /// Every key that has left the chain (revoked, rotated away, dropped): none comes back.
    pub gone: Vec<String>,
    /// The highest root version an admin's link named: later admin links can't name an older one.
    pub admin_root_version: u64,
}

impl State {
    /// A live device by its signing key's ID.
    pub fn device(&self, kid: &str) -> Option<&Live> {
        self.devices.iter().find(|d| d.device.key.kid == kid)
    }

    /// A live node by its sign key's ID.
    pub fn node(&self, kid: &str) -> Option<&LiveNode> {
        self.nodes.iter().find(|n| n.node.sign.kid == kid)
    }

    /// The key that may sign in as `kid` and its device: a live phone, Mac or command line's signing key, or a phone or
    /// Mac's login key. Never a browser's or a node's.
    pub fn login_key(&self, kid: &str) -> Option<(&Admin, &Live)> {
        self.devices.iter().filter(|d| d.device.kind.signs_links()).find_map(|d| {
            if d.device.key.kid == kid {
                Some((&d.device.key, d))
            } else {
                d.device.login.as_ref().filter(|l| l.kid == kid).map(|l| (l, d))
            }
        })
    }

    /// Every key ID in use on the chain: devices' signing and login keys, and nodes' sign keys.
    fn kids(&self) -> impl Iterator<Item = &str> {
        self.devices
            .iter()
            .flat_map(|d| {
                std::iter::once(d.device.key.kid.as_str()).chain(d.device.login.iter().map(|l| l.kid.as_str()))
            })
            .chain(self.nodes.iter().map(|n| n.node.sign.kid.as_str()))
    }

    fn in_use(&self, kid: &str) -> bool {
        self.kids().any(|k| k == kid) || self.gone.iter().any(|g| g == kid)
    }
}

/// The root's versions as states, one per version from version 1: what an admin's link is checked against.
pub type Roots<'a> = &'a [root::State];

/// Check the next link against where the chain stands (`None` for the first link) and the plane root's history, and
/// return where it leaves the chain.
pub fn check(before: Option<&State>, l: &Link, roots: Roots, now: i64) -> Result<State, ChainError> {
    let d = &l.link;
    d.well_formed()?;
    let Some(latest) = roots.last() else {
        return fail(ErrorKind::NotNext, "the control plane has no fleet key yet");
    };
    if d.plane != latest.plane || d.root != latest.root {
        return fail(ErrorKind::NotNext, "the link is for another control plane or fleet key");
    }
    if d.at > now + SKEW_SECS {
        return fail(ErrorKind::Future, format!("link {} is dated in the future", d.seq));
    }
    let bytes = d.bytes();
    let sig = unb64(&l.sig).map_err(malformed)?;

    // Where it stands, and the chain's rules for its place.
    let mut s = match before {
        None => {
            if d.seq != 1 || d.chain.is_some() || d.prev.is_some() {
                return fail(ErrorKind::NotNext, "a chain starts at link 1, with no chain ID or link before");
            }
            if !matches!(d.by, By::Admin { .. }) {
                return fail(ErrorKind::Signer, "a chain's first link is signed by an admin of the fleet key");
            }
            match (&d.owner, &d.op) {
                (Owner::Person { .. }, Op::Add { device }) if device.kind.signs_links() => {}
                (Owner::Plane {}, Op::Node { .. }) => {}
                _ => {
                    return fail(
                        ErrorKind::Kind,
                        "a person's chain starts by adding a phone, Mac or command line; the control plane's with a \
                            node",
                    );
                }
            }
            State {
                chain: chain_id(&bytes),
                plane: d.plane.clone(),
                root: d.root.clone(),
                owner: d.owner.clone(),
                seq: 0,
                hash: String::new(),
                at: d.at,
                devices: vec![],
                nodes: vec![],
                gone: vec![],
                admin_root_version: 0,
            }
        }
        Some(s) => {
            if d.chain.as_deref() != Some(s.chain.as_str())
                || d.seq != s.seq + 1
                || d.prev.as_deref() != Some(s.hash.as_str())
                || d.owner != s.owner
                || d.plane != s.plane
                || d.root != s.root
            {
                return fail(
                    ErrorKind::NotNext,
                    format!("link {} doesn't follow link {} of {}", d.seq, s.seq, s.chain),
                );
            }
            if d.at < s.at {
                return fail(ErrorKind::NotNext, format!("link {} is dated before the link it follows", d.seq));
            }
            if usize::try_from(d.seq).map_or(true, |n| n > MAX_LINKS) {
                return fail(ErrorKind::Limit, format!("a chain has at most {MAX_LINKS} links"));
            }
            s.clone()
        }
    };

    // The signer.
    let by_admin = match &d.by {
        By::Device { kid } => {
            if matches!(s.owner, Owner::Plane {}) {
                return fail(ErrorKind::Signer, "only the fleet key's admins sign the control plane's chain");
            }
            let dev = s.device(kid).ok_or_else(|| ChainError {
                kind: ErrorKind::Signer,
                message: format!("link {} is signed by {kid}, which isn't a device on this chain", d.seq),
            })?;
            if !dev.device.kind.signs_links() {
                return fail(ErrorKind::Signer, format!("a {} can't sign a chain's links", dev.device.kind.name()));
            }
            dev.device.key.verifies(&bytes, &sig).map_err(|e| ChainError { kind: ErrorKind::Signature, message: e })?;
            false
        }
        By::Admin { kid, root_version } => {
            if *root_version < s.admin_root_version {
                return fail(
                    ErrorKind::Signer,
                    format!("link {} names fleet key version {root_version}, older than one this chain named", d.seq),
                );
            }
            let version = usize::try_from(*root_version).ok().and_then(|v| v.checked_sub(1)).and_then(|i| roots.get(i));
            let Some(version) = version else {
                return fail(ErrorKind::Signer, format!("the fleet key has no version {root_version}"));
            };
            let admin = version.admins.iter().find(|a| &a.kid == kid).ok_or_else(|| ChainError {
                kind: ErrorKind::Signer,
                message: format!("{kid} wasn't an admin in version {root_version} of the fleet key"),
            })?;
            admin.verifies(&bytes, &sig).map_err(|e| ChainError { kind: ErrorKind::Signature, message: e })?;
            // Signed while this version was the latest: a version after it existing at the link's time means the
            // signer could have been removed by then, so the link is refused whether or not it was.
            if let Some(next) = usize::try_from(*root_version).ok().and_then(|v| roots.get(v))
                && next.at <= d.at
            {
                return fail(
                    ErrorKind::Signer,
                    format!(
                        "link {} names fleet key version {root_version}, which version {} had replaced by then",
                        d.seq, next.version
                    ),
                );
            }
            s.admin_root_version = *root_version;
            true
        }
    };
    // Whether what this link adds carries the admin mark: an admin's link after the first, or a device that has it.
    let marked = match &d.by {
        By::Admin { .. } => d.seq > 1 && !matches!(s.owner, Owner::Plane {}),
        By::Device { kid } => s.device(kid).is_some_and(|x| x.by_admin),
    };
    let signer_kid = match &d.by {
        By::Device { kid } | By::Admin { kid, .. } => kid.as_str(),
    };
    let signer_key = match &d.by {
        By::Admin { kid, root_version } => usize::try_from(*root_version)
            .ok()
            .and_then(|v| v.checked_sub(1))
            .and_then(|i| roots.get(i))
            .and_then(|r| r.admins.iter().find(|a| &a.kid == kid))
            .cloned(),
        By::Device { .. } => None,
    };

    // The new key's proof: its own signature, unless it's the signer's own key (a root admin adding itself).
    if let Some(new) = d.op.new_key() {
        let own = by_admin && new.kid == signer_kid && signer_key.as_ref() == Some(new);
        match (&l.proof, own) {
            (None, true) => {}
            (Some(_), true) => return fail(ErrorKind::Proof, "a key signing its own link carries no separate proof"),
            (None, false) => {
                return fail(ErrorKind::Proof, "a link that brings in a key carries that key's own signature");
            }
            (Some(p), false) => {
                let p = unb64(p).map_err(malformed)?;
                new.verifies(&bytes, &p).map_err(|e| ChainError { kind: ErrorKind::Proof, message: e })?;
            }
        }
    } else if l.proof.is_some() {
        return fail(ErrorKind::Proof, "only a link that brings in a key carries a proof");
    }
    // A new login key's proof: never skipped, since a login key never signs links itself.
    let kept_login = match &d.op {
        Op::Rotate { old, .. } => s.device(old).and_then(|x| x.device.login.as_ref()).map(|k| k.kid.clone()),
        _ => None,
    };
    match (d.op.login_key().filter(|k| Some(&k.kid) != kept_login.as_ref()), &l.login_proof) {
        (Some(k), Some(p)) => {
            let p = unb64(p).map_err(malformed)?;
            k.verifies(&bytes, &p).map_err(|e| ChainError { kind: ErrorKind::Proof, message: e })?;
        }
        (Some(_), None) => {
            return fail(ErrorKind::Proof, "a link that brings in a login key carries its own signature");
        }
        (None, Some(_)) => {
            return fail(ErrorKind::Proof, "only a link that brings in a login key carries a login proof");
        }
        (None, None) => {}
    }
    // An attestation rides only beside a device coming in; whether it confirms the device is worked out apart
    // ([`crate::attestation::of_chain`]), never here.
    if l.attestation.is_some() && !matches!(d.op, Op::Add { .. } | Op::Rotate { .. }) {
        return fail(ErrorKind::Kind, "only a link that adds or rotates in a device carries an attestation");
    }

    // What it does.
    match &d.op {
        Op::Add { device } => {
            if matches!(s.owner, Owner::Plane {}) {
                return fail(ErrorKind::Kind, "the control plane's chain holds nodes only");
            }
            fresh_device(&s, device)?;
            if s.devices.len() >= MAX_DEVICES {
                return fail(ErrorKind::Limit, format!("a chain has at most {MAX_DEVICES} devices"));
            }
            s.devices.push(Live { device: device.clone(), seq: d.seq, added_by: signer_kid.into(), by_admin: marked });
        }
        Op::Revoke { kid } => {
            let i = s.devices.iter().position(|x| &x.device.key.kid == kid).ok_or_else(|| ChainError {
                kind: ErrorKind::NotNext,
                message: format!("{kid} isn't a device on this chain"),
            })?;
            let gone = s.devices.remove(i);
            s.gone.push(gone.device.key.kid);
            s.gone.extend(gone.device.login.map(|l| l.kid));
        }
        Op::Node { node } => {
            if s.in_use(&node.sign.kid) {
                return fail(ErrorKind::Duplicate, format!("key {} is or was on this chain already", node.sign.kid));
            }
            if s.nodes.iter().any(|n| n.node.name == node.name) {
                return fail(ErrorKind::Duplicate, format!("this chain has a node named {} already", node.name));
            }
            if s.nodes.len() >= MAX_NODES {
                return fail(ErrorKind::Limit, format!("a chain has at most {MAX_NODES} nodes"));
            }
            s.nodes.push(LiveNode { node: node.clone(), seq: d.seq, added_by: signer_kid.into(), by_admin: marked });
        }
        Op::DropNode { kid } => {
            let i = s.nodes.iter().position(|n| &n.node.sign.kid == kid).ok_or_else(|| ChainError {
                kind: ErrorKind::NotNext,
                message: format!("{kid} isn't a node on this chain"),
            })?;
            s.gone.push(s.nodes.remove(i).node.sign.kid);
        }
        Op::Rotate { old, device } => {
            if !matches!(&d.by, By::Device { kid } if kid == old) {
                return fail(ErrorKind::Signer, "a device rotates only its own key, signing with it");
            }
            let i = s.devices.iter().position(|x| &x.device.key.kid == old).expect("the signer is a live device");
            if s.devices[i].device.kind != device.kind {
                return fail(ErrorKind::Kind, "a rotated key keeps its device's kind");
            }
            let was = s.devices.remove(i);
            // The old signing key is gone before the new keys are checked, so it can't come back as either; a login
            // key kept as it was stays, one dropped or replaced is gone too.
            s.gone.push(was.device.key.kid.clone());
            let keeps_login = was.device.login.is_some() && was.device.login == device.login;
            if !keeps_login {
                s.gone.extend(was.device.login.as_ref().map(|l| l.kid.clone()));
            }
            let new_keys: Vec<&Admin> =
                std::iter::once(&device.key).chain(device.login.iter().filter(|_| !keeps_login)).collect();
            for k in new_keys {
                if s.in_use(&k.kid) {
                    return fail(ErrorKind::Duplicate, format!("key {} is or was on this chain already", k.kid));
                }
            }
            let by_admin = was.by_admin || marked;
            s.devices.insert(i, Live { device: device.clone(), seq: d.seq, added_by: signer_kid.into(), by_admin });
        }
    }
    s.seq = d.seq;
    s.hash = hash(&bytes);
    s.at = d.at;
    Ok(s)
}

/// A device's keys are new to the chain: never on it, never gone from it.
fn fresh_device(s: &State, device: &Device) -> Result<(), ChainError> {
    for k in std::iter::once(&device.key).chain(device.login.iter()) {
        if s.in_use(&k.kid) {
            return fail(ErrorKind::Duplicate, format!("key {} is or was on this chain already", k.kid));
        }
    }
    Ok(())
}

/// The root's states, one per version, from its versions: what [`check`] takes as `roots`.
pub fn root_states(versions: &[root::Version], pinned: Option<&str>, now: i64) -> Result<Vec<root::State>, String> {
    let mut out: Vec<root::State> = Vec::with_capacity(versions.len());
    for v in versions {
        out.push(root::check(out.last(), v, now)?);
    }
    let last = out.last().ok_or("there's no fleet key yet")?;
    if let Some(p) = pinned
        && p != last.root
    {
        return Err(format!("this fleet key is {}, and {p} is pinned", last.root));
    }
    Ok(out)
}

/// Check a whole chain from its first link. With `pinned`, it must be that chain.
pub fn replay(links: &[Link], roots: Roots, pinned: Option<&str>, now: i64) -> Result<State, ChainError> {
    if links.len() > MAX_LINKS {
        return fail(ErrorKind::Limit, format!("a chain has at most {MAX_LINKS} links"));
    }
    let mut state: Option<State> = None;
    for l in links {
        state = Some(check(state.as_ref(), l, roots, now)?);
    }
    let state =
        state.ok_or_else(|| ChainError { kind: ErrorKind::Malformed, message: "a chain has no links".into() })?;
    if let Some(p) = pinned
        && p != state.chain
    {
        return fail(ErrorKind::Pin, format!("this is chain {}, and {p} is pinned", state.chain));
    }
    Ok(state)
}

/// [`replay`], for a verifier that asked for one owner's chain: a chain of anyone else is refused, so a plane can't
/// answer a question about one person with another's chain. One chain per person isn't something a single answer can
/// show: the key transparency log, which holds every chain, is what catches a second one.
pub fn replay_for(
    links: &[Link],
    roots: Roots,
    owner: &Owner,
    pinned: Option<&str>,
    now: i64,
) -> Result<State, ChainError> {
    let s = replay(links, roots, pinned, now)?;
    if &s.owner != owner {
        return fail(ErrorKind::Pin, "this chain belongs to someone else than the one asked for");
    }
    Ok(s)
}

/// Check a replayed chain against a verifier's pin (the chain, the latest link it had seen and that link's hash): the
/// same chain, no fewer links, and the link seen before still in it, unchanged.
pub fn check_pin((chain, seq, hash_seen): (&str, u64, &str), links: &[Link], s: &State) -> Result<(), ChainError> {
    if u64::try_from(links.len()).ok() != Some(s.seq)
        || links.last().map(Link::hash).as_deref() != Some(s.hash.as_str())
    {
        return fail(ErrorKind::Pin, "the links and the state checked aren't the same chain: replay the links first");
    }
    if chain != s.chain {
        return fail(ErrorKind::Pin, format!("this is chain {}, and {chain} is pinned", s.chain));
    }
    if s.seq < seq {
        return fail(ErrorKind::Pin, format!("chain {chain} has {} links, and {seq} were seen: rolled back", s.seq));
    }
    let seen = usize::try_from(seq).ok().and_then(|n| n.checked_sub(1)).and_then(|i| links.get(i));
    if seen.map(|l| hash(&l.link.bytes())).as_deref() != Some(hash_seen) {
        return fail(ErrorKind::Pin, format!("link {seq} of chain {chain} isn't the one seen before: a fork"));
    }
    Ok(())
}

/// What a device signs to sign in with a chain key: a challenge the plane gave it, for its key only.
pub fn login_bytes(plane: &str, root: &str, chain: &str, kid: &str, challenge: &str, label: &str) -> Vec<u8> {
    let mut out = LOGIN_HEADER.to_string();
    line(&mut out, "plane", plane);
    line(&mut out, "root", root);
    line(&mut out, "chain", chain);
    line(&mut out, "kid", kid);
    line(&mut out, "challenge", challenge);
    line(&mut out, "label", label);
    out.into_bytes()
}

/// Check a sign-in: `kid` may sign in on this chain ([`State::login_key`]) and `sig` is its signature. Answers the
/// device it signed in.
pub fn check_login<'a>(
    s: &'a State,
    kid: &str,
    challenge: &str,
    label: &str,
    sig: &[u8],
) -> Result<&'a Live, ChainError> {
    label_ok("a device's label", label)?;
    if challenge.len() != 43 || unb64(challenge).map(|b| b.len()) != Ok(32) {
        return fail(ErrorKind::Malformed, "a challenge is 32 bytes in base64url");
    }
    let (key, dev) = s
        .login_key(kid)
        .ok_or_else(|| ChainError { kind: ErrorKind::Signer, message: format!("{kid} can't sign in on this chain") })?;
    key.verifies(&login_bytes(&s.plane, &s.root, &s.chain, kid, challenge, label), sig)
        .map_err(|e| ChainError { kind: ErrorKind::Signature, message: e })?;
    Ok(dev)
}

/// A key's ID, as a link names it.
pub fn kid(public: &[u8]) -> String {
    kid_of(public)
}

#[cfg(test)]
#[path = "chain_tests.rs"]
pub(crate) mod tests;
