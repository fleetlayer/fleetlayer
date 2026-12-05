//! Sealed envelopes (`docs/envelopes.md`): a payload a control plane routes and stores without reading it, signed by
//! its sender and sealed to each reader's post-quantum sealing key.
//!
//! - **Outside** (what the plane sees): the kind, the sender's signing key ID, the readers' sealing key IDs, the
//!   epoch (a hash of that set) and an armored age file. Enough to route, and to drop envelopes of an old epoch.
//! - **Inside the age file:** the fields again, the subject it belongs to (a session, a hook endpoint, a reading), a
//!   sequence number, the time and the body, signed by the sender (Ed25519 or ES256) as `name length:value` lines
//!   under `fleetlayer envelope v1`. The readers' list is inside the signature, so a reader can't re-seal it to someone
//!   else as if it came from the sender, and an opener checks the outside against the inside, so the plane can't
//!   relabel it.
//! - **The age file** has one `mlkem768x25519` stanza per reader (age's hybrid post-quantum recipient), and no other
//!   kind: nothing new is sealed classically.
//! - **Sealing keys** are bound to their owner's signing key by a [`Binding`] the owner signs, so a plane can't hand a
//!   sender a sealing key of its own. A sender seals only to keys whose binding checks out against a signing key it
//!   already trusts (the plane root's admins, a node's node-sign-key, later a person's device chain).
//!
//! No forward secrecy: a reader's sealing key opens whatever was recorded for it. Rotation is a new reader set (a new
//! epoch) for new envelopes, and stored ones re-sealed by whoever produced them.

use std::io::{Read, Write};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::root::{Admin, Alg};
use crate::{Key, b64, kid_of, unb64};

pub const HEADER: &str = "fleetlayer envelope v1\n";
pub const BINDING_HEADER: &str = "fleetlayer seal key v1\n";
pub const SUITE: &str = "age-pq/1";
pub const DOMAIN_EPOCH: &str = "fleetlayer-envelope-epoch/1";
/// The most readers one envelope is sealed to; past this, a channel wants MLS.
pub const MAX_READERS: usize = 64;
/// The largest body an envelope carries.
pub const MAX_BODY: usize = 4 * 1024 * 1024;

fn line(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("{name} {}:{value}\n", value.len()));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A field that goes on one line: no line breaks or other control characters.
fn plain(name: &str, v: &str) -> Result<(), String> {
    if v.is_empty() || v.len() > 512 || v.chars().any(char::is_control) {
        return Err(format!("{name} must be 1 to 512 characters with no line breaks"));
    }
    Ok(())
}

/// Something that signs as a sender: a node's or CLI device's Ed25519 key here; an app's Secure Enclave key signs the
/// same bytes on the device.
pub trait Signer {
    fn admin(&self) -> &Admin;
    fn sign(&self, msg: &[u8]) -> Vec<u8>;
}

/// An Ed25519 key as a signer.
pub struct EdSigner {
    key: Key,
    admin: Admin,
}

impl EdSigner {
    pub fn new(key: Key) -> EdSigner {
        let admin = Admin::new(Alg::EdDSA, &key.public()).expect("an Ed25519 key is a valid admin key");
        EdSigner { key, admin }
    }
}

impl Signer for EdSigner {
    fn admin(&self) -> &Admin {
        &self.admin
    }
    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.key.sign_raw(msg).to_vec()
    }
}

/// A reader: a sealing key (an `age1pq1…` recipient) and its ID. Made only by [`Binding::check`], or by
/// [`Reader::trusted`] for a key the sender trusts by other means, so a sender can't seal to a key it got unchecked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    kid: String,
    recipient: String,
}

impl Reader {
    fn parse(recipient: &str) -> Result<Reader, String> {
        age::pq::Recipient::from_str(recipient).map_err(|e| format!("not a post-quantum age recipient: {e}"))?;
        Ok(Reader { kid: kid_of(recipient.as_bytes()), recipient: recipient.to_string() })
    }

