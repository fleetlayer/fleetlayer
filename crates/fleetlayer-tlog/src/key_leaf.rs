//! A leaf of the key transparency log (sc-9497): a tag naming which record it stands for, and that record's own hash.
//!
//! The log holds one leaf per record that says who may speak for whom: a link of a person's device chain, a version
//! of a tenant's signed access policy, a version of the plane root. The record itself stays where its own API serves
//! it; the leaf proves that the one a client was given is the one everyone sees, because a plane that showed two
//! people two different versions would have to log both, under one tree that witnesses cosign.
//!
//! **Whose record a leaf is stays hidden** (sc-11064). The leaf names its record only by a tag, a hash of the plane
//! root's ID, the kind, the subject and the record's number ([`tag`]), so anyone can read every leaf (nodes walk the
//! whole log to be sure a record is its subject's newest) without learning which tenants or chains a plane has or how
//! many versions each has. Someone who knows a subject and the root's ID can test for its records: root IDs aren't
//! secret, and the number of leaves isn't hidden either.
//!
//! **What the plane logged late or again says so in the log itself** (sc-11949). A head taken before the log existed
//! (backfilled) or a leaf of the log's first version logged again (rebuilt) has a [`Kind::Marker`] leaf of its own
//! just before it, naming it ([`marker`]), so the owner's monitor tells late from hidden by reading the log, signed
//! and witnessed like every leaf, and not by taking the plane's word. A log older than markers names its late leaves
//! once, in one block after a [`transition`] leaf.
//!
//! The bytes are the same line format as Fleetlayer's other signed records (a header, then `name len:value` lines),
//! unsigned here: the log's checkpoint signs every leaf at once.
//!
//! ```text
//! fleetlayer key log leaf v2
//! tag 64:<the record's tag, lowercase hex>
//! hash 64:<the record's own hash, lowercase hex>
//! ```

use crate::tree::{Hash, leaf_hash};

/// What the key log's signing key is derived from, with its secret: not the audit log's domain, so one secret gives
/// the two logs different keys.
pub const KEY_DOMAIN: &[u8] = b"fleetlayer-key-log-key/1\0";
/// The key log's checkpoints' origin starts with this, then 16 hex digits of its public key's SHA-256.
pub const ORIGIN_PREFIX: &str = "fleetlayer-keys-v2/";

/// The key log's signer for `secret`: the one a control plane keyed with it signs with. Whoever makes the secret (a
/// cell's provisioner) derives the same verifier line and origin before the control plane exists, to list the log
/// with witnesses ahead of time.
pub fn log_signer(secret: &[u8]) -> crate::note::NoteSigner {
    crate::note::derived_signer(KEY_DOMAIN, ORIGIN_PREFIX, secret)
}

/// The first line of every leaf: the format and its version.
pub const HEADER: &str = "fleetlayer key log leaf v2\n";
/// What a tag hashes first.
pub const TAG_DOMAIN: &str = "fleetlayer key log subject v1";
/// The bytes of one encoded leaf: the header and two lines of 64 hex characters.
pub const LEAF_LEN: usize = HEADER.len() + "tag 64:\n".len() + "hash 64:\n".len() + 2 * 64;

/// The longest subject a leaf takes: chain IDs, tenant IDs and root IDs are all far shorter.
pub const MAX_SUBJECT: usize = 256;

/// What kind of record a leaf stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A link of a device chain (`fleetlayer_plane::chain`): subject the chain's ID, seq the link's.
    ChainLink,
    /// A version of a tenant's signed access policy (`fleetlayer_plane::policy`): subject the tenant, seq the version.
    Policy,
    /// A version of the plane root (`fleetlayer_plane::root`): subject the root's ID, seq the version.
    Root,
    /// What the plane says about another leaf ([`marker`]): subject `<what>:<kind>:<subject>`, seq the marked
    /// record's; or the one [`transition`] leaf of a log older than markers.
    Marker,
}

/// Why a leaf went in other than as its record was taken: what a [`Kind::Marker`] leaf says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Marked {
    /// A head taken before the key log existed, logged at start: the plane root's or a tenant's policy's.
    Backfill,
    /// One of the log's first version's leaves, logged again with its subject hidden (sc-11064).
    Rebuild,
}

impl Marked {
    /// Every way a leaf can be marked: a marker saying anything else is no marker.
    pub const ALL: [Marked; 2] = [Marked::Backfill, Marked::Rebuild];

    pub fn name(self) -> &'static str {
        match self {
            Marked::Backfill => "backfill",
            Marked::Rebuild => "rebuild",
        }
    }
}

