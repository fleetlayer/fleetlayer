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
        if !crate::is_plane_id(&inv.plane) {
            return Err("the invite's control plane ID isn't one".into());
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

pub(crate) fn h(domain: &str, parts: &[&[u8]]) -> [u8; 32] {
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

pub(crate) fn card_bytes(card: &Signed) -> Vec<u8> {
    canonical(&serde_json::to_value(card).unwrap_or_default()).into_bytes()
}

/// The joiner's commitment to its nonce and card, sent before it sees the inviter's.
/// It covers the invite's secret (hashed) and the inviting plane's ID too, so every input of the transcript the joiner
/// controls is fixed before it sees the inviter's nonce.
pub fn commit(nonce: &[u8; 32], card: &Signed, secret_hash: &[u8; 32], inviter: &str) -> [u8; 32] {
    h(DOMAIN_COMMIT, &[nonce, &card_bytes(card), secret_hash, inviter.as_bytes()])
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

pub(crate) fn b32(s: &str, what: &str) -> Result<[u8; 32], String> {
    unb64(s)?.try_into().map_err(|_| format!("{what} is 32 bytes"))
}

pub(crate) fn random32() -> Result<[u8; 32], String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| format!("no randomness: {e}"))?;
    Ok(b)
}

/// One step of a join, as the control plane asks its plane signer. The signers own the commit-then-reveal: each makes
/// its own nonce, the joiner's signer commits to its nonce and card before it sees anything of the inviter's, and the
/// inviter's signer makes its nonce only once it holds that commitment and checks the opening itself. So neither
/// control plane, even one someone has taken over, can choose values that steer the codes: each join is one guess.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Joiner: make a nonce and commit to it with this plane's card. → `{card, commit}`.
    Begin { peer: String, secret_hash: String },
    /// Inviter: given the joiner's commitment, make a nonce. → `{nonce, card}`.
    Answer { commit: String, secret_hash: String },
    /// Joiner: the inviter's card and nonce arrived; open the commitment and prove. → `{nonce, card, proof}`.
    Reveal { peer: String, peer_card: Signed, peer_nonce: String },
    /// Inviter: the joiner revealed; check the opening and its proof, and prove. → `{proof}`.
    Finish { peer: String, commit: String, joiner_nonce: String, joiner_card: Signed, joiner_proof: Signed },
}

/// How long a begun or answered join waits for its next step, and how many may wait at once.
pub const STEP_SECS: i64 = 300;
const MAX_OPEN: usize = 16;

struct Begun {
    nonce: [u8; 32],
    card: Signed,
    commit: [u8; 32],
    secret_hash: [u8; 32],
    at: i64,
}

struct Answered {
    nonce: [u8; 32],
    card: Signed,
    secret_hash: [u8; 32],
    at: i64,
}

/// What a signer holds between a join's steps (in memory: a restart ends joins in progress).
#[derive(Default)]
pub struct Joins {
    begun: std::collections::HashMap<String, Begun>,
    answered: std::collections::HashMap<String, Answered>,
    /// Answered joins that expired without a finish since the signer last asked ([`Joins::unfinished`]).
    unfinished: usize,
}

#[derive(Debug)]
/// A finished step: the answer to send back, and for `Reveal` and `Finish`, the join to record (the peer, this side's
/// role and the transcript) before the answer goes out.
pub struct Done {
    pub answer: Value,
    pub record: Option<(String, Role, [u8; 32])>,
}

impl Joins {
    fn sweep(&mut self, now: i64) {
        self.begun.retain(|_, b| now - b.at < STEP_SECS);
        let before = self.answered.len();
        self.answered.retain(|_, a| now - a.at < STEP_SECS);
        self.unfinished += before - self.answered.len();
    }

    /// How many answered joins expired without a finish since the last call: each is a guess at the codes someone
    /// could have made and dropped, so the signer counts and shows them.
    pub fn unfinished(&mut self, now: i64) -> usize {
        self.sweep(now);
        std::mem::take(&mut self.unfinished)
    }