    /// A reader the sender trusts without a binding: a node's sealing key it pinned and proved (pq-sealing), or its
    /// own. Every other key goes through [`Binding::check`].
    pub fn trusted(recipient: &str) -> Result<Reader, String> {
        Reader::parse(recipient)
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    pub fn recipient(&self) -> &str {
        &self.recipient
    }
}

/// A sealing key's binding to its owner's signing key, signed by that signing key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    /// The plane root it's made for (`fr_…`), so it counts on that plane only.
    pub root: String,
    /// The owner's signing key.
    pub signer: Admin,
    /// The sealing key, an `age1pq1…` recipient.
    pub recipient: String,
    /// When it was made, in seconds; a newer binding from the same signer replaces an older one. The plane keeps only
    /// the newest, but a plane can't be trusted to: a sender remembers the newest `at` it has seen for each signer
    /// and refuses an older binding ([`Binding::check_newer`]).
    pub at: i64,
    /// base64url: 64 bytes for EdDSA, ASN.1 DER for ES256.
    pub sig: String,
}

/// The bytes a binding signs.
pub fn binding_bytes(root: &str, signer: &Admin, recipient: &str, at: i64) -> Vec<u8> {
    let mut out = BINDING_HEADER.to_string();
    line(&mut out, "root", root);
    line(&mut out, "signer", &format!("{} {} {}", signer.kid, signer.alg.name(), signer.key));
    line(&mut out, "recipient", recipient);
    line(&mut out, "at", &at.to_string());
    out.into_bytes()
}

impl Binding {
    /// Make a binding with a signer.
    pub fn make(root: &str, signer: &dyn Signer, recipient: &str, at: i64) -> Result<Binding, String> {
        plain("root", root)?;
        Reader::parse(recipient)?;
        let sig = signer.sign(&binding_bytes(root, signer.admin(), recipient, at));
        Ok(Binding {
            root: root.to_string(),
            signer: signer.admin().clone(),
            recipient: recipient.to_string(),
            at,
            sig: b64(&sig),
        })
    }

    /// Check the binding is for plane root `root` and signed by `trusted` (a signing key the checker already trusts by
    /// other means), and return the reader it names.
    pub fn check(&self, root: &str, trusted: &Admin) -> Result<Reader, String> {
        if self.root != root {
            return Err(format!("the sealing key is bound for root {}, not {root}", self.root));
        }
        if self.signer != *trusted {
            return Err(format!("the sealing key is bound to {}, not {}", self.signer.kid, trusted.kid));
        }
        let reader = Reader::parse(&self.recipient)?;
        trusted.verifies(&binding_bytes(root, trusted, &self.recipient, self.at), &unb64(&self.sig)?)?;
        Ok(reader)
    }

    /// [`Binding::check`], and refuse a binding older than the newest this sender has seen for its signer
    /// (`newest_seen`), so a plane can't keep serving a sealing key its owner replaced.
    pub fn check_newer(&self, root: &str, trusted: &Admin, newest_seen: Option<i64>) -> Result<Reader, String> {
        let reader = self.check(root, trusted)?;
        if newest_seen.is_some_and(|n| self.at < n) {
            return Err(format!("an older sealing key for {} than one already seen: it was replaced", self.signer.kid));
        }
        Ok(reader)
    }
}

/// A reader set's epoch: SHA-256 over the sorted sealing key IDs, hex.
pub fn epoch(readers: &[Reader]) -> String {
    epoch_of(readers.iter().map(|r| r.kid.as_str()).collect())
}

fn epoch_of(mut kids: Vec<&str>) -> String {
    kids.sort_unstable();
    kids.dedup();
    let mut h = Sha256::new();
    h.update(DOMAIN_EPOCH.as_bytes());
    h.update([0]);
    h.update(kids.join("\n").as_bytes());
    hex(&h.finalize())
}

/// What the plane sees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub v: u32,
    pub suite: String,
    pub kind: String,
    /// The sender's signing key ID.
    pub from: String,
    pub epoch: String,
    /// The readers' sealing key IDs, sorted.
    pub to: Vec<String>,
    /// An armored age file.
    pub sealed: String,
}

/// What's sealed inside: the signed fields, the body and the signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Inner {
    kind: String,
    subject: String,
    from: Admin,
    seq: u64,
    at: i64,
    epoch: String,
    to: Vec<String>,
    body: String,
    sig: String,
}

