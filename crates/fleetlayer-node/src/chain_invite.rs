//! A node joining its person's device chain by invite (`docs/device-chains.md`, "A node joins your chain";
//! `fleetlayer_plane::chain_invite`).
//!
//! The person's device turns a join token into a chain invite, `flj_<secret>.<chain>.<root>.<expiry>.<K>`, and the
//! person puts it in the node's token file as they would a join token. Before the trade, the node keeps the part after
//! the `flj_` token here (`chain-invite.json`, mode 0600) and trades only the join token: the plane never sees K, the
//! chain or the root from it.
//!
//! While it holds the invite, the node sends the plane its card tagged under K (`link/chain_card`), for the person's
//! device to read and check. When the plane asks it to prove the link that adds it (`link/chain_node_proof`), it
//! checks that link against the invite alone, and proves once: the invite is gone before the proof leaves.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use fleetlayer_plane::chain::{self, Link};
use fleetlayer_plane::chain_invite::{self as ci, Invite};
use fleetlayer_plane::root::{self, Admin, Alg};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Node;

const FILE: &str = "chain-invite.json";
/// How often the node sends its card again while it holds an invite (a plane that restarted forgets cards).
const RESEND: Duration = Duration::from_secs(300);

/// What the node keeps of its invite: never the join token, which it traded.
#[derive(Clone, Serialize, Deserialize)]
struct Held {
    chain: String,
    root: String,
    expires: i64,
    /// K, base64url.
    key: String,
}

impl Held {
    fn invite(&self) -> Option<Invite> {
        let key = URL_SAFE_NO_PAD.decode(&self.key).ok()?.try_into().ok()?;
        Some(Invite {
            join: String::new(),
            chain: self.chain.clone(),
            root: self.root.clone(),
            expires: self.expires,
            key,
        })
    }
}

fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

