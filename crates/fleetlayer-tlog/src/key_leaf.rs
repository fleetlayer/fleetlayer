//! A leaf of the key transparency log (sc-9497): which record it stands for and that record's own hash.
//!
//! The log holds one leaf per record that says who may speak for whom: a link of a person's device chain, a version
//! of a tenant's signed access policy, a version of the plane root. The record itself stays where its own API serves
//! it; the leaf proves that the one a client was given is the one everyone sees, because a plane that showed two
//! people two different versions would have to log both, under one tree that witnesses cosign.
//!
//! The bytes are the same line format as Fleetlayer's other signed records (a header, then `name len:value` lines),
//! unsigned here: the log's checkpoint signs every leaf at once.
//!
//! ```text
//! fleetlayer key log leaf v1
//! kind 10:chain-link
//! subject 19:fc_k3m9q2xw4hdn7rtp
//! seq 1:4
//! hash 64:<the record's own hash, lowercase hex>
//! ```

use crate::tree::{Hash, leaf_hash};

/// The first line of every leaf: the format and its version.
pub const HEADER: &str = "fleetlayer key log leaf v1\n";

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
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::ChainLink => "chain-link",
            Kind::Policy => "policy",
            Kind::Root => "root",
        }
    }

    pub fn parse(s: &str) -> Result<Kind, String> {
        match s {
            "chain-link" => Ok(Kind::ChainLink),
            "policy" => Ok(Kind::Policy),
            "root" => Ok(Kind::Root),
            other => Err(format!("a key log leaf of an unknown kind {other:?}")),
        }
    }
}

/// One leaf of the key transparency log.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyLeaf {
    pub kind: Kind,
    /// Whose record it is: a chain's ID, a tenant, a root's ID.
    pub subject: String,
    /// Which of the subject's records: dense from 1 for every kind.
    pub seq: u64,
    /// The record's own hash, as its kind defines it (each names it in its own `hash()`), lowercase hex.
    pub hash: String,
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
    if len.is_empty() || len.len() > 6 || !len.bytes().all(|b| b.is_ascii_digit()) || (len.len() > 1 && len.starts_with('0'))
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
    /// Check what a leaf may hold: a subject of printable ASCII, a seq from 1, a SHA-256 in lowercase hex.
    pub fn check(&self) -> Result<(), String> {
        if self.subject.is_empty() || self.subject.len() > MAX_SUBJECT || !self.subject.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("a key log leaf's subject is printable ASCII, 1 to 256 bytes, with no spaces".into());
        }
        if self.seq == 0 {
            return Err("a key log leaf's seq counts from 1".into());
        }
        if self.hash.len() != 64 || !self.hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err("a key log leaf's hash is a SHA-256 in lowercase hex".into());
        }
        Ok(())
    }

    /// The leaf's bytes, as the log stores and hashes them.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.check()?;
        let mut out = String::from(HEADER);
        line(&mut out, "kind", self.kind.name());
        line(&mut out, "subject", &self.subject);
        line(&mut out, "seq", &self.seq.to_string());
        line(&mut out, "hash", &self.hash);
        Ok(out.into_bytes())
    }

    /// A leaf from its bytes: only the exact bytes [`KeyLeaf::encode`] writes, so one leaf has one encoding.
    pub fn decode(bytes: &[u8]) -> Result<KeyLeaf, String> {
        let s = std::str::from_utf8(bytes).map_err(|_| "a key log leaf isn't UTF-8".to_string())?;
        let mut rest = s.strip_prefix(HEADER).ok_or("not a key log leaf (its first line)")?;
        let kind = Kind::parse(take(&mut rest, "kind")?)?;
        let subject = take(&mut rest, "subject")?.to_string();
        let seq = take(&mut rest, "seq")?;
        if seq.is_empty() || seq.len() > 20 || !seq.bytes().all(|b| b.is_ascii_digit()) || seq.starts_with('0') {
            return Err("a key log leaf's seq is a number from 1, written without leading zeros".into());
        }
        let seq: u64 = seq.parse().map_err(|_| "a key log leaf's seq is too large".to_string())?;
        let hash = take(&mut rest, "hash")?.to_string();
        if !rest.is_empty() {
            return Err("a key log leaf with more after its hash line".into());
        }
        let leaf = KeyLeaf { kind, subject, seq, hash };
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

    fn leaf() -> KeyLeaf {
        KeyLeaf { kind: Kind::ChainLink, subject: "fc_k3m9q2xw4hdn7rtp".into(), seq: 4, hash: "ab".repeat(32) }
    }

    #[test]
    fn a_leaf_has_one_encoding_and_reads_back() {
        let l = leaf();
        let bytes = l.encode().unwrap();
        let want = format!(
            "fleetlayer key log leaf v1\nkind 10:chain-link\nsubject 19:fc_k3m9q2xw4hdn7rtp\nseq 1:4\nhash 64:{}\n",
            "ab".repeat(32)
        );
        assert_eq!(String::from_utf8(bytes.clone()).unwrap(), want);
        assert_eq!(KeyLeaf::decode(&bytes).unwrap(), l);
        for kind in [Kind::Policy, Kind::Root] {
            let other = KeyLeaf { kind, ..leaf() };
            assert_eq!(KeyLeaf::decode(&other.encode().unwrap()).unwrap(), other);
            assert_ne!(other.leaf_hash().unwrap(), l.leaf_hash().unwrap(), "the kind is part of the leaf");
        }
    }

    #[test]
    fn only_the_exact_bytes_read_as_a_leaf() {
        let good = String::from_utf8(leaf().encode().unwrap()).unwrap();
        let bad = [
            good.replace("v1", "v2"),
            good.replace("seq 1:4", "seq 2:04"),
            good.replace("seq 1:4", "seq 1:0"),
            good.replace("subject 19:", "subject 019:"),
            good.replace("subject 19:", "subject 18:"),
            good.replace("kind 10:chain-link", "kind 4:link"),
            good.clone() + "extra 1:x\n",
            good.replace(&"ab".repeat(32), &"AB".repeat(32)),
            good.replace("\nhash", "\nseq 1:5\nhash"),
            good.trim_end().to_string(),
        ];
        for b in bad {
            assert!(KeyLeaf::decode(b.as_bytes()).is_err(), "{b:?}");
        }
    }

    #[test]
    fn a_leaf_that_cant_be_written_is_refused() {
        for l in [
            KeyLeaf { seq: 0, ..leaf() },
            KeyLeaf { subject: "".into(), ..leaf() },
            KeyLeaf { subject: "two words".into(), ..leaf() },
            KeyLeaf { subject: "x".repeat(MAX_SUBJECT + 1), ..leaf() },
            KeyLeaf { hash: "ab".into(), ..leaf() },
        ] {
            assert!(l.encode().is_err(), "{l:?}");
        }
    }
}
