//! A sealed view of a session's browser tab, live (sc-9817, stage B2): this node passes the phone's input, opened
//! from the seal, to the bridge serving the browser connection (`browser_bridge_view.rs`, over its view socket, proved
//! with the connection's key), and the bridge's pictures back, sealed. The control plane relays only ciphertext.
//!
//! - **The phone's input** is checked here before the bridge sees it: at most 8 KiB, one message of a kind the bridge
//!   takes, at most [`PER_SECOND`] a second. A frame that doesn't open ends the view.
//! - **The bridge's pictures** go sealed; one too big for the control plane to relay is acked here and skipped, so the
//!   next comes.
//! - **The agent is told** when a person takes its tab and when they hand it back, and the bridge refuses its input,
//!   navigation and screencasts in the tab meanwhile.
//! - **It ends** when the phone or the bridge ends it, either connection goes, or the view's time is up; the node's
//!   own audit log keeps one entry for each view, sealed or refused. What the person types is never logged.
//! - **What the person types** (text of [`MASK_FROM`] characters or more, and any password they fill) is masked in
//!   what the browser sends the agent from then on, as a filled secret is, and the phone hears which of the agent's
//!   tools could read it back from the page once it's handed back.

use std::sync::Arc;
use std::time::{Duration, Instant};

use fleetlayer_plane::view::View;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::tungstenite::Message;

use crate::Node;
use crate::browser_view::{Sealed, Target};

/// The most one message from the phone may be.
const INPUT_MAX: usize = 8 << 10;
/// The messages from the phone the bridge takes.
const KINDS: &[&str] = &["tap", "scroll", "text", "key", "probe", "fill", "reload", "ack", "ping", "end"];
/// Typed text at least this long is masked in what the browser sends the agent: shorter text would garble its pages.
const MASK_FROM: usize = 6;
/// The reference the agent sees in place of what the person typed.
const TYPED: &str = "typed by the person";
/// The most messages a second from the phone.
const PER_SECOND: u32 = 40;
/// The biggest frame sent to the phone: the control plane relays at most 1 MiB, and the seal adds a little.
const SEALED_MAX: usize = (1 << 20) - 1024;
/// The most a line from the bridge may be.
const FROM_BRIDGE_MAX: usize = 2 << 20;
/// How long the bridge has to answer.
const BRIDGE_WAIT: Duration = Duration::from_secs(5);
/// The longest a line to the bridge may take to write: a bridge that stops reading ends the view, so the loop still
/// hears the time limit and the phone going (sc-10114).
const WRITE_WAIT: Duration = Duration::from_secs(5);

/// How a view ended: why, in words the phone may hear, and whether the phone has been told already.
struct Ended {
    why: String,
    told: bool,
}

fn ended(why: &str) -> Ended {
    Ended { why: why.into(), told: false }
}

/// Run a sealed view until it ends, then tell the phone why (inside the seal), the agent that it has its tab back, and
/// the audit log what happened.
pub async fn run<S>(node: &Arc<Node>, view: &View, target: Option<Target>, mut ws: S, mut sealed: Sealed)
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + futures::Sink<Message> + Unpin,
{
    let who = person_name(view);
    let started = Instant::now();
    let mut held = false;
    let end = live(node, view, target.as_ref(), &mut ws, &mut sealed, &who, &mut held).await;
    if !end.told
        && let Ok(f) = sealed.seal.seal(json!({"ended": {"why": end.why}}).to_string().as_bytes())
    {
        let _ = ws.send(Message::Binary(f.into())).await;
    }
    let _ = ws.close().await;
    let (tool, caller) =
        target.as_ref().map_or(("browser", view.session.as_str()), |t| (t.tool.as_str(), t.caller.as_str()));
    if held {
        tell(node, caller, format!("{who} handed your browser tab back: you can carry on with it."));
    }
    let detail = format!(
        "{who} viewed {caller}'s browser tab from their phone for {}s{}: {}",
        started.elapsed().as_secs(),
        if held { ", holding it" } else { "" },
        end.why
    );
    if let Err(e) = crate::audit::record(node, "view", &format!("tool:{tool}"), &detail).await {
        tracing::warn!("couldn't record a browser view in the audit log: {e}");
    }
}

