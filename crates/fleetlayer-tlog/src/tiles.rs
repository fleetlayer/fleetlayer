//! The C2SP tlog-tiles layout: a log published as immutable files that anyone (a witness, an auditor, a node checking
//! its receipts) can fetch and check without the log's server.
//!
//! - `checkpoint`: the latest signed checkpoint.
//! - `tile/<L>/<N>`: 256 hashes of tree level 8·L, from index 256·N; `tile/<L>/<N>.p/<W>` while only W are known.
//! - `tile/entries/<N>`: the entries themselves, each a big-endian 16-bit length then its bytes.
//!
//! A full tile never changes, so it can go to write-once storage (S3 or B2 Object Lock in compliance mode).

use crate::tree::{Hash, stored_index};

/// Hashes per tile, and entries per bundle.
pub const WIDTH: u64 = 256;
/// Tree levels per tile.
pub const HEIGHT: u32 = 8;
/// The most an entry can hold: its length is written in 16 bits.
pub const MAX_ENTRY: usize = u16::MAX as usize;

/// A tile: level `level` (of tiles, so tree level 8·level), index `index`, holding `width` hashes (256 when full).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub level: u32,
    pub index: u64,
    pub width: u64,
}

/// N as the spec writes it: groups of three digits, every group but the last prefixed with `x`.
fn encode_index(mut n: u64) -> String {
    let mut groups = vec![format!("{:03}", n % 1000)];
    n /= 1000;
    while n > 0 {
        groups.push(format!("x{:03}", n % 1000));
        n /= 1000;
    }
    groups.reverse();
    groups.join("/")
}

fn with_width(base: String, width: u64) -> String {
    if width == WIDTH { base } else { format!("{base}.p/{width}") }
}

impl Tile {
    /// The tile's path under the log's prefix.
    pub fn path(&self) -> String {
        with_width(format!("tile/{}/{}", self.level, encode_index(self.index)), self.width)
    }

    /// The path of the entry bundle beside a level-0 tile.
    pub fn entries_path(&self) -> String {
        with_width(format!("tile/entries/{}", encode_index(self.index)), self.width)
    }

    pub fn full(&self) -> bool {
        self.width == WIDTH
    }

    /// The stored indexes of the hashes it holds, left to right.
    pub fn hash_indexes(&self) -> Vec<u64> {
        let level = self.level * HEIGHT;
        (0..self.width).map(|i| stored_index(level, self.index * WIDTH + i)).collect()
    }

    /// The tile's bytes: its hashes, one after another.
    pub fn data(&self, mut get: impl FnMut(u64) -> Option<Hash>) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(self.width as usize * 32);
        for i in self.hash_indexes() {
            out.extend_from_slice(&get(i)?);
        }
        Some(out)
    }

    /// The leaves an entry bundle beside this level-0 tile holds.
    pub fn leaves(&self) -> std::ops::Range<u64> {
        self.index * WIDTH..self.index * WIDTH + self.width
    }
}

/// Every tile a tree of `size` leaves has: the full ones and the rightmost partial one of each level.
pub fn tiles(size: u64) -> Vec<Tile> {
    let mut out = vec![];
    let mut level = 0u32;
    while level * HEIGHT < 64 && size >> (level * HEIGHT) > 0 {
        let n = size >> (level * HEIGHT);
        for index in 0..n / WIDTH {
            out.push(Tile { level, index, width: WIDTH });
        }
        if !n.is_multiple_of(WIDTH) {
            out.push(Tile { level, index: n / WIDTH, width: n % WIDTH });
        }
        level += 1;
    }
    out
}

/// The tiles that are new or have grown from a tree of `old` leaves to one of `new`: what to upload after it grew.
pub fn changed_tiles(old: u64, new: u64) -> Vec<Tile> {
    let before = tiles(old);
    tiles(new).into_iter().filter(|t| !before.contains(t)).collect()
}

/// An entry bundle's bytes.
pub fn entry_bundle<'a>(entries: impl IntoIterator<Item = &'a [u8]>) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    for e in entries {
        if e.len() > MAX_ENTRY {
            return Err(format!("an entry of {} bytes is over the {MAX_ENTRY} a bundle can hold", e.len()));
        }
        out.extend_from_slice(&(e.len() as u16).to_be_bytes());
        out.extend_from_slice(e);
    }
    Ok(out)
}

/// The entries in a bundle's bytes.
pub fn read_bundle(mut b: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut out = vec![];
    while !b.is_empty() {
        if b.len() < 2 {
            return Err("a bundle ends in the middle of a length".into());
        }
        let n = u16::from_be_bytes([b[0], b[1]]) as usize;
        if b.len() < 2 + n {
            return Err("a bundle ends in the middle of an entry".into());
        }
        out.push(b[2..2 + n].to_vec());
        b = &b[2 + n..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{MemoryTree, node_hash};

    #[test]
    fn paths_follow_the_spec() {
        assert_eq!(Tile { level: 0, index: 0, width: 256 }.path(), "tile/0/000");
        assert_eq!(Tile { level: 1, index: 1234067, width: 256 }.path(), "tile/1/x001/x234/067");
        assert_eq!(Tile { level: 0, index: 5, width: 17 }.path(), "tile/0/005.p/17");
        assert_eq!(Tile { level: 0, index: 1000, width: 3 }.entries_path(), "tile/entries/x001/000.p/3");
    }

    #[test]
    fn tiles_of_a_tree() {
        assert!(tiles(0).is_empty());
        assert_eq!(tiles(5), vec![Tile { level: 0, index: 0, width: 5 }]);
        let t = tiles(256 * 3 + 10);
        assert_eq!(
            t,
            vec![
                Tile { level: 0, index: 0, width: 256 },
                Tile { level: 0, index: 1, width: 256 },
                Tile { level: 0, index: 2, width: 256 },
                Tile { level: 0, index: 3, width: 10 },
                Tile { level: 1, index: 0, width: 3 },
            ]
        );
        assert_eq!(changed_tiles(256 * 3 + 10, 256 * 3 + 12), vec![Tile { level: 0, index: 3, width: 12 }]);
    }

    #[test]
    fn a_level_one_tile_holds_the_roots_of_level_zero_tiles() {
        let mut t = MemoryTree::new();
        for i in 0..600u32 {
            t.push(&i.to_be_bytes());
        }
        let top = Tile { level: 1, index: 0, width: 2 };
        let data = top.data(|i| t.get(i)).unwrap();
        // The first level-1 hash is the root of the first 256 leaves, rebuilt here from level 0's tile.
        let leaves = Tile { level: 0, index: 0, width: 256 }.data(|i| t.get(i)).unwrap();
        let mut row: Vec<Hash> = leaves.chunks(32).map(|c| c.try_into().unwrap()).collect();
        while row.len() > 1 {
            row = row.chunks(2).map(|p| node_hash(&p[0], &p[1])).collect();
        }
        assert_eq!(&data[..32], &row[0]);
        assert_eq!(&data[..32], &t.root(256).unwrap());
    }

    #[test]
    fn bundles_round_trip() {
        let e: Vec<&[u8]> = vec![b"one", b"", b"three"];
        let b = entry_bundle(e.clone()).unwrap();
        assert_eq!(read_bundle(&b).unwrap(), e.iter().map(|x| x.to_vec()).collect::<Vec<_>>());
        assert!(read_bundle(&b[..b.len() - 1]).is_err());
        assert!(entry_bundle([vec![0u8; MAX_ENTRY + 1].as_slice()]).is_err());
    }
}
