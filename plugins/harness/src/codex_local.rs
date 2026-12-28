//! Codex sessions that run their agent in-process (sc-12681): a TUI started by hand with no daemon (`codex`, `codex
//! resume <id>`), which the app-server daemon never sees. Such a TUI keeps its rollout file open while it runs, so the
//! rollouts some live Codex process holds open, and that no daemon serves, are its sessions. Each is read from its
//! rollout alone: its folder and model, and whether a turn is running. The node joins it to its terminal pane by folder,
//! reads its transcript from the same file, and types messages into the pane: nothing reaches into the process.

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use fleetlayer_protocol::ext::Status;
use serde_json::Value;

/// A session found from its rollout.
#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    pub id: String,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub status: Status,
    /// Its terminal pane (`HERDR_PANE_ID` in the TUI's environment), so the node joins it to that pane and no other.
    pub address: Option<String>,
}

/// The in-process sessions under `codex_home` (the rollouts a Codex process other than the app-server holds open,
/// without the threads in `served`, the daemon's own), and the command lines of every Codex TUI running now (not the
/// app-server): a TUI the daemon serves, opened with `codex resume <id>`, names its thread there
/// ([`crate::codex::Follower::set_tuis`]).
pub fn scan(codex_home: &Path, served: &HashSet<String>) -> (Vec<Local>, Vec<String>) {
    let procs: Vec<Proc> = open_files().into_iter().filter(|p| !p.args.contains("app-server")).collect();
    let tuis = procs.iter().map(|p| p.args.clone()).collect();
    (local(&codex_home.join("sessions"), procs, served), tuis)
}

fn local(root: &Path, procs: Vec<Proc>, served: &HashSet<String>) -> Vec<Local> {
    let mut out: BTreeMap<String, Local> = BTreeMap::new();
    for (path, address) in held(root, procs) {
        let Some(mut l) = read(&path) else { continue };
        l.address = address;
        if !served.contains(&l.id) {
            out.insert(l.id.clone(), l);
        }
    }
    out.into_values().collect()
}

/// Scans in a row a session may be missing from before it's dropped. One scan can miss a TUI that still runs (`lsof`
/// answering late or in part); dropped at once, its pane split off as an entry of its own under the same tab until the
/// next scan, and messages and check-ins went to that entry (sc-12859).
const MISSES: u8 = 2;

/// `found`, with each session of `held` it misses kept for up to [`MISSES`] scans in a row, unless the daemon serves its
/// thread now. `missed` counts each one's misses.
pub fn keep_missed(
    held: &[Local],
    mut found: Vec<Local>,
    served: &HashSet<String>,
    missed: &mut std::collections::HashMap<String, u8>,
) -> Vec<Local> {
    missed.retain(|id, _| held.iter().any(|l| &l.id == id) && !found.iter().any(|l| &l.id == id));
    for l in held {
        if found.iter().any(|f| f.id == l.id) || served.contains(&l.id) {
            continue;
        }
        let n = missed.entry(l.id.clone()).or_insert(0);
        *n += 1;
        if *n <= MISSES {
            found.push(l.clone());
        } else {
            missed.remove(&l.id);
        }
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

/// The rollouts under `root` that a running Codex TUI holds open (never the daemon's: `codex app-server`), each with
/// the TUI's pane.
fn held(root: &Path, procs: Vec<Proc>) -> Vec<(PathBuf, Option<String>)> {
    let mut out = BTreeMap::new();
    for p in procs {
        for f in p.files.into_iter().filter(|f| is_rollout(root, f)) {
            out.insert(f, p.pane.clone());
        }
    }
    out.into_iter().collect()
}

/// One of this user's Codex processes.
struct Proc {
    args: String,
    files: Vec<PathBuf>,
    /// `HERDR_PANE_ID` from its environment.
    pane: Option<String>,
}

/// The pane ID in an environment's `NAME=value` entries.
fn pane_of<'a>(env: impl Iterator<Item = &'a str>) -> Option<String> {
    env.filter_map(|e| e.strip_prefix("HERDR_PANE_ID=")).find(|v| !v.is_empty()).map(str::to_string)
}

fn is_rollout(root: &Path, f: &Path) -> bool {
    f.starts_with(root)
        && f.extension().is_some_and(|e| e == "jsonl")
        && f.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-"))
}

/// Each of this user's Codex processes: its command line, the files it has open and its pane.
#[cfg(target_os = "linux")]
fn open_files() -> Vec<Proc> {
    let me = my_uid();
    let Ok(procs) = std::fs::read_dir("/proc") else { return vec![] };
    let mut out = vec![];
    for p in procs.flatten() {
        let dir = p.path();
        if !p.file_name().to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        // Only this user's processes: another's fds aren't readable anyway, and never ours to list.
        if std::fs::metadata(&dir).map(|m| std::os::unix::fs::MetadataExt::uid(&m)).ok() != Some(me) {
            continue;
        }
        let Ok(cmd) = std::fs::read(dir.join("cmdline")) else { continue };
        let args = String::from_utf8_lossy(&cmd).replace('\0', " ");
        let exe = args.split(' ').next().unwrap_or("");
        if !Path::new(exe).file_name().is_some_and(|n| n == "codex") {
            continue;
        }
        let files = std::fs::read_dir(dir.join("fd"))
            .map(|fds| fds.flatten().filter_map(|fd| std::fs::read_link(fd.path()).ok()).collect())
            .unwrap_or_default();
        let env = std::fs::read(dir.join("environ")).unwrap_or_default();
        let pane = pane_of(String::from_utf8_lossy(&env).split('\0'));
        out.push(Proc { args, files, pane });
    }
    out
}

/// This process's user, from its own /proc entry (no libc call needed).
#[cfg(target_os = "linux")]
fn my_uid() -> u32 {
    std::fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m)).unwrap_or(u32::MAX)
}

