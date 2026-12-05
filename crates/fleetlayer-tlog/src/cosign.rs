//! Witness cosignatures (C2SP tlog-cosignature, `cosignature/v1`) and the witness protocol's client side (C2SP
//! tlog-witness, `add-checkpoint`).
//!
//! A witness checks each checkpoint it's given is consistent with the last one it cosigned for that log, then signs
//! `cosignature/v1\ntime <unix seconds>\n` followed by the checkpoint's text. Its signature line is
//! `— <cosigner name> <base64(key ID || 8-byte big-endian time || Ed25519 signature)>`, with the key ID
//! SHA-256(name || "\n" || 0x04 || public key)[:4]. A log that collects cosignatures from witnesses its clients
//! trust can't show one client a tree and another client a different one: the witnesses would have to sign both.

use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::note::{Checkpoint, Note, NoteError, NoteSignature, err, valid_name};
use crate::tree::Hash;

/// The signature type byte of an Ed25519 checkpoint cosignature (C2SP tlog-checkpoint).
pub const ALG_COSIGNATURE: u8 = 0x04;
/// The most consistency proof lines an `add-checkpoint` request carries (C2SP tlog-witness).
pub const MAX_PROOF_LINES: usize = 63;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// A cosigner key's ID: SHA-256(name || "\n" || 0x04 || public key)[:4].
pub fn cosigner_key_id(name: &str, public: &[u8; 32]) -> u32 {
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    h.update(b"\n");
    h.update([ALG_COSIGNATURE]);
    h.update(public);
    let d = h.finalize();
    u32::from_be_bytes([d[0], d[1], d[2], d[3]])
}

/// What a cosigner signs for `checkpoint_text` at `time`.
fn message(time: u64, checkpoint_text: &str) -> String {
    format!("cosignature/v1\ntime {time}\n{checkpoint_text}")
}

/// A witness's public key, as clients are configured with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cosigner {
    pub name: String,
    pub id: u32,
    pub key: VerifyingKey,
}

impl Cosigner {
    pub fn new(name: &str, public: &[u8; 32]) -> Result<Cosigner, NoteError> {
        if !valid_name(name) || name.len() > 255 {
            return err(format!("{name:?} isn't a cosigner name: at most 255 bytes, no spaces or '+'"));
        }
        let key = VerifyingKey::from_bytes(public).map_err(|e| NoteError(format!("not an Ed25519 key: {e}")))?;
        Ok(Cosigner { name: name.into(), id: cosigner_key_id(name, public), key })
    }

    /// Read `<name>+<hex ID>+<base64(0x04 || key)>`; the ID must match the name and key.
    pub fn parse(s: &str) -> Result<Cosigner, NoteError> {
        let mut parts = s.trim().splitn(3, '+');
        let (Some(name), Some(id), Some(key)) = (parts.next(), parts.next(), parts.next()) else {
            return err("a cosigner key is <name>+<id>+<key>");
        };
        let bytes = b64().decode(key).map_err(|_| NoteError("the key isn't base64".into()))?;
        if bytes.len() != 33 || bytes[0] != ALG_COSIGNATURE {
            return err("only Ed25519 cosignature keys (type 0x04) are accepted");
        }
        let public: [u8; 32] = bytes[1..].try_into().expect("checked length");
        let c = Cosigner::new(name, &public)?;
        if id.len() != 8 || u32::from_str_radix(id, 16).ok() != Some(c.id) {
            return err("the key ID doesn't match the key");
        }
        Ok(c)
    }

    /// When this cosigner signed the checkpoint `note`, if it did.
    pub fn cosigned(&self, note: &Note) -> Option<u64> {
        note.sigs.iter().filter(|s| s.name == self.name && s.id == self.id).find_map(|s| self.check(&note.text, s))
    }

    /// When `sig` cosigned `checkpoint_text`, if it's this cosigner's and it verifies.
    pub fn check(&self, checkpoint_text: &str, sig: &NoteSignature) -> Option<u64> {
        if sig.name != self.name || sig.id != self.id || sig.sig.len() != 72 {
            return None;
        }
        let time = u64::from_be_bytes(sig.sig[..8].try_into().expect("8 bytes"));
        let s: [u8; 64] = sig.sig[8..].try_into().expect("64 bytes");
        self.key.verify_strict(message(time, checkpoint_text).as_bytes(), &Signature::from_bytes(&s)).ok()?;
        Some(time)
    }
}