    /// Take one step for the plane `us`, whose current card is `own_card` and whose key is `key`. A step whose
    /// earlier step isn't held here (expired, already used, or never made) is refused.
    pub fn step(
        &mut self,
        us: &str,
        own_card: &Signed,
        key: &crate::Key,
        step: Step,
        now: i64,
    ) -> Result<Done, String> {
        self.sweep(now);
        match step {
            Step::Begin { peer, secret_hash } => {
                if peer == us {
                    return Err("a control plane doesn't join itself".into());
                }
                if self.begun.len() >= MAX_OPEN {
                    return Err("too many joins in progress".into());
                }
                let secret_hash = b32(&secret_hash, "the secret's hash")?;
                let nonce = random32()?;
                let c = commit(&nonce, own_card, &secret_hash, &peer);
                self.begun.insert(peer, Begun { nonce, card: own_card.clone(), commit: c, secret_hash, at: now });
                Ok(Done { answer: json!({"card": own_card, "commit": b64(&c)}), record: None })
            }
            Step::Answer { commit: c, secret_hash } => {
                b32(&c, "the commitment")?;
                let secret_hash = b32(&secret_hash, "the secret's hash")?;
                if self.answered.len() >= MAX_OPEN {
                    return Err("too many joins in progress".into());
                }
                if self.answered.contains_key(&c) {
                    return Err("that commitment was answered already".into());
                }
                let nonce = random32()?;
                self.answered.insert(c, Answered { nonce, card: own_card.clone(), secret_hash, at: now });
                Ok(Done { answer: json!({"nonce": b64(&nonce), "card": own_card}), record: None })
            }
            Step::Reveal { peer, peer_card, peer_nonce } => {
                let b = self
                    .begun
                    .remove(&peer)
                    .ok_or("no join begun with that control plane here (or it took too long)")?;
                let theirs = crate::check_card(&peer_card, now).map_err(|e| format!("the inviter's card: {e}"))?;
                if theirs.id != peer {
                    return Err("the inviter's card isn't the control plane this join began with".into());
                }
                let t = transcript_from_hash(
                    &b.secret_hash,
                    &peer_card,
                    &b.card,
                    &b.commit,
                    &b32(&peer_nonce, "the inviter's nonce")?,
                    &b.nonce,
                );
                let proof = key.sign(DOMAIN_JOIN, &join_proof_payload(us, &peer, Role::Joiner, &t));
                Ok(Done {
                    answer: json!({"nonce": b64(&b.nonce), "card": b.card, "proof": proof}),
                    record: Some((peer, Role::Joiner, t)),
                })
            }
            Step::Finish { peer, commit: c, joiner_nonce, joiner_card, joiner_proof } => {
                let a = self
                    .answered
                    .remove(&c)
                    .ok_or("no join answered with that commitment here (or it took too long)")?;
                // An answered join whose finish fails is a guess dropped too: counted like one that expired.
                let r = Self::finish(us, &peer, &c, &joiner_nonce, &joiner_card, &joiner_proof, &a, key, now);
                if r.is_err() {
                    self.unfinished += 1;
                }
                r
            }
        }
    }

    /// Answered joins still open when the signer stops: each counts as unfinished. Clears them.
    pub fn close(&mut self) -> usize {
        let n = self.answered.len() + std::mem::take(&mut self.unfinished);
        self.answered.clear();
        self.begun.clear();
        n
    }

