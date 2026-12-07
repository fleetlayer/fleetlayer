//! Every say the node was given with an ID, and how it ended, so the control plane can ask about one whose answer it
//! never heard (sc-10593, `link/say_outcome`).
//!
//! A link that closes mid-say leaves the plane not knowing whether anything was typed. Each say is written down here
//! before anything of it is typed, and its outcome when it ends, so the node can answer for it: `done` (with the
//! answer or the refusal it gave), `pending` (being typed now), `unknown` (it began and was cut off: the node died or
//! the say's task was dropped mid-way), or `none` (it never arrived, so nothing was typed). `none` is said only for a
//! say sent while this record was being kept: from `since` (when it began, or when it last couldn't be written), with
//! [`CLOCK_MARGIN`] for the two machines' clocks. Kept in the node's state folder (`says-seen.json`, mode 0600) for
//! [`KEEP`], longer than the plane remembers a message ID. Only IDs and outcomes: never the text.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use fleetlayer_protocol::link::{SayAsked, SayOutcome, SessionActed};
use fleetlayer_protocol::rpc::RpcError;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

/// How long a say's outcome is kept: longer than the plane remembers its ID (a week).
const KEEP: SignedDuration = SignedDuration::from_hours(8 * 24);
/// The most says kept; past it the oldest go, and `since` moves past them.
const MOST: usize = 5_000;
/// How far apart the plane's clock and the node's may be: a say sent nearer than this to `since` might have come
/// before it, so it isn't known never to have arrived.
const CLOCK_MARGIN: SignedDuration = SignedDuration::from_mins(5);

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// Since when every say with an ID is in `says`.
    since: Option<Timestamp>,
    says: HashMap<String, Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    at: Timestamp,
    /// How it ended; none while it runs, or when it was cut off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acted: Option<SessionActed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

pub struct SayRecord {
    path: PathBuf,
    kept: Mutex<Kept>,
    /// Says running now, by ID (two tries of one may overlap).
    running: Mutex<HashMap<String, u32>>,
}

impl SayRecord {
    /// The record in `state_dir` (`says-seen.json`). One that can't be read starts now.
    pub fn new(state_dir: PathBuf) -> SayRecord {
        let path = state_dir.join("says-seen.json");
        let mut kept: Kept =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let r = SayRecord { path, kept: Mutex::new(Kept::default()), running: Mutex::default() };
        if kept.since.is_none() {
            kept = Kept { since: Some(Timestamp::now()), says: HashMap::new() };
        }
        r.save(&mut kept);
        *r.kept.lock().unwrap_or_else(|e| e.into_inner()) = kept;
        r
    }

    /// Say `id` begins: written down before anything is typed. The guard counts it as running until it's dropped.
    pub fn begin(&self, id: &str) -> Running<'_> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.says.insert(id.to_string(), Entry { at: Timestamp::now(), acted: None, error: None });
        self.save(&mut kept);
        *self.running.lock().unwrap_or_else(|e| e.into_inner()).entry(id.to_string()).or_default() += 1;
        Running { record: self, id: id.to_string() }
    }

    /// Say `id` ended with `outcome`.
    pub fn end(&self, id: &str, outcome: &Result<SessionActed, RpcError>) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let at = kept.says.get(id).map_or_else(Timestamp::now, |e| e.at);
        let (acted, error) = match outcome {
            Ok(a) => (Some(a.clone()), None),
            Err(e) => (None, Some(e.clone())),
        };
        kept.says.insert(id.to_string(), Entry { at, acted, error });
        self.save(&mut kept);
    }

    /// What's known of each say asked about, in order.
    pub fn outcomes(&self, asked: &[SayAsked]) -> Vec<SayOutcome> {
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        asked
            .iter()
            .map(|a| {
                let one = |state: &str| SayOutcome { id: a.id.clone(), state: state.into(), acted: None, error: None };
                match kept.says.get(&a.id) {
                    _ if running.get(&a.id).is_some_and(|n| *n > 0) => one("pending"),
                    Some(Entry { acted: Some(acted), .. }) => SayOutcome { acted: Some(acted.clone()), ..one("done") },
                    Some(Entry { error: Some(e), .. }) => SayOutcome { error: Some(e.clone()), ..one("done") },
                    Some(_) => one("unknown"),
                    None if never_came(kept.since, a.sent_at) => one("none"),
                    None => one("unknown"),
                }
            })
            .collect()
    }

    /// Written whole to a new file of mode 0600, then renamed over the old one, after dropping what's past keeping.
    /// One that can't be written moves `since` to now: a say before it isn't known never to have arrived.
    fn save(&self, kept: &mut Kept) {
        let now = Timestamp::now();
        kept.says.retain(|_, e| now.duration_since(e.at) < KEEP);
        if kept.says.len() > MOST {
            let mut ats: Vec<Timestamp> = kept.says.values().map(|e| e.at).collect();
            ats.sort();
            let cut = ats[kept.says.len() - MOST];
            kept.says.retain(|_, e| e.at >= cut);
            kept.since = kept.since.max(Some(cut));
        }
        if let Some(since) = kept.since
            && now.duration_since(since) > KEEP
        {
            kept.since = Some(now - KEEP);
        }
        if let Err(e) = crate::says::write_private(&self.path, &serde_json::to_vec(&*kept).unwrap_or_default()) {
            tracing::warn!("keeping the outcomes of says ({}): {e}", self.path.display());
            kept.since = Some(now);
        }
    }
}

