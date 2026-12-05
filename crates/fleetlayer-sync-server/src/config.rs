//! The server's settings.

use std::time::Duration;

use fleetlayer_sync::model::meta::Meta;
use fleetlayer_sync::model::signed_meta::SignedMeta;

/// Every setting the server reads.
#[derive(Clone, Debug)]
pub struct Config {
    pub features: FeatureFlags,
    /// The most each account (with its sub-accounts) may store, in bytes, counting a fee per file.
    pub data_cap: u64,
    /// How long a version of a document is kept after a newer one (or the document's deletion) replaces it.
    pub retention: Duration,
}

/// Thirty days.
pub const DEFAULT_RETENTION: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Clone, Debug)]
pub struct FeatureFlags {
    /// Whether the server accepts new accounts.
    pub new_accounts: bool,
    /// Whether the server writes metadata in its second version, with attachments folders.
    pub meta_v2: bool,
}

impl FeatureFlags {
    /// Whether `file` is more recent than the newest metadata version this server accepts.
    pub fn refuses(&self, file: &SignedMeta) -> bool {
        match file.timestamped_value.value {
            Meta::V1 { .. } => false,
            Meta::V2 { .. } => !self.meta_v2,
        }
    }
}
