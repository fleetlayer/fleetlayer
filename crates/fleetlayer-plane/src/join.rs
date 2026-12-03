//! Joining two planes (federation stage 2, `docs/connected-fleets.md`): the invite, the joiner's commitment, the
//! transcript both sides sign, the codes each admin types and the join proofs.
//!
//! The joiner moves first and commits to its nonce and card before it sees the inviter's, so whoever moves second
//! can't choose values that make the codes come out as they like (grinding). The joiner shows the invite's secret
//! (over TLS; the inviting side kept only its hash), and both sides prove a current key of their plane with a join
//! proof over the transcript, naming the other plane. Each screen shows its own code; each admin types the code the
//! other screen shows.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{Card, SKEW_SECS, Signed, b64, canonical, public_from_b64, unb64, verify};

pub const DOMAIN_JOIN: &str = "fleetlayer-peer-join/1";
const DOMAIN_INVITE_ID: &str = "fleetlayer-peer-join/1 invite";
const DOMAIN_COMMIT: &str = "fleetlayer-peer-join/1 commit";
const DOMAIN_TRANSCRIPT: &str = "fleetlayer-peer-join/1 transcript";
const DOMAIN_CODE: &str = "fleetlayer-peer-join/1 code";
/// An invite's prefix.
pub const INVITE_PREFIX: &str = "fli_";
/// How long an invite lasts unless the admin says otherwise, and the most it may.
pub const INVITE_SECS: i64 = 3600;
pub const INVITE_MAX_SECS: i64 = 7 * 24 * 3600;
/// How many words a code has (11 bits each).
pub const CODE_WORDS: usize = 4;

/// Which side of a join a proof, MAC or code is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Inviter,
    Joiner,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Inviter => "inviter",
            Role::Joiner => "joiner",
        }
    }

    pub fn other(self) -> Role {
        match self {
            Role::Inviter => Role::Joiner,
            Role::Joiner => Role::Inviter,
        }
    }
}

/// What an invite carries: the inviting plane's ID (which its card must have), a secret only the two admins see, when
/// it expires, and where to dial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invite {
    pub v: u32,
    pub plane: String,
    pub secret: String,
    pub expires: i64,
    pub address: String,
}

impl Invite {
    /// A new invite with a fresh secret.
    pub fn new(plane: &str, address: &str, expires: i64) -> Result<Invite, String> {
        let mut secret = [0u8; 32];
        getrandom::fill(&mut secret).map_err(|e| format!("no randomness: {e}"))?;
        Ok(Invite { v: 1, plane: plane.into(), secret: b64(&secret), expires, address: address.into() })
    }

    /// The text an admin passes on: `fli_` and base64url of its canonical JSON.
    pub fn encode(&self) -> String {
        format!("{INVITE_PREFIX}{}", b64(canonical(&serde_json::to_value(self).unwrap_or_default()).as_bytes()))
    }

    /// An invite from its text, checked: version 1, a plane ID's shape, a 32-byte secret, a `wss://` address (or
    /// `ws://` to a loopback address, for tests and one machine), and not expired at `now`.
    pub fn decode(text: &str, now: i64) -> Result<Invite, String> {
        let body = text.trim().strip_prefix(INVITE_PREFIX).ok_or("an invite starts with fli_")?;
        let inv: Invite = serde_json::from_slice(&unb64(body)?).map_err(|e| format!("not an invite: {e}"))?;
        if inv.v != 1 {
            return Err(format!("an invite of version {}, and this side reads version 1", inv.v));
        }
        if !inv.plane.starts_with("fp_") || inv.plane.len() != 29 {
            return Err("the invite's plane ID isn't one".into());
        }
        inv.secret()?;
        if !address_ok(&inv.address) {
            return Err("the invite's address isn't wss:// (plain ws:// only to this machine)".into());
        }
        if inv.expires <= now {
            return Err("the invite has expired: ask for a new one".into());
        }
        Ok(inv)
    }

    pub fn secret(&self) -> Result<[u8; 32], String> {
        unb64(&self.secret)?.try_into().map_err(|_| "an invite's secret is 32 bytes".to_string())
    }
}

/// An address a plane may be dialled at: `wss://`, or plain `ws://` only to this machine (tests, one machine).
pub fn address_ok(a: &str) -> bool {
    a.starts_with("wss://") || is_loopback_ws(a)
}

