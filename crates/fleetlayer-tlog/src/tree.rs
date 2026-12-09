//! The Merkle tree: RFC 6962 / RFC 9162 hashing, the order hashes are stored in, and inclusion and consistency proofs.
//!
//! A log stores every leaf hash and every hash of a complete subtree, in the order they become known: appending leaf
//! `n` stores its hash, then the hash of each subtree it completes. So a hash, once stored, never changes, and the
//! hashes a proof needs are O(log n) lookups.
//!
//! The algorithms read stored hashes through a closure. Which hashes they read never depends on the hashes' values,
//! so [`needed`] runs one with a recording closure to list the indexes first, and a caller backed by a database fetches
//! those in one query before running it for real.

use sha2::{Digest, Sha256};

/// A SHA-256 hash.
pub type Hash = [u8; 32];

/// What went wrong reading stored hashes, or checking a proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A stored hash the algorithm needed wasn't given.
    Missing(u64),
    /// The arguments don't make sense (a leaf past the tree's end, a newer size smaller than the older).
    Bad(String),
    /// The proof doesn't prove what it claims.
    Proof(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Missing(i) => write!(f, "stored hash {i} isn't available"),
            Error::Bad(s) => write!(f, "{s}"),
            Error::Proof(s) => write!(f, "the proof doesn't hold: {s}"),
        }
    }
}

impl std::error::Error for Error {}

/// The hash of an empty tree: SHA-256 of nothing.
pub fn empty_root() -> Hash {
    Sha256::digest([]).into()
}

/// A leaf's hash: SHA-256(0x00 || data).
pub fn leaf_hash(data: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update([0u8]);
    h.update(data);
    h.finalize().into()
}

/// An interior node's hash: SHA-256(0x01 || left || right).
pub fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut h = Sha256::new();
    h.update([1u8]);
    h.update(left);
    h.update(right);
    h.finalize().into()
}

/// Where leaf `n`'s hash is stored: each earlier leaf `i` stored its own hash and one per trailing 1 bit of `i`.
fn leaf_index(n: u64) -> u64 {
    2 * n - u64::from(n.count_ones())
}

/// Where the hash of the complete subtree at `level` (0 is the leaves), `index` from the left, is stored: just after
/// the last leaf it covers, `level` places along.
pub fn stored_index(level: u32, index: u64) -> u64 {
    leaf_index(((index + 1) << level) - 1) + u64::from(level)
}

/// How many hashes a tree of `size` leaves has stored.
pub fn stored_count(size: u64) -> u64 {
    leaf_index(size)
}

/// The hashes to store when leaf number `n` (counting from 0) is appended with hash `leaf`: its own, then each
/// subtree it completes. `get` reads hashes stored before.
pub fn append_hashes(n: u64, leaf: Hash, mut get: impl FnMut(u64) -> Option<Hash>) -> Result<Vec<Hash>, Error> {
    let mut out = vec![leaf];
    let (mut m, mut level, mut cur) = (n, 0u32, leaf);
    while m & 1 == 1 {
        let i = stored_index(level, m - 1);
        let left = get(i).ok_or(Error::Missing(i))?;
        cur = node_hash(&left, &cur);
        out.push(cur);
        m >>= 1;
        level += 1;
    }
    Ok(out)
}

/// The largest power of two smaller than `n` (n ≥ 2).
fn split(n: u64) -> u64 {
    1 << (63 - (n - 1).leading_zeros())
}

/// The hash of leaves `lo..hi` (a subtree the RFC's recursion reaches: `lo` a multiple of the largest power of two
/// that fits). A complete aligned subtree is one lookup.
fn range_hash(lo: u64, hi: u64, get: &mut impl FnMut(u64) -> Option<Hash>) -> Result<Hash, Error> {
    let n = hi - lo;
    if n.is_power_of_two() && lo.is_multiple_of(n) {
        let level = n.trailing_zeros();
        let i = stored_index(level, lo >> level);
        return get(i).ok_or(Error::Missing(i));
    }
    let k = split(n);
    let l = range_hash(lo, lo + k, get)?;
    let r = range_hash(lo + k, hi, get)?;
    Ok(node_hash(&l, &r))
}

