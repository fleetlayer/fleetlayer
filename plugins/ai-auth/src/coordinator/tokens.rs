//! Token totals per account: every five minutes, the new lines of the transcripts of the sessions registered here
//! (`~/.claude/projects/<folder>/<session>.jsonl` and its subagents' files) are read, each assistant message's `usage`
//! is added to the account the session is on now, by model, and the running totals go out as `claude.tokens` readings
//! keyed by the account's UUID: `{since, models: {<model>: {input, output, cacheRead, cacheWrite}}}`. The control plane
//! turns them into tokens and API-equivalent dollars an hour (`docs/usage.md`).
//!
//! What has been read (each file's offset) and the totals are kept in `tokens.json`, so a restart neither counts a line
//! twice nor loses the totals. A file seen for the first time counts only lines written since the previous round: a
//! resumed session's old lines were counted when they were written, or before this existed.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Running totals of one model's tokens.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileState {
    offset: u64,
    /// The newest message IDs counted: Claude Code writes one line per content block, each with the message's usage.
    seen: VecDeque<String>,
    /// When the file last grew, to forget files nobody writes to any more.
    touched: i64,
    /// Seen for the first time with lines from before counting started: only lines stamped after this count, until the
    /// file has been read to its end (a big one takes several rounds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after: Option<i64>,
}

/// What's kept between rounds.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tally {
    /// The format: totals kept before version 2 counted old lines of big transcripts again, so they're dropped.
    #[serde(default)]
    version: u32,
    /// When these totals started (epoch ms): a reader takes differences, and a new `since` starts afresh.
    pub since: i64,
    /// When the last round ran.
    last_round: i64,
    /// Account UUID → model → totals.
    pub totals: BTreeMap<String, BTreeMap<String, Counts>>,
    files: HashMap<String, FileState>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

const SEEN: usize = 64;
const VERSION: u32 = 2;
/// At most this much of one file is read in a round: a huge backlog is read over several.
const READ_MAX: u64 = 64 << 20;
/// A file untouched this long is forgotten.
const FORGET_MS: i64 = 7 * 24 * 3600 * 1000;

impl Tally {
    pub fn open(path: &Path, now: i64) -> Tally {
        let mut t: Tally = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if t.since == 0 || t.version < VERSION {
            t = Tally { version: VERSION, since: now, last_round: now, ..Default::default() };
        }
        t.path = Some(path.to_path_buf());
        t
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let tmp = path.with_extension("json.tmp");
        let saved = serde_json::to_vec(self).ok().is_some_and(|b| std::fs::write(&tmp, b).is_ok());
        if !saved || std::fs::rename(&tmp, path).is_err() {
            tracing::warn!("couldn't save {}", path.display());
        }
    }

    /// One round: each session's transcripts (session ID, its account's UUID, its folder) under `projects`. Answers
    /// the accounts whose totals changed.
    pub fn round(&mut self, projects: &Path, sessions: &[(String, String, Option<String>)], now: i64) -> Vec<String> {
        let cutoff = self.last_round;
        let mut changed = std::collections::BTreeSet::new();
        for (id, account, cwd) in sessions {
            for file in transcripts(projects, id, cwd.as_deref()) {
                let key = file.display().to_string();
                let fresh = !self.files.contains_key(&key);
                let state = self.files.entry(key).or_default();
                if fresh {
                    state.after = Some(cutoff);
                }
                let added = read_new(&file, state, now, READ_MAX);
                if added.is_empty() {
                    continue;
                }
                let totals = self.totals.entry(account.clone()).or_default();
                for (model, c) in added {
                    let t = totals.entry(model).or_default();
                    t.input += c.input;
                    t.output += c.output;
                    t.cache_read += c.cache_read;
                    t.cache_write += c.cache_write;
                }
                changed.insert(account.clone());
            }
        }
        self.files.retain(|_, f| now - f.touched < FORGET_MS);
        self.last_round = now;
        self.save();
        changed.into_iter().collect()
    }
}