fn is_loopback_ws(a: &str) -> bool {
    let Some(rest) = a.strip_prefix("ws://") else { return false };
    let authority = rest.split('/').next().unwrap_or("");
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    host == "127.0.0.1" || host == "localhost" || host == "::1"
}

fn h(domain: &str, parts: &[&[u8]]) -> [u8; 32] {
    let mut d = Sha256::new();
    d.update(domain.as_bytes());
    d.update([0u8]);
    for p in parts {
        // Each part's length first, so no two lists of parts hash the same.
        d.update((p.len() as u64).to_be_bytes());
        d.update(p);
    }
    d.finalize().into()
}

/// What the inviting side keeps of an invite and the joiner sends to name it: a hash of its secret, never the secret.
pub fn invite_id(secret: &[u8; 32]) -> String {
    b64(&h(DOMAIN_INVITE_ID, &[secret]))
}

fn card_bytes(card: &Signed) -> Vec<u8> {
    canonical(&serde_json::to_value(card).unwrap_or_default()).into_bytes()
}

/// The joiner's commitment to its nonce and card, sent before it sees the inviter's.
pub fn commit(nonce: &[u8; 32], card: &Signed) -> [u8; 32] {
    h(DOMAIN_COMMIT, &[nonce, &card_bytes(card)])
}

/// Everything the join said, in order: the invite's secret (hashed), both cards, the commitment and both nonces.
pub fn transcript(
    secret: &[u8; 32],
    inviter_card: &Signed,
    joiner_card: &Signed,
    commitment: &[u8; 32],
    inviter_nonce: &[u8; 32],
    joiner_nonce: &[u8; 32],
) -> [u8; 32] {
    transcript_from_hash(&secret_hash(secret), inviter_card, joiner_card, commitment, inviter_nonce, joiner_nonce)
}

/// The secret's hash, as the transcript holds it.
pub fn secret_hash(secret: &[u8; 32]) -> [u8; 32] {
    Sha256::digest(secret).into()
}

/// The transcript from the secret's hash: what a plane signer recomputes, never seeing the secret.
pub fn transcript_from_hash(
    secret_hash: &[u8; 32],
    inviter_card: &Signed,
    joiner_card: &Signed,
    commitment: &[u8; 32],
    inviter_nonce: &[u8; 32],
    joiner_nonce: &[u8; 32],
) -> [u8; 32] {
    h(
        DOMAIN_TRANSCRIPT,
        &[secret_hash, &card_bytes(inviter_card), &card_bytes(joiner_card), commitment, inviter_nonce, joiner_nonce],
    )
}

/// Everything a join said, as the control plane hands it to its signer: the signer recomputes the transcript from
/// it, never taking one on trust. Unknown fields are refused.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub inviter_card: Signed,
    pub joiner_card: Signed,
    pub commit: String,
    pub inviter_nonce: String,
    pub joiner_nonce: String,
    pub secret_hash: String,
}

fn b32(s: &str, what: &str) -> Result<[u8; 32], String> {
    unb64(s)?.try_into().map_err(|_| format!("{what} is 32 bytes"))
}

impl Record {
    /// The transcript, checked: both cards valid at `now`, this side's card (by `role`) is plane `us`, and the other
    /// side's is plane `peer`. A record naming any other plane, or a card that doesn't check out, is refused.
    pub fn transcript(&self, us: &str, role: Role, peer: &str, now: i64) -> Result<[u8; 32], String> {
        let inviter = crate::check_card(&self.inviter_card, now).map_err(|e| format!("the inviter's card: {e}"))?;
        let joiner = crate::check_card(&self.joiner_card, now).map_err(|e| format!("the joiner's card: {e}"))?;
        let (own, other) = match role {
            Role::Inviter => (&inviter, &joiner),
            Role::Joiner => (&joiner, &inviter),
        };
        if own.id != us {
            return Err("this side's card in the join isn't this plane's".into());
        }
        if other.id != peer {
            return Err("the other side's card in the join isn't the plane asked for".into());
        }
        Ok(transcript_from_hash(
            &b32(&self.secret_hash, "the secret's hash")?,
            &self.inviter_card,
            &self.joiner_card,
            &b32(&self.commit, "the commitment")?,
            &b32(&self.inviter_nonce, "the inviter's nonce")?,
            &b32(&self.joiner_nonce, "the joiner's nonce")?,
        ))
    }
}

