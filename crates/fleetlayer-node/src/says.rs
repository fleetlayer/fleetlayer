//! What the node says into sessions for people (`act.rs`, a say): the text a say left in a session's input box, so
//! the next try can finish it or take it back, and how says to each session have gone.
//!
//! A say can stop with its text typed but not submitted (a prompt showed before Enter, the box couldn't be read
//! back). That text would block every later say ("someone is typing"), so the node remembers it, per session, with
//! the message's ID: a try of the same message within [`ADOPT_WITHIN`] presses only Enter; after that it's taken back
//! and the person decides (a message submitted long after it was written, out of order, is worse than asking). It's
//! written down before the first key goes in, so a node that dies mid-say still knows. A message whose text was found
//! gone from the box (sent or cleared in the terminal) is remembered as gone for a day, so a retry never types it
//! again. Kept in the node's state folder (mode 0600), an entry goes as soon as it's resolved; the text is never
//! logged.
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
    /// The message's ID, when the say had one.
    #[serde(default)]
    pub id: Option<String>,
    pub text: String,
    /// How many pictures were pasted after the text (each shows as `[Image #N]`), and the numbers of the pills this say
    /// read back after it (empty until it read them: then nothing of it can be told apart from the person's own).
    #[serde(default)]
    pub images: usize,
    #[serde(default)]
    pub pills: Vec<u32>,
    pub at: Timestamp,
    /// Other messages whose text is in the same box with it (an edit of a queued message that left the queue's
    /// messages there): a withdraw of any of them takes them all out, and answers for all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<String>,
    /// The input box as the say last read it, once its text was in: the box holding exactly this later is still just
    /// what the say left (pill numbers only grow, so a paste of the person's own reads differently).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<String>,
    /// Whether that reading was the whole message (otherwise only part went in: the first line without the rest).
    #[serde(default)]
    pub complete: bool,
    /// Claude Code put it back in the box after the say went in (it queued it, then a turn ended or a stop came before
    /// it answered), rather than a say stopping with it there (sc-10445). It's held for the person: a retry of it or
    /// Send anyway enters it, but a newer message never sends it first (the put-back may have been someone's Esc).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restored: bool,
    /// The pictures' files in the session's inbox, so a part left in the box can be typed again whole, pictures and all
    /// (sc-12604): Enter on the part alone would send the words without them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<std::path::PathBuf>,
}

impl Left {
    /// Whether message `id` is this one or one of those in the box with it.
    pub fn names(&self, id: &str) -> bool {
        self.id.as_deref() == Some(id) || self.with.iter().any(|w| w == id)
    }

    /// Every message ID in the box.
    pub fn ids(&self) -> Vec<String> {
        self.id.iter().chain(self.with.iter()).cloned().collect()
    }

    /// Whether a say of `text` under `id` is this same message.
    pub fn same(&self, id: Option<&str>, text: &str) -> bool {
        match (self.id.as_deref(), id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.text == text,
            _ => false,
        }
    }
}

/// What's kept on disk.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    left: HashMap<String, Left>,
    /// Message IDs whose text was found gone from the box, and when.
    #[serde(default)]
    gone: HashMap<String, Timestamp>,
    /// Messages that were left and stopped being left lately, per session, for its `resolvedSays`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    resolved: Vec<Resolved>,
}

/// A left message that stopped being left: `sent` or `gone`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Resolved {
    session: String,
    id: String,
    how: String,
    at: Timestamp,
}

/// How long a resolved message stays in its session's `resolvedSays`.
const RESOLVED_FOR: SignedDuration = SignedDuration::from_mins(10);

