//! Signed notes (C2SP signed-note) with Ed25519 keys, and checkpoints (C2SP tlog-checkpoint).
//!
//! A note is UTF-8 text ending in a newline, then a blank line, then one line per signature:
//! `— <key name> <base64(key ID || signature)>`. A key ID is the first four bytes of
//! SHA-256(name || "\n" || 0x01 || public key), 0x01 being Ed25519's algorithm byte. Verifier keys are written
//! `<name>+<key ID in hex>+<base64(0x01 || public key)>`, as Go's `golang.org/x/mod/sumdb/note` and the witness
//! network write them, so a witness that speaks the standard can cosign our checkpoints.

use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::tree::Hash;

const ALG_ED25519: u8 = 0x01;
const DASH: &str = "\u{2014} ";

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// What's wrong with a note, a key or a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteError(pub String);

impl std::fmt::Display for NoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoteError {}

pub(crate) fn err<T>(s: impl Into<String>) -> Result<T, NoteError> {
    Err(NoteError(s.into()))
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(|c| c.is_whitespace() || c == '+' || c.is_control())
}

/// A key's ID: the first four bytes of SHA-256(name || "\n" || 0x01 || public key).
pub fn key_id(name: &str, public: &[u8; 32]) -> u32 {
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    h.update(b"\n");
    h.update([ALG_ED25519]);
    h.update(public);
    let d = h.finalize();
    u32::from_be_bytes([d[0], d[1], d[2], d[3]])
}

/// A key that checks signatures: a log's, a node's or a witness's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteVerifier {
    pub name: String,
    pub id: u32,
    pub key: VerifyingKey,
}

impl NoteVerifier {
    pub fn new(name: &str, public: &[u8; 32]) -> Result<NoteVerifier, NoteError> {
        if !valid_name(name) {
            return err(format!("{name:?} isn't a key name: no spaces or '+'"));
        }
        let key = VerifyingKey::from_bytes(public).map_err(|e| NoteError(format!("not an Ed25519 key: {e}")))?;
        Ok(NoteVerifier { name: name.into(), id: key_id(name, public), key })
    }

    /// Read `<name>+<hex ID>+<base64(0x01 || key)>`; the ID must match the name and key.
    pub fn parse(s: &str) -> Result<NoteVerifier, NoteError> {
        let mut parts = s.splitn(3, '+');
        let (Some(name), Some(id), Some(key)) = (parts.next(), parts.next(), parts.next()) else {
            return err("a verifier key is <name>+<id>+<key>");
        };
        let id = u32::from_str_radix(id, 16).ok().filter(|_| id.len() == 8);
        let bytes = b64().decode(key).map_err(|_| NoteError("the key isn't base64".into()))?;
        let Some(id) = id else { return err("the key ID isn't 8 hex digits") };
        if bytes.len() != 33 || bytes[0] != ALG_ED25519 {
            return err("only Ed25519 verifier keys are accepted");
        }
        let public: [u8; 32] = bytes[1..].try_into().expect("checked length");
        let v = NoteVerifier::new(name, &public)?;
        if v.id != id {
            return err("the key ID doesn't match the key");
        }
        Ok(v)
    }

    pub fn public(&self) -> [u8; 32] {
        self.key.to_bytes()
    }
}

impl std::fmt::Display for NoteVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut k = vec![ALG_ED25519];
        k.extend_from_slice(&self.key.to_bytes());
        write!(f, "{}+{:08x}+{}", self.name, self.id, b64().encode(k))
    }
}

/// The Ed25519 public key of a 32-byte seed.
pub fn ed25519_public(seed: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(seed).verifying_key().to_bytes()
}

/// A log's signing key derived from `domain` and `secret`. Its name, the checkpoints' origin, is `origin_prefix`
/// followed by the first 16 lowercase hex digits of its public key's SHA-256, so two logs never share an origin. Anyone
/// holding the secret derives the same key, name and verifier line, before the log has signed anything.
pub fn derived_signer(domain: &[u8], origin_prefix: &str, secret: &[u8]) -> NoteSigner {
    let mut h = Sha256::new();
    h.update(domain);
    h.update(secret);
    let seed: [u8; 32] = h.finalize().into();
    let digest = Sha256::digest(ed25519_public(&seed));
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    NoteSigner::from_seed(&format!("{origin_prefix}{hex}"), &seed).expect("a valid key name")
}

