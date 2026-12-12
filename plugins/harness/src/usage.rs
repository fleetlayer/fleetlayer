//! Usage readings for the agents' accounts, in the shapes the control plane keeps as history (the same as
//! `claude.usage`):
//!
//! - `<harness>.usage`, keyed by the account's stable ID: `{fiveHour?, sevenDay?, models?, at, source, email?, tier?}`,
//!   each window `{pct: 0-100, resetsAt: ISO}`, named by its length (300 minutes `fiveHour`, 10080 `sevenDay`, any
//!   other under `models`). Codex's ChatGPT accounts have them; pi exposes none.
//! - `<harness>.tokens`, keyed the same way: `{since, models: {<model>: {input, output, cacheRead, cacheWrite,
//!   costUsd?}}}`, the running totals of this node's sessions. They only go up; a restart gives a new `since`.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Seek};
use std::path::{Path, PathBuf};

use fleetlayer_protocol::ext::Reading;
use jiff::Timestamp;
use serde_json::{Map, Value, json};

/// One model's running totals.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Totals {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// Known only where the harness prices its own calls (pi).
    pub cost_usd: Option<f64>,
}

impl Totals {
    fn add(&mut self, o: &Totals) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        if let Some(c) = o.cost_usd {
            self.cost_usd = Some(self.cost_usd.unwrap_or(0.0) + c);
        }
    }

    fn json(&self) -> Value {
        let mut v = json!({"input": self.input, "output": self.output, "cacheRead": self.cache_read,
            "cacheWrite": self.cache_write});
        if let Some(c) = self.cost_usd {
            v["costUsd"] = json!((c * 1_000_000.0).round() / 1_000_000.0);
        }
        v
    }
}

/// A `<harness>.tokens` reading: the totals per model since `since`.
pub fn tokens_reading(harness: &str, key: &str, since: Timestamp, models: &BTreeMap<String, Totals>) -> Reading {
    let models: Map<String, Value> = models.iter().map(|(m, t)| (m.clone(), t.json())).collect();
    Reading {
        kind: format!("{harness}.tokens"),
        key: key.into(),
        at: Timestamp::now(),
        node: None,
        data: json!({"since": since.as_millisecond(), "models": models}),
    }
}

/// A `codex.usage` reading from `account/read` and `account/rateLimits/read` in a session's daemon
/// ([`fleetlayer_plugin::codex_usage::reading`], source `session`).
pub fn codex_usage(account: &Value, limits: &Value) -> Option<Reading> {
    fleetlayer_plugin::codex_usage::reading(account, limits, "session")
}

/// Codex's token counts for a thread (`ThreadTokenUsage.total`) as totals.
pub fn codex_totals(total: &Value) -> Totals {
    let n = |k: &str| total[k].as_u64().unwrap_or(0);
    Totals {
        input: n("inputTokens").saturating_sub(n("cachedInputTokens")),
        output: n("outputTokens"),
        cache_read: n("cachedInputTokens"),
        cache_write: n("cacheWriteInputTokens"),
        cost_usd: None,
    }
}

/// One file's totals so far, per provider and model.
type ByModel = HashMap<(String, String), Totals>;

/// pi's token counts, read from its session files as they grow: each assistant message's usage (`input`, `output`,
/// `cacheRead`, `cacheWrite`, `cost.total`), per provider (the key: pi names no account for an API key) and model.
#[derive(Default)]
pub struct PiTokens {
    /// Each file read so far: how far, and what it held up to there.
    files: HashMap<PathBuf, (u64, ByModel)>,
}

