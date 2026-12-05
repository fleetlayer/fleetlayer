use serde::{Deserialize, Serialize};

use crate::get_code_version;

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClientType {
    Cli,
    Ui,
    #[default]
    Unknown,
}

impl ClientType {
    pub fn as_str(self) -> &'static str {
        match self {
            ClientType::Cli => "cli",
            ClientType::Ui => "ui",
            ClientType::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Config {
    /// Identifies the client in startup logs and `lockbook-<client_name>.log`.
    #[serde(default)]
    pub client_name: String,

    /// Optional build identity of a client compiled separately from Rust.
    #[serde(default)]
    pub build_info: Option<String>,

    #[serde(default = "default_lb_version")]
    pub lb_version: String,

    /// Where should lockbook store data, including logs?
    pub writeable_path: String,

    /// Should lb do background work like keep search indexes up to date?
    pub background_work: bool,

    /// Should we log at all?
    pub logs: bool,

    /// Should logs be printed to stdout?
    pub stdout_logs: bool,

    /// Should logs be colored?
    pub colored_logs: bool,

    #[serde(default)]
    pub client_type: ClientType,

    #[serde(default)]
    pub read_only: bool,

    /// Should listings, recents, pending shares and search include attachments folders and their
    /// contents? The apps leave them out; the CLI and the Files app show them. The recipient of an
    /// individually shared note never sees its attachments folder listed, whatever this is set to.
    #[serde(default)]
    pub list_attachments: bool,

    /// Fleetlayer: should this device keep its encrypted copy of a document once the server has it? A device that
    /// keeps the plain content elsewhere (a synced folder on disk) turns this off: it then keeps encrypted only what it
    /// hasn't pushed yet and the base those edits started from, plus what the last sync brought in, and fetches the
    /// rest from the server when a merge or a read needs it. On by default.
    #[serde(default = "default_true")]
    pub keep_synced_documents: bool,

    /// Seeds the ids and keys of new files and accounts, so a test that takes the same steps
    /// replays them; None draws from the OS. Seeded keys are guessable, so only test builds have
    /// it and no saved config sets one.
    #[cfg(feature = "test-seed")]
    #[serde(skip)]
    pub seed: Option<u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client_name: String::new(),
            build_info: None,
            lb_version: default_lb_version(),
            writeable_path: String::new(),
            background_work: false,
            logs: false,
            stdout_logs: false,
            colored_logs: false,
            client_type: ClientType::Unknown,
            read_only: false,
            list_attachments: false,
            keep_synced_documents: true,
            #[cfg(feature = "test-seed")]
            seed: None,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_lb_version() -> String {
    get_code_version().to_owned()
}

// todo: we added background work as a flag to speed up test execution in debug mode
// turn background work back to true in test_utils to see the slow test
// the slow test primarily does a large amount of allocations due to ownership model
// of treelike. In a universe where these operations could be expressed as iterators
// we would be able to vastly cut down on allocations and eliminate this complexity
//
// another nice aspect of background work is that it is a workaround for CLI's lack
// of graceful shutdown. Ideally, both of these situations will be handled differently.
