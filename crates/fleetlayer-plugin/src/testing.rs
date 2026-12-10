//! A plugin driven over JSON-RPC on stdio as the node drives it, for tests that run a plugin's binary against the real
//! program it manages (a private tmux, a sandboxed `orca serve`). Only with the `testing` feature.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A plugin process and what it has said.
pub struct Driver {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Value>,
    /// Notifications heard while waiting for something else.
    pub notes: Vec<Value>,
    next: u64,
}

impl Driver {
    /// Start `c` (the plugin's binary, its environment already set) with piped stdio.
    pub fn start(mut c: Command) -> Driver {
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = c.spawn().expect("the plugin starts");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
        });
        Driver { child, stdin, lines: rx, notes: vec![], next: 1 }
    }

    /// One request and its answer: the result, or the error object. Notifications heard meanwhile are kept.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.next;
        self.next += 1;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let v = self.lines.recv_timeout(deadline - Instant::now()).expect("the plugin answers");
            if v.get("id") == Some(&json!(id)) {
                return match v.get("error") {
                    Some(e) => Err(e.clone()),
                    None => Ok(v["result"].clone()),
                };
            }
            if v.get("method").is_some() && v.get("id").is_none() {
                self.notes.push(v);
            }
        }
    }

    /// Send a notification.
    pub fn notify(&mut self, method: &str, params: Value) {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
    }

    /// Wait up to 20 seconds for a notification that `f` accepts, keeping the others.
    pub fn wait_note(&mut self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        if let Some(i) = self.notes.iter().position(&f) {
            return self.notes.remove(i);
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if let Ok(v) = self.lines.recv_timeout(Duration::from_millis(200)) {
                if f(&v) {
                    return v;
                }
                self.notes.push(v);
            }
        }
        panic!("no {what} within 20 seconds; heard {:?}", self.notes);
    }

    /// The sessions `session/list` answers.
    pub fn list(&mut self) -> Vec<Value> {
        self.call("session/list", json!({})).unwrap()["sessions"].as_array().cloned().unwrap()
    }

    /// The session whose fleet name is `tab`, waiting up to 20 seconds for it to be listed.
    pub fn session(&mut self, tab: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(s) = self.list().into_iter().find(|s| meta(s)["tab"] == tab) {
                return s;
            }
            assert!(Instant::now() < deadline, "no session {tab} within 20 seconds");
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Wait up to 20 seconds for `tab` to have `status`.
    pub fn wait_status(&mut self, tab: &str, status: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let s = self.session(tab);
            if meta(&s)["status"] == status {
                return;
            }
            assert!(Instant::now() < deadline, "{tab} never became {status}: {s}");
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A listed session's Fleetlayer metadata.
pub fn meta(s: &Value) -> &Value {
    &s["_meta"]["fleetlayer.dev/session"]
}

/// A listed session's ID.
pub fn sid(s: &Value) -> String {
    s["sessionId"].as_str().unwrap().to_string()
}

/// An error object's code.
pub fn code(e: &Value) -> i64 {
    e["code"].as_i64().unwrap()
}

/// Deliver `text` to a listed session as a message, as the node does.
pub fn deliver(d: &mut Driver, s: &Value, text: &str) -> Result<Value, Value> {
    d.call(
        "_fleetlayer.dev/session/deliver",
        json!({"sessionId": s["sessionId"], "address": meta(s)["address"], "deliveryId": "d1", "kind": "message",
               "from": {"label": "test"}, "text": text}),
    )
}
