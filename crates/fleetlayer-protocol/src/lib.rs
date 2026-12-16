//! Fleetlayer's wire types. `docs/protocol.md` is the specification; these types follow it.
//!
//! - [`rpc`]: JSON-RPC 2.0 messages, one per line.
//! - [`contract`]: contracts and their versions, and the handshake that settles on one (docs/compatibility.md).
//! - [`acp`]: the part of the Agent Client Protocol (v1) Fleetlayer uses.
//! - [`ext`]: Fleetlayer's extensions: method names, `_meta` keys and their payloads.
//! - [`link`]: the node's link to the control plane.
//! - [`forms`]: questions a plugin puts to a person on a session, and their answers.
//! - [`summary`]: session summaries.
//! - [`local`]: where a machine's own pieces find each other.
//! - [`mcp`]: Fleetlayer's own MCP tools, shared by every Fleetlayer MCP server.
//! - [`names`]: matching typed names, for suggestions.

pub mod acp;
pub mod build;
pub mod contract;
pub mod copy;
pub mod ext;
pub mod forms;
pub mod inbox;
pub mod link;
pub mod local;
pub mod mail;
pub mod mcp;
pub mod messages_key;
pub mod names;
pub mod people_accounts;
pub mod plain;
pub mod room;
pub mod rpc;
pub mod scratch;
pub mod seal_key;
pub mod sealed_say;
pub mod secret_put;
pub mod session_action;
pub mod session_list;
pub mod session_rules;
pub mod summary;
pub mod yaml_text;

/// The version of Fleetlayer's extensions this crate speaks (`protocol` in `fleetlayer.dev/node` and
/// `fleetlayer.dev/plugin`).
pub const PROTOCOL: u32 = 1;

/// The ACP major version Fleetlayer targets.
pub const ACP_PROTOCOL: u16 = 1;
