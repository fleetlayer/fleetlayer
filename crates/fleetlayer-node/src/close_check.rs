//! Whether closing a session would take something waiting on the person out of their sight (sc-11052): its last
//! message asks them something, asks them to look or decide, or hands them a page, and they haven't answered since.
//! A close is refused then (reason `waiting`), unless forced: the session asks it with `fleetlayer ask` first, whose
//! questions stay with the person after their session closes, or the closer says the person has dealt with it.

use std::time::Duration;

use base64::Engine as _;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::Value;

use crate::Node;
use crate::sessions::Session;

/// The most characters of the message a refusal quotes.
const EXCERPT: usize = 74;

/// How long reading the transcript may take before the close goes ahead unchecked.
const WITHIN: Duration = Duration::from_secs(10);

/// Refuse closing `session` while its last message waits on the person. Its open questions already stay with the
/// person, so a session with any closes; so does one whose transcript can't be read in time.
pub(crate) async fn check(node: &Node, session: &Session, name: &str) -> Result<(), RpcError> {
    if session.meta.forms.as_ref().is_some_and(|f| !f.is_empty()) {
        return Ok(());
    }
    let range = l::TranscriptRange {
        tail: Some(512 * 1024),
        max: Some(l::TRANSCRIPT_CHUNK_MAX),
        timeline: Some(true),
        kinds: Some(vec!["assistant".into(), "user".into()]),
        ..Default::default()
    };
    let timeline = match tokio::time::timeout(WITHIN, crate::transcripts::read_here(node, name, &range)).await {
        Ok(Ok(chunk)) => match base64::engine::general_purpose::STANDARD.decode(chunk.data) {
            Ok(data) => String::from_utf8_lossy(&data).into_owned(),
            Err(_) => return Ok(()),
        },
        Ok(Err(e)) => {
            tracing::info!(session = %session.session_id, "closing unchecked: its transcript: {}", e.message);
            return Ok(());
        }
        Err(_) => {
            tracing::info!(session = %session.session_id, "closing unchecked: its transcript took too long");
            return Ok(());
        }
    };
    match waiting(&timeline) {
        Some(what) => Err(crate::act::why(
            "waiting",
            RpcError::refused(format!(
                "{name}'s last message is still waiting on the person:\n  \"{what}\"\nAsk it with `fleetlayer ask` \
                 before closing: the question stays with them after\nthe session closes, and their answer resumes \
                 it.\nOr, once they've dealt with it: fleetlayer session close {name}@{} --force",
                node.name
            )),
        )),
        None => Ok(()),
    }
}

/// What in the session's last message waits on the person, quoted: only when that message is the timeline's last
/// assistant or person item (the person hasn't spoken since).
pub(crate) fn waiting(timeline: &str) -> Option<String> {
    let last = timeline.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).rfind(|i| {
        (i["kind"] == "assistant" || i["kind"] == "user") && i["text"].as_str().is_some_and(|t| !t.trim().is_empty())
    })?;
    if last["kind"] != "assistant" {
        return None;
    }
    asks(last["text"].as_str()?)
}

/// Phrases that ask the reader to do, decide or look at something.
const ASKING: &[&str] = &[
    "let me know",
    "your call",
    "up to you",
    "your decision",
    "your review",
    "your approval",
    "your go-ahead",
    "please review",
    "please confirm",
    "please approve",
    "please check",
    "please decide",
    "take a look",
    "have a look",
    "when you've had a chance",
    "waiting on you",
    "waiting for you",
    "waiting for your",
    "once you approve",
    "once you confirm",
    "once you decide",
];

/// Words that, just before an [`ASKING`] phrase in its sentence, say the opposite: "Nothing is waiting on you", "no
/// need to take a look".
const NEGATIONS: &[&str] = &[
    "nothing is",
    "nothing's",
    "nothing\u{2019}s",
    "nothing else is",
    "nothing else's",
    "nothing else\u{2019}s",
    "not",
    "no longer",
    "isn't",
    "isn\u{2019}t",
    "aren't",
    "aren\u{2019}t",
    "no need to",
];