/// Record a view that was refused before it sealed.
pub async fn refused(node: &Node, view: &View, why: &str) {
    let detail = format!("{} was refused a view of {}'s browser tab: {why}", person_name(view), view.session);
    if let Err(e) = crate::audit::record(node, "view", "tool:browser", &detail).await {
        tracing::warn!("couldn't record a refused browser view in the audit log: {e}");
    }
}

fn person_name(view: &View) -> String {
    view.person.strip_prefix("person:").unwrap_or(&view.person).to_string()
}

/// A line to the session about its tab, from this node; never waited for.
fn tell(node: &Arc<Node>, session: &str, text: String) {
    let (node, session) = (node.clone(), session.to_string());
    tokio::spawn(async move {
        let from = fleetlayer_protocol::ext::From { label: "Fleetlayer".into(), ..Default::default() };
        let marks = crate::deliver::Marks { queue: true, ..Default::default() };
        if let Err(e) = crate::deliver::send(&node, &session, &text, from, None, marks).await {
            tracing::info!(session = %session, "couldn't tell a session about a person's view of its tab: {}", e.message);
        }
    });
}

/// Whether `v` is one message of a kind the bridge takes.
fn input_ok(v: &Value) -> bool {
    v.as_object().is_some_and(|o| o.len() == 1 && o.iter().all(|(k, b)| KINDS.contains(&k.as_str()) && b.is_object()))
}

/// What the person types, masked in the connection's replies to the agent from now on.
fn remember(b: &crate::browser_view::BridgeAt, v: &Value) {
    if let Some(s) = v["text"]["s"].as_str()
        && s.chars().count() >= MASK_FROM
    {
        crate::tools::remember_typed(&b.typed, TYPED, s);
    }
    if let Some(p) = v["fill"]["password"].as_str().filter(|p| !p.is_empty()) {
        crate::tools::remember_typed(&b.typed, TYPED, p);
    }
}

/// The strings in a parsed message from the phone, wiped.
fn zeroize_value(mut v: Value) {
    fn wipe(v: &mut Value) {
        match v {
            Value::String(s) => zeroize::Zeroize::zeroize(s),
            Value::Object(o) => o.values_mut().for_each(wipe),
            Value::Array(a) => a.iter_mut().for_each(wipe),
            _ => {}
        }
    }
    wipe(&mut v);
}

/// At most [`PER_SECOND`] messages a second.
struct Bucket {
    since: Instant,
    used: u32,
    /// When the phone was last told its input was dropped.
    told: Option<Instant>,
}

impl Bucket {
    /// Whether to tell the phone about a dropped message now: at most once a second.
    fn tell(&mut self) -> bool {
        let now = Instant::now();
        if self.told.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
            return false;
        }
        self.told = Some(now);
        true
    }

    fn take(&mut self) -> bool {
        if self.since.elapsed() >= Duration::from_secs(1) {
            self.since = Instant::now();
            self.used = 0;
        }
        self.used += 1;
        self.used <= PER_SECOND
    }
}

