//! Searching transcripts on other nodes (`link/transcript_search`, `_search_all`, `_search_serve`).

use serde::{Deserialize, Serialize};

use super::TranscriptReader;

/// `link/transcript_search`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSearch {
    pub node: String,
    #[serde(flatten)]
    pub query: TranscriptQuery,
    /// The calling session's name (its tab), or `-` for a shell.
    pub caller: String,
}

/// `link/transcript_search_all`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSearchAll {
    #[serde(flatten)]
    pub query: TranscriptQuery,
    /// The calling session's name (its tab), `plugin:<name>` for a plugin, or `-` for a shell.
    pub caller: String,
    /// A plugin searching for a signed-in person ([`super::TranscriptRead::for_person`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_person: Option<String>,
}

/// `link/transcript_search_serve`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSearchServe {
    #[serde(flatten)]
    pub query: TranscriptQuery,
    /// `<name>@<node>` of the caller, or `person:<handle>` for a person searching through the control plane.
    pub caller: String,
    /// For a person: who they are ([`TranscriptServe::reader`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader: Option<TranscriptReader>,
    /// A person's search through a delegate token ([`TranscriptServe::delegate`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delegate: bool,
}

/// What to look for: `text`, found whatever its case, in every transcript on the node (subagents' too), newest
/// first. At most `limit` hits (default 50, at most [`TRANSCRIPT_SEARCH_MAX`]), and at most `perSession` in one
/// transcript (default 3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptQuery {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_session: Option<u32>,
    /// A fresh random value for this search ([`super::TranscriptRange::nonce`]): a node that seals its transcripts
    /// seals each hit to the searcher for it, and refuses a search without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

/// The most hits a transcript search returns.
pub const TRANSCRIPT_SEARCH_MAX: u32 = 500;

/// The longest text a transcript search takes, in characters, and the most words: every node does the work.
pub const TRANSCRIPT_QUERY_CHARS: usize = 512;
pub const TRANSCRIPT_QUERY_WORDS: usize = 32;

/// Why a transcript search's text is refused, if it is: under 3 characters, over [`TRANSCRIPT_QUERY_CHARS`], or over
/// [`TRANSCRIPT_QUERY_WORDS`] words. Checked by the control plane and again by each node.
pub fn transcript_query_problem(text: &str) -> Option<String> {
    let t = text.trim();
    let chars = t.chars().count();
    if chars < 3 {
        return Some("search for at least 3 characters".into());
    }
    if chars > TRANSCRIPT_QUERY_CHARS {
        return Some(format!("search for at most {TRANSCRIPT_QUERY_CHARS} characters"));
    }
    let words = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).count();
    if words > TRANSCRIPT_QUERY_WORDS {
        return Some(format!("search for at most {TRANSCRIPT_QUERY_WORDS} words"));
    }
    None
}

/// What a node's transcripts hold of a text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptHits {
    pub node: String,
    pub hits: Vec<TranscriptHit>,
    /// Transcripts looked through.
    pub searched: u64,
    /// The search stopped early (the limit, or its time ran out) with transcripts it didn't look through.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// The node's transcript index is still catching up, so it scanned the transcripts instead (newest first, not
    /// ranked).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexing: bool,
}

/// One line of a transcript that holds the text, with the text around it (secrets delivered to the node redacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptHit {
    pub session_id: String,
    /// A subagent's transcript, under `sessionId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The session's tab, when the node knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// Where the line starts in its transcript (`fleetlayer transcript --offset`).
    pub offset: u64,
    /// The line's `type` and `timestamp`, when it has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub excerpt: String,
    /// How well it matches, in thousandths (higher is better), when the node answered from its index: FTS5's bm25 with
    /// a nudge to the recent. Absent from a scan, which answers newest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<u64>,
    /// From a node that seals its transcripts: the whole hit, sealed to the searcher (kind `transcript.hit`). Outside
    /// it `excerpt` is empty and `kind` and `timestamp` are left out; what the control plane needs to hold hits to the
    /// searcher's `read` (the session, its tab, the offset) and to rank them stays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<serde_json::Value>,
}