impl std::fmt::Display for Cosigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut k = vec![ALG_COSIGNATURE];
        k.extend_from_slice(&self.key.to_bytes());
        write!(f, "{}+{:08x}+{}", self.name, self.id, b64().encode(k))
    }
}

/// A key that cosigns checkpoints (a witness's; in tests, a fake witness).
pub struct CosignerKey {
    pub name: String,
    pub id: u32,
    key: SigningKey,
}

impl CosignerKey {
    pub fn from_seed(name: &str, seed: &[u8; 32]) -> Result<CosignerKey, NoteError> {
        let key = SigningKey::from_bytes(seed);
        let c = Cosigner::new(name, &key.verifying_key().to_bytes())?;
        Ok(CosignerKey { name: c.name, id: c.id, key })
    }

    pub fn cosigner(&self) -> Cosigner {
        Cosigner { name: self.name.clone(), id: self.id, key: self.key.verifying_key() }
    }

    /// The cosignature of `checkpoint_text` at `time`.
    pub fn cosign(&self, checkpoint_text: &str, time: u64) -> NoteSignature {
        let s = self.key.sign(message(time, checkpoint_text).as_bytes());
        let mut sig = time.to_be_bytes().to_vec();
        sig.extend_from_slice(&s.to_bytes());
        NoteSignature { name: self.name.clone(), id: self.id, sig }
    }
}

/// The body of an `add-checkpoint` request: `old <size>`, the consistency proof from that size, a blank line, then
/// the signed checkpoint.
pub fn add_checkpoint_body(old: u64, proof: &[Hash], note: &Note) -> Result<String, NoteError> {
    if proof.len() > MAX_PROOF_LINES {
        return err(format!(
            "a consistency proof of {} hashes is over the {MAX_PROOF_LINES} a witness takes",
            proof.len()
        ));
    }
    let mut body = format!("old {old}\n");
    for h in proof {
        body.push_str(&b64().encode(h));
        body.push('\n');
    }
    body.push('\n');
    body.push_str(&note.to_string());
    Ok(body)
}

/// An `add-checkpoint` request read back (a witness's side): the old size, the proof and the checkpoint.
pub fn read_add_checkpoint(body: &str) -> Result<(u64, Vec<Hash>, Note, Checkpoint), NoteError> {
    let Some((head, note)) = body.split_once("\n\n") else { return err("an add-checkpoint body has a blank line") };
    let mut lines = head.split('\n');
    let old = lines
        .next()
        .and_then(|l| l.strip_prefix("old "))
        .filter(|n| *n == "0" || !n.starts_with('0'))
        .and_then(|n| n.parse::<u64>().ok())
        .ok_or_else(|| NoteError("an add-checkpoint body starts with old <size>".into()))?;
    let mut proof = vec![];
    for l in lines {
        let h = b64().decode(l).ok().and_then(|b| Hash::try_from(b).ok());
        proof.push(h.ok_or_else(|| NoteError("a proof line isn't a base64 hash".into()))?);
    }
    if proof.len() > MAX_PROOF_LINES {
        return err("too many proof lines");
    }
    let note = Note::parse(note)?;
    let cp = Checkpoint::parse_text(&note.text)?;
    Ok((old, proof, note, cp))
}

