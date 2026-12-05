//! Webhook parsers: executables an agent writes for a sender no built-in reader knows, run here on the node that holds
//! them, never in the control plane (`docs/protocol.md`, "Webhook parsers"). Each lives in its own folder,
//! `~/.local/state/fleetlayer/parsers/<endpoint id>/parser`, so it moves with the node. The control plane sends one
//! delivery at a time (`link/parse`); the parser reads it as JSON on stdin and prints one JSON line per event.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use fleetlayer_protocol::link::{PARSED_EVENTS_MAX, ParseRequest, ParseResult, ParsedEvent};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::Node;

/// How long a parser may run on one delivery.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The most a parser may print on stdout, and the stderr kept for its error.
const STDOUT_MAX: usize = 1 << 20;
const STDERR_KEPT: usize = 2000;
/// How much of stderr is held while it runs (the end of it).
const STDERR_READ: usize = 64 * 1024;
/// The file's name in its folder.
pub const FILE: &str = "parser";
/// What a parser's environment keeps; everything else is cleared.
const ENV: &[&str] = &["PATH", "HOME", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "TMPDIR"];

/// The folder of the parser for endpoint `id`.
pub fn dir(home: &Path, id: &str) -> PathBuf {
    home.join(".local/state/fleetlayer/parsers").join(id)
}

/// Endpoint IDs are the control plane's own (letters and digits); anything else never names a folder.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Copy `src` in beside endpoint `id`'s parser, executable by this user only, without replacing it yet: answers the
/// staged file (a name of its own, so two `set`s at once never swap files), which [`commit`] makes the parser and
/// [`discard`] removes.
pub fn stage(home: &Path, id: &str, src: &Path) -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    anyhow::ensure!(valid_id(id), "{id:?} isn't an endpoint ID");
    let meta = std::fs::metadata(src).map_err(|e| anyhow::anyhow!("{}: {e}", src.display()))?;
    anyhow::ensure!(meta.is_file(), "{} isn't a file", src.display());
    anyhow::ensure!(meta.len() <= 4 << 20, "{} is larger than 4 MiB", src.display());
    let d = dir(home, id);
    std::fs::create_dir_all(&d)?;
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700))?;
    let unique = format!("{}-{}", std::process::id(), jiff::Timestamp::now().as_nanosecond());
    let staged = d.join(format!(".{FILE}.staged-{unique}"));
    std::fs::copy(src, &staged)?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o700))?;
    Ok(staged)
}

/// Make a staged file endpoint `id`'s parser (one rename: a delivery sees the old one or the new one).
pub fn commit(home: &Path, id: &str, staged: &Path) -> anyhow::Result<PathBuf> {
    let to = dir(home, id).join(FILE);
    std::fs::rename(staged, &to)?;
    Ok(to)
}

/// Remove a staged file the control plane refused; the parser that was there stays.
pub fn discard(home: &Path, id: &str, staged: &Path) {
    let _ = std::fs::remove_file(staged);
    // A folder made only for the refused one goes too (it isn't removed while it holds anything).
    let _ = std::fs::remove_dir(dir(home, id));
}

/// Remove endpoint `id`'s parser folder; false when there was none.
pub fn remove(home: &Path, id: &str) -> anyhow::Result<bool> {
    anyhow::ensure!(valid_id(id), "{id:?} isn't an endpoint ID");
    let d = dir(home, id);
    if !d.exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&d)?;
    Ok(true)
}