/// The root hash of the tree's first `size` leaves.
pub fn tree_hash(size: u64, mut get: impl FnMut(u64) -> Option<Hash>) -> Result<Hash, Error> {
    if size == 0 {
        return Ok(empty_root());
    }
    range_hash(0, size, &mut get)
}

/// The proof that leaf `index` is in the tree of `size` leaves (RFC 9162 §2.1.3.1), from the leaf up.
pub fn inclusion_proof(index: u64, size: u64, mut get: impl FnMut(u64) -> Option<Hash>) -> Result<Vec<Hash>, Error> {
    if index >= size {
        return Err(Error::Bad(format!("leaf {index} isn't in a tree of {size}")));
    }
    let mut out = vec![];
    path(index, 0, size, &mut get, &mut out)?;
    Ok(out)
}

fn path(m: u64, lo: u64, hi: u64, get: &mut impl FnMut(u64) -> Option<Hash>, out: &mut Vec<Hash>) -> Result<(), Error> {
    let n = hi - lo;
    if n == 1 {
        return Ok(());
    }
    let k = split(n);
    if m < k {
        path(m, lo, lo + k, get, out)?;
        out.push(range_hash(lo + k, hi, get)?);
    } else {
        path(m - k, lo + k, hi, get, out)?;
        out.push(range_hash(lo, lo + k, get)?);
    }
    Ok(())
}

/// The proof that the tree of `old` leaves is a prefix of the tree of `new` (RFC 9162 §2.1.4.1).
pub fn consistency_proof(old: u64, new: u64, mut get: impl FnMut(u64) -> Option<Hash>) -> Result<Vec<Hash>, Error> {
    if old > new {
        return Err(Error::Bad(format!("a tree of {old} can't be a prefix of one of {new}")));
    }
    let mut out = vec![];
    if old == 0 || old == new {
        return Ok(out);
    }
    subproof(old, 0, new, true, &mut get, &mut out)?;
    Ok(out)
}

fn subproof(
    m: u64,
    lo: u64,
    hi: u64,
    whole: bool,
    get: &mut impl FnMut(u64) -> Option<Hash>,
    out: &mut Vec<Hash>,
) -> Result<(), Error> {
    let n = hi - lo;
    if m == n {
        if !whole {
            out.push(range_hash(lo, hi, get)?);
        }
        return Ok(());
    }
    let k = split(n);
    if m <= k {
        subproof(m, lo, lo + k, whole, get, out)?;
        out.push(range_hash(lo + k, hi, get)?);
    } else {
        subproof(m - k, lo + k, hi, false, get, out)?;
        out.push(range_hash(lo, lo + k, get)?);
    }
    Ok(())
}

/// The stored indexes `run` reads, in the order it first reads them: run it once with this, fetch them, run it again.
pub fn needed<T>(run: impl FnOnce(&mut dyn FnMut(u64) -> Option<Hash>) -> Result<T, Error>) -> Vec<u64> {
    let mut seen = vec![];
    let mut record = |i: u64| {
        if !seen.contains(&i) {
            seen.push(i);
        }
        Some([0u8; 32])
    };
    let _ = run(&mut record);
    seen
}

/// Check that `leaf` is leaf `index` of the tree of `size` leaves whose root is `root` (RFC 9162 §2.1.3.2).
pub fn verify_inclusion(index: u64, size: u64, leaf: &Hash, proof: &[Hash], root: &Hash) -> Result<(), Error> {
    if index >= size {
        return Err(Error::Proof(format!("leaf {index} isn't in a tree of {size}")));
    }
    let (mut f, mut s, mut r) = (index, size - 1, *leaf);
    for p in proof {
        if s == 0 {
            return Err(Error::Proof("it's longer than the tree is deep".into()));
        }
        if f & 1 == 1 || f == s {
            r = node_hash(p, &r);
            if f & 1 == 0 {
                while f & 1 == 0 && f != 0 {
                    f >>= 1;
                    s >>= 1;
                }
            }
        } else {
            r = node_hash(&r, p);
        }
        f >>= 1;
        s >>= 1;
    }
    if s != 0 {
        return Err(Error::Proof("it's shorter than the tree is deep".into()));
    }
    if &r != root {
        return Err(Error::Proof("it leads to a different root".into()));
    }
    Ok(())
}

