//! Fleetlayer: a hasher for maps keyed by random UUIDs, whose bytes are already uniformly distributed. Replaces the one
//! Lockbook took from an older db-rs.

use std::hash::{BuildHasher, Hasher};

/// Hashes a UUID to its first eight bytes. Only for keys that are random v4 UUIDs.
#[derive(Default, Clone, Copy)]
pub struct UuidIdentityHasher(u64);

impl Hasher for UuidIdentityHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        // A UUID hashes as its 16 bytes, after a length prefix on some paths: fold every byte in, so the result
        // doesn't depend on how the bytes arrive.
        for &byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(byte);
        }
    }
}

/// Builds a [UuidIdentityHasher].
#[derive(Default, Clone, Copy, Debug)]
pub struct UuidIdentityHasherBuilder;

impl BuildHasher for UuidIdentityHasherBuilder {
    type Hasher = UuidIdentityHasher;

    fn build_hasher(&self) -> UuidIdentityHasher {
        UuidIdentityHasher::default()
    }
}