async fn live<S>(
    node: &Arc<Node>,
    view: &View,
    target: Option<&Target>,
    ws: &mut S,
    sealed: &mut Sealed,
    who: &str,
    held: &mut bool,
) -> Ended
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + futures::Sink<Message> + Unpin,
{
    let Some(t) = target else { return ended("that browser connection has closed") };
    let Some(b) = &t.bridge else {
        return ended(
            "this browser connection can't show its tabs to a phone: it doesn't go through Fleetlayer's bridge",
        );
    };
    let Ok(Ok(stream)) = tokio::time::timeout(BRIDGE_WAIT, tokio::net::UnixStream::connect(&b.path)).await else {
        return ended("the computer's browser bridge didn't answer");
    };
    let (read, mut write) = stream.into_split();
    let mut read = tokio::io::BufReader::new(read);
    let proved = tokio::time::timeout(BRIDGE_WAIT, async {
        let mut challenge = String::new();
        (&mut read).take(200).read_line(&mut challenge).await.ok()?;
        let challenge = hex::decode(challenge.trim()).ok()?;
        let proof = crate::browser_bridge::view_answer(&b.key, &challenge);
        let start = json!({"start": {"who": who}});
        write.write_all(format!("{proof}\n{start}\n").as_bytes()).await.ok()
    })
    .await;
    if !matches!(proved, Ok(Some(()))) {
        return ended("the computer's browser bridge didn't answer");
    }
    // The bridge's lines, read on their own so a half-read line is never lost to the select below.
    let (lines_tx, mut lines) = tokio::sync::mpsc::channel::<String>(4);
    let reader = tokio::spawn(async move {
        loop {
            let mut buf = vec![];
            match (&mut read).take(FROM_BRIDGE_MAX as u64 + 1).read_until(b'\n', &mut buf).await {
                Ok(n) if n > 0 && buf.len() <= FROM_BRIDGE_MAX && buf.ends_with(b"\n") => {}
                _ => break,
            }
            let Ok(l) = String::from_utf8(buf) else { break };
            if lines_tx.send(l.trim_end().to_string()).await.is_err() {
                break;
            }
        }
    });
    let left = view.until - jiff::Timestamp::now().as_millisecond();
    let time_up = tokio::time::sleep(Duration::from_millis(left.max(0) as u64));
    tokio::pin!(time_up);
    let mut bucket = Bucket { since: Instant::now(), used: 0, told: None };
    let end = loop {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Binary(f))) => {
                    let Ok(plain) = sealed.open.open(&f) else { break ended("a message from the phone didn't open") };
                    let plain = zeroize::Zeroizing::new(plain);
                    if plain.len() > INPUT_MAX || !bucket.take() {
                        // Lost typing is a wrong password with no warning: the phone hears it, once a second at most.
                        if bucket.tell() {
                            let why = json!({"dropped": {"why": "typed too fast or too much at once: type the rest again"}});
                            let Ok(f) = sealed.seal.seal(why.to_string().as_bytes()) else { break ended("the view couldn't be sealed") };
                            if ws.send(Message::Binary(f.into())).await.is_err() {
                                break Ended { why: "the phone's connection ended".into(), told: true };
                            }
                        }
                        continue;
                    }
                    let Ok(v) = serde_json::from_slice::<Value>(&plain) else { continue };
                    if !input_ok(&v) {
                        continue;
                    }
                    remember(b, &v);
                    let l = zeroize::Zeroizing::new(format!("{v}\n"));
                    zeroize_value(v);
                    if !matches!(tokio::time::timeout(WRITE_WAIT, write.write_all(l.as_bytes())).await, Ok(Ok(()))) {
                        break ended("the computer's browser stopped showing the tab");
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => break Ended { why: "the phone's connection ended".into(), told: true },
            },
            l = lines.recv() => {
                let Some(l) = l else { break ended("the computer's browser stopped showing the tab") };
                let started_now = l.starts_with(r#"{"started""#);
                if started_now {
                    *held = true;
                    tell(node, &t.caller, format!(
                        "{who} is using your browser tab from their phone. Until they hand it back, every call in this \
                         browser fails, in all its tabs, snapshots and screenshots included, and scripts in your other \
                         tabs are paused. You'll be told when they're done. Never read back what they type there."
                    ));
                }
                if l.len() > SEALED_MAX {
                    // Too big for the control plane to relay: acked, so the bridge sends the next.
                    if let Some(n) = serde_json::from_str::<Value>(&l).ok().and_then(|v| v["frame"]["n"].as_u64()) {
                        let ack = format!("{}\n", json!({"ack": {"frame": n}}));
                        if !matches!(tokio::time::timeout(WRITE_WAIT, write.write_all(ack.as_bytes())).await, Ok(Ok(()))) {
                            break ended("the computer's browser stopped showing the tab");
                        }
                    }
                    continue;
                }
                let Ok(f) = sealed.seal.seal(l.as_bytes()) else { break ended("the view couldn't be sealed") };
                if ws.send(Message::Binary(f.into())).await.is_err() {
                    break Ended { why: "the phone's connection ended".into(), told: true };
                }
                if started_now {
                    let agent = json!({"agent": {"reads": b.reads}}).to_string();
                    let Ok(f) = sealed.seal.seal(agent.as_bytes()) else { break ended("the view couldn't be sealed") };
                    if ws.send(Message::Binary(f.into())).await.is_err() {
                        break Ended { why: "the phone's connection ended".into(), told: true };
                    }
                }
                if l.starts_with(r#"{"ended""#) {
                    let why = serde_json::from_str::<Value>(&l).ok().and_then(|v| v["ended"]["why"].as_str().map(str::to_string));
                    break Ended { why: why.unwrap_or_else(|| "the view ended".into()), told: true };
                }
            },
            () = &mut time_up => break ended("the view's time is up"),
        }
    };
    // Closing the socket hands the tab back to the agent.
    reader.abort();
    let _ = write.shutdown().await;
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_messages_the_bridge_takes_go_on() {
        assert!(input_ok(&json!({"tap": {"frame": 1, "x": 0.5, "y": 0.5}})));
        assert!(input_ok(&json!({"ping": {}})));
        assert!(!input_ok(&json!({"start": {"who": "someone else"}})), "only the node starts a hold");
        assert!(
            input_ok(&json!({"probe": {}})) && input_ok(&json!({"fill": {"password": "p", "origin": "https://a"}}))
        );
        assert!(!input_ok(&json!({"tap": {}, "text": {}})));
        assert!(!input_ok(&json!({"text": "hi"})));
        assert!(!input_ok(&json!([1])));
        let mut b = Bucket { since: Instant::now(), used: 0, told: None };
        assert_eq!((0..50).filter(|_| b.take()).count(), PER_SECOND as usize);
        assert!(b.tell() && !b.tell(), "the phone hears about dropped input once a second at most");
    }

    /// The whole live view against the bridge's real socket: the node proves the key and starts the hold as the
    /// person; the phone's sealed input reaches the bridge (a `start` of its own never does); the bridge's lines reach
    /// the phone sealed; the bridge's end ends the view, and the socket closes, handing the tab back.
    #[tokio::test]
    async fn a_live_view_carries_the_phones_input_and_the_bridges_pictures() {
        use crate::browser_bridge::ViewFromNode as F;
        use fleetlayer_plane::link::{Opener, Sealer};
        use tokio_tungstenite::tungstenite::protocol::Role;
        let dir = tempfile::tempdir().unwrap();
        let node = Node::for_test(dir.path());
        let path = dir.path().join("view.sock");
        let (tx, mut bridge) = tokio::sync::mpsc::channel(8);
        tokio::spawn(crate::browser_bridge::view_listen(
            crate::browser_bridge::view_bind(&path).unwrap(),
            "k".into(),
            tx,
        ));
        let typed = crate::tools::Typed::default();
        let target = Target {
            tool: "browser".into(),
            caller: "ci@agents".into(),
            bridge: Some(crate::browser_view::BridgeAt {
                key: "k".into(),
                path,
                typed: typed.clone(),
                reads: vec!["browser_evaluate".into()],
            }),
        };
        let view = View {
            tenant: "t".into(),
            node: node.name.clone(),
            stream_id: "s".into(),
            session: "ci@agents".into(),
            person: "person:nathan".into(),
            person_id: "p_nathan".into(),
            until: jiff::Timestamp::now().as_millisecond() + 60_000,
        };
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let sealed = Sealed { person: "p_nathan".into(), seal: Sealer::new(&a), open: Opener::new(&b) };
        let (near, far) = tokio::io::duplex(1 << 20);
        let near = tokio_tungstenite::WebSocketStream::from_raw_socket(near, Role::Server, None).await;
        let mut phone = tokio_tungstenite::WebSocketStream::from_raw_socket(far, Role::Client, None).await;
        let (mut phone_open, mut phone_seal) = (Opener::new(&a), Sealer::new(&b));
        let n = node.clone();
        let running = tokio::spawn(async move { run(&n, &view, Some(target), near, sealed).await });

        let Some(F::Connected(back)) = bridge.recv().await else { panic!("the node proved the key") };
        let Some(F::Line(start)) = bridge.recv().await else { panic!("a start") };
        assert_eq!(start, r#"{"start":{"who":"nathan"}}"#);
        back.send(r#"{"started":{"tab":7}}"#.into()).await.unwrap();
        back.send(r#"{"frame":{"n":1,"jpeg":"anBlZw","w":800,"h":600}}"#.into()).await.unwrap();
        let mut heard = vec![];
        for _ in 0..3 {
            let Some(Ok(Message::Binary(f))) = phone.next().await else { panic!("a sealed line") };
            heard.push(String::from_utf8(phone_open.open(&f).unwrap()).unwrap());
        }
        assert!(heard[0].contains("started") && heard[2].contains("\"frame\""), "{heard:?}");
        assert_eq!(
            heard[1], r#"{"agent":{"reads":["browser_evaluate"]}}"#,
            "the phone hears what the agent could read back"
        );

        let mut say = |v: Value| Message::Binary(phone_seal.seal(v.to_string().as_bytes()).unwrap().into());
        phone.send(say(json!({"tap": {"frame": 1, "x": 0.5, "y": 0.5}}))).await.unwrap();
        let typed_in = "hunter2";
        phone.send(say(json!({"fill": {"username": "nathan", "password": typed_in, "origin": "https://example.com", "submit": true}})))
            .await
            .unwrap();
        phone.send(say(json!({"text": {"s": "short"}}))).await.unwrap();
        phone.send(say(json!({"start": {"who": "someone else"}}))).await.unwrap();
        phone.send(say(json!({"end": {}}))).await.unwrap();
        let Some(F::Line(tap)) = bridge.recv().await else { panic!("the tap") };
        assert!(tap.starts_with(r#"{"tap""#), "{tap}");
        let Some(F::Line(fill)) = bridge.recv().await else { panic!("the fill") };
        assert!(fill.starts_with(r#"{"fill""#) && fill.contains("hunter2"), "the bridge types it");
        let Some(F::Line(_short)) = bridge.recv().await else { panic!("the text") };
        let masked: Vec<String> = typed.lock().unwrap().iter().map(|(r, v)| format!("{r}={}", v.as_str())).collect();
        assert_eq!(masked, [format!("{TYPED}=hunter2")], "the password is masked for the agent; short text isn't");
        let Some(F::Line(end)) = bridge.recv().await else { panic!("the end") };
        assert_eq!(end, r#"{"end":{}}"#, "the phone's own start never reached the bridge");

        back.send(r#"{"ended":{"why":"the person handed the tab back"}}"#.into()).await.unwrap();
        let Some(Ok(Message::Binary(f))) = phone.next().await else { panic!("the end, sealed") };
        assert!(String::from_utf8(phone_open.open(&f).unwrap()).unwrap().contains("handed the tab back"));
        tokio::time::timeout(Duration::from_secs(5), running).await.unwrap().unwrap();
        assert!(matches!(bridge.recv().await, Some(F::Gone)), "the socket closed: the agent has its tab back");
    }
}