/// Run `program` on one delivery in `cwd`: the events it printed, or why it failed (it couldn't start, exited with an
/// error, ran past the timeout, printed too much or a line that isn't an event).
pub async fn run(
    program: &Path,
    cwd: &Path,
    req: &ParseRequest,
    timeout: Duration,
) -> Result<Vec<ParsedEvent>, String> {
    let input = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    let mut c = tokio::process::Command::new(program);
    c.env_clear();
    for k in ENV {
        if let Some(v) = std::env::var_os(k) {
            c.env(k, v);
        }
    }
    c.env("FLEETLAYER_ENDPOINT", &req.endpoint.label)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = c.spawn().map_err(|e| format!("it couldn't start: {e}"))?;
    let pid = child.id();
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let kill_group = move || {
        if let Some(pid) = pid {
            let _ =
                nix::sys::signal::kill(nix::unistd::Pid::from_raw(-(pid as i32)), nix::sys::signal::Signal::SIGKILL);
        }
    };
    let work = async {
        // A parser that never reads stdin mustn't block the write: it's written beside the reads.
        let write = async {
            let _ = stdin.write_all(&input).await;
            drop(stdin);
        };
        // Both pipes are read to the end whatever their size, keeping only what fits, so a chatty parser never blocks
        // on a full pipe.
        let read_out = async {
            let (mut buf, mut over) = (vec![], false);
            let mut chunk = [0u8; 8192];
            loop {
                match stdout.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) if !over && buf.len() + n <= STDOUT_MAX => buf.extend_from_slice(&chunk[..n]),
                    Ok(_) => over = true,
                }
            }
            (buf, over)
        };
        let read_err = async {
            let mut buf: Vec<u8> = vec![];
            let mut chunk = [0u8; 8192];
            loop {
                match stderr.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.len() > STDERR_READ {
                            buf.drain(..buf.len() - STDERR_READ);
                        }
                    }
                }
            }
            buf
        };
        let io = async { tokio::join!(write, read_out, read_err) };
        tokio::pin!(io);
        // When it exits, whatever it left running in its group goes too, which closes the pipes a helper held open.
        // The group is killed while its ID is still certainly the parser's: on Linux before the parser is reaped
        // (its process stays a zombie until then, so its ID can't be reused); elsewhere only while a pipe is still
        // held open, by a process of the group that is still alive.
        #[cfg(target_os = "linux")]
        let (status, ((), out, err)) = {
            let exited = exited_unreaped(pid);
            tokio::pin!(exited);
            let mut done = None;
            tokio::select! {
                _ = &mut exited => {}
                r = &mut io => {
                    done = Some(r);
                    (&mut exited).await;
                }
            }
            kill_group();
            let r = match done {
                Some(r) => r,
                None => io.await,
            };
            (child.wait().await, r)
        };
        #[cfg(not(target_os = "linux"))]
        let (status, ((), out, err)) = {
            let first = tokio::select! {
                st = child.wait() => Ok(st),
                r = &mut io => Err(r),
            };
            let (status, done) = match first {
                Ok(st) => (st, None),
                Err(r) => (child.wait().await, Some(r)),
            };
            let r = match done {
                Some(r) => r,
                None => match tokio::time::timeout(Duration::from_millis(200), &mut io).await {
                    Ok(r) => r,
                    Err(_) => {
                        kill_group();
                        io.await
                    }
                },
            };
            (status, r)
        };
        Ok::<_, String>((status.map_err(|e| e.to_string())?, out, err))
    };
    let (status, out, err) = match tokio::time::timeout(timeout, work).await {
        Ok(r) => r?,
        Err(_) => {
            kill_group();
            return Err(format!("it ran past its {}-second limit and was stopped", timeout.as_secs().max(1)));
        }
    };
    let (out, over) = out;
    if over {
        return Err(format!("it printed more than {STDOUT_MAX} bytes"));
    }
    if !status.success() {
        let err = String::from_utf8_lossy(&err);
        let tail: String = err.trim().chars().rev().take(STDERR_KEPT).collect::<Vec<_>>().into_iter().rev().collect();
        let how = match status.code() {
            Some(c) => format!("it exited with {c}"),
            None => "it was killed by a signal".into(),
        };
        return Err(if tail.is_empty() { how } else { format!("{how}: {tail}") });
    }
    parse_output(&out)
}

/// When process `pid` has exited, without reaping it: its ID stays its own (a zombie's) until `wait` reaps it.
#[cfg(target_os = "linux")]
async fn exited_unreaped(pid: Option<u32>) {
    use nix::sys::wait::{Id, WaitPidFlag, waitid};
    let Some(pid) = pid else { return };
    let _ = tokio::task::spawn_blocking(move || {
        waitid(Id::Pid(nix::unistd::Pid::from_raw(pid as i32)), WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT)
    })
    .await;
}

/// The events in a parser's output: one JSON object per non-empty line.
pub fn parse_output(out: &[u8]) -> Result<Vec<ParsedEvent>, String> {
    let text = std::str::from_utf8(out).map_err(|_| "its output isn't UTF-8".to_string())?;
    let mut events = vec![];
    for (i, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let e: ParsedEvent = serde_json::from_str(line).map_err(|e| format!("line {} isn't an event ({e})", i + 1))?;
        if let Some(p) = e.problem() {
            return Err(format!("line {}: {p}", i + 1));
        }
        events.push(e);
        if events.len() > PARSED_EVENTS_MAX {
            return Err(format!("it printed more than {PARSED_EVENTS_MAX} events"));
        }
    }
    Ok(events)
}