/// A key that signs notes.
pub struct NoteSigner {
    pub name: String,
    pub id: u32,
    key: SigningKey,
}

impl NoteSigner {
    pub fn from_seed(name: &str, seed: &[u8; 32]) -> Result<NoteSigner, NoteError> {
        let key = SigningKey::from_bytes(seed);
        let v = NoteVerifier::new(name, &key.verifying_key().to_bytes())?;
        Ok(NoteSigner { name: v.name, id: v.id, key })
    }

    /// A new key from the system's randomness.
    pub fn generate(name: &str) -> Result<NoteSigner, NoteError> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| NoteError(format!("no randomness: {e}")))?;
        NoteSigner::from_seed(name, &seed)
    }

    /// Read `PRIVATE+KEY+<name>+<hex ID>+<base64(0x01 || seed)>`.
    pub fn parse(s: &str) -> Result<NoteSigner, NoteError> {
        let Some(rest) = s.trim().strip_prefix("PRIVATE+KEY+") else { return err("a signer key starts PRIVATE+KEY+") };
        let mut parts = rest.splitn(3, '+');
        let (Some(name), Some(id), Some(key)) = (parts.next(), parts.next(), parts.next()) else {
            return err("a signer key is PRIVATE+KEY+<name>+<id>+<key>");
        };
        let bytes = b64().decode(key).map_err(|_| NoteError("the key isn't base64".into()))?;
        if bytes.len() != 33 || bytes[0] != ALG_ED25519 {
            return err("only Ed25519 signer keys are accepted");
        }
        let seed: [u8; 32] = bytes[1..].try_into().expect("checked length");
        let s = NoteSigner::from_seed(name, &seed)?;
        if id.len() != 8 || u32::from_str_radix(id, 16).ok() != Some(s.id) {
            return err("the key ID doesn't match the key");
        }
        Ok(s)
    }

    /// The key in the form [`NoteSigner::parse`] reads. Secret: keep it out of logs.
    pub fn to_private_string(&self) -> String {
        let mut k = vec![ALG_ED25519];
        k.extend_from_slice(&self.key.to_bytes());
        format!("PRIVATE+KEY+{}+{:08x}+{}", self.name, self.id, b64().encode(k))
    }

    pub fn verifier(&self) -> NoteVerifier {
        NoteVerifier { name: self.name.clone(), id: self.id, key: self.key.verifying_key() }
    }

    /// The signature line's base64 part for `text`.
    fn sign_text(&self, text: &str) -> String {
        let sig = self.key.sign(text.as_bytes());
        let mut b = self.id.to_be_bytes().to_vec();
        b.extend_from_slice(&sig.to_bytes());
        b64().encode(b)
    }
}

/// One signature on a note, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteSignature {
    pub name: String,
    pub id: u32,
    /// Everything after the key ID: for Ed25519, the 64-byte signature; for other algorithms (a witness's
    /// cosignature, say), whatever that algorithm puts there.
    pub sig: Vec<u8>,
}

impl NoteSignature {
    /// Read one signature line, `— <name> <base64(key ID || signature)>`, without its newline.
    pub fn parse_line(line: &str) -> Result<NoteSignature, NoteError> {
        let Some(rest) = line.strip_prefix(DASH) else { return err(format!("not a signature line: {line:?}")) };
        let Some((name, sig)) = rest.split_once(' ') else { return err("a signature line is — <name> <signature>") };
        if !valid_name(name) {
            return err(format!("{name:?} isn't a key name"));
        }
        let raw = b64().decode(sig).map_err(|_| NoteError("a signature isn't base64".into()))?;
        if raw.len() < 5 {
            return err("a signature is too short");
        }
        let id = u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
        Ok(NoteSignature { name: name.into(), id, sig: raw[4..].to_vec() })
    }

    /// The signature line, without its newline.
    pub fn line(&self) -> String {
        let mut b = self.id.to_be_bytes().to_vec();
        b.extend_from_slice(&self.sig);
        format!("{DASH}{} {}", self.name, b64().encode(b))
    }
}

/// A note: its text and its signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub sigs: Vec<NoteSignature>,
}

