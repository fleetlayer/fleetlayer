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
}

/// The in-process sessions under `codex_home`: the rollouts a Codex process other than the app-server holds open,
/// without the threads in `served` (the daemon's own).
pub fn sessions(codex_home: &Path, served: &HashSet<String>) -> Vec<Local> {
    let root = codex_home.join("sessions");
    let mut out: BTreeMap<String, Local> = BTreeMap::new();
    for path in held(&root) {
        let Some(l) = read(&path) else { continue };
        if !served.contains(&l.id) {
            out.insert(l.id.clone(), l);
        }
    }
    out.into_values().collect()
}

/// The rollouts under `root` that a running Codex TUI holds open (never the daemon's: `codex app-server`).
fn held(root: &Path) -> Vec<PathBuf> {
    open_files()
        .into_iter()
        .filter(|(args, _)| !args.contains("app-server"))
        .flat_map(|(_, files)| files)
        .filter(|f| is_rollout(root, f))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn is_rollout(root: &Path, f: &Path) -> bool {
    f.starts_with(root)
        && f.extension().is_some_and(|e| e == "jsonl")
        && f.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-"))
}

/// Each of this user's Codex processes: its command line and the files it has open.
#[cfg(target_os = "linux")]
fn open_files() -> Vec<(String, Vec<PathBuf>)> {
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
        out.push((args, files));
    }
    out
}

/// This process's user, from its own /proc entry (no libc call needed).
#[cfg(target_os = "linux")]
fn my_uid() -> u32 {
    std::fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m)).unwrap_or(u32::MAX)
}

/// Each of this user's Codex processes: its command line and the files it has open, from `lsof` and `ps`.
#[cfg(not(target_os = "linux"))]
fn open_files() -> Vec<(String, Vec<PathBuf>)> {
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
                .args(["-o", "args=", "-p", &pid.to_string()])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            (args, files)
        })
        .collect()
}

/// How much of a rollout's end is read for its status and model: a turn's last records are near the end.
const TAIL: u64 = 256 * 1024;

/// A session from its rollout: the first record names it and its folder; the last task event says whether a turn is
/// running, and the last turn context its model.
pub fn read(path: &Path) -> Option<Local> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut first = String::new();
    std::io::BufReader::new(&f).read_line(&mut first).ok()?;
    let meta: Value = serde_json::from_str(&first).ok()?;
    if meta["type"] != "session_meta" {
        return None;
    }
    let p = &meta["payload"];
    let id = p["id"].as_str().filter(|s| !s.is_empty())?.to_string();
    // A subagent's thread shows on its parent's session, as the daemon's do.
    if p["source"].get("subagent").is_some() {
        return None;
    }
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut tail = String::new();
    f.read_to_string(&mut tail).ok()?;
    let (status, model) = state(&tail);
    Some(Local { id, cwd: p["cwd"].as_str().map(str::to_string), model, status })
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
        let root = Path::new("/home/a/.codex/sessions");
        assert!(is_rollout(root, Path::new("/home/a/.codex/sessions/2026/12/12/rollout-x-t1.jsonl")));
        assert!(!is_rollout(root, Path::new("/home/a/.codex/sessions/2026/12/12/other.jsonl")));
        assert!(!is_rollout(root, Path::new("/home/a/elsewhere/rollout-x-t1.jsonl")));
    }

    #[test]
    fn a_thread_the_daemon_serves_isnt_listed_twice() {
        // This test's own process is no Codex: nothing is held open, so nothing is listed.
        let d = tempfile::tempdir().unwrap();
        assert!(sessions(d.path(), &HashSet::from(["t1".to_string()])).is_empty());
    }
}
