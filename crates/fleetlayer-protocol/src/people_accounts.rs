//! Two plugin roles and their requests: `people` (calls from signed-in people, `_fleetlayer.dev/person/call`) and
//! `accounts` (which account a session runs on, `_fleetlayer.dev/harness/account`). Re-exported from [`crate::ext`].

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PeopleRole {
    /// The methods a person may call (`release`, `show`).
    pub methods: Vec<String>,
}

/// `_fleetlayer.dev/person/call`: a person's call to a plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonCall {
    /// `person:<handle>`, as the control plane named them.
    pub person: String,
    pub method: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountsRole {
    /// The harnesses whose accounts it chooses (`claude`).
    pub harnesses: Vec<String>,
}

/// `_fleetlayer.dev/harness/account`: which account a session should run on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountPick {
    pub harness: String,
    /// The session being resumed or moved, when it has an ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The session showed its usage-limit menu: its account is full, whatever the readings say yet. The plugin counts
    /// that account spent and never answers with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub limited: bool,
    /// With `limited`: when the menu was first shown, when the node knows (not for a menu already up when the node
    /// started). A menu from before the account's limit reset is stale: the plugin doesn't count the account spent,
    /// and answers with it (`same`) while it has room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_shown_at: Option<jiff::Timestamp>,
    /// With `limited`: when the menu says its limit resets (`resets Dec 19, 3am`), read off the screen. A time that has
    /// passed makes the menu stale. A time none of the session's account's windows reset at means the menu is another
    /// account's: the plugin doesn't count the session's account spent, and moves the session to the account with the
    /// most room (never `same`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_resets_at: Option<jiff::Timestamp>,
}

/// `_fleetlayer.dev/harness/account`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountPicked {
    /// Variables for the agent's process that put it on the chosen account. Empty: nothing to choose (no account has
    /// room, or none is known), and the agent starts as it would have.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// The chosen account, as people read it (`account 4 (a@b.c, week 21%)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The account the session runs on now, when the plugin knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The chosen account is the one the session already runs on: nothing to move.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same: bool,
    /// Why there's no choice, when `env` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}
