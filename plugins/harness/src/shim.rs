//! The harnesses Fleetlayer reaches through a small shim it installs inside the agent (pi's extension, OpenCode's
//! plugin: `shims/`). Each running agent process writes `<pid>.json` in the harness's state folder, naming its sessions,
//! the pane it runs in (`HERDR_PANE_ID`) and its socket `<pid>.sock`. The socket takes one JSON line:
//!
//! - `{"type":"deliver","sessionId","text"}` → `{"ok":true}`, or `{"ok":false,"code":"gone"|"failed","error"}`;
//! - `{"type":"say","sessionId","text","images":[{"path","mediaType"}],"messageId"}` → `{"ok":true,"done":"said"|
//!   "steered"}`: the person's own words (and pictures) as a user message, steered into a running turn (pi only);
//! - `{"type":"answer","sessionId","prompt","answers":[{"pick"}|{"text"}]}` → `{"ok":true}`, or `"code":"gone"` when
//!   that prompt isn't showing any more (pi only);
//! - `{"type":"watch"}` → a `{"type":"state","sessions":[{"id","prompt","queued"?,"turn"?}]}` line now and on every
//!   change (pi also says what it has queued and the latest prompt typed in its terminal).
//!
//! pi's registration also says whether the shim could take over its dialogs (`"ui": "wrapped"` or `"unwrappable"`),
//! which decides whether their prompts can be answered.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// The shim protocol this plugin speaks.
pub const PROTOCOL: u32 = 1;

/// The longest answer to a delivery read, and the longest state line followed: a shim's lines are small.
const ANSWER_MAX: u64 = 64 * 1024;
const STATE_MAX: u64 = 1 << 20;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Registration {
    pub protocol: u32,
    pub pid: u32,
    pub socket: PathBuf,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub sessions: Vec<ShimSession>,
    /// pi: whether the shim took over its dialogs (`wrapped`), or couldn't on this pi version (`unwrappable`).
    #[serde(default)]
    pub ui: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ShimSession {
    pub id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    /// pi's session file.
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

/// The agents running now. A registration whose process is gone is removed, with its socket.
pub fn registrations(dir: &Path) -> Vec<Registration> {
    let Ok(entries) = std::fs::read_dir(dir) else { return vec![] };
    let mut out = vec![];
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(reg) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Registration>(&b).ok()) else {
            continue;
        };
        // Only a file named after its own process, with its socket beside it, counts.
        if path.file_stem().and_then(|s| s.to_str()) != Some(&reg.pid.to_string())
            || reg.socket != path.with_extension("sock")
        {
            continue;
        }
        if !crate::files::pid_alive(reg.pid) {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(&reg.socket);
            continue;
        }
        if reg.protocol == PROTOCOL {
            out.push(reg);
        }
    }
    out.sort_by_key(|r| r.pid);
    out
}

/// The registration that runs `session`, else the one in the pane at `address` (a session the shim hasn't seen do
/// anything yet, such as one just resumed).
pub fn find<'a>(regs: &'a [Registration], session: &str, address: Option<&str>) -> Option<&'a Registration> {
    regs.iter()
        .rev()
        .find(|r| r.sessions.iter().any(|s| s.id == session))
        .or_else(|| address.and_then(|a| regs.iter().find(|r| r.address.as_deref() == Some(a))))
}

#[derive(Debug, PartialEq)]
pub enum DeliverError {
    /// The agent isn't in that session any more.
    Gone(String),
    /// No answer on the socket: the agent may have just exited.
    NoChannel(String),
    /// The agent refused it: nothing went in.
    Failed(String),
    /// Sent, but no answer that says what became of it (the socket closed, an answer that doesn't read, a timeout):
    /// it may have gone in (sc-9944).
    Unsure(String),
}

pub async fn deliver(reg: &Registration, session: &str, text: &str) -> Result<(), DeliverError> {
    request(reg, json!({"type": "deliver", "sessionId": session, "text": text})).await.map(|_| ())
}

