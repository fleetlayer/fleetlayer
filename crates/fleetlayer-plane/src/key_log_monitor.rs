//! What the owner's key log monitor (`fleetlayer plane root key-log check`, sc-11086) leaves behind for the device's
//! health: one file per control plane, `key-log-monitor/<plane>.json` in the command line's state folder. The command
//! line writes it after every run; the node on the same device reads it, so a monitor that stopped running (a cron
//! job that died quietly) shows on the node's health like one that found something.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The folder the monitor's files live in, under the command line's state folder.
pub const FOLDER: &str = "key-log-monitor";
/// How often a run is expected when the person doesn't say: once a day.
pub const DEFAULT_EVERY: i64 = 24 * 3600;

/// One control plane's monitor: where it stands after its last run. The rest of its state (the checkpoint it kept, the
/// witnesses it pinned) is in the same file, the command line's alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// The control plane's ID and the address it was checked at.
    pub plane: String,
    pub url: String,
    /// How often the person runs it, in seconds: a clean run older than twice this is a problem.
    pub every: i64,
    /// The last run that read the log through, found or not, and the last one that found nothing.
    #[serde(default)]
    pub checked_at: i64,
    #[serde(default)]
    pub clean_at: i64,
    /// What the last run found: none when it was clean or couldn't check.
    #[serde(default)]
    pub findings: Vec<String>,
    /// Its witnesses were pinned as none, on purpose (`--no-witnesses`).
    #[serde(default)]
    pub no_witnesses: bool,
    /// Why the last run couldn't check, when it couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchecked: Option<String>,
}

impl Health {
    /// The problem to show on the device's health at `now`, if any.
    pub fn problem(&self, now: i64) -> Option<String> {
        let every = if self.every > 0 { self.every } else { DEFAULT_EVERY };
        let run = format!("fleetlayer plane root key-log check --url {}", plain(&self.url));
        let plane = plain(&self.plane);
        if !self.findings.is_empty() {
            let first = plain(&self.findings[0]);
            let more = if self.findings.len() > 1 {
                format!(" (and {} more)", self.findings.len() - 1)
            } else {
                String::new()
            };
            return Some(format!(
                "the key log monitor found a problem with control plane {plane}: {first}{more}. Run `{run}` for all of it"
            ));
        }
        if now - self.clean_at <= 2 * every {
            // Said on purpose, and said here so it isn't forgotten: a log nobody cosigns can show this device a view
            // of its own.
            return self.no_witnesses.then(|| {
                format!(
                    "the key log monitor checks control plane {plane}'s log without witnesses (pinned with \
                     --no-witnesses), so it can't catch a log shown differently to someone else"
                )
            });
        }
        let since =
            if self.clean_at == 0 { "ever".to_string() } else { format!("in {} h", (now - self.clean_at) / 3600) };
        let why = self
            .unchecked
            .as_deref()
            .map(|u| format!(" (its last run couldn't check: {})", plain(u)))
            .unwrap_or_default();
        Some(format!(
            "the key log monitor hasn't checked control plane {plane} cleanly {since}, though it's meant to run every {} h{why}: \
             run `{run}`, and check its schedule",
            every / 3600
        ))
    }
}

/// The file for control plane `plane` under `state`.
pub fn path(state: &Path, plane: &str) -> PathBuf {
    state.join(FOLDER).join(format!("{plane}.json"))
}

/// The problems every monitor file under `state` shows at `now`; a file that can't be read is one too.
pub fn problems(state: &Path, now: i64) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(state.join(FOLDER)) else { return vec![] };
    let mut out = vec![];
    let mut files: Vec<PathBuf> =
        dir.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    files.sort();
    for f in files {
        match std::fs::read(&f)
            .map_err(|e| e.to_string())
            .and_then(|b| serde_json::from_slice::<Health>(&b).map_err(|e| e.to_string()))
        {
            Ok(h) => out.extend(h.problem(now)),
            Err(e) => out.push(format!("the key log monitor's file {} can't be read: {}", f.display(), plain(&e))),
        }
    }
    out
}

/// At most 300 characters, control characters as spaces: what the plane said can't shape the health line.
fn plain(s: &str) -> String {
    let mut out: String = s.chars().take(300).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if s.chars().count() > 300 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h() -> Health {
        Health { plane: "fp_x".into(), url: "https://plane.test".into(), every: 3600, ..Default::default() }
    }

    #[test]
    fn a_monitor_that_stopped_shows_like_one_that_found_something() {
        let now = 100_000;
        let mut ok = h();
        ok.clean_at = now - 7000;
        assert_eq!(ok.problem(now), None, "within twice its schedule");
        ok.clean_at = now - 7300;
        assert!(ok.problem(now).unwrap().contains("hasn't checked control plane fp_x cleanly in 2 h"));
        let never = h();
        assert!(never.problem(now).unwrap().contains("cleanly ever"));
        let mut unchecked = h();
        unchecked.unchecked = Some("the plane didn't answer\n".into());
        assert!(unchecked.problem(now).unwrap().contains("couldn't check: the plane didn't answer "));
        let mut alone = h();
        alone.clean_at = now;
        alone.no_witnesses = true;
        assert!(alone.problem(now).unwrap().contains("fp_x's log without witnesses"));
        let mut found = h();
        found.clean_at = now;
        found.findings = vec!["a gap\u{1b}[31m".into(), "another".into()];
        let p = found.problem(now).unwrap();
        assert!(p.contains("found a problem with control plane fp_x: a gap [31m (and 1 more)"), "{p}");
    }

    #[test]
    fn every_file_is_read_and_a_broken_one_is_a_problem() {
        let dir = tempfile::tempdir().unwrap();
        assert!(problems(dir.path(), 0).is_empty(), "no monitor, nothing to say");
        std::fs::create_dir_all(dir.path().join(FOLDER)).unwrap();
        let mut a = h();
        a.clean_at = 50;
        std::fs::write(path(dir.path(), "fp_a"), serde_json::to_vec(&a).unwrap()).unwrap();
        std::fs::write(path(dir.path(), "fp_b"), b"{").unwrap();
        let p = problems(dir.path(), 100);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("fp_b.json can't be read"));
        assert_eq!(problems(dir.path(), 50 + 7201).len(), 2);
    }
}