/// `link/parse`: run this node's parser for the endpoint on one delivery.
pub async fn serve(node: &Node, req: ParseRequest) -> Result<Value, RpcError> {
    if !valid_id(&req.endpoint.id) {
        return Err(RpcError::invalid_params("endpoint.id"));
    }
    let d = dir(&node.home, &req.endpoint.id);
    let program = d.join(FILE);
    if !program.is_file() {
        return Err(RpcError::not_here(format!(
            "{} holds no parser for endpoint {} (fleetlayer endpoint parser set)",
            node.name, req.endpoint.label
        )));
    }
    let started = std::time::Instant::now();
    match run(&program, &d, &req, TIMEOUT).await {
        Ok(events) => {
            tracing::info!(endpoint = %req.endpoint.label, events = events.len(), ms = started.elapsed().as_millis() as u64, "parsed a delivery");
            Ok(serde_json::to_value(ParseResult { events }).unwrap_or(Value::Null))
        }
        Err(e) => {
            tracing::warn!(endpoint = %req.endpoint.label, "the parser failed: {e}");
            Err(RpcError::refused(format!("the parser failed: {e}")))
        }
    }
}

/// `node/parser_test`: run a parser file on a sample delivery here, with no control plane: `{file, sample, headers?,
/// query?, label?}` → `{events}` or `{error}`. The sample is a file holding the body as the sender sends it.
pub async fn test(p: &Value) -> Result<Value, RpcError> {
    let file = p["file"].as_str().ok_or_else(|| RpcError::invalid_params("file"))?;
    let sample = p["sample"].as_str().ok_or_else(|| RpcError::invalid_params("sample"))?;
    let raw = std::fs::read(sample).map_err(|e| RpcError::invalid_params(format!("{sample}: {e}")))?;
    let body = serde_json::from_slice(&raw).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into()));
    let map = |v: &Value| -> std::collections::BTreeMap<String, String> {
        v.as_object()
            .map(|o| o.iter().filter_map(|(k, v)| Some((k.to_ascii_lowercase(), v.as_str()?.to_string()))).collect())
            .unwrap_or_default()
    };
    let label = p["label"].as_str().unwrap_or("test").to_string();
    let req = ParseRequest {
        endpoint: fleetlayer_protocol::link::ParseEndpoint { id: "test".into(), label: label.clone(), channel: label },
        headers: map(&p["headers"]),
        query: map(&p["query"]),
        body,
        received_at: jiff::Timestamp::now().to_string(),
    };
    let program = std::fs::canonicalize(file).map_err(|e| RpcError::invalid_params(format!("{file}: {e}")))?;
    let cwd = program.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
    Ok(match run(&program, &cwd, &req, TIMEOUT).await {
        Ok(events) => json!({"events": events}),
        Err(e) => json!({"error": e}),
    })
}