/// What a marker's hash hashes first.
pub const MARKER_DOMAIN: &str = "fleetlayer key log marker v1";
/// What a transition's hash hashes first.
pub const TRANSITION_DOMAIN: &str = "fleetlayer key log transition v1";
/// The subject of the one transition leaf a log older than markers has (seq 1).
pub const TRANSITION: &str = "transition";

fn sha256_hex(parts: &[&[u8]]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The marker leaf saying `marked` went in as `what`: subject `<what>:<kind>:<subject>` (no way or kind name holds
/// a `:`, so it splits one way, whatever the subject holds), seq the marked record's, and hash SHA-256 of
/// [`MARKER_DOMAIN`] 0 what 0 the marked leaf's tag 0 its hash: it names that one leaf, by its bytes.
pub fn marker(what: Marked, marked: &KeyLeaf) -> Result<KeyLeaf, String> {
    if marked.kind == Kind::Marker {
        return Err("a marker marks a record's leaf, never another marker".into());
    }
    let o = marked.opaque()?;
    Ok(KeyLeaf {
        root: marked.root.clone(),
        kind: Kind::Marker,
        subject: format!("{}:{}:{}", what.name(), marked.kind.name(), marked.subject),
        seq: marked.seq,
        hash: marker_hash(what, &o),
    })
}

/// A [`marker`]'s hash, from the marked leaf as everyone reads it: what a monitor checks a marker against.
pub fn marker_hash(what: Marked, marked: &Opaque) -> String {
    sha256_hex(&[
        MARKER_DOMAIN.as_bytes(),
        b"\0",
        what.name().as_bytes(),
        b"\0",
        marked.tag.as_bytes(),
        b"\0",
        marked.hash.as_bytes(),
    ])
}

/// The transition leaf of a log older than markers on the plane root `root`: subject [`TRANSITION`], seq 1, hash
/// SHA-256 of [`TRANSITION_DOMAIN`] 0 how many 0, then each late marker that follows it as tag 0 hash 0, in order. It
/// commits to the whole block, so nothing can be added to it, taken out or put in between.
pub fn transition(root: &str, late: &[Opaque]) -> KeyLeaf {
    KeyLeaf { root: root.into(), kind: Kind::Marker, subject: TRANSITION.into(), seq: 1, hash: transition_hash(late) }
}

/// A [`transition`]'s hash over the late markers `late`.
pub fn transition_hash(late: &[Opaque]) -> String {
    let count = late.len().to_string();
    let mut parts: Vec<&[u8]> = vec![TRANSITION_DOMAIN.as_bytes(), b"\0", count.as_bytes(), b"\0"];
    for m in late {
        parts.extend([m.tag.as_bytes(), b"\0".as_slice(), m.hash.as_bytes(), b"\0".as_slice()]);
    }
    sha256_hex(&parts)
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::ChainLink => "chain-link",
            Kind::Policy => "policy",
            Kind::Root => "root",
            Kind::Marker => "marker",
        }
    }

    pub fn parse(s: &str) -> Result<Kind, String> {
        match s {
            "chain-link" => Ok(Kind::ChainLink),
            "policy" => Ok(Kind::Policy),
            "root" => Ok(Kind::Root),
            "marker" => Ok(Kind::Marker),
            other => Err(format!("a key log leaf of an unknown kind {other:?}")),
        }
    }
}

/// One record of the key transparency log, as the plane that logs it knows it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyLeaf {
    /// The plane root's ID (`fr_…`): it salts the tag, so the same subject on another plane has other tags.
    pub root: String,
    pub kind: Kind,
    /// Whose record it is: a chain's ID, a tenant, a root's ID.
    pub subject: String,
    /// Which of the subject's records: dense from 1 for every kind.
    pub seq: u64,
    /// The record's own hash, as its kind defines it (each names it in its own `hash()`), lowercase hex.
    pub hash: String,
}

/// A leaf as everyone reads it: the record's tag and hash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Opaque {
    pub tag: String,
    pub hash: String,
}

/// The tag of `kind` record `seq` of `subject` on the plane root `root`: lowercase hex of
/// SHA-256(`TAG_DOMAIN` 0 root 0 kind 0 subject 0 seq).
pub fn tag(root: &str, kind: Kind, subject: &str, seq: u64) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    // The parts are joined with NUL bytes, so none may hold one (a root or subject never does: they're printable).
    if root.contains('\0') || subject.contains('\0') {
        return Err("a key log tag's root and subject hold no NUL byte".into());
    }
    let mut h = Sha256::new();
    for part in [TAG_DOMAIN, root, kind.name(), subject] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    h.update(seq.to_string().as_bytes());
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn hex64(what: &str, v: &str) -> Result<(), String> {
    if v.len() != 64 || !v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(format!("a key log leaf's {what} is a SHA-256 in lowercase hex"));
    }
    Ok(())
}