/// Check that the tree of `old` leaves with root `old_root` is a prefix of the tree of `new` leaves with root
/// `new_root` (RFC 9162 §2.1.4.2).
pub fn verify_consistency(old: u64, new: u64, old_root: &Hash, new_root: &Hash, proof: &[Hash]) -> Result<(), Error> {
    if old > new {
        return Err(Error::Proof(format!("a tree of {new} can't follow one of {old}")));
    }
    if old == new {
        if !proof.is_empty() {
            return Err(Error::Proof("two trees of one size need no proof".into()));
        }
        return if old_root == new_root { Ok(()) } else { Err(Error::Proof("one size, two roots".into())) };
    }
    if old == 0 {
        // Every tree extends the empty one.
        return if proof.is_empty() { Ok(()) } else { Err(Error::Proof("the empty tree needs no proof".into())) };
    }
    if proof.is_empty() {
        return Err(Error::Proof("it's empty".into()));
    }
    let mut path: Vec<Hash> = Vec::with_capacity(proof.len() + 1);
    if old.is_power_of_two() {
        path.push(*old_root);
    }
    path.extend_from_slice(proof);
    let (mut f, mut s) = (old - 1, new - 1);
    while f & 1 == 1 {
        f >>= 1;
        s >>= 1;
    }
    let (mut fr, mut sr) = (path[0], path[0]);
    for c in &path[1..] {
        if s == 0 {
            return Err(Error::Proof("it's longer than the tree is deep".into()));
        }
        if f & 1 == 1 || f == s {
            fr = node_hash(c, &fr);
            sr = node_hash(c, &sr);
            if f & 1 == 0 {
                while f & 1 == 0 && f != 0 {
                    f >>= 1;
                    s >>= 1;
                }
            }
        } else {
            sr = node_hash(&sr, c);
        }
        f >>= 1;
        s >>= 1;
    }
    if s != 0 {
        return Err(Error::Proof("it's shorter than the tree is deep".into()));
    }
    if &fr != old_root {
        return Err(Error::Proof("it doesn't lead to the older root".into()));
    }
    if &sr != new_root {
        return Err(Error::Proof("it doesn't lead to the newer root".into()));
    }
    Ok(())
}

/// The right edge of a tree: only the hashes still needed to append more leaves and compute the root, so a whole log
/// can be rebuilt (to check it, or to catch up its stored hashes) in O(log n) memory.
#[derive(Debug, Default, Clone)]
pub struct Frontier {
    size: u64,
    pending: std::collections::HashMap<u64, Hash>,
}

impl Frontier {
    pub fn new() -> Frontier {
        Frontier::default()
    }

