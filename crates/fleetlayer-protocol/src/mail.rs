//! The emails a plugin with the `mailer` role sends for the control plane (`_fleetlayer.dev/mail/send`): what's in
//! one, and the answer. Re-exported from [`crate::ext`].

use serde::{Deserialize, Serialize};

/// `_fleetlayer.dev/mail/send`: one email to one person, as the control plane allowed it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailSend {
    /// The idempotency key, from the control plane: the same key sent twice queues one email.
    pub key: String,
    /// What it is (`page`), for the provider's tag and the plugin's log.
    pub kind: String,
    /// `person:<handle>`, for the log and rate limits.
    pub person: String,
    /// Their verified address, from the control plane.
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: String,
    /// Images the HTML shows as `cid:<cid>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline: Vec<MailInline>,
}

/// An image inside an email, shown by its content ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailInline {
    pub cid: String,
    /// `image/jpeg`, `image/png` or `image/gif`.
    pub content_type: String,
    /// Its file name.
    pub name: String,
    /// The bytes, in standard base64.
    pub data: String,
}

/// The mailer's answer: queued (or already queued under that key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailQueued {
    pub queued: bool,
}