fn line(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("{name} {}:{value}\n", value.len()));
}

/// Read the line `name len:value` from the front of `rest`, which must name exactly `value`'s length.
fn take<'a>(rest: &mut &'a str, name: &str) -> Result<&'a str, String> {
    let r = rest
        .strip_prefix(name)
        .and_then(|r| r.strip_prefix(' '))
        .ok_or_else(|| format!("a key log leaf without its {name} line"))?;
    let (len, r) = r.split_once(':').ok_or_else(|| format!("a key log leaf's {name} line has no length"))?;
    if len.is_empty()
        || len.len() > 6
        || !len.bytes().all(|b| b.is_ascii_digit())
        || (len.len() > 1 && len.starts_with('0'))
    {
        return Err(format!("a key log leaf's {name} line has a malformed length"));
    }
    let n: usize = len.parse().map_err(|_| format!("a key log leaf's {name} length"))?;
    let value = r.get(..n).ok_or_else(|| format!("a key log leaf's {name} line ends early"))?;
    let r = r[n..].strip_prefix('\n').ok_or_else(|| format!("a key log leaf's {name} line is longer than it says"))?;
    *rest = r;
    Ok(value)
}

impl KeyLeaf {
    /// Check what a leaf may hold: a root and subject of printable ASCII, a seq from 1, a SHA-256 in lowercase hex.
    pub fn check(&self) -> Result<(), String> {
        for (what, v) in [("root", &self.root), ("subject", &self.subject)] {
            if v.is_empty() || v.len() > MAX_SUBJECT || !v.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(format!("a key log leaf's {what} is printable ASCII, 1 to 256 bytes, with no spaces"));
            }
        }
        if self.seq == 0 {
            return Err("a key log leaf's seq counts from 1".into());
        }
        hex64("hash", &self.hash)
    }

    /// The leaf as everyone reads it.
    pub fn opaque(&self) -> Result<Opaque, String> {
        self.check()?;
        Ok(Opaque { tag: tag(&self.root, self.kind, &self.subject, self.seq)?, hash: self.hash.clone() })
    }

    /// The leaf's bytes, as the log stores and hashes them.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.opaque()?.encode()
    }

    /// The leaf's hash in the tree (RFC 6962).
    pub fn leaf_hash(&self) -> Result<Hash, String> {
        Ok(leaf_hash(&self.encode()?))
    }
}

impl Opaque {
    pub fn check(&self) -> Result<(), String> {
        hex64("tag", &self.tag)?;
        hex64("hash", &self.hash)
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.check()?;
        let mut out = String::from(HEADER);
        line(&mut out, "tag", &self.tag);
        line(&mut out, "hash", &self.hash);
        Ok(out.into_bytes())
    }

    /// A leaf from its bytes: only the exact bytes [`Opaque::encode`] writes, so one leaf has one encoding.
    pub fn decode(bytes: &[u8]) -> Result<Opaque, String> {
        let s = std::str::from_utf8(bytes).map_err(|_| "a key log leaf isn't UTF-8".to_string())?;
        let mut rest = s.strip_prefix(HEADER).ok_or("not a key log leaf (its first line)")?;
        let tag = take(&mut rest, "tag")?.to_string();
        let hash = take(&mut rest, "hash")?.to_string();
        if !rest.is_empty() {
            return Err("a key log leaf with more after its hash line".into());
        }
        let leaf = Opaque { tag, hash };
        leaf.check()?;
        Ok(leaf)
    }