impl Note {
    /// Sign `text` (it must end in a newline and have no blank lines).
    pub fn sign(text: &str, signers: &[&NoteSigner]) -> Result<Note, NoteError> {
        check_text(text)?;
        let mut sigs = vec![];
        for s in signers {
            let raw = b64().decode(s.sign_text(text)).expect("just encoded");
            sigs.push(NoteSignature { name: s.name.clone(), id: s.id, sig: raw[4..].to_vec() });
        }
        Ok(Note { text: text.into(), sigs })
    }

    /// Add one more signature (a cosigner's), keeping the others.
    pub fn add(&mut self, signer: &NoteSigner) {
        let raw = b64().decode(signer.sign_text(&self.text)).expect("just encoded");
        self.sigs.retain(|s| !(s.name == signer.name && s.id == signer.id));
        self.sigs.push(NoteSignature { name: signer.name.clone(), id: signer.id, sig: raw[4..].to_vec() });
    }

    /// Read a signed note. Signatures aren't checked here: [`Note::verified_by`].
    pub fn parse(s: &str) -> Result<Note, NoteError> {
        let Some(at) = s.rfind("\n\n") else { return err("a note's text and signatures are split by a blank line") };
        let (text, sigs) = (&s[..at + 1], &s[at + 2..]);
        check_text(text)?;
        if sigs.is_empty() || !sigs.ends_with('\n') {
            return err("a note has signatures, each on a line ending in a newline");
        }
        let mut out = vec![];
        for line in sigs[..sigs.len() - 1].split('\n') {
            out.push(NoteSignature::parse_line(line)?);
        }
        if out.len() > 100 {
            return err("too many signatures");
        }
        Ok(Note { text: text.into(), sigs: out })
    }

    /// Whether `key` signed this note (a signature with its name and ID that verifies).
    pub fn verified_by(&self, key: &NoteVerifier) -> bool {
        self.sigs.iter().filter(|s| s.name == key.name && s.id == key.id).any(|s| {
            <[u8; 64]>::try_from(s.sig.as_slice())
                .map(|b| key.key.verify_strict(self.text.as_bytes(), &Signature::from_bytes(&b)).is_ok())
                .unwrap_or(false)
        })
    }
}

impl std::fmt::Display for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{}", self.text)?;
        for s in &self.sigs {
            writeln!(f, "{}", s.line())?;
        }
        Ok(())
    }
}

fn check_text(text: &str) -> Result<(), NoteError> {
    if !text.ends_with('\n') {
        return err("a note's text ends in a newline");
    }
    if text.contains("\n\n") || text.starts_with('\n') {
        return err("a note's text has no blank lines");
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return err("a note's text has no control characters");
    }
    Ok(())
}

/// A checkpoint: a log's origin, size and root, and any extension lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// The log's name, unique to it (a URL without its scheme, by convention).
    pub origin: String,
    pub size: u64,
    pub root: Hash,
    /// Lines after the root, each ending in a newline when written.
    pub extensions: Vec<String>,
}

impl Checkpoint {
    /// The checkpoint's text, as a note signs it.
    pub fn text(&self) -> String {
        let mut s = format!("{}\n{}\n{}\n", self.origin, self.size, b64().encode(self.root));
        for e in &self.extensions {
            s.push_str(e);
            s.push('\n');
        }
        s
    }

    pub fn parse_text(text: &str) -> Result<Checkpoint, NoteError> {
        check_text(text)?;
        let lines: Vec<&str> = text[..text.len() - 1].split('\n').collect();
        if lines.len() < 3 || lines[0].is_empty() {
            return err("a checkpoint is the origin, size and root, one per line");
        }
        let size = lines[1]
            .parse::<u64>()
            .ok()
            .filter(|_| !lines[1].starts_with('+') && (lines[1] == "0" || !lines[1].starts_with('0')));
        let Some(size) = size else { return err("a checkpoint's size is a plain decimal number") };
        let root = b64().decode(lines[2]).ok().and_then(|r| <Hash>::try_from(r).ok());
        let Some(root) = root else { return err("a checkpoint's root is 32 bytes in base64") };
        Ok(Checkpoint {
            origin: lines[0].into(),
            size,
            root,
            extensions: lines[3..].iter().map(|s| s.to_string()).collect(),
        })
    }

    /// Sign it as a note.
    pub fn sign(&self, signer: &NoteSigner) -> Result<Note, NoteError> {
        Note::sign(&self.text(), &[signer])
    }

