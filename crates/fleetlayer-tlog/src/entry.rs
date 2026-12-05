//! An audit entry's bytes (a leaf of the log), and the receipt that proves an entry is in it.
//!
//! An entry carries the decision as the control plane recorded it and, when someone other than the plane acted (a
//! node, a person's device), that actor's own signed statement, as the actor's code made it: an Ed25519 statement of a
//! node, a COSE_Sign1 quote from a person's device. The log never re-encodes it, so whoever checks the log checks the
//! actor's signature with the actor's own format, and the plane can't put words in an actor's mouth.

use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::note::{Checkpoint, NoteVerifier};
use crate::tiles::MAX_ENTRY;
use crate::tree::{Hash, leaf_hash, verify_inclusion};

/// The first bytes of every entry: the format and its version.
pub const MAGIC: &[u8] = b"fleetlayer-audit/1\n";

/// The most an actor's signed statement may take, leaving room for the rest of an entry.
pub const MAX_SIGNED: usize = 32 * 1024;

/// Who acted, in their own words: the signature algorithm (`EdDSA`, `ES256`), the signing key's ID, and the signed
/// object's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub alg: String,
    pub kid: String,
    pub signed: Vec<u8>,
}

/// One entry of the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub tenant: String,
    /// When it was written, in milliseconds since the Unix epoch.
    pub at: i64,
    /// `allowed`, `denied`, `asked`, `audit`, or what a node reports it did.
    pub decision: String,
    pub subject: String,
    pub verb: String,
    pub target: String,
    pub reason: String,
    /// How many times it happened (repeats of one denial within a minute are one entry).
    pub count: i64,
    pub actor: Option<Actor>,
}

fn put(out: &mut Vec<u8>, v: &[u8]) {
    out.extend_from_slice(&(v.len() as u32).to_be_bytes());
    out.extend_from_slice(v);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.0.len() < n {
            return Err("the entry ends early".into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let n = u32::from_be_bytes(self.take(4)?.try_into().expect("4 bytes")) as usize;
        self.take(n)
    }
    fn text(&mut self) -> Result<String, String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| "a field isn't UTF-8".to_string())
    }
    fn int(&mut self) -> Result<i64, String> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
}

/// Cut `s` to at most `max` bytes at a character boundary, marking the cut.
fn cut(s: &mut String, max: usize) {
    if s.len() <= max {
        return;
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s.push('…');
}

impl AuditEntry {
    /// The entry's bytes: the leaf the log hashes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        put(&mut out, self.tenant.as_bytes());
        out.extend_from_slice(&self.at.to_be_bytes());
        for f in [&self.decision, &self.subject, &self.verb, &self.target, &self.reason] {
            put(&mut out, f.as_bytes());
        }
        out.extend_from_slice(&self.count.to_be_bytes());
        match &self.actor {
            None => out.push(0),
            Some(a) => {
                out.push(1);
                put(&mut out, a.alg.as_bytes());
                put(&mut out, a.kid.as_bytes());
                put(&mut out, &a.signed);
            }
        }
        out
    }

    pub fn decode(b: &[u8]) -> Result<AuditEntry, String> {
        let Some(rest) = b.strip_prefix(MAGIC) else { return Err("not a Fleetlayer audit entry".into()) };
        let mut r = Reader(rest);
        let tenant = r.text()?;
        let at = r.int()?;
        let (decision, subject, verb, target, reason) = (r.text()?, r.text()?, r.text()?, r.text()?, r.text()?);
        let count = r.int()?;
        let actor = match r.take(1)?[0] {
            0 => None,
            1 => Some(Actor { alg: r.text()?, kid: r.text()?, signed: r.bytes()?.to_vec() }),
            _ => return Err("the actor marker isn't 0 or 1".into()),
        };
        if !r.0.is_empty() {
            return Err("there are bytes after the entry".into());
        }
        Ok(AuditEntry { tenant, at, decision, subject, verb, target, reason, count, actor })
    }

    /// The entry's leaf hash.
    pub fn leaf(&self) -> Hash {
        leaf_hash(&self.encode())
    }

    /// Shorten the free-text fields so the entry fits a tile bundle; refused if the actor's statement is too big.
    pub fn fit(&mut self) -> Result<(), String> {
        if let Some(a) = &self.actor
            && a.signed.len() > MAX_SIGNED
        {
            return Err(format!(
                "a signed statement of {} bytes is over the {MAX_SIGNED} an entry takes",
                a.signed.len()
            ));
        }
        for max in [4096, 1024, 256] {
            if self.encode().len() <= MAX_ENTRY {
                return Ok(());
            }
            for f in [&mut self.reason, &mut self.target, &mut self.subject, &mut self.verb, &mut self.decision] {
                cut(f, max);
            }
        }
        if self.encode().len() <= MAX_ENTRY { Ok(()) } else { Err("the entry doesn't fit".into()) }
    }
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// The proof that an entry is in the log: its index, a signed checkpoint, and the inclusion proof up to that
/// checkpoint's root. A node keeps one for every entry it signed, so a log that drops or changes one is caught.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub index: u64,
    /// The signed checkpoint, as a signed note.
    pub checkpoint: String,
    /// The inclusion proof's hashes, in base64, from the leaf up.
    pub proof: Vec<String>,
}