/// The person's own words, and pictures (files the node wrote), as a user message in `session`: `said`, or
/// `steered` into a running turn. `message_id` makes a retry of the same message a no-op.
pub async fn say(
    reg: &Registration,
    session: &str,
    text: &str,
    images: &[(String, String)],
    message_id: Option<&str>,
) -> Result<String, DeliverError> {
    let images: Vec<Value> = images.iter().map(|(path, media)| json!({"path": path, "mediaType": media})).collect();
    let line = json!({"type": "say", "sessionId": session, "text": text, "images": images, "messageId": message_id});
    let v = request(reg, line).await?;
    Ok(v["done"].as_str().unwrap_or("said").to_string())
}

/// Answer the prompt `prompt` showing in `session`.
pub async fn answer(reg: &Registration, session: &str, prompt: &str, answers: &Value) -> Result<(), DeliverError> {
    request(reg, json!({"type": "answer", "sessionId": session, "prompt": prompt, "answers": answers}))
        .await
        .map(|_| ())
}

/// One request line to an agent's socket, and its answer when `ok`.
async fn request(reg: &Registration, line: Value) -> Result<Value, DeliverError> {
    let go = async {
        let mut s = UnixStream::connect(&reg.socket)
            .await
            .map_err(|e| DeliverError::NoChannel(format!("can't reach the agent's socket: {e}")))?;
        let mut line = line.to_string();
        line.push('\n');
        s.write_all(line.as_bytes()).await.map_err(|e| DeliverError::NoChannel(e.to_string()))?;
        let mut answer = String::new();
        BufReader::new(s.take(ANSWER_MAX))
            .read_line(&mut answer)
            .await
            .map_err(|e| DeliverError::Unsure(e.to_string()))?;
        let v: Value = serde_json::from_str(&answer)
            .map_err(|_| DeliverError::Unsure(format!("the agent answered {:?}", answer.trim())))?;
        if v["ok"] == true {
            return Ok(v);
        }
        let why = v["error"].as_str().unwrap_or("no reason given").to_string();
        Err(match v["code"].as_str() {
            Some("gone") => DeliverError::Gone(why),
            // A session that process doesn't run (yet): the node may type it in instead.
            Some("unknown") => DeliverError::NoChannel(why),
            _ => DeliverError::Failed(why),
        })
    };
    // A request the agent took may still be answered late; the node reports a timeout as such, never as "not sent".
    tokio::time::timeout(Duration::from_secs(10), go)
        .await
        .unwrap_or_else(|_| Err(DeliverError::Unsure("the agent didn't answer within 10 seconds".into())))
}

/// Follow one agent's sessions until its socket closes: each state line goes to `on_state` as (session, prompt).
/// One session in a shim's state line.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub id: String,
    /// What it waits on, if anything.
    pub prompt: Option<Value>,
    /// What it has queued (pi: `[{text, at}]`), when the shim says; `None` from a shim that doesn't follow a queue.
    pub queued: Option<Vec<Value>>,
    /// The latest prompt typed in the agent's own terminal (`{cause, at, detail}`), when there was one.
    pub turn: Option<Value>,
}