/// The cosignature lines of a witness's 200 answer.
pub fn read_cosignatures(body: &str) -> Result<Vec<NoteSignature>, NoteError> {
    let lines: Vec<&str> = body.lines().filter(|l| !l.is_empty()).collect();
    if lines.is_empty() || lines.len() > 16 {
        return err("a witness answers with one to 16 cosignature lines");
    }
    lines.into_iter().map(NoteSignature::parse_line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::note::NoteSigner;

    /// The key `Wit1` from transparency-dev/formats' tests, and a cosignature its Go library (v0.1.1,
    /// `NewSignerForCosignatureV1` with `note.Sign`) made of `text`; that library's timestamp vector; and the cosignature
    /// key in its key-hash test.
    #[test]
    fn matches_transparency_dev_formats() {
        let signer =
            NoteSigner::parse("PRIVATE+KEY+Wit1+55ee4561+AeadRiG7XM4XiieCHzD8lxysXMwcViy5nYsoXURWGrlE").unwrap();
        let cosigner = Cosigner::new("Wit1", &signer.verifier().public()).unwrap();
        assert_eq!(cosigner.id, 0x9b3fb2d5);
        let text = "example.com/log\n123\nf+7CoKgXKE/tNys9TTXcr/ad6U/K3xvznmzew9y6SP0=\n";
        let line = "\u{2014} Wit1 mz+y1QAAAABrE6n+E/QEoydiULLeVFzusHjzfAB49MlIH7fEQIhUPS/qmLWqzNJS/+2LOevoe7Yn2FfTKn0JFemUH62noQqAgtQOBg==";
        let sig = NoteSignature::parse_line(line).unwrap();
        let time = u64::from_be_bytes(sig.sig[..8].try_into().unwrap());
        assert_eq!(cosigner.check(text, &sig), Some(time));
        assert_eq!(cosigner.check(&text.replace("123", "124"), &sig), None);
        // Our signer makes the same bytes (Ed25519 is deterministic).
        let seed: [u8; 32] =
            b64().decode("AeadRiG7XM4XiieCHzD8lxysXMwcViy5nYsoXURWGrlE").unwrap()[1..].try_into().unwrap();
        let mine = CosignerKey::from_seed("Wit1", &seed).unwrap().cosign(text, time);
        assert_eq!(mine, sig);
        assert_eq!(mine.line(), line);
        // The timestamp vector: 8 bytes of time after the key ID.
        let raw = b64()
            .decode("ZGhGuQAAAABm/qTPeyKXD+R2rzyQsxPiP8mXum7qq/iF0u4vanlqJyocWODBt97w9uL+8qT7S5gxEHWWOworDcFiEBYJXORmnFBOBA==")
            .unwrap();
        assert_eq!(u64::from_be_bytes(raw[4..12].try_into().unwrap()), 1727964367);
        // Its verifier key reads back, and a plain Ed25519 key isn't a cosignature key.
        assert_eq!(Cosigner::parse(&cosigner.to_string()).unwrap(), cosigner);
        assert!(Cosigner::parse("Wit1+55ee4561+AVhZSmQj9+SoL+p/nN0Hh76xXmF7QcHfytUrI1XfSClk").is_err());
        assert_eq!(
            Cosigner::parse("remora.n621.de+da77ade7+BOvN63jn/bLvkieywe8R6UYAtVtNbZpXh34x7onlmtw2").unwrap().name,
            "remora.n621.de"
        );
    }

    #[test]
    fn an_add_checkpoint_request_and_its_answer_round_trip() {
        let log = NoteSigner::from_seed("example.com/log", &[1; 32]).unwrap();
        let cp = Checkpoint { origin: "example.com/log".into(), size: 15, root: [7; 32], extensions: vec![] };
        let note = cp.sign(&log).unwrap();
        let body = add_checkpoint_body(9, &[[1; 32], [2; 32]], &note).unwrap();
        assert!(body.starts_with("old 9\n"));
        let (old, proof, back, read) = read_add_checkpoint(&body).unwrap();
        assert_eq!((old, proof, back, read), (9, vec![[1; 32], [2; 32]], note.clone(), cp));
        assert!(read_add_checkpoint(&body.replace("old 9", "old 09")).is_err());
        assert!(add_checkpoint_body(0, &[[0; 32]; 64], &note).is_err());

        let w = CosignerKey::from_seed("witness.example/w1", &[2; 32]).unwrap();
        let answer = format!("{}\n", w.cosign(&note.text, 1700000000).line());
        let sigs = read_cosignatures(&answer).unwrap();
        let mut cosigned = note.clone();
        cosigned.sigs.extend(sigs);
        assert_eq!(w.cosigner().cosigned(&cosigned), Some(1700000000));
        assert!(note.verified_by(&log.verifier()) && cosigned.verified_by(&log.verifier()));
        assert_eq!(w.cosigner().cosigned(&note), None);
        assert!(read_cosignatures("").is_err());
    }
}