impl PiTokens {
    /// Read what's new in the session files under `sessions`; true when anything was counted.
    pub fn scan(&mut self, sessions: &Path) -> bool {
        let mut changed = false;
        let dirs = std::fs::read_dir(sessions).into_iter().flatten().flatten().map(|e| e.path());
        for dir in dirs.filter(|d| d.is_dir()) {
            let files = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path());
            for f in files.filter(|f| f.extension().is_some_and(|x| x == "jsonl")) {
                changed |= self.read(&f);
            }
        }
        changed
    }

    fn read(&mut self, path: &Path) -> bool {
        let Ok(len) = std::fs::metadata(path).map(|m| m.len()) else { return false };
        let entry = self.files.entry(path.to_path_buf()).or_default();
        if len < entry.0 {
            *entry = Default::default(); // rewritten: count it again
        }
        if len == entry.0 {
            return false;
        }
        let Ok(mut f) = std::fs::File::open(path) else { return false };
        if f.seek(std::io::SeekFrom::Start(entry.0)).is_err() {
            return false;
        }
        let mut reader = std::io::BufReader::new(f);
        let mut changed = false;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                // A line still being written: read it next time.
                Ok(_) if !line.ends_with('\n') => break,
                Ok(n) => {
                    entry.0 += n as u64;
                    let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                    let m = &v["message"];
                    if v["type"] != "message" || m["role"] != "assistant" || !m["usage"].is_object() {
                        continue;
                    }
                    let u = &m["usage"];
                    let n = |k: &str| u[k].as_u64().unwrap_or(0);
                    let t = Totals {
                        input: n("input"),
                        output: n("output"),
                        cache_read: n("cacheRead"),
                        cache_write: n("cacheWrite"),
                        cost_usd: u["cost"]["total"].as_f64(),
                    };
                    let provider = m["provider"].as_str().unwrap_or("unknown").to_string();
                    let model = m["model"].as_str().unwrap_or("unknown").to_string();
                    entry.1.entry((provider, model)).or_default().add(&t);
                    changed = true;
                }
            }
        }
        changed
    }

    /// The totals per provider, then per model.
    pub fn totals(&self) -> BTreeMap<String, BTreeMap<String, Totals>> {
        let mut out: BTreeMap<String, BTreeMap<String, Totals>> = BTreeMap::new();
        for (_, by) in self.files.values() {
            for ((provider, model), t) in by {
                out.entry(provider.clone()).or_default().entry(model.clone()).or_default().add(t);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_token_counts_split_cached_input_out() {
        let t = codex_totals(
            &json!({"inputTokens": 100, "cachedInputTokens": 40, "outputTokens": 10, "reasoningOutputTokens": 4, "totalTokens": 110}),
        );
        assert_eq!(t, Totals { input: 60, output: 10, cache_read: 40, cache_write: 0, cost_usd: None });
        let since: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
        let r = tokens_reading("codex", "acct-1", since, &BTreeMap::from([("gpt-6".to_string(), t)]));
        assert_eq!(r.kind, "codex.tokens");
        assert_eq!(
            r.data,
            json!({"since": since.as_millisecond(), "models": {"gpt-6": {"input": 60, "output": 10, "cacheRead": 40, "cacheWrite": 0}}})
        );
    }

    #[test]
    fn pi_counts_its_assistant_messages_as_the_files_grow() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("--w--");
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("s.jsonl");
        // The real pi 1.7 fixture: 9 assistant messages on the fake model, 10 in and 5 out each, cost 0.
        let real = include_str!("../fixtures/pi-1.7-branched-compacted.jsonl");
        std::fs::write(&f, real).unwrap();
        let mut p = PiTokens::default();
        assert!(p.scan(d.path()));
        let fake = p.totals()["fake"]["fake"];
        let messages = real.lines().filter(|l| l.contains("\"role\":\"assistant\"")).count() as u64;
        assert_eq!((fake.input, fake.output, fake.cost_usd), (10 * messages, 5 * messages, Some(0.0)));
        assert!(!p.scan(d.path()), "nothing new");
        // A priced message appended, and half a line still being written.
        let priced = r#"{"type":"message","message":{"role":"assistant","provider":"anthropic","model":"claude-sonnet-5-5","usage":{"input":1000,"output":200,"cacheRead":5000,"cacheWrite":100,"cost":{"total":0.0123}}}}"#;
        let mut text = std::fs::read_to_string(&f).unwrap();
        text.push_str(priced);
        text.push('\n');
        text.push_str(r#"{"type":"message","message":{"role":"assist"#);
        std::fs::write(&f, &text).unwrap();
        assert!(p.scan(d.path()));
        let a = p.totals()["anthropic"]["claude-sonnet-5-5"];
        assert_eq!((a.input, a.output, a.cache_read, a.cache_write, a.cost_usd), (1000, 200, 5000, 100, Some(0.0123)));
        assert_eq!(p.totals()["fake"]["fake"].input, 10 * messages, "counted once");
    }
}