/// The code `role`'s side shows: four words from a fixed list of 2048, from the role, both plane IDs and the
/// transcript. The plane IDs are in it so one join's transcript gives other codes for any other pair of planes.
pub fn code(role: Role, inviter: &str, joiner: &str, transcript: &[u8; 32]) -> String {
    let d = h(DOMAIN_CODE, &[role.as_str().as_bytes(), inviter.as_bytes(), joiner.as_bytes(), transcript]);
    let words = bip39::Language::English.word_list();
    let bits = u64::from_be_bytes(d[..8].try_into().expect("8 bytes"));
    (0..CODE_WORDS).map(|i| words[((bits >> (64 - 11 * (i + 1))) & 0x7ff) as usize]).collect::<Vec<_>>().join(" ")
}

/// A code as typed: lower case, single spaces, so "Apple  Banana" matches "apple banana".
pub fn normalise_code(typed: &str) -> String {
    typed.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>().join(" ")
}

/// What a join proof signs: this plane, the other plane, this side's role and the transcript. Unknown fields are
/// refused when it's checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinProof {
    pub plane: String,
    pub peer: String,
    pub role: Role,
    pub transcript: String,
}

pub fn join_proof_payload(plane: &str, peer: &str, role: Role, transcript: &[u8; 32]) -> Value {
    json!({"plane": plane, "peer": peer, "role": role, "transcript": b64(transcript)})
}

/// The key of `card` that `kid` names, if it's live at `now`.
pub fn live_key(card: &Card, kid: &str, now: i64) -> Result<[u8; 32], String> {
    let k = card
        .keys
        .iter()
        .find(|k| k.kid == kid && k.since <= now + SKEW_SECS && k.until.is_none_or(|u| u > now))
        .ok_or_else(|| "signed by a key that isn't one of the plane's current keys".to_string())?;
    public_from_b64(&k.ed25519)
}

