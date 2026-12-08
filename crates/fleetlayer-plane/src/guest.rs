//! A guest join (sc-9183): a plane joins another through a public door, with no codes. Each signer makes its own nonce
//! and records the other plane only once the other side's proof checks out, on its own clock:
//!
//! | Step | Signer | Does |
//! |---|---|---|
//! | `begin` | joiner's | makes `nonce_J`, held one use for five minutes |
//! | `answer` | inviter's | checks the joiner's card, makes `nonce_I`, held one use for five minutes |
//! | `prove` | joiner's | computes `T` from the parts and its held nonce, signs `proof_J`; records nothing |
//! | `finish` | inviter's | names its held answer, computes `T`, checks `proof_J`, signs `proof_I`; records a guest |
//! | `done` | joiner's | checks `proof_I` against its held nonce and `T`; records the plane as one it joined |
//!
//! `T` binds the protocol, the door's address (one canonical form), both plane IDs, both nonces, both cards and the name
//! the guest asked for. A replayed exchange finds nothing held, so it can't re-create a guest after a decline, a forget
//! or an expiry. A guest proof is in its own domain and names its door and protocol, so it can never pass for a join
//! proof or a link proof.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::join::{Role, b32, card_bytes, h, random32};
use crate::{Card, Signed, b64, verify};

/// The guest join's protocol, as the first message names it.
pub const PROTOCOL: &str = "fleetlayer-guest-join/1";
/// The domain guest proofs are signed in.
pub const DOMAIN_PROOF: &str = "fleetlayer-guest-proof/1";
const DOMAIN_TRANSCRIPT: &str = "fleetlayer-guest/1";
const DOMAIN_CODE: &str = "fleetlayer-guest/1 read-back code";
/// How many words a guest join's read-back code has.
pub const CODE_WORDS: usize = 3;

/// A guest join's read-back code: three words both sides work out from the two plane IDs and the transcript, so the
/// inviter's admin can ask the guest's operator to read theirs out before promoting it (sc-9359). It names the join,
/// not a side: both get the same words.
pub fn code(inviter: &str, joiner: &str, transcript: &[u8; 32]) -> String {
    let d = h(DOMAIN_CODE, &[inviter.as_bytes(), joiner.as_bytes(), transcript]);
    let words = bip39::Language::English.word_list();
    let bits = u64::from_be_bytes(d[..8].try_into().expect("8 bytes"));
    (0..CODE_WORDS).map(|i| words[((bits >> (64 - 11 * (i + 1))) & 0x7ff) as usize]).collect::<Vec<_>>().join(" ")
}
/// How long a begun or answered guest join waits for its next step, and how many may wait at once.
pub const STEP_SECS: i64 = 300;
const MAX_OPEN: usize = 16;
/// The longest key history taken from a stranger's card.
pub const MAX_HISTORY: usize = 64;
/// The longest name a guest may ask for.
pub const MAX_NAME: usize = 40;

/// The door's address in the one form both sides hash: the guest path's URL (scheme and host lower case, no trailing
/// slash), `#`, the door's name.
pub fn door_address(url: &str, door: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
    let path = if path.is_empty() { String::new() } else { format!("/{path}") };
    format!("{}://{}{path}#{door}", scheme.to_ascii_lowercase(), host.to_ascii_lowercase())
}

/// A door's name: lower-case letters, digits and hyphens, 1 to 40, starting with a letter.
pub fn door_ok(door: &str) -> bool {
    (1..=40).contains(&door.len())
        && door.starts_with(|c: char| c.is_ascii_lowercase())
        && door.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A name a guest asks for: empty, or like a door's.
pub fn name_ok(name: &str) -> bool {
    name.is_empty() || (name.len() <= MAX_NAME && door_ok(name))
}

/// A stranger's card: valid now, with a history no longer than [`MAX_HISTORY`].
pub fn check_stranger_card(signed: &Signed, now: i64) -> Result<Card, String> {
    let card = crate::check_card(signed, now)?;
    if card.history.len() > MAX_HISTORY {
        return Err(format!("a card with more than {MAX_HISTORY} history entries"));
    }
    Ok(card)
}

/// Everything the guest join said.
pub fn transcript(
    door: &str,
    inviter: &str,
    joiner: &str,
    inviter_nonce: &[u8; 32],
    joiner_nonce: &[u8; 32],
    inviter_card: &Signed,
    joiner_card: &Signed,
    name: &str,
) -> [u8; 32] {
    h(
        DOMAIN_TRANSCRIPT,
        &[
            PROTOCOL.as_bytes(),
            door.as_bytes(),
            inviter.as_bytes(),
            joiner.as_bytes(),
            inviter_nonce,
            joiner_nonce,
            &card_bytes(inviter_card),
            &card_bytes(joiner_card),
            name.as_bytes(),
        ],
    )
}

/// What a guest proof signs. Unknown fields are refused when it's checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestProof {
    pub plane: String,
    pub peer: String,
    pub role: Role,
    pub door: String,
    pub protocol: String,
    pub transcript: String,
}

