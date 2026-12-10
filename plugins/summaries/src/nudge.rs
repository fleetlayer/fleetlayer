//! A nudge for a session whose newest turn waits on its person without asking them (sc-12096): the person reads Needs
//! you and their phone, not every session's replies, so a question left in a reply is one nobody sees. The summary
//! model says when a turn waits on them (`SummaryEvent::Waiting`); this decides whether the session still is, idle
//! with nothing asked and no prompt showing, and nudges it once per idle stretch.

use std::collections::HashMap;

use fleetlayer_protocol::ext::Status;
use serde_json::Value;

/// What the plugin last heard of a session.
struct Watched {
    status: Status,
    /// When its status last changed: one idle stretch.
    since: String,
    /// It has an open question (`fleetlayer ask`) or a permission prompt showing.
    asked: bool,
}

#[derive(Default)]
pub struct Nudges {
    sessions: HashMap<String, Watched>,
    /// The idle stretch each session was last nudged in.
    nudged: HashMap<String, String>,
}

impl Nudges {
    /// Follow the node's session updates (`sessions.update`: a reset or one session updated).
    pub fn update(&mut self, update: &Value) {
        let sessions: Vec<&Value> = match update["change"].as_str() {
            Some("reset") => {
                self.sessions.clear();
                update["sessions"].as_array().map(|a| a.iter().collect()).unwrap_or_default()
            }
            Some("updated") => vec![&update["session"]],
            _ => vec![],
        };
        for s in sessions {
            let Some(id) = s["sessionId"].as_str() else { continue };
            if !s["ended"].is_null() {
                self.sessions.remove(id);
                self.nudged.remove(id);
                continue;
            }
            let meta = &s["meta"];
            let asked = meta["forms"].as_array().is_some_and(|f| !f.is_empty()) || !meta["prompt"].is_null();
            self.sessions.insert(
                id.to_string(),
                Watched {
                    status: serde_json::from_value(meta["status"].clone()).unwrap_or_default(),
                    since: meta["statusChangedAt"].as_str().unwrap_or_default().to_string(),
                    asked,
                },
            );
        }
    }

    /// Whether to nudge `id` now: it's waiting for input with nothing asked, and wasn't nudged in this idle stretch.
    /// A yes is remembered, so it's said once.
    pub fn take(&mut self, id: &str) -> bool {
        let Some(w) = self.sessions.get(id) else { return false };
        if !matches!(w.status, Status::Idle | Status::Done) || w.asked || self.nudged.get(id) == Some(&w.since) {
            return false;
        }
        self.nudged.insert(id.to_string(), w.since.clone());
        true
    }
}

/// The nudge: a fixed sentence with only the configured name in it. Nothing the model wrote or read in a transcript
/// goes into it, so it can't carry words from what a session read (an email, a page) back as the plugin's own.
pub fn text(person: &str) -> String {
    let person = if person.is_empty() { "your person" } else { person };
    format!(
        "You seem to be waiting on {person}, but haven't asked them. They read Needs you, not every session's \
         replies: ask with `fleetlayer ask` so it reaches them, or carry on if you're not waiting. (Once per idle \
         stretch, from the summaries plugin.)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session(id: &str, status: &str, since: &str, extra: Value) -> Value {
        let mut meta = json!({"status": status, "statusChangedAt": since});
        if let (Some(m), Some(e)) = (meta.as_object_mut(), extra.as_object()) {
            m.extend(e.clone());
        }
        json!({"change": "updated", "session": {"sessionId": id, "meta": meta}})
    }

    #[test]
    fn an_idle_session_with_nothing_asked_is_nudged_once_per_idle_stretch() {
        let mut n = Nudges::default();
        n.update(&session("s1", "done", "t1", json!({})));
        assert!(n.take("s1"));
        assert!(!n.take("s1"), "once in this stretch");
        n.update(&session("s1", "working", "t2", json!({})));
        assert!(!n.take("s1"), "working again");
        n.update(&session("s1", "idle", "t3", json!({})));
        assert!(n.take("s1"), "a new idle stretch");
        assert!(!n.take("unknown"), "a session the node never listed");
    }

    #[test]
    fn a_session_that_asked_or_shows_a_prompt_or_ended_is_left_alone() {
        let mut n = Nudges::default();
        n.update(&session("q", "idle", "t1", json!({"forms": [{"id": "q_1"}]})));
        n.update(&session("p", "blocked", "t1", json!({"prompt": {"kind": "permission"}})));
        n.update(&session("e", "idle", "t1", json!({})));
        n.update(&json!({"change": "updated", "session": {"sessionId": "e", "ended": {"how": "closed"}}}));
        assert!(!n.take("q") && !n.take("p") && !n.take("e"));
        // An answered question goes from forms: then it may be nudged.
        n.update(&session("q", "idle", "t1", json!({"forms": []})));
        assert!(n.take("q"));
    }

    #[test]
    fn the_nudge_is_a_fixed_sentence_naming_only_the_person() {
        let t = text("Nathan");
        assert!(
            t.starts_with("You seem to be waiting on Nathan, but haven't asked them.")
                && t.contains("`fleetlayer ask`")
        );
        assert!(text("").starts_with("You seem to be waiting on your person"));
    }
}