    fn finish(
        us: &str,
        peer: &str,
        c: &str,
        joiner_nonce: &str,
        joiner_card: &Signed,
        joiner_proof: &Signed,
        a: &Answered,
        key: &crate::Key,
        now: i64,
    ) -> Result<Done, String> {
        let nonce_j = b32(joiner_nonce, "the joiner's nonce")?;
        let commitment = b32(c, "the commitment")?;
        // The opening covers the secret's hash the inviter's signer kept at its answer and its own plane ID: nothing
        // the control plane hands over now can change the transcript.
        if commit(&nonce_j, joiner_card, &a.secret_hash, us) != commitment {
            return Err("the joiner's nonce and card aren't what it committed to".into());
        }
        let theirs = crate::check_card(joiner_card, now).map_err(|e| format!("the joiner's card: {e}"))?;
        if theirs.id != peer || peer == us {
            return Err("the joiner's card isn't the control plane asked for".into());
        }
        let t = transcript_from_hash(&a.secret_hash, &a.card, joiner_card, &commitment, &a.nonce, &nonce_j);
        check_join_proof(&theirs, joiner_proof, us, Role::Joiner, &t, now)?;
        let proof = key.sign(DOMAIN_JOIN, &join_proof_payload(us, peer, Role::Inviter, &t));
        Ok(Done { answer: json!({"proof": proof}), record: Some((peer.to_string(), Role::Inviter, t)) })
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
        .ok_or_else(|| "signed by a key that isn't one of the control plane's current keys".to_string())?;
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

/// A plane's first card from its genesis and recovery keys, for tests.
#[cfg(test)]
pub(crate) fn tests_card(g: &crate::Key, r: &crate::Key, now: i64) -> Signed {
    let rh = crate::recovery_hash_b64(&r.public());
    let rh_raw = unb64(&rh).unwrap();
    let c = Card {
        v: 1,
        id: crate::plane_id(&g.public(), &r.public()),
        genesis: crate::public_b64(&g.public()),
        recovery_hash: rh,
        recovery: None,
        history: vec![],
        keys: crate::replay(&g.public(), &rh_raw, &[], now).unwrap(),
        issued: now,
        expires: now + crate::CARD_LIFE_SECS,
    };
    g.sign(crate::DOMAIN_CARD, &serde_json::to_value(c).unwrap())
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
            recovery: None,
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
        let c = commit(&nj, &cj, &secret_hash(&secret), &card_i.id);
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
        assert_ne!(commit(&[3u8; 32], &cj, &secret_hash(&secret), &card_i.id), c);
        assert_ne!(commit(&nj, &cj, &secret_hash(&[8u8; 32]), &card_i.id), c, "another secret");
        assert_ne!(commit(&nj, &cj, &secret_hash(&secret), &card_j.id), c, "another inviter");

        // Another secret, another transcript.
        assert_ne!(transcript(&[8u8; 32], &ci, &cj, &c, &ni, &nj), t);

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

    /// A whole join between two signers: the joiner's signer commits first, the inviter's makes its nonce only after,
    /// both end with the same transcript and each other's valid proofs. Steps out of order, a broken opening, a card
    /// for another plane, a reused commitment and a replayed step are refused.
    #[test]
    fn two_signers_run_the_commit_reveal_themselves() {
        let now = 1_800_000_000;
        let (gi, ri, gj, rj) =
            (Key::generate().unwrap(), Key::generate().unwrap(), Key::generate().unwrap(), Key::generate().unwrap());
        let (ci, cj) = (card_of(&gi, &ri, now), card_of(&gj, &rj, now));
        let (i, j) = (crate::check_card(&ci, now).unwrap().id, crate::check_card(&cj, now).unwrap().id);
        let (mut inviter, mut joiner) = (Joins::default(), Joins::default());
        let sh = b64(&secret_hash(&[7u8; 32]));
        let get = |v: &Value, k: &str| v[k].as_str().unwrap().to_string();
        let signed = |v: &Value, k: &str| serde_json::from_value::<Signed>(v[k].clone()).unwrap();

        // Out of order: no reveal or finish without the earlier step.
        let reveal_first = Step::Reveal { peer: i.clone(), peer_card: ci.clone(), peer_nonce: b64(&[1u8; 32]) };
        assert!(joiner.step(&j, &cj, &gj, reveal_first, now).is_err());

        let begun =
            joiner.step(&j, &cj, &gj, Step::Begin { peer: i.clone(), secret_hash: sh.clone() }, now).unwrap().answer;
        let c = get(&begun, "commit");
        let answered = inviter
            .step(&i, &ci, &gi, Step::Answer { commit: c.clone(), secret_hash: sh.clone() }, now)
            .unwrap()
            .answer;
        assert!(
            inviter.step(&i, &ci, &gi, Step::Answer { commit: c.clone(), secret_hash: sh.clone() }, now).is_err(),
            "one answer per commitment"
        );
        let reveal =
            Step::Reveal { peer: i.clone(), peer_card: signed(&answered, "card"), peer_nonce: get(&answered, "nonce") };
        let revealed = joiner.step(&j, &cj, &gj, reveal.clone(), now).unwrap();
        let (_, role_j, _) = revealed.record.unwrap();
        assert_eq!(role_j, Role::Joiner);
        assert!(joiner.step(&j, &cj, &gj, reveal, now).is_err(), "a reveal is used once");
        let r = revealed.answer;

        // A broken opening (another nonce than committed) is refused, and so is a card for another plane.
        let bad = Step::Finish {
            peer: j.clone(),
            commit: c.clone(),
            joiner_nonce: b64(&[9u8; 32]),
            joiner_card: signed(&r, "card"),
            joiner_proof: signed(&r, "proof"),
        };
        assert!(inviter.step(&i, &ci, &gi, bad, now).unwrap_err().contains("committed"));
        // That used the answered join up: a fresh one for the rest.
        let begun =
            joiner.step(&j, &cj, &gj, Step::Begin { peer: i.clone(), secret_hash: sh.clone() }, now).unwrap().answer;
        let c = get(&begun, "commit");
        let answered = inviter
            .step(&i, &ci, &gi, Step::Answer { commit: c.clone(), secret_hash: sh.clone() }, now)
            .unwrap()
            .answer;
        let r = joiner
            .step(
                &j,
                &cj,
                &gj,
                Step::Reveal {
                    peer: i.clone(),
                    peer_card: signed(&answered, "card"),
                    peer_nonce: get(&answered, "nonce"),
                },
                now,
            )
            .unwrap();
        let (_, _, t_j) = r.record.unwrap();
        let r = r.answer;
        let finish = Step::Finish {
            peer: j.clone(),
            commit: c.clone(),
            joiner_nonce: get(&r, "nonce"),
            joiner_card: signed(&r, "card"),
            joiner_proof: signed(&r, "proof"),
        };
        let done = inviter.step(&i, &ci, &gi, finish.clone(), now).unwrap();
        let (peer, role_i, t_i) = done.record.unwrap();
        assert_eq!((peer.as_str(), role_i), (j.as_str(), Role::Inviter));
        assert_eq!(t_i, t_j, "both signers worked out the same transcript");
        let proof_i = signed(&done.answer, "proof");
        check_join_proof(&crate::check_card(&ci, now).unwrap(), &proof_i, &j, Role::Inviter, &t_i, now).unwrap();
        assert!(inviter.step(&i, &ci, &gi, finish, now).is_err(), "a finish is used once");
        assert_eq!(code(Role::Joiner, &i, &j, &t_i), code(Role::Joiner, &i, &j, &t_j), "the codes match across");
        // A step left too long is gone.
        joiner.step(&j, &cj, &gj, Step::Begin { peer: i.clone(), secret_hash: sh.clone() }, now).unwrap();
        let late = Step::Reveal { peer: i.clone(), peer_card: ci.clone(), peer_nonce: b64(&[1u8; 32]) };
        assert!(joiner.step(&j, &cj, &gj, late, now + STEP_SECS).is_err());
        let _ = role_j;

        // The inviter's signer keeps the secret's hash from its answer: a control plane that answered with another
        // (to grind the codes) gets a finish that doesn't open.
        let (mut inviter, mut joiner) = (Joins::default(), Joins::default());
        let begun = joiner.step(&j, &cj, &gj, Step::Begin { peer: i.clone(), secret_hash: sh.clone() }, now).unwrap();
        let c = get(&begun.answer, "commit");
        let other = b64(&secret_hash(&[8u8; 32]));
        let answered =
            inviter.step(&i, &ci, &gi, Step::Answer { commit: c.clone(), secret_hash: other }, now).unwrap().answer;
        let reveal =
            Step::Reveal { peer: i.clone(), peer_card: signed(&answered, "card"), peer_nonce: get(&answered, "nonce") };
        let r = joiner.step(&j, &cj, &gj, reveal, now).unwrap().answer;
        let finish = Step::Finish {
            peer: j.clone(),
            commit: c,
            joiner_nonce: get(&r, "nonce"),
            joiner_card: signed(&r, "card"),
            joiner_proof: signed(&r, "proof"),
        };
        assert!(inviter.step(&i, &ci, &gi, finish, now).unwrap_err().contains("committed"), "another secret's hash");
        assert_eq!(inviter.unfinished(now), 1, "a failed finish counts as unfinished");
        // An answered join that expires unfinished is counted, once.
        let begun = joiner.step(&j, &cj, &gj, Step::Begin { peer: i.clone(), secret_hash: sh.clone() }, now).unwrap();
        let c = get(&begun.answer, "commit");
        inviter.step(&i, &ci, &gi, Step::Answer { commit: c, secret_hash: sh.clone() }, now).unwrap();
        assert_eq!(inviter.unfinished(now), 0);
        assert_eq!(inviter.unfinished(now + STEP_SECS), 1);
        assert_eq!(inviter.unfinished(now + STEP_SECS), 0, "counted once");
        // Answered joins still open when the signer stops count too.
        let begun = joiner.step(&j, &cj, &gj, Step::Begin { peer: i.clone(), secret_hash: sh.clone() }, now).unwrap();
        let c = get(&begun.answer, "commit");
        inviter.step(&i, &ci, &gi, Step::Answer { commit: c, secret_hash: sh.clone() }, now).unwrap();
        assert_eq!(inviter.close(), 1);
    }
}
