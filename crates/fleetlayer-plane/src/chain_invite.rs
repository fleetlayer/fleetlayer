//! A node joining a person's device chain (`docs/device-chains.md`, "A node joins your chain"). The plane may be
//! hostile, so everything the node and the person's device rely on travels outside it:
//!
//! - **The invite.** The person's device turns a plane-made join token into `flj_<secret>.<chain>.<root>.<expiry>.<K>`.
//!   K is 32 random bytes only the device and the node know. The person carries the string to the node; the node sends
//!   only the `flj_` part to the plane, and keeps the rest.
//! - **The card.** The node tags its card (name and keys) with HMAC-SHA256 under K ([`card_tag`]). The device signs a
//!   node link only for a card whose tag checks, so a plane can't put another node's keys in front of it.
//! - **The proof.** Before the node signs its proof of the link, it checks it against its invite, never against what
//!   the plane says ([`proof_for`]): the root and chain the invite names, replayed from their start; the link at the
//!   chain's head; the node's own card; a date near its clock. The proof signs [`chain::Draft::bytes`], which the node
//!   builds from the parsed link, under the device chain's own header.

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::chain::{self, ChainError, ErrorKind, Link, Node, Op, Owner};
use crate::envelope::line;
use crate::{b64, root, unb64};

/// What a node's tagged card starts with.
pub const CARD_HEADER: &str = "fleetlayer chain node card v1\n";
const ID_DOMAIN: &str = "fleetlayer chain invite id v1";
/// How far a link's date may be from the node's clock, in seconds.
pub const CLOCK_SKEW: i64 = 300;
/// The longest an invite may last, in seconds: a join token lasts a day at most.
pub const MAX_INVITE: i64 = 86_400;

/// A chain invite: the join token, the chain and root it's for, when it ends (Unix seconds) and the shared key.
#[derive(Clone, PartialEq, Eq)]
pub struct Invite {
    pub join: String,
    pub chain: String,
    pub root: String,
    pub expires: i64,
    pub key: [u8; 32],
}

impl std::fmt::Debug for Invite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the join token or the key.
        f.debug_struct("Invite")
            .field("chain", &self.chain)
            .field("root", &self.root)
            .field("expires", &self.expires)
            .finish()
    }
}

impl Invite {
    /// A new invite for a node's join token to `chain` under `root`, with a fresh key, lasting [`MAX_INVITE`] from `now`.
    pub fn new(join: &str, chain: &str, root: &str, now: i64) -> Result<Invite, String> {
        let join = join.trim();
        if !join.starts_with("flj_") || join.contains('.') || join.chars().any(char::is_whitespace) {
            return Err(
                "that isn't a node's join token (flj_…): `fleetlayer admin node add --join-token` makes one".into()
            );
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| format!("no randomness for the invite's key: {e}"))?;
        Ok(Invite { join: join.into(), chain: chain.into(), root: root.into(), expires: now + MAX_INVITE, key })
    }

    /// The string the person carries to the node.
    pub fn encode(&self) -> String {
        format!("{}.{}.{}.{}.{}", self.join, self.chain, self.root, self.expires, b64(&self.key))
    }

    /// A join token with or without an invite: `Ok(None)` for a plain one (no `.`).
    pub fn parse(s: &str) -> Result<Option<Invite>, String> {
        let s = s.trim();
        let Some((join, rest)) = s.split_once('.') else { return Ok(None) };
        let bad = || "that join token's chain invite isn't flj_….fc_….fr_….<expiry>.<key>".to_string();
        let parts: Vec<&str> = rest.split('.').collect();
        let [chain, root, expires, key] = parts[..] else { return Err(bad()) };
        if !join.starts_with("flj_") || !chain.starts_with("fc_") || !root.starts_with("fr_") {
            return Err(bad());
        }
        let expires: i64 = expires.parse().map_err(|_| bad())?;
        let key: [u8; 32] = unb64(key).ok().and_then(|k| k.try_into().ok()).ok_or_else(bad)?;
        Ok(Some(Invite { join: join.into(), chain: chain.into(), root: root.into(), expires, key }))
    }