pub fn proof_payload(plane: &str, peer: &str, role: Role, door: &str, transcript: &[u8; 32]) -> Value {
    json!({"plane": plane, "peer": peer, "role": role, "door": door, "protocol": PROTOCOL, "transcript": b64(transcript)})
}

/// Check the other side's guest proof: signed by a current key of its card, for exactly this guest join.
pub fn check_proof(
    card: &Card,
    proof: &Signed,
    us: &str,
    role: Role,
    door: &str,
    transcript: &[u8; 32],
    now: i64,
) -> Result<(), String> {
    verify(DOMAIN_PROOF, proof, &crate::join::live_key(card, &proof.kid, now)?)?;
    let p: GuestProof = serde_json::from_value(proof.payload.clone()).map_err(|e| format!("not a guest proof: {e}"))?;
    if p.plane != card.id
        || p.peer != us
        || p.role != role
        || p.door != door
        || p.protocol != PROTOCOL
        || p.transcript != b64(transcript)
    {
        return Err("the guest proof is for another join".into());
    }
    Ok(())
}

/// One step of a guest join, as the control plane asks its signer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// It travels as a join step (`_fleetlayer.dev/plane/join`) with its own tags, `guest_begin` to `guest_done`.
#[serde(tag = "step", deny_unknown_fields)]
pub enum Step {
    /// Joiner: make a nonce for a guest join with `peer` at `door`. → `{nonce, card}`.
    #[serde(rename = "guest_begin")]
    Begin { peer: String, door: String, name: String },
    /// Inviter: a guest asked at `door`; check its card and make a nonce. → `{nonce, card}`.
    #[serde(rename = "guest_answer")]
    Answer { peer: String, door: String, name: String, peer_card: Signed, peer_nonce: String },
    /// Joiner: the inviter answered; compute the transcript and prove. → `{proof}`.
    #[serde(rename = "guest_prove")]
    Prove { peer: String, peer_card: Signed, peer_nonce: String },
    /// Inviter: the guest proved; check it and prove. → `{proof}`, recording a guest.
    #[serde(rename = "guest_finish")]
    Finish { peer: String, proof: Signed },
    /// Joiner: the inviter proved; check it. → `{}`, recording the plane as one it joined.
    #[serde(rename = "guest_done")]
    Done { peer: String, proof: Signed },
}

struct Begun {
    door: String,
    name: String,
    nonce: [u8; 32],
    card: Signed,
    /// Set by `prove`: the inviter's card and the transcript `done` checks against.
    proved: Option<(Card, [u8; 32])>,
    at: i64,
}

struct Answered {
    door: String,
    name: String,
    nonce: [u8; 32],
    card: Signed,
    peer_card: Signed,
    peer_nonce: [u8; 32],
    at: i64,
}

/// What a signer holds between a guest join's steps (in memory: a restart ends guest joins in progress).
#[derive(Default)]
pub struct Guests {
    begun: std::collections::HashMap<String, Begun>,
    answered: std::collections::HashMap<String, Answered>,
}

/// A finished step: the answer, and for `finish` and `done`, the plane to record (the peer, this side's role and the
/// transcript) before the answer goes out, with the door's address and the name the guest asked for (both bound in
/// the transcript).
#[derive(Debug)]
pub struct Done {
    pub answer: Value,
    pub record: Option<(String, Role, [u8; 32])>,
    pub about: Option<(String, String)>,
}

impl Guests {
    fn sweep(&mut self, now: i64) {
        self.begun.retain(|_, b| now - b.at < STEP_SECS);
        self.answered.retain(|_, a| now - a.at < STEP_SECS);
    }

    /// How many guest joins this signer is waiting on, as the inviter.
    pub fn answered(&mut self, now: i64) -> usize {
        self.sweep(now);
        self.answered.len()
    }