fn read(home: &Path) -> Option<Held> {
    let text = std::fs::read_to_string(path(home)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write(home: &Path, h: &Held) -> std::io::Result<()> {
    crate::inbox::write_private(&path(home), &serde_json::to_vec(h).unwrap_or_default())
}

/// If the token file holds a chain invite, keep the invite and leave only its join token there, for
/// `join::exchange_if_joining` to trade. Nothing to do for a plain join token or a node token.
pub fn split_token_file(home: &Path, token_file: &Path) -> anyhow::Result<()> {
    let Ok(text) = std::fs::read_to_string(token_file) else { return Ok(()) };
    let invite = match Invite::parse(&text) {
        Ok(Some(i)) => i,
        Ok(None) => return Ok(()),
        Err(e) => anyhow::bail!("the token file {}: {e}", token_file.display()),
    };
    if invite.expires <= now() {
        anyhow::bail!("the chain invite in {} has expired: ask for a new one", token_file.display());
    }
    if invite.expires > now() + ci::MAX_INVITE + ci::CLOCK_SKEW {
        anyhow::bail!(
            "the chain invite in {} lasts longer than a day: it isn't one Fleetlayer made",
            token_file.display()
        );
    }
    let held = Held {
        chain: invite.chain.clone(),
        root: invite.root.clone(),
        expires: invite.expires,
        key: URL_SAFE_NO_PAD.encode(invite.key),
    };
    write(home, &held).map_err(|e| anyhow::anyhow!("keeping the chain invite in {}: {e}", path(home).display()))?;
    crate::join::keep(token_file, &invite.join)
        .map_err(|e| anyhow::anyhow!("writing the join token back to {}: {e}", token_file.display()))?;
    tracing::info!(chain = %invite.chain, "kept a chain invite: the node joins its person's chain once their device signs");
    Ok(())
}

/// This node's card as a chain names it: its name and keys. None without a sign key.
pub fn own_card(node: &Node) -> Option<chain::Node> {
    let sign = Admin::new(Alg::EdDSA, &node.audit.sign_key_bytes()?).ok()?;
    Some(chain::Node {
        name: node.name.clone(),
        sign,
        x25519: node.public_key.clone(),
        pq: node.pq_public_key.clone(),
        rented: false,
    })
}

/// The card to send for `held`: its invite's ID, the card, and the tag under K.
fn card_for(node: &Node, held: &Held) -> Option<l::ChainCard> {
    let invite = held.invite()?;
    let card = own_card(node)?;
    let tag = ci::card_tag(&invite.key, &card);
    Some(l::ChainCard { invite: invite.id(), card: serde_json::to_value(&card).ok()?, tag })
}

/// While the node holds an invite, send its tagged card to the plane, again every few minutes; drop an expired one.
pub async fn run(node: Arc<Node>) {
    // Told once per invite: the person compares this with what `fleetlayer plane chain add-node` shows before saying yes.
    let mut told = None;
    loop {
        if let Some(held) = read(&node.home) {
            if held.expires <= now() {
                let _ = std::fs::remove_file(path(&node.home));
                tracing::warn!(chain = %held.chain, "this node's chain invite expired before anyone added it: ask for a new one");
            } else if let Some(card) = card_for(&node, &held)
                && let Some(peer) = node.link.peer().await
            {
                match peer.request_within::<_, Value>(l::method::CHAIN_CARD, &card, Duration::from_secs(15)).await {
                    Ok(_) if told.as_ref() != Some(&card.invite) => {
                        let kid = own_card(&node).map(|c| c.sign.kid).unwrap_or_default();
                        tracing::info!(
                            invite = %card.invite,
                            "sent this node's card under its chain invite: its name is {} and its sign key {kid}. \
                             `fleetlayer plane chain add-node` must show the same before you say yes",
                            node.name
                        );
                        told = Some(card.invite.clone());
                    }
                    Ok(_) => tracing::debug!(invite = %card.invite, "sent this node's card under its chain invite"),
                    Err(e) => {
                        tracing::warn!(invite = %card.invite, "the control plane didn't take this node's card: {}", e.message)
                    }
                }
            }
        }
        tokio::time::sleep(RESEND).await;
    }
}

static PROVING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// `link/chain_node_proof`: prove the link that adds this node to the chain it was invited to, after checking it
/// against the invite, once.
pub async fn prove(node: &Node, req: l::ChainNodeProof) -> Result<Value, RpcError> {
    let _one = PROVING.lock().await;
    let Some(held) = read(&node.home) else {
        return Err(RpcError::refused("this node holds no chain invite (it was used, or it expired)"));
    };
    let refuse = |why: &str| {
        if crate::hosted::untrusted(node) {
            crate::hosted::refuse(node, "a chain link to prove", why)
        } else {
            node.audit.note("chain-refused", &held.chain, why);
            RpcError::refused(format!("{} doesn't prove that link: {why}", node.name))
        }
    };
    let invite = held.invite().ok_or_else(|| refuse("its chain invite is unreadable"))?;
    let versions: Vec<root::Version> =
        serde_json::from_value(req.versions).map_err(|e| refuse(&format!("the fleet key's versions: {e}")))?;
    let links: Vec<Link> = serde_json::from_value(req.links).map_err(|e| refuse(&format!("the chain's links: {e}")))?;
    let link: Link = serde_json::from_value(req.link).map_err(|e| refuse(&format!("the link: {e}")))?;
    let card = own_card(node).ok_or_else(|| refuse("it has no sign key"))?;
    let sign = |b: &[u8]| node.audit.sign_chain_link(b);
    let proof =
        ci::proof_for(&invite, &card, &sign, &versions, &links, &link, now()).map_err(|e| refuse(&e.message))?;
    // Gone before the proof leaves: if the answer is lost, the person asks for a new invite.
    std::fs::remove_file(path(&node.home)).map_err(|e| refuse(&format!("couldn't drop its used invite: {e}")))?;
    node.audit.note("chain-joined", &invite.chain, &format!("proved link {} for the person's device", link.link.seq));
    tracing::info!(chain = %invite.chain, "proved the link that adds this node to its person's chain");
    Ok(json!({"proof": URL_SAFE_NO_PAD.encode(&proof)}))
}

#[cfg(test)]
#[path = "chain_invite_tests.rs"]
mod tests;