impl Receipt {
    pub fn new(index: u64, checkpoint: String, proof: &[Hash]) -> Receipt {
        Receipt { index, checkpoint, proof: proof.iter().map(|h| b64().encode(h)).collect() }
    }

    pub fn proof_hashes(&self) -> Result<Vec<Hash>, String> {
        self.proof
            .iter()
            .map(|p| {
                b64()
                    .decode(p)
                    .ok()
                    .and_then(|b| Hash::try_from(b).ok())
                    .ok_or_else(|| "a proof hash isn't 32 bytes".into())
            })
            .collect()
    }

    /// Check the receipt proves `entry` is in the log signed by `log`; returns the checkpoint it's proved against.
    pub fn verify(&self, entry: &[u8], log: &NoteVerifier) -> Result<Checkpoint, String> {
        let (cp, _) = Checkpoint::open(&self.checkpoint, log).map_err(|e| e.to_string())?;
        verify_inclusion(self.index, cp.size, &leaf_hash(entry), &self.proof_hashes()?, &cp.root)
            .map_err(|e| e.to_string())?;
        Ok(cp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::note::NoteSigner;
    use crate::tree::MemoryTree;

    fn entry(n: i64) -> AuditEntry {
        AuditEntry {
            tenant: "t".into(),
            at: 1_700_000_000_000 + n,
            decision: "allowed".into(),
            subject: "agent@node".into(),
            verb: "message".into(),
            target: "other@node".into(),
            reason: "policy".into(),
            count: 1,
            actor: (n % 2 == 1).then(|| Actor { alg: "EdDSA".into(), kid: "k".into(), signed: vec![n as u8; 70] }),
        }
    }

    #[test]
    fn entries_round_trip_and_differ() {
        for n in 0..4 {
            let e = entry(n);
            assert_eq!(AuditEntry::decode(&e.encode()).unwrap(), e);
        }
        assert_ne!(entry(0).leaf(), entry(2).leaf());
        let mut b = entry(1).encode();
        b.push(0);
        assert!(AuditEntry::decode(&b).is_err());
    }

    #[test]
    fn fit_cuts_long_text_but_refuses_a_huge_statement() {
        let mut e = entry(0);
        e.reason = "é".repeat(50_000);
        e.target = "x".repeat(30_000);
        e.fit().unwrap();
        assert!(e.encode().len() <= MAX_ENTRY);
        assert!(e.reason.ends_with('…'));
        let mut e = entry(1);
        e.actor.as_mut().unwrap().signed = vec![0; MAX_SIGNED + 1];
        assert!(e.fit().is_err());
    }

    #[test]
    fn a_receipt_proves_its_entry() {
        let log = NoteSigner::generate("example.com/audit").unwrap();
        let mut t = MemoryTree::new();
        let entries: Vec<Vec<u8>> = (0..9).map(|n| entry(n).encode()).collect();
        for e in &entries {
            t.push(e);
        }
        let cp = Checkpoint { origin: log.name.clone(), size: 9, root: t.root(9).unwrap(), extensions: vec![] };
        let signed = cp.sign(&log).unwrap().to_string();
        let r = Receipt::new(4, signed, &t.inclusion(4, 9).unwrap());
        let json = serde_json::to_string(&r).unwrap();
        let r: Receipt = serde_json::from_str(&json).unwrap();
        assert_eq!(r.verify(&entries[4], &log.verifier()).unwrap().size, 9);
        assert!(r.verify(&entries[5], &log.verifier()).is_err());
        let other = NoteSigner::generate("example.com/audit").unwrap();
        assert!(r.verify(&entries[4], &other.verifier()).is_err());
    }
}