/// Whether a say sent at `sent_at` (ms, the plane's clock) is one the record would hold had it come.
fn never_came(since: Option<Timestamp>, sent_at: i64) -> bool {
    let Ok(sent) = Timestamp::from_millisecond(sent_at) else { return false };
    since.is_some_and(|since| sent > since + CLOCK_MARGIN)
}

/// A say running: counted until dropped, whether it ended or its task was dropped mid-way.
pub struct Running<'a> {
    record: &'a SayRecord,
    id: String,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut running = self.record.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = running.get_mut(&self.id) {
            *n -= 1;
            if *n == 0 {
                running.remove(&self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(id: &str, sent: Timestamp) -> SayAsked {
        SayAsked { id: id.into(), sent_at: sent.as_millisecond() }
    }

    fn states(r: &SayRecord, a: &[SayAsked]) -> Vec<String> {
        r.outcomes(a).into_iter().map(|o| o.state).collect()
    }

    #[test]
    fn a_say_is_done_pending_cut_off_or_never_came() {
        let d = tempfile::tempdir().unwrap();
        let r = SayRecord::new(d.path().to_path_buf());
        let later = Timestamp::now() + SignedDuration::from_mins(10);
        let acted = SessionActed { done: "said".into(), ..Default::default() };
        {
            let _g = r.begin("p/said");
            assert_eq!(states(&r, &[asked("p/said", later)]), ["pending"], "being typed");
            r.end("p/said", &Ok(acted.clone()));
        }
        {
            let _g = r.begin("p/refused");
            r.end("p/refused", &Err(RpcError::refused("working")));
        }
        drop(r.begin("p/cut")); // Its task dropped mid-say: no end.
        let out = r.outcomes(&[asked("p/said", later), asked("p/refused", later), asked("p/cut", later)]);
        assert_eq!(out[0].acted.as_ref(), Some(&acted));
        assert_eq!(out[1].error.as_ref().map(|e| e.message.as_str()), Some("working"));
        assert_eq!(out.iter().map(|o| o.state.as_str()).collect::<Vec<_>>(), ["done", "done", "unknown"]);
        // Never came: only for a say sent well after the record began.
        assert_eq!(states(&r, &[asked("p/never", later)]), ["none"]);
        assert_eq!(states(&r, &[asked("p/never", Timestamp::now())]), ["unknown"], "too near the record's start");
        // Kept across a restart; a say running when the node stopped is cut off.
        let _g = r.begin("p/running");
        let again = SayRecord::new(d.path().to_path_buf());
        assert_eq!(states(&again, &[asked("p/said", later), asked("p/running", later)]), ["done", "unknown"]);
        assert_eq!(states(&again, &[asked("p/never", later)]), ["none"], "since is kept");
    }

    #[test]
    fn a_record_that_cant_be_read_or_written_knows_nothing_before_now() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("says-seen.json"), b"not json").unwrap();
        let r = SayRecord::new(d.path().to_path_buf());
        let soon = Timestamp::now() + SignedDuration::from_mins(1);
        assert_eq!(states(&r, &[asked("p/x", soon)]), ["unknown"]);
        // A folder that can't be written: since moves to now on every try.
        let r = SayRecord::new(d.path().join("says-seen.json/inside"));
        let _g = r.begin("p/y");
        assert_eq!(states(&r, &[asked("p/x", soon)]), ["unknown"]);
    }
}
