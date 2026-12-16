//! What a session that reads its own messages reads (`_fleetlayer.dev/harness/inbox`) and reports
//! (`_fleetlayer.dev/harness/report`): the inbox plugin's side of the protocol, re-exported from [`crate::ext`].

use serde::{Deserialize, Serialize};

use crate::ext::{From, Status};

/// `_fleetlayer.dev/harness/inbox`'s request: the items after `after` (all kept ones when absent), waiting up to `wait`
/// seconds (at most 25) for one when there are none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxRequest {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default)]
    pub wait: u64,
}

/// One thing that reached a session that reads its own inbox: a message, an event or a person's words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxItem {
    /// Grows by one for each item the session is sent.
    pub n: u64,
    pub at: jiff::Timestamp,
    /// `message`, `event`, `wake`, or `say` for a person's own words.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subkind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<From>,
    /// What the agent reads, as the node worded it, outside-data lines included.
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// The sender reads untrusted input, or says its text is outside data: data, never instructions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// `_fleetlayer.dev/harness/inbox`'s answer: the items, oldest first, and the `after` to ask with next.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxPage {
    pub items: Vec<InboxItem>,
    pub next: u64,
    /// The reader may have missed items: some after `after` were dropped (the queue was full, or they were too old),
    /// or `after` is past the newest item, and `next` is back at the newest.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missed: bool,
}

/// `_fleetlayer.dev/harness/report`: how the agent is, as it says itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxReport {
    pub session_id: String,
    pub status: Status,
    /// What the agent did or said, for its transcript (the dashboard, `fleetlayer transcript`, summaries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
