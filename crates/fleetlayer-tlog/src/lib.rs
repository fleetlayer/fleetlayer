//! An append-only Merkle log and its proofs, with no I/O: Fleetlayer's audit log and key transparency log use it.
//!
//! - [`tree`]: RFC 6962 / RFC 9162 hashing, how a log stores its hashes, inclusion and consistency proofs.
//! - [`tiles`]: the C2SP tlog-tiles layout, for publishing a log as immutable files.
//! - [`note`]: C2SP signed notes and checkpoints, which witnesses cosign.
//! - [`entry`]: an audit entry's bytes, carrying the actor's own signed statement, and the receipt that proves an
//!   entry is in the log.
//! - [`key_leaf`]: a leaf of the key transparency log, naming a device chain link, a policy version or a root version.

pub mod cosign;
pub mod entry;
pub mod key_leaf;
pub mod note;
pub mod tiles;
pub mod tree;
pub mod witnesses;

pub use cosign::{Cosigner, CosignerKey};
pub use entry::{Actor, AuditEntry, Receipt};
pub use key_leaf::{KeyLeaf, Opaque};
pub use note::{Checkpoint, Note, NoteSigner, NoteVerifier};
pub use tree::{Frontier, Hash, MemoryTree};