/// Check the other side's join proof: signed by a current key of its card, for exactly this join (its plane, ours,
/// its role, this transcript).
pub fn check_join_proof(
    card: &Card,
    proof: &Signed,
    us: &str,
    role: Role,
    transcript: &[u8; 32],
    now: i64,
) -> Result<(), String> {
    verify(DOMAIN_JOIN, proof, &live_key(card, &proof.kid, now)?)?;
    let p: JoinProof = serde_json::from_value(proof.payload.clone()).map_err(|e| format!("not a join proof: {e}"))?;
    if p.plane != card.id || p.peer != us || p.role != role || p.transcript != b64(transcript) {
        return Err("the join proof is for another join".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DOMAIN_CARD, Key};

    fn card_of(g: &Key, r: &Key, now: i64) -> Signed {
        let rh = crate::recovery_hash_b64(&r.public());
        let rh_raw = unb64(&rh).unwrap();
        let c = Card {
            v: 1,
            id: crate::plane_id(&g.public(), &r.public()),
            genesis: crate::public_b64(&g.public()),
            recovery_hash: rh,
            history: vec![],
            keys: crate::replay(&g.public(), &rh_raw, &[], now).unwrap(),
            issued: now,
            expires: now + crate::CARD_LIFE_SECS,
        };
        g.sign(DOMAIN_CARD, &serde_json::to_value(c).unwrap())
    }

    #[test]
    fn an_invite_round_trips_and_is_checked() {
        let now = 1_800_000_000;
        let inv = Invite::new("fp_abcdefghijklmnopqrstuvwxyz", "wss://plane.example/v1/peer", now + 60).unwrap();
        assert_eq!(Invite::decode(&inv.encode(), now).unwrap(), inv);
        assert!(Invite::decode(&inv.encode(), now + 60).unwrap_err().contains("expired"));
        let plain = Invite { address: "ws://plane.example/v1/peer".into(), ..inv.clone() };
        assert!(Invite::decode(&plain.encode(), now).unwrap_err().contains("wss://"));
        for local in ["ws://127.0.0.1:7600/v1/peer", "ws://[::1]:7600/v1/peer", "ws://localhost/v1/peer"] {
            let i = Invite { address: local.into(), ..inv.clone() };
            assert!(Invite::decode(&i.encode(), now).is_ok(), "{local}");
        }
        for remote in ["ws://[2001:db8::1]:7600/v1/peer", "ws://127.0.0.1.example/v1/peer", "ws://localhost.example/x"]
        {
            let i = Invite { address: remote.into(), ..inv.clone() };
            assert!(Invite::decode(&i.encode(), now).is_err(), "{remote}");
        }
        assert!(Invite::decode("fli_bm90IGpzb24", now).is_err());
        // Unknown fields are refused.
        let mut v = serde_json::to_value(&inv).unwrap();
        v["extra"] = json!(1);
        let text = format!("{INVITE_PREFIX}{}", b64(canonical(&v).as_bytes()));
        assert!(Invite::decode(&text, now).unwrap_err().contains("unknown field"));
    }

    /// The whole exchange, as both sides compute it: the codes differ by role, match across sides, and change with
    /// anything in the transcript; proofs check out only for this join and role.
    #[test]
    fn a_join_computes_the_same_on_both_sides_and_binds_everything() {
        let now = 1_800_000_000;
        let (gi, ri, gj, rj) =
            (Key::generate().unwrap(), Key::generate().unwrap(), Key::generate().unwrap(), Key::generate().unwrap());
        let (ci, cj) = (card_of(&gi, &ri, now), card_of(&gj, &rj, now));
        let (card_i, card_j) = (crate::check_card(&ci, now).unwrap(), crate::check_card(&cj, now).unwrap());
        let secret = [7u8; 32];
        let (ni, nj) = ([1u8; 32], [2u8; 32]);
        let c = commit(&nj, &cj);
        let t = transcript(&secret, &ci, &cj, &c, &ni, &nj);
        let (i, j) = (card_i.id.as_str(), card_j.id.as_str());
        assert_ne!(code(Role::Inviter, i, j, &t), code(Role::Joiner, i, j, &t));
        assert_eq!(code(Role::Joiner, i, j, &t).split(' ').count(), CODE_WORDS);
        // The same transcript gives other codes for another pair of planes.
        assert_ne!(code(Role::Joiner, i, "fp_other", &t), code(Role::Joiner, i, j, &t));
        assert_eq!(normalise_code(" Abandon  ability\tABLE about "), "abandon ability able about");
        // A different nonce (a grinding attempt after the commitment) changes the transcript and the codes.
        let t2 = transcript(&secret, &ci, &cj, &c, &[9u8; 32], &nj);
        assert_ne!(code(Role::Joiner, i, j, &t), code(Role::Joiner, i, j, &t2));
        assert_ne!(commit(&[3u8; 32], &cj), c);

        // Another secret, another transcript.
        assert_ne!(transcript(&[8u8; 32], &ci, &cj, &c, &ni, &nj), t);

        // A record gives the signer the same transcript, but only for the planes it names, on the right sides.
        let rec = Record {
            inviter_card: ci.clone(),
            joiner_card: cj.clone(),
            commit: b64(&c),
            inviter_nonce: b64(&ni),
            joiner_nonce: b64(&nj),
            secret_hash: b64(&secret_hash(&secret)),
        };
        assert_eq!(rec.transcript(j, Role::Joiner, i, now).unwrap(), t);
        assert_eq!(rec.transcript(i, Role::Inviter, j, now).unwrap(), t);
        assert!(rec.transcript(j, Role::Joiner, "fp_someone_else", now).is_err(), "another peer");
        assert!(rec.transcript(i, Role::Joiner, j, now).is_err(), "the wrong side");
        assert!(rec.transcript(j, Role::Joiner, i, now + 2 * crate::CARD_LIFE_SECS).is_err(), "expired cards");

        let proof = gj.sign(DOMAIN_JOIN, &join_proof_payload(&card_j.id, &card_i.id, Role::Joiner, &t));
        check_join_proof(&card_j, &proof, &card_i.id, Role::Joiner, &t, now).unwrap();
        assert!(check_join_proof(&card_j, &proof, &card_i.id, Role::Inviter, &t, now).is_err());
        assert!(check_join_proof(&card_j, &proof, &card_j.id, Role::Joiner, &t, now).is_err());
        assert!(check_join_proof(&card_j, &proof, &card_i.id, Role::Joiner, &t2, now).is_err());
        // Signed by a key that isn't the card's.
        let stranger = gi.sign(DOMAIN_JOIN, &join_proof_payload(&card_j.id, &card_i.id, Role::Joiner, &t));
        assert!(check_join_proof(&card_j, &stranger, &card_i.id, Role::Joiner, &t, now).is_err());
        // An extra field is refused.
        let mut payload = join_proof_payload(&card_j.id, &card_i.id, Role::Joiner, &t);
        payload["also"] = json!("x");
        let extra = gj.sign(DOMAIN_JOIN, &payload);
        assert!(check_join_proof(&card_j, &extra, &card_i.id, Role::Joiner, &t, now).is_err());
    }
}