    /// The frontier of a stored tree of `size` leaves, from the hashes [`tree_hash`] reads for it.
    pub fn resume(size: u64, mut get: impl FnMut(u64) -> Option<Hash>) -> Result<Frontier, Error> {
        let mut pending = std::collections::HashMap::new();
        for i in needed(|g| tree_hash(size, g)) {
            pending.insert(i, get(i).ok_or(Error::Missing(i))?);
        }
        if size == 0 {
            pending.clear();
        }
        Ok(Frontier { size, pending })
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// The hashes it holds, by stored index: what [`Frontier::resume`] needs to rebuild it (`get` from these).
    pub fn edge(&self) -> Vec<(u64, Hash)> {
        let mut out: Vec<(u64, Hash)> = self.pending.iter().map(|(i, h)| (*i, *h)).collect();
        out.sort_by_key(|(i, _)| *i);
        out
    }

    /// Append a leaf hash; returns the hashes to store for it, as [`append_hashes`] does.
    pub fn push(&mut self, leaf: Hash) -> Vec<Hash> {
        let n = self.size;
        let new = append_hashes(n, leaf, |i| self.pending.remove(&i)).expect("a frontier holds every left sibling");
        self.pending.insert(stored_count(n) + new.len() as u64 - 1, *new.last().expect("at least the leaf"));
        self.size += 1;
        new
    }

    pub fn root(&self) -> Hash {
        tree_hash(self.size, |i| self.pending.get(&i).copied()).expect("a frontier holds the root's subtrees")
    }
}

/// An in-memory store of a tree's hashes, for tests and small logs.
#[derive(Debug, Default, Clone)]
pub struct MemoryTree {
    hashes: Vec<Hash>,
    size: u64,
}

impl MemoryTree {
    pub fn new() -> MemoryTree {
        MemoryTree::default()
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Append a leaf's data; returns its index.
    pub fn push(&mut self, data: &[u8]) -> u64 {
        let n = self.size;
        let new = append_hashes(n, leaf_hash(data), |i| self.hashes.get(i as usize).copied())
            .expect("an in-memory tree has every hash it stored");
        self.hashes.extend(new);
        self.size += 1;
        n
    }

    pub fn get(&self, i: u64) -> Option<Hash> {
        self.hashes.get(i as usize).copied()
    }

    pub fn root(&self, size: u64) -> Result<Hash, Error> {
        tree_hash(size, |i| self.get(i))
    }

    pub fn inclusion(&self, index: u64, size: u64) -> Result<Vec<Hash>, Error> {
        inclusion_proof(index, size, |i| self.get(i))
    }

    pub fn consistency(&self, old: u64, new: u64) -> Result<Vec<Hash>, Error> {
        consistency_proof(old, new, |i| self.get(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(h: &Hash) -> String {
        h.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The RFC 6962 reference: MTH computed straight from the definition.
    fn reference_root(leaves: &[Vec<u8>]) -> Hash {
        match leaves.len() {
            0 => empty_root(),
            1 => leaf_hash(&leaves[0]),
            n => {
                let k = split(n as u64) as usize;
                node_hash(&reference_root(&leaves[..k]), &reference_root(&leaves[k..]))
            }
        }
    }

    /// The eight leaves of the RFC 6962 test vectors used by Certificate Transparency's implementations.
    fn ct_leaves() -> Vec<Vec<u8>> {
        vec![
            vec![],
            vec![0x00],
            vec![0x10],
            vec![0x20, 0x21],
            vec![0x30, 0x31],
            vec![0x40, 0x41, 0x42, 0x43],
            vec![0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57],
            (0x60..=0x6f).collect(),
        ]
    }

    #[test]
    fn roots_match_the_rfc_6962_vectors() {
        let want = [
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            "fac54203e7cc696cf0dfcb42c92a1d9dbaf70ad9e621f4bd8d98662f00e3c125",
            "aeb6bcfe274b70a14fb067a5e5578264db0fa9b51af5e0ba159158f329e06e77",
            "d37ee418976dd95753c1c73862b9398fa2a2cf9b4ff0fdfe8b30cd95209614b7",
            "4e3bbb1f7b478dcfe71fb631631519a3bca12c9aefca1612bfce4c13a86264d4",
            "76e67dadbcdf1e10e1b74ddc608abd2f98dfb16fbce75277b5232a127f2087ef",
            "ddb89be403809e325750d3d263cd78929c2942b7942a34b77e122c9594a74c8c",
            "5dc9da79a70659a9ad559cb701ded9a2ab9d823aad2f4960cfe370eff4604328",
        ];
        let mut t = MemoryTree::new();
        assert_eq!(hex(&t.root(0).unwrap()), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        for (i, leaf) in ct_leaves().iter().enumerate() {
            t.push(leaf);
            assert_eq!(hex(&t.root(i as u64 + 1).unwrap()), want[i], "root of {}", i + 1);
        }
    }

    #[test]
    fn every_proof_verifies_and_matches_the_reference_for_trees_up_to_70() {
        let leaves: Vec<Vec<u8>> = (0..70u32).map(|i| i.to_be_bytes().to_vec()).collect();
        let mut t = MemoryTree::new();
        for l in &leaves {
            t.push(l);
        }
        assert_eq!(stored_count(70) as usize, t.hashes.len());
        for size in 1..=70u64 {
            let root = t.root(size).unwrap();
            assert_eq!(root, reference_root(&leaves[..size as usize]), "root of {size}");
            for index in 0..size {
                let p = t.inclusion(index, size).unwrap();
                let leaf = leaf_hash(&leaves[index as usize]);
                verify_inclusion(index, size, &leaf, &p, &root).unwrap();
                // A wrong leaf or index is refused. (The size isn't bound by the proof alone when another size has a
                // path of the same shape: the signed checkpoint binds size and root together.)
                assert!(verify_inclusion(index, size, &leaf_hash(b"other"), &p, &root).is_err());
                if size > 1 {
                    assert!(verify_inclusion((index + 1) % size, size, &leaf, &p, &root).is_err());
                }
            }
            for old in 0..=size {
                let p = t.consistency(old, size).unwrap();
                let old_root = t.root(old).unwrap();
                verify_consistency(old, size, &old_root, &root, &p).unwrap();
                if old > 0 && old < size {
                    assert!(verify_consistency(old, size, &leaf_hash(b"x"), &root, &p).is_err(), "{old}→{size}");
                    assert!(verify_consistency(old, size, &old_root, &leaf_hash(b"x"), &p).is_err());
                    let mut cut = p.clone();
                    cut.pop();
                    assert!(verify_consistency(old, size, &old_root, &root, &cut).is_err());
                }
            }
        }
    }

    #[test]
    fn a_frontier_builds_the_same_tree_in_little_memory() {
        let mut t = MemoryTree::new();
        let mut f = Frontier::new();
        assert_eq!(f.root(), empty_root());
        for i in 0..300u32 {
            let d = i.to_be_bytes();
            let before = t.hashes.len();
            t.push(&d);
            assert_eq!(f.push(leaf_hash(&d)), t.hashes[before..].to_vec(), "leaf {i}");
            assert_eq!(f.root(), t.root(i as u64 + 1).unwrap());
            assert!(f.pending.len() <= 9);
            if i % 37 == 0 {
                let r = Frontier::resume(i as u64 + 1, |x| t.get(x)).unwrap();
                assert_eq!(r.root(), f.root());
                assert_eq!(r.pending, f.pending);
            }
        }
    }

    #[test]
    fn a_rewritten_history_fails_consistency() {
        let mut a = MemoryTree::new();
        let mut b = MemoryTree::new();
        for i in 0..10u8 {
            a.push(&[i]);
            b.push(&[if i == 3 { 99 } else { i }]);
        }
        let p = b.consistency(5, 10).unwrap();
        assert!(verify_consistency(5, 10, &a.root(5).unwrap(), &b.root(10).unwrap(), &p).is_err());
    }

    #[test]
    fn needed_lists_what_a_proof_reads() {
        let mut t = MemoryTree::new();
        for i in 0..1000u32 {
            t.push(&i.to_be_bytes());
        }
        let want = needed(|get| inclusion_proof(417, 1000, get));
        assert!(want.len() <= 20, "{} reads", want.len());
        let fetched: std::collections::HashMap<u64, Hash> = want.iter().map(|&i| (i, t.get(i).unwrap())).collect();
        let p = inclusion_proof(417, 1000, |i| fetched.get(&i).copied()).unwrap();
        assert_eq!(p, t.inclusion(417, 1000).unwrap());
        assert_eq!(inclusion_proof(417, 1000, |_| None), Err(Error::Missing(want[0])));
    }
}
