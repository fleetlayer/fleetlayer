//! What the node says into sessions for people (`act.rs`, a say): the text a say left in a session's input box, so
//! the next try can finish it or take it back, and how says to each session have gone.
//!
//! A say can stop with its text typed but not submitted (a prompt showed before Enter, the box couldn't be read
//! back). That text would block every later say ("someone is typing"), so the node remembers it, per session: a try
//! of the same text within [`ADOPT_WITHIN`] presses only Enter; after that it's taken back and the person decides
//! (a message submitted long after it was written, out of order, is worse than asking). The memory is kept in the
//! node's state folder (mode 0600), so a node restarted mid-say still knows its own text, and an entry goes as soon as
//! it's resolved. The text is never logged.
//!
//! Each say's outcome is counted per session: published as the `says.outcomes` reading, and a session whose says
//! keep failing for a reason nobody is expected to wait out shows as a problem on the node's health.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How long after it was typed the node may still submit text a say left.
pub const ADOPT_WITHIN: SignedDuration = SignedDuration::from_mins(2);
/// How long says to a session may keep failing before it's a problem.
const FAILING_FOR: SignedDuration = SignedDuration::from_mins(2);
/// Left text older than this is forgotten when the node starts: the person has long decided.
const FORGET_AFTER: SignedDuration = SignedDuration::from_hours(24);

/// Text a say typed into a session's input box and didn't submit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    pub text: String,
    pub at: Timestamp,
}

impl Left {
    /// Still young enough to submit.
    pub fn fresh(&self, now: Timestamp) -> bool {
        now.duration_since(self.at) < ADOPT_WITHIN
    }
}

/// How says to one session have gone since the node started.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcomes {
    pub tab: Option<String>,
    /// Submitted while it was idle, or queued by the agent while it worked.
    pub said: u64,
    pub queued: u64,
    /// Typed and left in the box, typed and taken back, or found gone on a retry.
    pub left: u64,
    pub taken_back: u64,
    pub gone: u64,
    /// Refused with nothing typed (it was working, waiting on a prompt, someone typing...).
    pub refused: u64,
    /// The first failure since the last say that went in, and why the latest one failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing_since: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
}

pub struct Says {
    path: PathBuf,
    left: Mutex<HashMap<String, Left>>,
    outcomes: Mutex<HashMap<String, Outcomes>>,
}

/// Reasons a person is expected to wait out (the agent is busy or asks something): not a problem however long.
const EXPECTED: &[&str] = &["working", "prompt", "digit_while_working", "rate_limited"];

impl Says {
    /// The memory in `state_dir` (`said-left.json`), read once.
    pub fn new(state_dir: PathBuf) -> Says {
        let path = state_dir.join("said-left.json");
        let now = Timestamp::now();
        let mut left: HashMap<String, Left> =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        left.retain(|_, l| now.duration_since(l.at) < FORGET_AFTER);
        Says { path, left: Mutex::new(left), outcomes: Mutex::default() }
    }

    /// What a say left in session `session_id`'s box, if anything.
    pub fn left(&self, session_id: &str) -> Option<Left> {
        self.left.lock().unwrap_or_else(|e| e.into_inner()).get(session_id).cloned()
    }

    /// A say left `text` in the session's box.
    pub fn set_left(&self, session_id: &str, text: &str) {
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        left.insert(session_id.to_string(), Left { text: text.to_string(), at: Timestamp::now() });
        self.save(&left);
    }

    /// Left `ago` before now, for tests of what's too old to finish.
    #[cfg(test)]
    pub fn set_left_ago(&self, session_id: &str, text: &str, ago: SignedDuration) {
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        left.insert(session_id.to_string(), Left { text: text.to_string(), at: Timestamp::now() - ago });
        self.save(&left);
    }

    /// What was left there is resolved (submitted, taken back, or gone from the box).
    pub fn clear_left(&self, session_id: &str) {
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        if left.remove(session_id).is_some() {
            self.save(&left);
        }
    }