    /// The log's signature on it alone (64 bytes), to keep beside the tree; [`Checkpoint::note`] makes the note again.
    pub fn signature(&self, signer: &NoteSigner) -> Result<Vec<u8>, NoteError> {
        let note = self.sign(signer)?;
        Ok(note.sigs.into_iter().next().expect("one signer").sig)
    }

    /// The signed note of this checkpoint with a signature [`Checkpoint::signature`] made, by the key named `key`.
    pub fn note(&self, key: &NoteVerifier, sig: &[u8]) -> Note {
        Note { text: self.text(), sigs: vec![NoteSignature { name: key.name.clone(), id: key.id, sig: sig.to_vec() }] }
    }

    /// Read a signed checkpoint and check it's signed by `log`, the key of the log named in its origin.
    pub fn open(signed: &str, log: &NoteVerifier) -> Result<(Checkpoint, Note), NoteError> {
        let note = Note::parse(signed)?;
        let cp = Checkpoint::parse_text(&note.text)?;
        if !note.verified_by(log) {
            return err(format!("the checkpoint isn't signed by {}", log.name));
        }
        if cp.origin != log.name {
            return err(format!("the checkpoint is for {}, not {}", cp.origin, log.name));
        }
        Ok((cp, note))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The example from the C2SP signed-note specification and Go's note package.
    const SKEY: &str = "PRIVATE+KEY+PeterNeumann+c74f20a3+AYEKFALVFGyNhPJEMzD1QIDr+Y7hfZx09iUvxdXHKDFz";
    const VKEY: &str = "PeterNeumann+c74f20a3+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW";
    const TEXT: &str =
        "If you think cryptography is the answer to your problem,\nthen you don't know what your problem is.\n";
    const SIG: &str = "\u{2014} PeterNeumann x08go/ZJkuBS9UG/SffcvIAQxVBtiFupLLr8pAcElZInNIuGUgYN1FFYC2pZSNXgKvqfqdngotpRZb6KE6RyyBwJnAM=\n";

    #[test]
    fn matches_the_signed_note_example() {
        let s = NoteSigner::parse(SKEY).unwrap();
        assert_eq!(s.verifier().to_string(), VKEY);
        assert_eq!(s.to_private_string(), SKEY);
        let v = NoteVerifier::parse(VKEY).unwrap();
        let note = Note::sign(TEXT, &[&s]).unwrap();
        assert_eq!(note.to_string(), format!("{TEXT}\n{SIG}"));
        let back = Note::parse(&note.to_string()).unwrap();
        assert!(back.verified_by(&v));
    }

    #[test]
    fn a_changed_note_or_another_key_fails() {
        let s = NoteSigner::parse(SKEY).unwrap();
        let other = NoteSigner::generate("PeterNeumann").unwrap();
        let note = Note::sign(TEXT, &[&s]).unwrap().to_string().replace("cryptography", "cryptographx");
        assert!(!Note::parse(&note).unwrap().verified_by(&s.verifier()));
        let note = Note::parse(&format!("{TEXT}\n{SIG}")).unwrap();
        assert!(!note.verified_by(&other.verifier()));
        assert!(NoteVerifier::parse("PeterNeumann+c74f20a4+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW").is_err());
    }

    #[test]
    fn checkpoints_round_trip_and_take_cosignatures() {
        let log = NoteSigner::generate("example.com/log").unwrap();
        let witness = NoteSigner::generate("witness.example").unwrap();
        let cp = Checkpoint { origin: "example.com/log".into(), size: 42, root: [7; 32], extensions: vec![] };
        let mut note = cp.sign(&log).unwrap();
        note.add(&witness);
        let text = note.to_string();
        let (back, note) = Checkpoint::open(&text, &log.verifier()).unwrap();
        assert_eq!(back, cp);
        assert!(note.verified_by(&witness.verifier()));
        let stranger = NoteSigner::generate("example.com/log").unwrap();
        assert!(Checkpoint::open(&text, &stranger.verifier()).is_err());
        let wrong = NoteSigner::generate("other.example/log").unwrap();
        let signed = cp.sign(&wrong).unwrap().to_string();
        assert!(Checkpoint::open(&signed, &wrong.verifier()).is_err(), "origin must name the signing log");
        assert!(Checkpoint::parse_text("example.com/log\n042\nAAAA\n").is_err());
    }
}