    /// The invite's ID, which the card carries so the device finds it: derived from K under its own domain, never a
    /// bare hash of it.
    pub fn id(&self) -> String {
        invite_id(&self.key)
    }
}

pub fn invite_id(key: &[u8; 32]) -> String {
    let mut h = Sha256::new();
    h.update(ID_DOMAIN.as_bytes());
    h.update([0]);
    h.update(key);
    h.finalize()[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// A card's tagged bytes: every field of the node, as the chain writes them.
pub fn card_bytes(node: &Node) -> Vec<u8> {
    let mut out = CARD_HEADER.to_string();
    line(&mut out, "name", &node.name);
    line(&mut out, "sign", &chain::key_line(&node.sign));
    line(&mut out, "x25519", &node.x25519);
    line(&mut out, "pq", &node.pq);
    line(&mut out, "rented", if node.rented { "1" } else { "0" });
    out.into_bytes()
}

fn mac(key: &[u8; 32], node: &Node) -> Hmac<Sha256> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(&card_bytes(node));
    m
}

/// The node's tag on its card, base64url.
pub fn card_tag(key: &[u8; 32], node: &Node) -> String {
    b64(&mac(key, node).finalize().into_bytes())
}

/// Whether `tag` is the invited node's tag on `node`, compared in constant time.
pub fn check_tag(key: &[u8; 32], node: &Node, tag: &str) -> Result<(), String> {
    let tag = unb64(tag).map_err(|_| "that card's tag isn't base64url".to_string())?;
    mac(key, node)
        .verify_slice(&tag)
        .map_err(|_| "that card wasn't tagged by the node you invited: don't sign it".into())
}

fn refuse(kind: ErrorKind, message: impl Into<String>) -> ChainError {
    ChainError { kind, message: message.into() }
}

/// The node's proof for a link the plane asks it to prove, after every check against its invite. A node proves once,
/// so it keeps no count of root versions between requests: a plane withholding a version that removed an admin is the
/// root's own rollback risk (docs/plane-root.md), bounded here by the invite's day.
pub fn proof_for(
    invite: &Invite,
    own: &Node,
    sign: &dyn Fn(&[u8]) -> Option<[u8; 64]>,
    versions: &[root::Version],
    links: &[Link],
    link: &Link,
    now: i64,
) -> Result<Vec<u8>, ChainError> {
    if now > invite.expires {
        return Err(refuse(ErrorKind::Pin, "this node's chain invite has expired: ask for a new one"));
    }
    let roots = chain::root_states(versions, Some(&invite.root), now).map_err(|e| refuse(ErrorKind::Pin, e))?;
    let d = &link.link;
    if d.root != invite.root || d.chain.as_deref() != Some(invite.chain.as_str()) {
        return Err(refuse(ErrorKind::Pin, "that link isn't for the chain and root this node was invited to"));
    }
    let before = chain::replay(links, &roots, Some(&invite.chain), now)?;
    if !matches!(before.owner, Owner::Person { .. }) {
        return Err(refuse(ErrorKind::Kind, "a node joins a person's chain by invite"));
    }
    if d.seq != before.seq + 1 || d.prev.as_deref() != Some(before.hash.as_str()) {
        return Err(refuse(ErrorKind::NotNext, "that link isn't at the chain's head"));
    }
    match &d.op {
        Op::Node { node } if node == own => {}
        _ => return Err(refuse(ErrorKind::Kind, "that link doesn't add this node as it is")),
    }
    if (d.at - now).abs() > CLOCK_SKEW {
        return Err(refuse(ErrorKind::Future, "that link's date is too far from this node's clock"));
    }
    let proof =
        sign(&d.bytes()).ok_or_else(|| refuse(ErrorKind::Signer, "this node's sign key can't sign that"))?.to_vec();
    let mut full = link.clone();
    full.proof = Some(b64(&proof));
    chain::check(Some(&before), &full, &roots, now)?;
    Ok(proof)
}

#[cfg(test)]
#[path = "chain_invite_tests.rs"]
pub(crate) mod tests;