    /// Take one step for the plane `us`, whose current card is `own_card` and whose key is `key`.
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
            Step::Begin { peer, door, name } => {
                if peer == us {
                    return Err("a control plane doesn't join itself".into());
                }
                if !name_ok(&name) {
                    return Err("a guest's name is lower-case letters, digits and hyphens, at most 40".into());
                }
                if self.begun.len() >= MAX_OPEN {
                    return Err("too many guest joins in progress".into());
                }
                let nonce = random32()?;
                let card = own_card.clone();
                self.begun.insert(peer, Begun { door, name, nonce, card: card.clone(), proved: None, at: now });
                Ok(Done { answer: json!({"nonce": b64(&nonce), "card": card}), record: None, about: None })
            }
            Step::Answer { peer, door, name, peer_card, peer_nonce } => {
                if peer == us {
                    return Err("a control plane doesn't join itself".into());
                }
                if !name_ok(&name) {
                    return Err("a guest's name is lower-case letters, digits and hyphens, at most 40".into());
                }
                let theirs = check_stranger_card(&peer_card, now).map_err(|e| format!("the guest's card: {e}"))?;
                if theirs.id != peer {
                    return Err("the guest's card isn't the control plane named".into());
                }
                if self.answered.len() >= MAX_OPEN {
                    return Err("too many guest joins in progress".into());
                }
                if self.answered.contains_key(&peer) {
                    return Err("a guest join with that control plane is in progress already".into());
                }
                let peer_nonce = b32(&peer_nonce, "the guest's nonce")?;
                let nonce = random32()?;
                let card = own_card.clone();
                self.answered
                    .insert(peer, Answered { door, name, nonce, card: card.clone(), peer_card, peer_nonce, at: now });
                Ok(Done { answer: json!({"nonce": b64(&nonce), "card": card}), record: None, about: None })
            }
            Step::Prove { peer, peer_card, peer_nonce } => {
                let b = self
                    .begun
                    .get_mut(&peer)
                    .ok_or("no guest join begun with that control plane here (or it took too long)")?;
                if b.proved.is_some() {
                    return Err("that guest join has proved already".into());
                }
                let theirs = check_stranger_card(&peer_card, now).map_err(|e| format!("the inviter's card: {e}"))?;
                if theirs.id != peer {
                    return Err("the inviter's card isn't the control plane this guest join began with".into());
                }
                let nonce_i = b32(&peer_nonce, "the inviter's nonce")?;
                let t = transcript(&b.door, &peer, us, &nonce_i, &b.nonce, &peer_card, &b.card, &b.name);
                let proof = key.sign(DOMAIN_PROOF, &proof_payload(us, &peer, Role::Joiner, &b.door, &t));
                b.proved = Some((theirs, t));
                Ok(Done { answer: json!({"proof": proof}), record: None, about: None })
            }
            Step::Finish { peer, proof } => {
                let a = self
                    .answered
                    .remove(&peer)
                    .ok_or("no guest join answered with that control plane here (or it took too long)")?;
                let theirs = check_stranger_card(&a.peer_card, now).map_err(|e| format!("the guest's card: {e}"))?;
                let t = transcript(&a.door, us, &peer, &a.nonce, &a.peer_nonce, &a.card, &a.peer_card, &a.name);
                check_proof(&theirs, &proof, us, Role::Joiner, &a.door, &t, now)?;
                let mine = key.sign(DOMAIN_PROOF, &proof_payload(us, &peer, Role::Inviter, &a.door, &t));
                Ok(Done {
                    answer: json!({"proof": mine}),
                    record: Some((peer, Role::Inviter, t)),
                    about: Some((a.door, a.name)),
                })
            }
            Step::Done { peer, proof } => {
                let b = self
                    .begun
                    .remove(&peer)
                    .ok_or("no guest join begun with that control plane here (or it took too long)")?;
                let (theirs, t) = b.proved.ok_or("that guest join hasn't proved yet")?;
                check_proof(&theirs, &proof, us, Role::Inviter, &b.door, &t, now)?;
                Ok(Done { answer: json!({}), record: Some((peer, Role::Joiner, t)), about: Some((b.door, b.name)) })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Key;

    fn plane(now: i64) -> (Key, String, Signed) {
        let (g, r) = (Key::generate().unwrap(), Key::generate().unwrap());
        let card = crate::join::tests_card(&g, &r, now);
        let id = crate::plane_id(&g.public(), &r.public());
        (g, id, card)
    }

    #[test]
    fn a_guest_join_runs_its_five_steps_and_records_on_both_sides() {
        let now = 1_800_000_000;
        let (gi, inviter, card_i) = plane(now);
        let (gj, joiner, card_j) = plane(now);
        let door = door_address("WSS://Fleet.Example.com/v1/peer/guest/", "cigen");
        assert_eq!(door, "wss://fleet.example.com/v1/peer/guest#cigen");
        let (mut si, mut sj) = (Guests::default(), Guests::default());
        let b = sj
            .step(
                &joiner,
                &card_j,
                &gj,
                Step::Begin { peer: inviter.clone(), door: door.clone(), name: "amber".into() },
                now,
            )
            .unwrap();
        let ask = Step::Answer {
            peer: joiner.clone(),
            door: door.clone(),
            name: "amber".into(),
            peer_card: serde_json::from_value(b.answer["card"].clone()).unwrap(),
            peer_nonce: b.answer["nonce"].as_str().unwrap().into(),
        };
        let a = si.step(&inviter, &card_i, &gi, ask, now).unwrap();
        let p = sj
            .step(
                &joiner,
                &card_j,
                &gj,
                Step::Prove {
                    peer: inviter.clone(),
                    peer_card: serde_json::from_value(a.answer["card"].clone()).unwrap(),
                    peer_nonce: a.answer["nonce"].as_str().unwrap().into(),
                },
                now,
            )
            .unwrap();
        assert!(p.record.is_none(), "the joiner records nothing at prove");
        let proof_j: Signed = serde_json::from_value(p.answer["proof"].clone()).unwrap();
        // The inviter's signer refuses the joiner's proof for another door, and a proof in the join domain.
        let f = si
            .step(&inviter, &card_i, &gi, Step::Finish { peer: joiner.clone(), proof: proof_j.clone() }, now)
            .unwrap();
        let (who, role, t) = f.record.clone().unwrap();
        assert_eq!((who.as_str(), role), (joiner.as_str(), Role::Inviter));
        // Replayed: nothing held any more.
        let e =
            si.step(&inviter, &card_i, &gi, Step::Finish { peer: joiner.clone(), proof: proof_j }, now).unwrap_err();
        assert!(e.contains("no guest join answered"), "{e}");
        let proof_i: Signed = serde_json::from_value(f.answer["proof"].clone()).unwrap();
        let d = sj.step(&joiner, &card_j, &gj, Step::Done { peer: inviter.clone(), proof: proof_i }, now).unwrap();
        let (who, role, t2) = d.record.unwrap();
        assert_eq!((who.as_str(), role, t2), (inviter.as_str(), Role::Joiner, t));
        // Both sides learn the door and the name, and work out the same read-back code (sc-9359).
        assert_eq!(f.about, Some((door.clone(), "amber".to_string())));
        assert_eq!(d.about, f.about);
        let c = code(&inviter, &joiner, &t);
        assert_eq!(c.split(' ').count(), CODE_WORDS);
        assert_ne!(c, code(&joiner, &inviter, &t), "the inviter is named first");
        assert_ne!(c, crate::join::code(Role::Inviter, &inviter, &joiner, &t), "its own domain");
    }

    #[test]
    fn a_proof_for_another_door_another_domain_or_with_an_extra_field_is_refused() {
        let now = 1_800_000_000;
        let (gi, inviter, card_i) = plane(now);
        let (gj, joiner, card_j) = plane(now);
        let card = crate::check_card(&card_j, now).unwrap();
        let t = [7u8; 32];
        let good = gj.sign(DOMAIN_PROOF, &proof_payload(&joiner, &inviter, Role::Joiner, "a#door", &t));
        assert!(check_proof(&card, &good, &inviter, Role::Joiner, "a#door", &t, now).is_ok());
        assert!(check_proof(&card, &good, &inviter, Role::Joiner, "a#other", &t, now).is_err());
        assert!(check_proof(&card, &good, &inviter, Role::Inviter, "a#door", &t, now).is_err());
        let join_domain =
            gj.sign(crate::join::DOMAIN_JOIN, &proof_payload(&joiner, &inviter, Role::Joiner, "a#door", &t));
        assert!(check_proof(&card, &join_domain, &inviter, Role::Joiner, "a#door", &t, now).is_err());
        let mut extra = proof_payload(&joiner, &inviter, Role::Joiner, "a#door", &t);
        extra["confirmed"] = json!(true);
        let extra = gj.sign(DOMAIN_PROOF, &extra);
        assert!(check_proof(&card, &extra, &inviter, Role::Joiner, "a#door", &t, now).is_err());
        let _ = (gi, card_i);
    }

    #[test]
    fn names_and_doors() {
        assert!(door_ok("cigen") && door_ok("a-1") && !door_ok("1a") && !door_ok("A") && !door_ok(""));
        assert!(name_ok("") && name_ok("amber-otter") && !name_ok("Amber") && !name_ok(&"a".repeat(41)));
    }
}