/// Whether the phrase at `at` in `lower` (a lowercased paragraph) is negated: a [`NEGATIONS`] entry ends, as whole
/// words, just before it in the same sentence.
fn negated(lower: &str, at: usize) -> bool {
    let start = lower[..at].rfind(['.', '!', '?', '\n']).map_or(0, |i| i + 1);
    let before = lower[start..at].trim_end();
    NEGATIONS.iter().any(|n| {
        before.strip_suffix(n).is_some_and(|rest| rest.chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
    })
}

/// Words on a link's line that hand the link to the reader to open.
const LOOKING: &[&str] =
    &["page", "screenshot", "mock-up", "mockup", "report", "video", "preview", "look at", "have a look", "take a look"];

/// What in `text` waits on its reader: a question or a request in its last two paragraphs, or a page or link it
/// hands them anywhere. Code (fenced or inline) is left out.
pub(crate) fn asks(text: &str) -> Option<String> {
    let prose = without_code(text);
    let paragraphs: Vec<&str> = prose.split("\n\n").map(str::trim).filter(|p| !p.is_empty()).collect();
    let tail = &paragraphs[paragraphs.len().saturating_sub(2)..];
    for p in tail.iter().rev() {
        if let Some(q) = question(p) {
            return Some(excerpt(q));
        }
    }
    for p in tail.iter().rev() {
        let lower = p.to_lowercase();
        let asked =
            ASKING.iter().flat_map(|a| lower.match_indices(a)).map(|(at, _)| at).find(|&at| !negated(&lower, at));
        if let Some(at) = asked {
            return Some(excerpt(sentence_with(p, &lower, at)));
        }
    }
    prose
        .lines()
        .filter(|l| l.contains("https://") || l.contains("http://"))
        .find(|l| {
            let lower = l.to_lowercase();
            LOOKING.iter().any(|w| lower.contains(w)) || lower.contains("://pages.")
        })
        .map(excerpt)
}

/// `text` with fenced code blocks and inline code removed.
fn without_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut inline = false;
        for c in line.chars() {
            if c == '`' {
                inline = !inline;
            } else if !inline {
                out.push(c);
            }
        }
        out.push('\n');
    }
    out
}

/// The last sentence of `p` that ends with a question mark (a `?` in a link's query doesn't count).
fn question(p: &str) -> Option<&str> {
    let bytes = p.as_bytes();
    let end = (0..bytes.len()).rev().find(|&i| {
        bytes[i] == b'?' && bytes.get(i + 1).is_none_or(|c| c.is_ascii_whitespace() || b")*\"'_".contains(c))
    })?;
    let start = p[..end].rfind(['.', '!', '?', '\n', ':']).map_or(0, |i| i + 1);
    Some(p[start..=end].trim())
}

/// The sentence of `p` holding the phrase at `at` in `lower` (`p` lowercased).
fn sentence_with<'a>(p: &'a str, lower: &str, at: usize) -> &'a str {
    // Lowercasing can change a character's length: then the whole paragraph is the quote.
    if lower.len() != p.len() || !p.is_char_boundary(at) {
        return p;
    }
    let start = p[..at].rfind(['.', '!', '?', '\n']).map_or(0, |i| i + 1);
    let end = p[at..].find(['.', '!', '?', '\n']).map_or(p.len(), |i| at + i + 1);
    p[start..end].trim()
}