/// Each of this user's Codex processes: its command line, the files it has open and its pane, from `lsof` and `ps`
/// (`-E` adds a process's environment to its command line, for the user's own processes).
#[cfg(not(target_os = "linux"))]
fn open_files() -> Vec<Proc> {
    let user = std::env::var("USER").unwrap_or_default();
    let Ok(o) =
        std::process::Command::new("lsof").args(["-n", "-w", "-F", "pn", "-c", "codex", "-u", &user, "-a"]).output()
    else {
        return vec![];
    };
    let mut by_pid: BTreeMap<u32, Vec<PathBuf>> = BTreeMap::new();
    let mut pid = 0;
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().unwrap_or(0);
        } else if let Some(n) = line.strip_prefix('n')
            && pid != 0
        {
            by_pid.entry(pid).or_default().push(PathBuf::from(n));
        }
    }
    by_pid
        .into_iter()
        .map(|(pid, files)| {
            let args = std::process::Command::new("ps")
                .args(["-ww", "-E", "-o", "args=", "-p", &pid.to_string()])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            let pane = pane_of(args.split(' '));
            Proc { args, files, pane }
        })
        .collect()
}

/// How much of a rollout's end is read for its status and model: a turn's last records are near the end.
const TAIL: u64 = 256 * 1024;
/// The most read of a rollout's first record (its session, with Codex's instructions).
const FIRST: u64 = 1024 * 1024;

/// A session from its rollout: the first record names it and its folder; the last task event says whether a turn is
/// running, and the last turn context its model.
pub fn read(path: &Path) -> Option<Local> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut first = String::new();
    std::io::BufReader::new((&f).take(FIRST)).read_line(&mut first).ok()?;
    let meta: Value = serde_json::from_str(&first).ok()?;
    if meta["type"] != "session_meta" {
        return None;
    }
    let p = &meta["payload"];
    // An ID like every other session's, and the file's own: the transcript is found by the name's `-<id>.jsonl`.
    let id = p["id"].as_str().filter(|id| crate::check_id(id).is_ok())?.to_string();
    if !path.file_name()?.to_str()?.ends_with(&format!("-{id}.jsonl")) {
        return None;
    }
    // A subagent's thread shows on its parent's session, as the daemon's do.
    if p["source"].get("subagent").is_some() {
        return None;
    }
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut tail = String::new();
    f.read_to_string(&mut tail).ok()?;
    let (status, model) = state(&tail);
    Some(Local { id, cwd: p["cwd"].as_str().map(str::to_string), model, status, address: None })
}