/// `node/endpoint_parser`, as `caller`: `{endpoint, action: "set", file}` copies the file in as the endpoint's parser
/// and points the endpoint at this node; `"unset"` takes it off the endpoint and removes it here; `"show"` answers the
/// endpoint (its settings and the parser's record) and whether this node holds the file.
pub async fn local(node: &Node, peer: &fleetlayer_plugin::Peer, caller: &str, p: &Value) -> Result<Value, RpcError> {
    use fleetlayer_protocol::link::{EndpointConfigRequest, method};
    let endpoint = p["endpoint"].as_str().ok_or_else(|| RpcError::invalid_params("endpoint"))?.to_string();
    let config = |change: Option<Value>| EndpointConfigRequest {
        endpoint: endpoint.clone(),
        caller: caller.to_string(),
        change,
    };
    let shown: Value = peer.request(method::ENDPOINT_CONFIG, &config(None)).await?;
    let id = shown["endpoint"]["id"].as_str().ok_or_else(|| RpcError::internal("no endpoint ID"))?.to_string();
    let held_here = || dir(&node.home, &id).join(FILE);
    match p["action"].as_str() {
        Some("set") => {
            let file = p["file"].as_str().ok_or_else(|| RpcError::invalid_params("file"))?;
            // Staged first: the live parser is replaced only once the control plane agrees.
            let staged =
                stage(&node.home, &id, Path::new(file)).map_err(|e| RpcError::invalid_params(e.to_string()))?;
            match peer.request::<_, Value>(method::ENDPOINT_CONFIG, &config(Some(json!({"parser": node.name})))).await {
                Ok(mut v) => {
                    let to = commit(&node.home, &id, &staged).map_err(|e| RpcError::internal(e.to_string()))?;
                    tracing::info!(endpoint = %endpoint, %caller, "a webhook parser was attached here");
                    v["installed"] = json!(to);
                    Ok(v)
                }
                Err(e) => {
                    discard(&node.home, &id, &staged);
                    Err(e)
                }
            }
        }
        Some("unset") => {
            let v: Value = peer.request(method::ENDPOINT_CONFIG, &config(Some(json!({"parser": ""})))).await?;
            let removed = remove(&node.home, &id).unwrap_or(false);
            Ok(json!({"endpoint": v["endpoint"], "removedHere": removed}))
        }
        Some("show") | None => {
            let mut v = shown;
            let f = held_here();
            v["here"] = json!(f.is_file().then(|| f.to_string_lossy().into_owned()));
            Ok(v)
        }
        Some(other) => Err(RpcError::invalid_params(format!("action {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installed by a child process, never written by this one: a test thread forking while this process held the file
    /// open for writing would leave that descriptor in its child, and running the script fails with ETXTBSY.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        let src = dir.join(format!("{name}.src"));
        std::fs::write(&src, format!("#!/bin/sh\n{body}\n")).unwrap();
        assert!(
            std::process::Command::new("install").args(["-m", "700"]).arg(&src).arg(&p).status().unwrap().success()
        );
        p
    }

    fn request() -> ParseRequest {
        ParseRequest {
            endpoint: fleetlayer_protocol::link::ParseEndpoint {
                id: "ep1".into(),
                label: "uptime".into(),
                channel: "alerts".into(),
            },
            body: json!({"monitor": "db", "status": "down"}),
            received_at: "2026-12-01T00:00:00Z".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_parser_reads_the_delivery_and_prints_events() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        // Reads stdin, so the envelope is really there; echoes the endpoint's label from its environment.
        let p = script(
            d.path(),
            "ok",
            r#"input=$(cat)
case "$input" in *'"monitor":"db"'*) ;; *) exit 3 ;; esac
echo '{"summary":"db is down","subject":"db","kind":"uptime.down","repeatKey":"db:down"}'
echo
echo "{\"summary\":\"from $FLEETLAYER_ENDPOINT in $(basename "$PWD")\",\"body\":{\"n\":1}}""#,
        );
        let got = run(&p, d.path(), &request(), TIMEOUT).await.unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].subject.as_deref(), Some("db"));
        assert_eq!(got[0].repeat_key.as_deref(), Some("db:down"));
        assert_eq!(got[1].summary, format!("from uptime in {}", d.path().file_name().unwrap().to_string_lossy()));
    }

    #[tokio::test]
    async fn printing_nothing_drops_the_delivery() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let p = script(d.path(), "quiet", "cat >/dev/null");
        assert!(run(&p, d.path(), &request(), TIMEOUT).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_crash_bad_output_or_timeout_is_an_error() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        let crash = script(d.path(), "crash", "echo 'Traceback: KeyError status' >&2; exit 1");
        let e = run(&crash, d.path(), &request(), TIMEOUT).await.unwrap_err();
        assert_eq!(e, "it exited with 1: Traceback: KeyError status");

        let bad = script(d.path(), "bad", r#"echo 'not json'"#);
        assert!(run(&bad, d.path(), &request(), TIMEOUT).await.unwrap_err().starts_with("line 1 isn't an event"));
        let empty = script(d.path(), "empty", r#"echo '{"summary":" "}'"#);
        assert_eq!(run(&empty, d.path(), &request(), TIMEOUT).await.unwrap_err(), "line 1: its summary is empty");
        let extra = script(d.path(), "extra", r#"echo '{"summary":"x","channel":"access"}'"#);
        assert!(
            run(&extra, d.path(), &request(), TIMEOUT).await.unwrap_err().contains("unknown field `channel`"),
            "a parser can't name a channel"
        );

        // Its children are stopped with it: the group is killed, and the run ends at the timeout.
        let slow = script(d.path(), "slow", "sleep 30 & sleep 30");
        let t = std::time::Instant::now();
        let e = run(&slow, d.path(), &request(), Duration::from_secs(1)).await.unwrap_err();
        assert_eq!(e, "it ran past its 1-second limit and was stopped");
        assert!(t.elapsed() < Duration::from_secs(5));

        let missing = run(&d.path().join("nope"), d.path(), &request(), TIMEOUT).await.unwrap_err();
        assert!(missing.starts_with("it couldn't start"), "{missing}");
    }

    /// The examples in the repository work as the docs say (skipped where there's no python3).
    #[tokio::test]
    async fn the_example_parsers_work() {
        crate::test_watchdog::watch();
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            eprintln!("no python3: skipped");
            return;
        }
        // Copies outside the repository: a parser runs with a cleared environment, so where `python3` is a mise shim
        // (a build server), the repository's mise.toml would be untrusted and the shim would refuse to run it.
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/webhook-parsers");
        let copy = tempfile::tempdir().unwrap();
        for f in std::fs::read_dir(&examples).unwrap() {
            let f = f.unwrap().path();
            std::fs::copy(&f, copy.path().join(f.file_name().unwrap())).unwrap();
        }
        let dir = copy.path();
        let sample = |n: &str| serde_json::from_slice::<Value>(&std::fs::read(dir.join(n)).unwrap()).unwrap();
        let mut req = request();
        req.body = sample("gatus-sample.json");
        let got = run(&dir.join("gatus.py"), &dir, &req, TIMEOUT).await.unwrap();
        assert_eq!(got[0].summary, "[TRIGGERED] api is down: healthcheck failed 3 times (context deadline exceeded)");
        assert_eq!(got[0].subject.as_deref(), Some("api"));
        req.body = json!({"something": "else"});
        assert!(run(&dir.join("gatus.py"), &dir, &req, TIMEOUT).await.unwrap().is_empty());

        req.body = sample("circleci-sample.json");
        req.headers.insert("circleci-event-type".into(), "workflow-completed".into());
        let got = run(&dir.join("circleci.py"), &dir, &req, TIMEOUT).await.unwrap();
        assert_eq!(got[0].subject.as_deref(), Some("example-org/app@main"));
        assert!(got[0].summary.starts_with("nightly failed on example-org/app@main 1dc6aa6 \"Description of change\""));
    }

    #[tokio::test]
    async fn chatty_parsers_and_helpers_left_behind_never_hold_it_up() {
        crate::test_watchdog::watch();
        let d = tempfile::tempdir().unwrap();
        // 1 MiB of stderr would fill the pipe if it weren't read to the end.
        let chatty = script(d.path(), "chatty", r#"head -c 1048576 /dev/zero >&2; echo '{"summary":"ok"}'"#);
        assert_eq!(run(&chatty, d.path(), &request(), TIMEOUT).await.unwrap()[0].summary, "ok");
        // Past the stdout cap: the right error, as soon as it ends, not at the timeout.
        let loud = script(d.path(), "loud", "head -c 2000000 /dev/zero | tr '\\0' 'x'");
        let t = std::time::Instant::now();
        assert_eq!(run(&loud, d.path(), &request(), TIMEOUT).await.unwrap_err(), "it printed more than 1048576 bytes");
        assert!(t.elapsed() < Duration::from_secs(5));
        // A helper it started and left holding stdout is stopped when it exits.
        let mark = d.path().join("still-running");
        let helper = script(
            d.path(),
            "helper",
            &format!(r#"(sleep 3; touch {}) & echo '{{"summary":"done"}}'"#, mark.display()),
        );
        let t = std::time::Instant::now();
        assert_eq!(run(&helper, d.path(), &request(), TIMEOUT).await.unwrap()[0].summary, "done");
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
        tokio::time::sleep(Duration::from_millis(3500)).await;
        assert!(!mark.exists(), "the helper was killed with its group");
    }

    #[test]
    fn install_and_remove_keep_to_the_endpoints_folder() {
        let home = tempfile::tempdir().unwrap();
        let src = home.path().join("p.py");
        std::fs::write(&src, "print()").unwrap();
        let staged = stage(home.path(), "abc123", &src).unwrap();
        let to = commit(home.path(), "abc123", &staged).unwrap();
        assert_eq!(to, home.path().join(".local/state/fleetlayer/parsers/abc123/parser"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&to).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(stage(home.path(), "../x", &src).is_err());
        // A refused replacement leaves the live parser as it was.
        let newer = home.path().join("new.py");
        std::fs::write(&newer, "print('new')").unwrap();
        // Two at once each get their own staged file.
        let a = stage(home.path(), "abc123", &newer).unwrap();
        let b = stage(home.path(), "abc123", &src).unwrap();
        assert_ne!(a, b);
        discard(home.path(), "abc123", &a);
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "print()");
        assert!(!a.exists() && b.exists());
        commit(home.path(), "abc123", &b).unwrap();
        assert!(remove(home.path(), "abc123").unwrap());
        assert!(!remove(home.path(), "abc123").unwrap());
    }
}