/// The fields a sender signs, apart from the readers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter<'a> {
    /// What it is (`session.name`, `hook.body`, `reading`…).
    pub kind: &'a str,
    /// Where it belongs (a session's address, a hook endpoint): an envelope never counts for another subject.
    pub subject: &'a str,
    /// The sender's count for this subject, so a reader can refuse an older one replayed.
    pub seq: u64,
    pub at: i64,
    pub body: &'a [u8],
}

/// The bytes a sender signs.
#[allow(clippy::too_many_arguments)]
fn signed_bytes(
    kind: &str,
    subject: &str,
    from: &Admin,
    seq: u64,
    at: i64,
    epoch: &str,
    to: &[String],
    body: &[u8],
) -> Vec<u8> {
    let mut out = HEADER.to_string();
    line(&mut out, "kind", kind);
    line(&mut out, "subject", subject);
    line(&mut out, "from", &format!("{} {} {}", from.kid, from.alg.name(), from.key));
    line(&mut out, "seq", &seq.to_string());
    line(&mut out, "at", &at.to_string());
    line(&mut out, "epoch", epoch);
    line(&mut out, "to", &to.len().to_string());
    for kid in to {
        line(&mut out, "reader", kid);
    }
    line(&mut out, "body-sha256", &hex(&Sha256::digest(body)));
    out.into_bytes()
}

fn readers_sorted(readers: &[Reader]) -> Result<Vec<Reader>, String> {
    if readers.is_empty() {
        return Err("an envelope needs at least one reader".into());
    }
    let mut rs = readers.to_vec();
    rs.sort_by(|a, b| a.kid.cmp(&b.kid));
    rs.dedup_by(|a, b| a.kid == b.kid);
    if rs.len() > MAX_READERS {
        return Err(format!("an envelope goes to at most {MAX_READERS} readers"));
    }
    Ok(rs)
}

/// Sign and seal a letter to its readers.
pub fn seal(signer: &dyn Signer, letter: &Letter, readers: &[Reader]) -> Result<Envelope, String> {
    plain("kind", letter.kind)?;
    plain("subject", letter.subject)?;
    if letter.body.len() > MAX_BODY {
        return Err("an envelope's body is at most 4 MiB".into());
    }
    let readers = readers_sorted(readers)?;
    let to: Vec<String> = readers.iter().map(|r| r.kid.clone()).collect();
    let ep = epoch(&readers);
    let from = signer.admin().clone();
    let bytes = signed_bytes(letter.kind, letter.subject, &from, letter.seq, letter.at, &ep, &to, letter.body);
    let inner = Inner {
        kind: letter.kind.to_string(),
        subject: letter.subject.to_string(),
        from: from.clone(),
        seq: letter.seq,
        at: letter.at,
        epoch: ep.clone(),
        to: to.clone(),
        body: b64(letter.body),
        sig: b64(&signer.sign(&bytes)),
    };
    let plain = zeroize::Zeroizing::new(serde_json::to_vec(&inner).map_err(|e| e.to_string())?);
    let recipients: Vec<age::pq::Recipient> = readers
        .iter()
        .map(|r| age::pq::Recipient::from_str(&r.recipient).map_err(|e| format!("reader {}: {e}", r.kid)))
        .collect::<Result<_, _>>()?;
    let enc = age::Encryptor::with_recipients(recipients.iter().map(|r| r as &dyn age::Recipient))
        .map_err(|e| format!("sealing: {e}"))?;
    let mut out = vec![];
    let armor = age::armor::ArmoredWriter::wrap_output(&mut out, age::armor::Format::AsciiArmor)
        .map_err(|e| format!("sealing: {e}"))?;
    let mut w = enc.wrap_output(armor).map_err(|e| format!("sealing: {e}"))?;
    w.write_all(&plain).map_err(|e| format!("sealing: {e}"))?;
    w.finish().and_then(|a| a.finish()).map_err(|e| format!("sealing: {e}"))?;
    Ok(Envelope {
        v: 1,
        suite: SUITE.into(),
        kind: letter.kind.into(),
        from: from.kid,
        epoch: ep,
        to,
        sealed: String::from_utf8(out).map_err(|e| e.to_string())?,
    })
}