/// A quote on one line, short enough that the refusal's indented, quoted line fits 80 columns.
fn excerpt(text: &str) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match one.char_indices().nth(EXCERPT) {
        Some((i, _)) => format!("{}…", &one[..i]),
        None => one,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline(items: &[(&str, &str)]) -> String {
        items.iter().map(|(k, t)| serde_json::json!({"kind": k, "text": t}).to_string() + "\n").collect()
    }

    #[test]
    fn a_question_at_the_end_waits() {
        let t = "Done: the sweep is merged.\n\nShould I also rename the commands, or leave them for now?";
        assert_eq!(asks(t).as_deref(), Some("Should I also rename the commands, or leave them for now?"));
    }

    #[test]
    fn a_request_to_look_or_decide_waits() {
        let t = "The mock-ups are ready.\n\nTake a look when you can, and tell me which layout you prefer.";
        assert_eq!(asks(t).as_deref(), Some("Take a look when you can, and tell me which layout you prefer."));
        assert!(asks("All four parts are in. Your call on the release date.").is_some());
    }

    #[test]
    fn a_page_handed_over_waits_wherever_it_is() {
        let t = "Screenshots: https://pages.example.com/qa/\n\nEverything else merged.\n\nCI is green.";
        assert_eq!(asks(t).as_deref(), Some("Screenshots: https://pages.example.com/qa/"));
        assert!(asks("The video is at https://example.com/v/1\n\nDone.").is_some());
    }

    #[test]
    fn a_report_that_asks_nothing_does_not_wait() {
        let t = "Merged #195 and #171. CI is green on main: https://github.com/o/r/actions/runs/1\n\nClosing now.";
        assert_eq!(asks(t), None);
        assert_eq!(asks("Fixed: the query was https://example.com/a?b=1 and now works."), None);
    }

    #[test]
    fn a_question_in_code_or_early_on_does_not_count() {
        let t = "Why did it fail? The lock was held.\n\nI released it.\n\nIt passes now with `x?` and\n```\nok?\n```";
        assert_eq!(asks(t), None);
    }

    /// A phrase that says nothing is waiting doesn't wait (three sessions' closes were refused for these).
    #[test]
    fn a_negated_request_does_not_wait() {
        assert_eq!(asks("Nothing is waiting on you from this session."), None);
        assert_eq!(asks("Merged and deployed.\n\nNothing is waiting on you."), None);
        assert_eq!(asks("Nothing\u{2019}s waiting on you, and nothing else is waiting for you."), None);
        assert_eq!(asks("The fix is live, so there's no need to take a look."), None);
        assert_eq!(asks("The branch isn't waiting on you any more."), None);
        assert_eq!(asks("It's no longer waiting on you: CI approved it."), None);
    }

    #[test]
    fn a_request_beside_a_negated_one_still_waits() {
        assert_eq!(asks("Two things are waiting on you.").as_deref(), Some("Two things are waiting on you."));
        assert_eq!(asks("Let me know if it breaks.").as_deref(), Some("Let me know if it breaks."));
        assert_eq!(
            asks("Nothing is waiting on you here. The release notes are waiting for your review.").as_deref(),
            Some("The release notes are waiting for your review.")
        );
        // "not" only as a whole word.
        assert!(asks("I can't merge the knot. Waiting on you.").is_some());
        assert!(asks("Nothing else is blocked, but the release is waiting on you.").is_some());
    }

    #[test]
    fn a_long_question_is_cut_to_fit_80_columns() {
        let long =
            format!("{} or should I wait?", "Shall I merge the branch now that every check has passed ".repeat(3));
        let q = asks(&long).unwrap();
        assert_eq!(q.chars().count(), EXCERPT + 1, "{q}");
        assert!(q.ends_with('…'));
        assert!(format!("  \"{q}\"").chars().count() <= 80);
    }

    #[test]
    fn the_persons_answer_since_ends_the_wait() {
        let asked = ("assistant", "Should I merge it?");
        assert!(waiting(&timeline(&[("user", "go"), asked])).is_some());
        assert_eq!(waiting(&timeline(&[asked, ("user", "yes, merge it")])), None);
        // Other sessions' messages and tools aren't the person's answer.
        let peer = serde_json::json!({"kind": "peer", "text": "CI passed"}).to_string();
        assert!(waiting(&format!("{}{peer}\n", timeline(&[asked]))).is_some());
        assert_eq!(waiting(""), None);
    }
}