/// The ID the person's device gave a message the node keeps as `<person>/<messageId>`.
fn device_part(id: &str) -> &str {
    id.split_once('/').map_or(id, |(_, m)| m)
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
    /// The first failure since the last say that went in, how many tries have failed since, when the latest did
    /// and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing_since: Option<Timestamp>,
    #[serde(skip_serializing_if = "is_zero")]
    pub failing_tries: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
    #[serde(skip)]
    last_seen: Option<Timestamp>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// `bytes` written whole to a new file of mode 0600 beside `path`, synced, then renamed over it.
pub(crate) fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

pub struct Says {
    /// Every say given with an ID and how it ended (`say_record.rs`), for the plane's `link/say_outcome`.
    pub seen: crate::say_record::SayRecord,
    path: PathBuf,
    kept: Mutex<Kept>,
    outcomes: Mutex<HashMap<String, Outcomes>>,
}

/// Reasons that are about one session, never the node's delivery: the agent is busy or asks something, or its input box
/// holds text (an earlier message left there, someone's typing, a menu). Not a problem however long: one session's
/// stuck input box isn't a node failure, and turned the node's uptime check red (6 Dec 2026). The person sees them on
/// the message and the session instead. What stays a problem: the session manager unreachable, keys or pastes failing,
/// says running out of time.
const EXPECTED: &[&str] = &[
    "working",
    "prompt",
    "digit_while_working",
    "earlier_left",
    "left_gone",
    "left_unchecked",
    "typing",
    "menu",
    "screen_changed",
    "state_unknown",
    "harness",
];
/// A failure older than this no longer counts towards a problem, and a session not said to for this long is forgotten.
const RECENT: SignedDuration = SignedDuration::from_mins(10);
const FORGET_OUTCOMES: SignedDuration = SignedDuration::from_hours(1);

impl Says {
    /// The memory in `state_dir` (`said-left.json`), read once.
    pub fn new(state_dir: PathBuf) -> Says {
        let path = state_dir.join("said-left.json");
        let now = Timestamp::now();
        let mut kept: Kept =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        kept.left.retain(|_, l| now.duration_since(l.at) < FORGET_AFTER);
        kept.gone.retain(|_, at| now.duration_since(*at) < FORGET_AFTER);
        kept.resolved.retain(|r| now.duration_since(r.at) < RESOLVED_FOR);
        let seen = crate::say_record::SayRecord::new(state_dir);
        Says { seen, path, kept: Mutex::new(kept), outcomes: Mutex::default() }
    }

    /// What a say left in session `session_id`'s box, if anything.
    pub fn left(&self, session_id: &str) -> Option<Left> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner()).left.get(session_id).cloned()
    }

    /// A say of message `id` is putting (or left) `text` in the session's box. A try of the same message keeps the
    /// first time, so the two minutes count from when it was first typed.
    pub fn set_left(&self, session_id: &str, id: Option<&str>, text: &str, images: usize, pills: &[u32]) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let at = match kept.left.get(session_id) {
            Some(l) if l.same(id, text) => l.at,
            _ => Timestamp::now(),
        };
        let left = Left {
            id: id.map(str::to_string),
            text: text.to_string(),
            images,
            pills: pills.to_vec(),
            at,
            with: vec![],
            shown: None,
            complete: false,
            restored: false,
            paths: vec![],
        };
        kept.left.insert(session_id.to_string(), left);
        self.save(&kept);
    }

    /// The files of the pictures a say left in the box pastes after its text: kept with what's left.
    pub fn set_paths(&self, session_id: &str, paths: &[std::path::PathBuf]) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = kept.left.get_mut(session_id) {
            l.paths = paths.to_vec();
            self.save(&kept);
        }
    }

    /// What the box read once the say's text was in (`shown`), and whether that was all of it: kept with what's left.
    pub fn set_shown(&self, session_id: &str, shown: Option<&str>, complete: bool) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(l) = kept.left.get_mut(session_id) {
            l.shown = shown.map(str::to_string);
            l.complete = complete;
            self.save(&kept);
        }
    }

    /// What was left in session `session_id`'s box stopped being left (`how`: `sent` or `gone`): every message in it is
    /// resolved, and none is typed again. The messages it named.
    pub fn resolve(&self, session_id: &str, how: &str) -> Vec<String> {
        let ids = {
            let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            let Some(l) = kept.left.remove(session_id) else { return vec![] };
            l.ids()
        };
        self.note_resolved(session_id, &ids, how);
        ids
    }

    /// Messages `ids`, which were left in session `session_id`'s box, aren't any more (`how`: `sent` or `gone`): none
    /// is typed again, and the session's `resolvedSays` names them for a while.
    pub fn note_resolved(&self, session_id: &str, ids: &[String], how: &str) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let now = Timestamp::now();
        kept.resolved.retain(|r| now.duration_since(r.at) < RESOLVED_FOR);
        for id in ids {
            kept.gone.insert(id.clone(), now);
            kept.resolved.push(Resolved { session: session_id.into(), id: id.clone(), how: how.into(), at: now });
        }
        self.save(&kept);
    }

    /// Session `session_id`'s held messages and those resolved lately, by the IDs their devices gave them, for its
    /// `leftSays` and `resolvedSays`.
    pub fn meta(
        &self,
        session_id: &str,
    ) -> (Vec<fleetlayer_protocol::ext::LeftSay>, Vec<fleetlayer_protocol::ext::ResolvedSay>) {
        use fleetlayer_protocol::ext::{LeftSay, ResolvedSay};
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let now = Timestamp::now();
        let left = kept
            .left
            .get(session_id)
            .map(|l| l.ids().iter().map(|id| LeftSay { message_id: device_part(id).into(), at: l.at }).collect())
            .unwrap_or_default();
        let resolved = kept
            .resolved
            .iter()
            .filter(|r| r.session == session_id && now.duration_since(r.at) < RESOLVED_FOR)
            .map(|r| ResolvedSay { message_id: device_part(&r.id).into(), how: r.how.clone(), at: r.at })
            .collect();
        (left, resolved)
    }

    /// Claude Code put message `id`'s say of `text` back in session `session_id`'s box, which reads `shown`: held there
    /// as if the say had left it, marked as put back ([`Left::restored`]). Never over what's already kept there.
    pub fn set_restored(&self, session_id: &str, id: &str, text: &str, shown: &str) -> bool {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if kept.left.contains_key(session_id) || kept.gone.contains_key(id) {
            return false;
        }
        let left = Left {
            id: Some(id.to_string()),
            text: text.to_string(),
            images: 0,
            pills: vec![],
            at: Timestamp::now(),
            with: vec![],
            shown: Some(shown.to_string()),
            complete: true,
            restored: true,
            paths: vec![],
        };
        kept.left.insert(session_id.to_string(), left);
        self.save(&kept);
        true
    }

    /// Several messages' text left in the box together, `text` being all of it: kept under `id`, with the others.
    pub fn set_left_with(&self, session_id: &str, id: &str, with: &[String], text: &str) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let left = Left {
            id: Some(id.to_string()),
            text: text.to_string(),
            images: 0,
            pills: vec![],
            at: Timestamp::now(),
            with: with.to_vec(),
            shown: None,
            complete: false,
            restored: false,
            paths: vec![],
        };
        kept.left.insert(session_id.to_string(), left);
        self.save(&kept);
    }

    /// Message `id`'s text was found gone from the box: a retry of it never types it again.
    pub fn set_gone(&self, id: &str) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let now = Timestamp::now();
        kept.gone.retain(|_, at| now.duration_since(*at) < FORGET_AFTER);
        kept.gone.insert(id.to_string(), now);
        self.save(&kept);
    }

    /// Whether message `id`'s text was found gone.
    pub fn is_gone(&self, id: &str) -> bool {
        self.kept.lock().unwrap_or_else(|e| e.into_inner()).gone.contains_key(id)
    }

    /// Left `ago` before now, for tests of what's too old to finish.
    #[cfg(test)]
    pub fn set_left_ago(&self, session_id: &str, id: Option<&str>, text: &str, ago: SignedDuration) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let l = Left {
            id: id.map(str::to_string),
            text: text.to_string(),
            images: 0,
            pills: vec![],
            at: Timestamp::now() - ago,
            with: vec![],
            shown: None,
            complete: false,
            restored: false,
            paths: vec![],
        };
        kept.left.insert(session_id.to_string(), l);
        self.save(&kept);
    }

    /// What was left there is resolved (submitted, taken back, or gone from the box).
    pub fn clear_left(&self, session_id: &str) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if kept.left.remove(session_id).is_some() {
            self.save(&kept);
        }
    }

    /// Written whole to a new file of mode 0600, then renamed over the old one; removed when empty.
    fn save(&self, kept: &Kept) {
        let write = || -> std::io::Result<()> {
            if kept.left.is_empty() && kept.gone.is_empty() && kept.resolved.is_empty() {
                return match std::fs::remove_file(&self.path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                };
            }
            write_private(&self.path, &serde_json::to_vec(kept).unwrap_or_default())
        };
        if let Err(e) = write() {
            tracing::warn!("keeping what says left in input boxes ({}): {e}", self.path.display());
        }
    }

    /// Count a say's outcome for session `session_id` (`tab` its name): `said`, `queued`, `left`, `taken_back`,
    /// `gone` or `refused`, with the refusal's reason. Answers the session's reading.
    pub fn record(&self, session_id: &str, tab: Option<&str>, outcome: &str, reason: Option<&str>) -> Value {
        let mut all = self.outcomes.lock().unwrap_or_else(|e| e.into_inner());
        let now = Timestamp::now();
        all.retain(|_, o| o.last_seen.is_some_and(|t| now.duration_since(t) < FORGET_OUTCOMES));
        let o = all.entry(session_id.to_string()).or_default();
        o.last_seen = Some(now);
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
            o.failing_tries = 0;
            o.last_failure = None;
            o.last_reason = None;
        } else {
            o.failing_since = o.failing_since.or(Some(now));
            o.failing_tries += 1;
            o.last_failure = Some(now);
            // A refusal with no reason of its own is an error on the way (the screen couldn't be read...).
            o.last_reason = Some(reason.unwrap_or("error").to_string());
        }
        let key = o.tab.clone().unwrap_or_else(|| session_id.to_string());
        json!({"kind": "says.outcomes", "key": key, "at": Timestamp::now(), "data": o})
    }

    /// Sessions whose says have failed for over [`FAILING_FOR`], more than once, lately, for a reason nobody is
    /// expected to wait out.
    pub fn problems(&self) -> Vec<String> {
        let now = Timestamp::now();
        let all = self.outcomes.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<String> = all
            .iter()
            .filter_map(|(id, o)| {
                let since = o.failing_since?;
                let recent = o.last_failure.is_some_and(|t| now.duration_since(t) < RECENT);
                let reason = o.last_reason.as_deref().unwrap_or("error");
                let failing = now.duration_since(since) >= FAILING_FOR && o.failing_tries >= 2 && recent;
                (failing && !EXPECTED.contains(&reason)).then(|| {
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
        s.set_left("s1", Some("m-1"), "look at the footer", 0, &[]);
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
        // A try of the same message keeps the first time.
        let first = again.left("s1").unwrap().at;
        again.set_left("s1", Some("m-1"), "look at the footer", 0, &[]);
        assert_eq!(again.left("s1").unwrap().at, first);
        again.clear_left("s1");
        assert!(!file.exists(), "removed once nothing is left");
        again.set_gone("m-1");
        assert!(Says::new(d.path().to_path_buf()).is_gone("m-1"), "a message found gone stays gone");
        assert_eq!(Says::new(d.path().to_path_buf()).left("s1"), None);
    }

    #[test]
    fn says_that_keep_failing_for_no_good_reason_are_a_problem() {
        let d = tempfile::tempdir().unwrap();
        let s = Says::new(d.path().to_path_buf());
        let r = s.record("s1", Some("review"), "refused", Some("paste_failed"));
        assert_eq!(r["key"], "review");
        assert_eq!(r["data"]["refused"], 1);
        assert!(s.problems().is_empty(), "not yet two minutes");
        let back = Timestamp::now() - SignedDuration::from_mins(3);
        s.outcomes.lock().unwrap().get_mut("s1").unwrap().failing_since = Some(back);
        assert!(s.problems().is_empty(), "one failed try isn't a problem");
        s.record("s1", Some("review"), "refused", Some("paste_failed"));
        assert_eq!(s.problems(), ["says to review have failed for 3 min (paste_failed)"]);
        // Nothing failed lately: no longer a problem.
        s.outcomes.lock().unwrap().get_mut("s1").unwrap().last_failure = Some(back - SignedDuration::from_mins(10));
        assert!(s.problems().is_empty());
        s.record("s1", None, "refused", Some("paste_failed"));
        // Waiting on the agent's own prompt isn't a fault.
        s.record("s1", None, "refused", Some("prompt"));
        assert!(s.problems().is_empty());
        // Nor is one session's input box holding an earlier message or someone's typing: the node delivers fine.
        for reason in ["earlier_left", "typing", "left_unchecked"] {
            s.record("s1", None, "refused", Some(reason));
            s.outcomes.lock().unwrap().get_mut("s1").unwrap().failing_since = Some(back);
            s.record("s1", None, "refused", Some(reason));
            assert!(s.problems().is_empty(), "{reason}");
        }
        // One that goes in clears it.
        s.record("s1", None, "said", None);
        assert_eq!(s.outcomes.lock().unwrap()["s1"].failing_since, None);
    }
}