fn decrypt(env: &Envelope, me: &age::pq::Identity) -> Result<Inner, String> {
    let plain = std::panic::catch_unwind(|| -> Result<Vec<u8>, String> {
        let dec =
            age::Decryptor::new(age::armor::ArmoredReader::new(env.sealed.as_bytes())).map_err(|e| e.to_string())?;
        let r = dec.decrypt(std::iter::once(me as &dyn age::Identity)).map_err(|e| e.to_string())?;
        let mut out = vec![];
        r.take(MAX_BODY as u64 * 2).read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    })
    .map_err(|_| "an envelope that can't be read".to_string())?
    .map_err(|e| format!("the envelope doesn't open with this reader's key: {e}"))?;
    let plain = zeroize::Zeroizing::new(plain);
    serde_json::from_slice(&plain).map_err(|e| format!("not an envelope's inside: {e}"))
}

/// The subject an envelope says it belongs to, unchecked: for a reader that must learn which subject to `open` it as
/// (a list naming no subject of its own), and then checks it's one it expects. Never trust anything else from it.
pub fn peek_subject(env: &Envelope, me: &age::pq::Identity) -> Result<String, String> {
    Ok(decrypt(env, me)?.subject)
}

/// An opened envelope: what the sender signed, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub kind: String,
    pub subject: String,
    pub from: Admin,
    pub seq: u64,
    pub at: i64,
    pub epoch: String,
    pub to: Vec<String>,
    pub body: zeroize::Zeroizing<Vec<u8>>,
}