pub async fn watch(socket: &Path, mut on_state: impl FnMut(Vec<State>)) -> std::io::Result<()> {
    let mut s = UnixStream::connect(socket).await?;
    s.write_all(b"{\"type\":\"watch\"}\n").await?;
    let mut r = BufReader::new(s);
    loop {
        let mut l = String::new();
        let n = (&mut r).take(STATE_MAX).read_line(&mut l).await?;
        if n == 0 {
            return Ok(());
        }
        if !l.ends_with('\n') {
            return Err(std::io::Error::other("a state line past 1 MB")); // stop following a shim that misbehaves
        }
        let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
        if v["type"] != "state" {
            continue;
        }
        let sessions = v["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                Some(State {
                    id: s["id"].as_str()?.to_string(),
                    prompt: Some(s["prompt"].clone()).filter(|p| p.is_object()),
                    queued: s["queued"].as_array().cloned(),
                    turn: Some(s["turn"].clone()).filter(|t| t.is_object()),
                })
            })
            .collect();
        on_state(sessions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_reg(dir: &Path, pid: u32, sessions: Value, address: Option<&str>) {
        let reg = json!({"protocol": PROTOCOL, "pid": pid, "socket": dir.join(format!("{pid}.sock")),
            "address": address, "sessions": sessions});
        std::fs::write(dir.join(format!("{pid}.json")), reg.to_string()).unwrap();
    }

    #[test]
    fn only_live_registrations_named_after_their_process_count() {
        let d = tempfile::tempdir().unwrap();
        let me = std::process::id();
        write_reg(d.path(), me, json!([{"id": "s1", "cwd": "/w"}]), Some("w1:p2"));
        write_reg(d.path(), u32::MAX - 1, json!([]), None);
        std::fs::write(d.path().join("123.json"), json!({"protocol": 1, "pid": me, "socket": "/x"}).to_string())
            .unwrap();
        let regs = registrations(d.path());
        assert_eq!(regs.len(), 1);
        assert_eq!(regs[0].sessions[0].id, "s1");
        assert!(!d.path().join(format!("{}.json", u32::MAX - 1)).exists(), "a dead process's file is cleaned up");
        assert_eq!(find(&regs, "s1", None).map(|r| r.pid), Some(me));
        assert_eq!(find(&regs, "s9", Some("w1:p2")).map(|r| r.pid), Some(me), "by its pane");
        assert!(find(&regs, "s9", Some("w1:p3")).is_none());
    }

    #[tokio::test]
    async fn delivers_and_watches_over_the_socket() {
        let d = tempfile::tempdir().unwrap();
        let sock = d.path().join("1.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let (r, mut w) = s.into_split();
                    let mut lines = BufReader::new(r).lines();
                    let v: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                    let answer = match v["type"].as_str() {
                        Some("watch") => {
                            r#"{"type":"state","sessions":[{"id":"s1","prompt":{"id":"p","kind":"question"},"queued":[{"text":"also the footer","at":"2026-12-01T00:00:00Z"}],"turn":{"cause":"person","at":"2026-12-01T00:00:00Z","detail":"typed"}},{"id":"s2","prompt":null}]}"#
                        }
                        // A say carries the words, each picture's file and the message's ID.
                        Some("say")
                            if v["images"][0] == json!({"path": "/inbox/a.png", "mediaType": "image/png"})
                                && v["messageId"] == "m1"
                                && v["text"] == "look" =>
                        {
                            r#"{"ok":true,"done":"steered"}"#
                        }
                        Some("answer") if v["prompt"] == "p" && v["answers"][0]["pick"] == 2 => r#"{"ok":true}"#,
                        Some("answer") => r#"{"ok":false,"code":"gone","error":"that prompt isn't showing"}"#,
                        _ if v["sessionId"] == "s1" => r#"{"ok":true}"#,
                        _ => r#"{"ok":false,"code":"gone","error":"another session now"}"#,
                    };
                    w.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
                });
            }
        });
        let reg = Registration { protocol: 1, pid: 1, socket: sock.clone(), address: None, sessions: vec![], ui: None };
        assert_eq!(deliver(&reg, "s1", "hi").await, Ok(()));
        let png = [("/inbox/a.png".to_string(), "image/png".to_string())];
        assert_eq!(say(&reg, "s1", "look", &png, Some("m1")).await, Ok("steered".to_string()));
        assert_eq!(answer(&reg, "s1", "p", &json!([{"pick": 2}])).await, Ok(()));
        assert!(matches!(answer(&reg, "s1", "old", &json!([{"pick": 2}])).await, Err(DeliverError::Gone(_))));
        assert!(matches!(deliver(&reg, "s2", "hi").await, Err(DeliverError::Gone(_))));
        let mut seen = vec![];
        let _ = tokio::time::timeout(Duration::from_secs(2), watch(&sock, |s| seen = s)).await;
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].prompt.as_ref().unwrap()["kind"], "question");
        assert_eq!(seen[0].queued.as_ref().unwrap()[0]["text"], "also the footer");
        assert_eq!(seen[0].turn.as_ref().unwrap()["cause"], "person");
        assert!(
            seen[1].prompt.is_none() && seen[1].queued.is_none() && seen[1].turn.is_none(),
            "a state without them says neither"
        );
        let gone = Registration { socket: d.path().join("none.sock"), ..reg };
        assert!(matches!(deliver(&gone, "s1", "hi").await, Err(DeliverError::NoChannel(_))));
    }
}