/// Whether the rollout's last turn is running, and the model it last ran, from its tail.
fn state(tail: &str) -> (Status, Option<String>) {
    let mut status = Status::Idle;
    let mut model = None;
    for line in tail.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        match (v["type"].as_str(), v["payload"]["type"].as_str()) {
            (Some("event_msg"), Some("task_started")) => status = Status::Working,
            (Some("event_msg"), Some("task_complete" | "turn_aborted")) => status = Status::Idle,
            (Some("turn_context"), _) => model = v["payload"]["model"].as_str().map(str::to_string).or(model),
            _ => {}
        }
    }
    (status, model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rollout(dir: &Path, lines: &[Value]) -> PathBuf {
        let p = dir.join("rollout-2026-12-12T19-45-57-t1.jsonl");
        let _ = std::fs::remove_file(&p);
        std::fs::write(&p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        p
    }

    fn meta(source: Value) -> Value {
        json!({"type": "session_meta", "payload": {"id": "t1", "cwd": "/work/quant", "source": source}})
    }

    #[test]
    fn a_rollout_names_its_session_folder_model_and_whether_a_turn_runs() {
        let d = tempfile::tempdir().unwrap();
        let started = json!({"type": "event_msg", "payload": {"type": "task_started"}});
        let context = json!({"type": "turn_context", "payload": {"model": "gpt-6"}});
        let done = json!({"type": "event_msg", "payload": {"type": "task_complete"}});
        let p = rollout(d.path(), &[meta(json!("cli")), started.clone(), context.clone()]);
        let l = read(&p).unwrap();
        assert_eq!(
            (l.id.as_str(), l.cwd.as_deref(), l.model.as_deref(), l.status),
            ("t1", Some("/work/quant"), Some("gpt-6"), Status::Working)
        );
        let p = rollout(d.path(), &[meta(json!("cli")), started, context, done]);
        assert_eq!(read(&p).unwrap().status, Status::Idle);
        let aborted = json!({"type": "event_msg", "payload": {"type": "turn_aborted"}});
        let p = rollout(d.path(), &[meta(json!("cli")), aborted]);
        assert_eq!(read(&p).unwrap().status, Status::Idle, "an interrupted turn has ended");
    }

    #[test]
    fn a_subagents_rollout_and_a_file_that_isnt_a_rollout_are_no_session() {
        let d = tempfile::tempdir().unwrap();
        let p = rollout(d.path(), &[meta(json!({"subagent": {"thread_spawn": {"parent_thread_id": "t0"}}}))]);
        assert!(read(&p).is_none());
        let p = rollout(d.path(), &[json!({"type": "response_item", "payload": {}})]);
        assert!(read(&p).is_none());
        // An ID that isn't a session ID, or isn't the file's own, is no session.
        let p = rollout(d.path(), &[json!({"type": "session_meta", "payload": {"id": "@w1:p1", "cwd": "/w"}})]);
        assert!(read(&p).is_none());
        let p = rollout(d.path(), &[json!({"type": "session_meta", "payload": {"id": "t2", "cwd": "/w"}})]);
        assert!(read(&p).is_none(), "the file is t1's");
        let root = Path::new("/home/a/.codex/sessions");
        assert!(is_rollout(root, Path::new("/home/a/.codex/sessions/2026/12/12/rollout-x-t1.jsonl")));
        assert!(!is_rollout(root, Path::new("/home/a/.codex/sessions/2026/12/12/other.jsonl")));
        assert!(!is_rollout(root, Path::new("/home/a/elsewhere/rollout-x-t1.jsonl")));
    }

    #[test]
    fn a_tuis_pane_comes_from_its_environment() {
        assert_eq!(pane_of(["PATH=/bin", "HERDR_PANE_ID=w1:pM"].into_iter()).as_deref(), Some("w1:pM"));
        assert_eq!(pane_of(["HERDR_PANE_ID=", "TERM=x"].into_iter()), None);
    }

    #[test]
    fn a_session_one_scan_misses_stays_until_it_misses_three() {
        let l = |id: &str| Local {
            id: id.into(),
            cwd: Some("/w".into()),
            model: None,
            status: Status::Idle,
            address: Some("w1:p1".into()),
        };
        let (none, mut missed) = (HashSet::new(), std::collections::HashMap::new());
        let mut held = vec![l("a"), l("b")];
        for scan in 1..=3 {
            held = keep_missed(&held, vec![l("b")], &none, &mut missed);
            let ids: Vec<&str> = held.iter().map(|l| l.id.as_str()).collect();
            assert_eq!(ids, if scan < 3 { vec!["a", "b"] } else { vec!["b"] }, "scan {scan}");
        }
        assert!(missed.is_empty(), "nothing left counted");
        // Found again after a miss: its count starts over.
        let mut held = vec![l("a")];
        held = keep_missed(&held, vec![], &none, &mut missed);
        held = keep_missed(&held, vec![l("a")], &none, &mut missed);
        assert!(missed.is_empty());
        held = keep_missed(&held, vec![], &none, &mut missed);
        assert_eq!(held.len(), 1, "a fresh first miss");
        // The daemon serving it now: gone from here at once.
        let served: HashSet<String> = ["a".to_string()].into();
        assert!(keep_missed(&held, vec![], &served, &mut missed).is_empty());
    }

    #[test]
    fn a_thread_the_daemon_serves_isnt_listed_twice() {
        // This test's own process is no Codex: nothing is held open, so nothing is listed.
        let d = tempfile::tempdir().unwrap();
        assert!(scan(d.path(), &HashSet::from(["t1".to_string()])).0.is_empty());
    }
}