/// Claude Code's folder name for a working directory: every character that isn't a letter or digit becomes `-`.
fn folder_of(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// A session's transcript and its subagents' files: in its folder's directory when that exists, else searched for.
fn transcripts(projects: &Path, id: &str, cwd: Option<&str>) -> Vec<PathBuf> {
    let name = format!("{id}.jsonl");
    let mut dirs: Vec<PathBuf> =
        cwd.map(|c| projects.join(folder_of(c))).filter(|d| d.join(&name).exists()).into_iter().collect();
    if dirs.is_empty() {
        dirs = std::fs::read_dir(projects)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|d| d.join(&name).exists())
            .collect();
    }
    let mut out = vec![];
    for d in dirs {
        out.push(d.join(&name));
        let subagents = d.join(id).join("subagents");
        for e in std::fs::read_dir(subagents).into_iter().flatten().flatten() {
            if e.path().extension().is_some_and(|x| x == "jsonl") {
                out.push(e.path());
            }
        }
    }
    out
}

/// The usage in a file's lines after `state.offset` (whole lines only, at most `max` bytes), by model. While
/// `state.after` is set, only lines stamped after it count: a file seen for the first time, until it's been read to
/// its end.
fn read_new(path: &Path, state: &mut FileState, now: i64, max: u64) -> BTreeMap<String, Counts> {
    let mut out: BTreeMap<String, Counts> = BTreeMap::new();
    let Ok(mut f) = std::fs::File::open(path) else { return out };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len < state.offset {
        // Rewritten from the start: read it again, counting only what's new since it was last read.
        state.offset = 0;
        state.after = Some(state.touched);
    }
    if len == state.offset || f.seek(SeekFrom::Start(state.offset)).is_err() {
        return out;
    }
    let mut buf = vec![];
    if f.take(max).read_to_end(&mut buf).is_err() {
        return out;
    }
    let Some(end) = buf.iter().rposition(|b| *b == b'\n') else { return out };
    state.offset += end as u64 + 1;
    state.touched = now;
    let after = state.after;
    if state.offset >= len {
        state.after = None;
    }
    for line in buf[..end].split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
        if v["type"] != "assistant" {
            continue;
        }
        let m = &v["message"];
        let usage = &m["usage"];
        let Some(model) = m["model"].as_str().filter(|s| !s.is_empty() && *s != "<synthetic>") else { continue };
        if let Some(after) = after {
            let at = v["timestamp"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok());
            if at.is_none_or(|t| t.as_millisecond() <= after) {
                continue;
            }
        }
        if let Some(id) = m["id"].as_str() {
            let key = format!("{id}:{}", v["requestId"].as_str().unwrap_or_default());
            if state.seen.contains(&key) {
                continue;
            }
            state.seen.push_back(key);
            if state.seen.len() > SEEN {
                state.seen.pop_front();
            }
        }
        let n = |k: &str| usage[k].as_u64().unwrap_or(0);
        let c = out.entry(model.to_string()).or_default();
        c.input += n("input_tokens");
        c.output += n("output_tokens");
        c.cache_read += n("cache_read_input_tokens");
        c.cache_write += n("cache_creation_input_tokens");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str, ts: &str, model: &str, input: u64, output: u64) -> String {
        serde_json::json!({"type": "assistant", "timestamp": ts, "requestId": "r",
            "message": {"id": id, "model": model, "usage": {"input_tokens": input, "output_tokens": output,
                "cache_read_input_tokens": 1000, "cache_creation_input_tokens": 10}}})
        .to_string()
            + "\n"
    }

    #[test]
    fn totals_count_each_message_once_and_only_new_lines() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let folder = projects.join(folder_of("/home/me/code/app"));
        std::fs::create_dir_all(folder.join("s1/subagents")).unwrap();
        let t0 = "2026-12-01T05:00:00Z".parse::<jiff::Timestamp>().unwrap().as_millisecond();
        // An old line (before the tally started) and a new one written twice (two content blocks of one message).
        std::fs::write(
            folder.join("s1.jsonl"),
            line("m0", "2026-12-01T04:00:00Z", "claude-opus-5-5", 5, 5)
                + &line("m1", "2026-12-01T05:01:00Z", "claude-opus-5-5", 100, 20)
                + &line("m1", "2026-12-01T05:01:00Z", "claude-opus-5-5", 100, 20)
                + "{\"type\":\"user\"}\n"
                + "{\"partial",
        )
        .unwrap();
        std::fs::write(
            folder.join("s1/subagents/a.jsonl"),
            line("m2", "2026-12-01T05:02:00Z", "claude-haiku-5-5", 7, 3),
        )
        .unwrap();
        let mut t = Tally::open(&dir.path().join("tokens.json"), t0);
        let sessions = vec![("s1".to_string(), "acct".to_string(), Some("/home/me/code/app".to_string()))];
        assert_eq!(t.round(&projects, &sessions, t0 + 300_000), vec!["acct"]);
        let opus = &t.totals["acct"]["claude-opus-5-5"];
        assert_eq!((opus.input, opus.output, opus.cache_read, opus.cache_write), (100, 20, 1000, 10));
        assert_eq!(t.totals["acct"]["claude-haiku-5-5"].input, 7);

        // Nothing new: nothing changes. The partial line, finished, counts once.
        assert!(t.round(&projects, &sessions, t0 + 600_000).is_empty());
        let mut f = std::fs::OpenOptions::new().append(true).open(folder.join("s1.jsonl")).unwrap();
        use std::io::Write;
        f.write_all(b"\":1}\n").unwrap();
        f.write_all(line("m3", "2026-12-01T05:11:00Z", "claude-opus-5-5", 1, 1).as_bytes()).unwrap();
        t.round(&projects, &sessions, t0 + 900_000);
        assert_eq!(t.totals["acct"]["claude-opus-5-5"].input, 101);

        // Kept across a restart: the same since, the same offsets.
        let mut again = Tally::open(&dir.path().join("tokens.json"), t0 + 999_000);
        assert_eq!(again.since, t0);
        assert!(again.round(&projects, &sessions, t0 + 1_200_000).is_empty());
        assert_eq!(again.totals["acct"]["claude-opus-5-5"].input, 101);
    }

    #[test]
    fn a_big_file_read_over_several_rounds_counts_only_lines_after_counting_started() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let t0 = "2026-12-01T05:00:00Z".parse::<jiff::Timestamp>().unwrap().as_millisecond();
        // Twenty old messages, then one new one.
        let mut text = String::new();
        for i in 0..20 {
            text += &line(&format!("old{i}"), "2026-12-01T04:00:00Z", "claude-opus-5-5", 1000, 0);
        }
        text += &line("new", "2026-12-01T05:01:00Z", "claude-opus-5-5", 7, 0);
        std::fs::write(&path, &text).unwrap();
        let mut state = FileState { after: Some(t0), ..Default::default() };
        // A few lines a round: the old ones never count, however many rounds it takes.
        let mut input = 0;
        for _ in 0..50 {
            for c in read_new(&path, &mut state, t0, 600).values() {
                input += c.input;
            }
        }
        assert_eq!(input, 7);
        assert!(state.after.is_none(), "read to its end: everything after counts from now on");
    }

    #[test]
    fn totals_kept_by_an_older_version_start_afresh() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tokens.json");
        std::fs::write(&file, r#"{"since": 5, "lastRound": 5, "totals": {"a": {"m": {"input": 9, "output": 0, "cacheRead": 0, "cacheWrite": 0}}}, "files": {}}"#).unwrap();
        let t = Tally::open(&file, 1000);
        assert_eq!(t.since, 1000);
        assert!(t.totals.is_empty());
    }

    #[test]
    fn a_session_whose_folder_is_unknown_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(projects.join("-elsewhere")).unwrap();
        std::fs::write(projects.join("-elsewhere/s2.jsonl"), "").unwrap();
        assert_eq!(transcripts(&projects, "s2", Some("/not/here")), vec![projects.join("-elsewhere/s2.jsonl")]);
    }
}