    /// Written whole to a new file of mode 0600, then renamed over the old one; removed when empty.
    fn save(&self, left: &HashMap<String, Left>) {
        let write = || -> std::io::Result<()> {
            if left.is_empty() {
                return match std::fs::remove_file(&self.path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                };
            }
            if let Some(d) = self.path.parent() {
                std::fs::create_dir_all(d)?;
            }
            let tmp = self.path.with_extension("json.tmp");
            {
                use std::io::Write;
                let mut o = std::fs::OpenOptions::new();
                o.write(true).create(true).truncate(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    o.mode(0o600);
                }
                let mut f = o.open(&tmp)?;
                f.write_all(&serde_json::to_vec(left).unwrap_or_default())?;
                f.sync_all()?;
            }
            std::fs::rename(&tmp, &self.path)
        };
        if let Err(e) = write() {
            tracing::warn!("keeping what says left in input boxes ({}): {e}", self.path.display());
        }
    }

    /// Count a say's outcome for session `session_id` (`tab` its name): `said`, `queued`, `left`, `taken_back`,
    /// `gone` or `refused`, with the refusal's reason. Answers the session's reading.
    pub fn record(&self, session_id: &str, tab: Option<&str>, outcome: &str, reason: Option<&str>) -> Value {
        let mut all = self.outcomes.lock().unwrap_or_else(|e| e.into_inner());
        let o = all.entry(session_id.to_string()).or_default();
        o.tab = tab.map(str::to_string).or(o.tab.take());
        match outcome {
            "said" => o.said += 1,
            "queued" => o.queued += 1,
            "left" => o.left += 1,
            "taken_back" => o.taken_back += 1,
            "gone" => o.gone += 1,
            _ => o.refused += 1,
        }
        if matches!(outcome, "said" | "queued") {
            o.failing_since = None;
            o.last_reason = None;
        } else {
            o.failing_since = o.failing_since.or(Some(Timestamp::now()));
            o.last_reason = reason.map(str::to_string);
        }
        let key = o.tab.clone().unwrap_or_else(|| session_id.to_string());
        json!({"kind": "says.outcomes", "key": key, "at": Timestamp::now(), "data": o})
    }

    /// Sessions whose says have failed for over [`FAILING_FOR`], for a reason nobody is expected to wait out.
    pub fn problems(&self) -> Vec<String> {
        let now = Timestamp::now();
        let all = self.outcomes.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<String> = all
            .iter()
            .filter_map(|(id, o)| {
                let since = o.failing_since?;
                let reason = o.last_reason.as_deref().unwrap_or("unknown");
                (now.duration_since(since) >= FAILING_FOR && !EXPECTED.contains(&reason)).then(|| {
                    let mins = now.duration_since(since).as_secs() / 60;
                    format!("says to {} have failed for {mins} min ({reason})", o.tab.as_deref().unwrap_or(id))
                })
            })
            .collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_text_is_kept_on_disk_private_and_gone_once_resolved() {
        let d = tempfile::tempdir().unwrap();
        let s = Says::new(d.path().to_path_buf());
        assert_eq!(s.left("s1"), None);
        s.set_left("s1", "look at the footer");
        let file = d.path().join("said-left.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // A node started again knows it.
        let again = Says::new(d.path().to_path_buf());
        assert_eq!(again.left("s1").unwrap().text, "look at the footer");
        assert!(again.left("s1").unwrap().fresh(Timestamp::now()));
        again.clear_left("s1");
        assert!(!file.exists(), "removed once nothing is left");
        assert_eq!(Says::new(d.path().to_path_buf()).left("s1"), None);
    }

    #[test]
    fn says_that_keep_failing_for_no_good_reason_are_a_problem() {
        let d = tempfile::tempdir().unwrap();
        let s = Says::new(d.path().to_path_buf());
        let r = s.record("s1", Some("review"), "refused", Some("typing"));
        assert_eq!(r["key"], "review");
        assert_eq!(r["data"]["refused"], 1);
        assert!(s.problems().is_empty(), "not yet two minutes");
        let back = Timestamp::now() - SignedDuration::from_mins(3);
        s.outcomes.lock().unwrap().get_mut("s1").unwrap().failing_since = Some(back);
        assert_eq!(s.problems(), ["says to review have failed for 3 min (typing)"]);
        // Waiting on the agent's own prompt isn't a fault.
        s.record("s1", None, "refused", Some("prompt"));
        assert!(s.problems().is_empty());
        // One that goes in clears it.
        s.record("s1", None, "said", None);
        assert_eq!(s.outcomes.lock().unwrap()["s1"].failing_since, None);
    }
}
