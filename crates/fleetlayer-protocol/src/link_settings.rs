//! People's notification settings and sessions' icons, set by agents (`link/notify`, `link/icon`; sc-10142).

use serde::{Deserialize, Serialize};

/// `link/notify`: read a person's notification settings, or change them. Nothing to change reads them. Answers
/// `{person, session?, settings, setBy?}` (`docs/notifications.md`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotifySettings {
    /// The calling session's name (its tab), `plugin:<name>` for a plugin, or `-` for a shell, on the caller's node.
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    /// The person, by handle. None: the caller's node's owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    /// `<tab or ID>@<node>`, or a tab or ID on the caller's node. None: the person's defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// With `sealed_names`: the session's name sealed to its node, `session` being `@<node>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<serde_json::Value>,
    /// Which events notify: `needs-you`, `question`, `done`, `message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<String>>,
    /// On which devices: `phone`, `web`, `desktop`, `slack`, `email`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<Vec<String>>,
    /// Mute or unmute the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    /// Back to the defaults (a session), or to the built-in ones (the defaults).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}

/// `link/icon`: set a rule giving sessions an icon, clear one, or with neither list them. Answers `{rules}`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Icon {
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_session_id: Option<String>,
    /// `session:<tab or ID>[@<node>]`, `folder:<path>[@<node>]` or `project:<name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// `{icon: <name>}`, `{text: <1 or 2 characters>}`, `{site: <host>}` or `{picture: <https URL>}`, with
    /// `colour: #rrggbb` if wanted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
}