    /// The leaf's hash in the tree (RFC 6962).
    pub fn leaf_hash(&self) -> Result<Hash, String> {
        Ok(leaf_hash(&self.encode()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The secret-to-verifier derivation, pinned: a provisioner lists a log with witnesses by this line before its
    /// control plane exists, so a change here would orphan every listed log. Computed independently from the spec
    /// (SHA-256 seed, Ed25519, C2SP signed-note key ID).
    #[test]
    fn the_log_key_for_a_secret_is_pinned() {
        assert_eq!(
            log_signer(b"a cell's secret").verifier().to_string(),
            "fleetlayer-keys-v2/a568c6c24661984d+ebba4dd3+AbVNdSLKYwhxI4Z79IfGeFEwNSIBzg1XwgRjt59TRLgw"
        );
    }

    fn leaf() -> KeyLeaf {
        KeyLeaf {
            root: "fr_abc".into(),
            kind: Kind::ChainLink,
            subject: "fc_k3m9q2xw4hdn7rtp".into(),
            seq: 4,
            hash: "ab".repeat(32),
        }
    }

    #[test]
    fn a_leaf_has_one_encoding_and_reads_back_as_its_tag() {
        let l = leaf();
        let bytes = l.encode().unwrap();
        let t = tag("fr_abc", Kind::ChainLink, "fc_k3m9q2xw4hdn7rtp", 4).unwrap();
        assert!(tag("fr_a\0", Kind::Root, "b", 1).is_err() && tag("fr_a", Kind::Root, "b\0", 1).is_err());
        let want = format!("fleetlayer key log leaf v2\ntag 64:{t}\nhash 64:{}\n", "ab".repeat(32));
        assert_eq!(String::from_utf8(bytes.clone()).unwrap(), want);
        assert_eq!(bytes.len(), LEAF_LEN);
        assert_eq!(Opaque::decode(&bytes).unwrap(), l.opaque().unwrap());
        assert!(!want.contains("fc_k3m9"), "the subject stays hidden");
        // Every part of the tag counts.
        for other in [
            KeyLeaf { root: "fr_abd".into(), ..leaf() },
            KeyLeaf { kind: Kind::Policy, ..leaf() },
            KeyLeaf { subject: "fc_k3m9q2xw4hdn7rtq".into(), ..leaf() },
            KeyLeaf { seq: 5, ..leaf() },
        ] {
            assert_ne!(other.opaque().unwrap().tag, l.opaque().unwrap().tag, "{other:?}");
        }
        // The separators: moving a byte between parts changes the tag.
        assert_ne!(tag("fr_a", Kind::Root, "bc", 1).unwrap(), tag("fr_ab", Kind::Root, "c", 1).unwrap());
    }

    #[test]
    fn only_the_exact_bytes_read_as_a_leaf() {
        let good = String::from_utf8(leaf().encode().unwrap()).unwrap();
        let bad = [
            good.replace("v2", "v1"),
            good.replace("tag 64:", "tag 064:"),
            good.replace("tag 64:", "tag 63:"),
            good.clone() + "extra 1:x\n",
            good.replace(&"ab".repeat(32), &"AB".repeat(32)),
            good.trim_end().to_string(),
        ];
        for b in bad {
            assert!(Opaque::decode(b.as_bytes()).is_err(), "{b:?}");
        }
    }

    #[test]
    fn a_leaf_that_cant_be_written_is_refused() {
        for l in [
            KeyLeaf { seq: 0, ..leaf() },
            KeyLeaf { subject: "".into(), ..leaf() },
            KeyLeaf { root: "".into(), ..leaf() },
            KeyLeaf { subject: "two words".into(), ..leaf() },
            KeyLeaf { subject: "x".repeat(MAX_SUBJECT + 1), ..leaf() },
            KeyLeaf { hash: "ab".into(), ..leaf() },
        ] {
            assert!(l.encode().is_err(), "{l:?}");
        }
    }

    #[test]
    fn a_marker_names_one_leaf_by_its_bytes() {
        let l = KeyLeaf { kind: Kind::Policy, subject: "t_1".into(), ..leaf() };
        let m = marker(Marked::Backfill, &l).unwrap();
        assert_eq!((m.kind, m.subject.as_str(), m.seq), (Kind::Marker, "backfill:policy:t_1", 4));
        assert_eq!(m.hash, marker_hash(Marked::Backfill, &l.opaque().unwrap()));
        // Its hash changes with the way, the marked leaf's tag and its hash; its tag with what and whose it is.
        for other in [
            marker(Marked::Rebuild, &l).unwrap(),
            marker(Marked::Backfill, &KeyLeaf { seq: 5, ..l.clone() }).unwrap(),
            marker(Marked::Backfill, &KeyLeaf { hash: "cd".repeat(32), ..l.clone() }).unwrap(),
        ] {
            assert_ne!(other.hash, m.hash, "{other:?}");
        }
        assert_ne!(marker(Marked::Rebuild, &l).unwrap().opaque().unwrap().tag, m.opaque().unwrap().tag);
        assert!(marker(Marked::Rebuild, &m).is_err(), "a marker of a marker");
        assert_eq!(Kind::parse("marker").unwrap(), Kind::Marker);
    }

    #[test]
    fn a_transition_commits_to_its_whole_block() {
        let a = Opaque { tag: "aa".repeat(32), hash: "bb".repeat(32) };
        let b = Opaque { tag: "cc".repeat(32), hash: "dd".repeat(32) };
        let t = transition("fr_abc", &[a.clone(), b.clone()]);
        assert_eq!((t.kind, t.subject.as_str(), t.seq), (Kind::Marker, TRANSITION, 1));
        for other in [vec![], vec![a.clone()], vec![b.clone(), a.clone()], vec![a.clone(), b.clone(), b.clone()]] {
            assert_ne!(transition_hash(&other), t.hash, "{other:?}");
        }
    }
}