/// Open an envelope with this reader's sealing key and check it: the outside matches the inside, this reader is one of
/// its readers, and the sender is `trusted(kid)` (the signing key the opener already trusts for that ID) and signed it.
/// `expect` names the kind and subject the opener is reading, so an envelope can't be passed off as another.
///
/// It keeps no state: the plane can serve an older envelope again, and it opens. A caller that shows the latest of
/// something (a name, a summary) keeps the highest `seq` it has opened for each sender, kind and subject, and refuses
/// a lower one.
pub fn open(
    env: &Envelope,
    me: &age::pq::Identity,
    trusted: &dyn Fn(&str) -> Option<Admin>,
    expect: (&str, &str),
) -> Result<Opened, String> {
    if env.v != 1 || env.suite != SUITE {
        return Err(format!("an envelope of version {} and suite {}: this side reads 1 and {SUITE}", env.v, env.suite));
    }
    let my_kid = kid_of(me.to_public().to_string().as_bytes());
    if !env.to.contains(&my_kid) {
        return Err("this envelope isn't sealed to this reader".into());
    }
    let sender = trusted(&env.from).ok_or_else(|| format!("{} isn't a sender this reader trusts", env.from))?;
    let inner = decrypt(env, me)?;
    if inner.from != sender {
        return Err(format!("signed by {}, not the trusted key for {}", inner.from.kid, env.from));
    }
    if inner.kind != env.kind
        || inner.epoch != env.epoch
        || inner.to != env.to
        || inner.epoch != epoch_of(inner.to.iter().map(String::as_str).collect())
    {
        return Err("the envelope's outside doesn't match what its sender sealed".into());
    }
    if (inner.kind.as_str(), inner.subject.as_str()) != expect {
        return Err(format!(
            "this envelope is a {} for {}, not a {} for {}",
            inner.kind, inner.subject, expect.0, expect.1
        ));
    }
    let body = zeroize::Zeroizing::new(unb64(&inner.body)?);
    let bytes =
        signed_bytes(&inner.kind, &inner.subject, &inner.from, inner.seq, inner.at, &inner.epoch, &inner.to, &body);
    sender.verifies(&bytes, &unb64(&inner.sig)?)?;
    Ok(Opened {
        kind: inner.kind,
        subject: inner.subject,
        from: inner.from,
        seq: inner.seq,
        at: inner.at,
        epoch: inner.epoch,
        to: inner.to,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader() -> (age::pq::Identity, Reader) {
        let id = age::pq::Identity::generate();
        let r = Reader::trusted(&id.to_public().to_string()).unwrap();
        (id, r)
    }

    fn signer(n: u8) -> EdSigner {
        EdSigner::new(Key::from_seed(&[n; 32]))
    }

    fn letter(body: &[u8]) -> Letter<'_> {
        Letter { kind: "session.name", subject: "build@laptop", seq: 7, at: 1_765_000_000, body }
    }

    #[test]
    fn every_reader_opens_it_and_sees_who_sent_it() {
        let s = signer(1);
        let (a, ra) = reader();
        let (b, rb) = reader();
        let env = seal(&s, &letter(b"fixing the build"), &[ra.clone(), rb.clone()]).unwrap();
        assert_eq!(env.epoch, epoch(&[rb, ra]));
        let trust = |kid: &str| (kid == s.admin().kid).then(|| s.admin().clone());
        for me in [&a, &b] {
            let o = open(&env, me, &trust, ("session.name", "build@laptop")).unwrap();
            assert_eq!(&o.body[..], b"fixing the build");
            assert_eq!((o.seq, o.from.kid.as_str()), (7, s.admin().kid.as_str()));
        }
        // Not a reader: refused before any decryption.
        let (c, _) = reader();
        assert!(open(&env, &c, &trust, ("session.name", "build@laptop")).unwrap_err().contains("isn't sealed"));
    }

    #[test]
    fn the_plane_cant_relabel_or_reattribute_it() {
        let s = signer(1);
        let (a, ra) = reader();
        let env = seal(&s, &letter(b"x"), &[ra]).unwrap();
        let trust = |kid: &str| (kid == s.admin().kid).then(|| s.admin().clone());
        let mut other = env.clone();
        other.kind = "hook.body".into();
        assert!(open(&other, &a, &trust, ("hook.body", "build@laptop")).unwrap_err().contains("outside"));
        // Read as another subject: refused.
        assert!(open(&env, &a, &trust, ("session.name", "deploy@laptop")).unwrap_err().contains("not a"));
        // Claimed to be from someone else the reader trusts: refused.
        let t = signer(2);
        let mut forged = env.clone();
        forged.from = t.admin().kid.clone();
        let trust2 = |kid: &str| (kid == t.admin().kid).then(|| t.admin().clone());
        assert!(open(&forged, &a, &trust2, ("session.name", "build@laptop")).unwrap_err().contains("not the trusted"));
        // From someone it doesn't trust at all.
        assert!(open(&env, &a, &|_| None, ("session.name", "build@laptop")).unwrap_err().contains("trusts"));
    }

    #[test]
    fn a_reader_cant_reseal_it_as_the_sender() {
        // A reader opens it and seals the same inside to an outsider: the readers' list is signed, so the outsider,
        // seeing itself missing from the inside, refuses it.
        let s = signer(1);
        let (a, ra) = reader();
        let (c, rc) = reader();
        let env = seal(&s, &letter(b"secret"), std::slice::from_ref(&ra)).unwrap();
        let dec = age::Decryptor::new(age::armor::ArmoredReader::new(env.sealed.as_bytes())).unwrap();
        let mut inner = vec![];
        dec.decrypt(std::iter::once(&a as &dyn age::Identity)).unwrap().read_to_end(&mut inner).unwrap();
        let to = age::pq::Recipient::from_str(&rc.recipient).unwrap();
        let enc = age::Encryptor::with_recipients(std::iter::once(&to as &dyn age::Recipient)).unwrap();
        let mut out = vec![];
        let armor = age::armor::ArmoredWriter::wrap_output(&mut out, age::armor::Format::AsciiArmor).unwrap();
        let mut w = enc.wrap_output(armor).unwrap();
        w.write_all(&inner).unwrap();
        w.finish().unwrap().finish().unwrap();
        let resealed =
            Envelope { to: vec![rc.kid.clone()], epoch: epoch(&[rc]), sealed: String::from_utf8(out).unwrap(), ..env };
        let trust = |kid: &str| (kid == s.admin().kid).then(|| s.admin().clone());
        assert!(open(&resealed, &c, &trust, ("session.name", "build@laptop")).unwrap_err().contains("outside"));
    }

    #[test]
    fn only_the_trusted_key_for_an_id_counts() {
        let s = signer(1);
        let (a, ra) = reader();
        let env = seal(&s, &letter(b"one"), std::slice::from_ref(&ra)).unwrap();
        let trust = |kid: &str| (kid == s.admin().kid).then(|| s.admin().clone());
        assert!(open(&env, &a, &trust, ("session.name", "build@laptop")).is_ok());
        // A sender trusted under that ID but with another key can't have signed it.
        let wrong = signer(3).admin().clone();
        let trust_wrong = |_: &str| Some(wrong.clone());
        assert!(open(&env, &a, &trust_wrong, ("session.name", "build@laptop")).is_err());
    }

    #[test]
    fn bindings_tie_a_sealing_key_to_its_owner() {
        let s = signer(1);
        let (_, r) = reader();
        let b = Binding::make("fr_one", &s, &r.recipient, 100).unwrap();
        assert_eq!(b.check("fr_one", s.admin()).unwrap(), r);
        // Made for another plane's root: refused.
        assert!(b.check("fr_two", s.admin()).unwrap_err().contains("root"));
        // Older than one already seen for that signer: refused.
        assert!(b.check_newer("fr_one", s.admin(), Some(100)).is_ok());
        assert!(b.check_newer("fr_one", s.admin(), Some(101)).unwrap_err().contains("replaced"));
        // A binding the plane made with its own key, claiming the owner's: refused.
        let plane = signer(9);
        let mut forged = Binding::make("fr_one", &plane, &r.recipient, 100).unwrap();
        forged.signer = s.admin().clone();
        assert!(forged.check("fr_one", s.admin()).unwrap_err().contains("doesn't check out"));
        // A binding checked against someone else.
        assert!(b.check("fr_one", signer(2).admin()).unwrap_err().contains("bound to"));
        // The root changed under the owner's signature: refused.
        let mut moved = b.clone();
        moved.root = "fr_two".into();
        assert!(moved.check("fr_two", s.admin()).is_err());
        // A swapped sealing key under the owner's signature: refused.
        let (_, r2) = reader();
        let mut swapped = b.clone();
        swapped.recipient = r2.recipient;
        assert!(swapped.check("fr_one", s.admin()).is_err());
        // Only post-quantum recipients.
        assert!(Reader::trusted("age1qyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqszqgpqyqs3290gq").is_err());
    }

    #[test]
    fn fields_and_readers_are_checked() {
        let s = signer(1);
        let (_, r) = reader();
        assert!(seal(&s, &letter(b"x"), &[]).unwrap_err().contains("at least one"));
        let bad = Letter { kind: "a\nb", ..letter(b"x") };
        assert!(seal(&s, &bad, std::slice::from_ref(&r)).unwrap_err().contains("line breaks"));
        // The same reader twice counts once.
        let env = seal(&s, &letter(b"x"), &[r.clone(), r.clone()]).unwrap();
        assert_eq!(env.to, vec![r.kid.clone()]);
    }

    /// The vector `EnvelopeTests` in the Swift core checks too. Change both together.
    #[test]
    fn vector() {
        let s = signer(1);
        let r = Reader { kid: "aaaabbbbccccdddd".into(), recipient: "age1pq1example".into() };
        let r2 = Reader { kid: "2222333344445555".into(), recipient: "age1pq1other".into() };
        let ep = epoch(&[r.clone(), r2.clone()]);
        let to = vec![r2.kid.clone(), r.kid.clone()];
        let bytes = signed_bytes("summary", "fs_abc", s.admin(), 3, 1_765_000_000, &ep, &to, b"hello");
        let binding = binding_bytes("fr_kxcqjhl3luc6xztrkjyuf2hvuh", s.admin(), "age1pq1example", 1_765_000_000);
        assert_eq!(ep, "bfb811e3c8e34b1aa18e847268f02d2bf76194b0591ef5133573b7c16fa9b0bc");
        assert_eq!(
            hex(&bytes),
            "666c6565746c6179657220656e76656c6f70652076310a6b696e6420373a73756d6d6172790a7375626a65637420363a66735f6162630a66726f6d2036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a73657120313a330a61742031303a313736353030303030300a65706f63682036343a626662383131653363386533346231616131386538343732363866303264326266373631393462303539316566353133333537336237633136666139623062630a746f20313a320a7265616465722031363a323232323333333334343434353535350a7265616465722031363a616161616262626263636363646464640a626f64792d7368613235362036343a326366323464626135666230613330653236653833623261633562396532396531623136316535633166613734323565373330343333363239333862393832340a"
        );
        assert_eq!(
            hex(&binding),
            "666c6565746c61796572207365616c206b65792076310a726f6f742032393a66725f6b7863716a686c336c756336787a74726b6a79756632687675680a7369676e65722036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a726563697069656e742031343a616765317071316578616d706c650a61742031303a313736353030303030300a"
        );
    }
}
