//! The terminal helper: `fleetlayer-herdr-core terminal <observe|input|control> <terminal> <cols> <rows> <socket>`.
//! The node runs it for `fleetlayer attach` (`docs/protocol.md`, "Terminals"), and it speaks the terminal stream
//! format on stdin and stdout.
//!
//! It attaches to the terminal with herdr-core's own stream (`terminal.attach` on a framed connection: frames of
//! `[channel u32 LE][kind u8][len u32 LE][payload]`, JSON-RPC on channel 0), so the caller sees the program's output
//! as it comes. herdr-core's first paint goes out as a full frame, and its output after that as frames that aren't
//! full. Each chunk written out is answered with CREDIT, as herdr-core's flow control asks.
//!
//! - `observe` attaches as an observer: herdr-core never takes its input or size.
//! - `input` joins passively (`resumed`) at the terminal's own size, so it never resizes it, and types keys and
//!   pastes as the person's keyboard would.
//! - `control` attaches at the caller's size and also types raw input and passes resizes on.
//!
//! Scrollback is read with `terminal.read` on the same connection. Keys and pastes are confirmed with `terminal.typed`
//! (the stream opens with `typed_replies`) and a failure is answered with `terminal.error`, each carrying the
//! command's `id`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use fleetlayer_plugin::keys::keys_bytes;
use fleetlayer_plugin::terminal_stream::Stream;

use crate::hc::{Core, Failure, Terminal};

/// Frame kinds.
pub const DATA: u8 = 0;
pub const CREDIT: u8 = 1;
pub const CLOSE: u8 = 2;
pub const RESIZE: u8 = 3;
pub const SIZE_CONTROL: u8 = 7;

/// The largest payload herdr-core sends in one frame.
const MAX_PAYLOAD: usize = 16 << 20;
/// The most scrollback one request reads.
const SCROLLBACK_MAX: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Observe,
    Input,
    Control,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Observe => "observe",
            Mode::Input => "input",
            Mode::Control => "control",
        }
    }
}

pub struct Args {
    pub mode: Mode,
    pub terminal: String,
    pub cols: u16,
    pub rows: u16,
    pub socket: PathBuf,
}

pub fn parse_args(a: &[String]) -> Option<Args> {
    let [mode, terminal, cols, rows, socket] = a else { return None };
    let mode = match mode.as_str() {
        "observe" => Mode::Observe,
        "input" => Mode::Input,
        "control" => Mode::Control,
        _ => return None,
    };
    Some(Args {
        mode,
        terminal: terminal.clone(),
        cols: cols.parse().ok()?,
        rows: rows.parse().ok()?,
        socket: socket.into(),
    })
}

/// The helper's arguments, the inverse of `parse_args`.
pub fn helper_args(mode: Mode, terminal: &str, cols: u16, rows: u16, socket: &Path) -> Vec<String> {
    vec![
        "terminal".into(),
        mode.name().into(),
        terminal.into(),
        cols.to_string(),
        rows.to_string(),
        socket.display().to_string(),
    ]
}

/// One frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub channel: u32,
    pub kind: u8,
    pub payload: Vec<u8>,
}

pub fn encode(channel: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(9 + payload.len());
    b.extend_from_slice(&channel.to_le_bytes());
    b.push(kind);
    b.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(u32::MAX).to_le_bytes());
    b.extend_from_slice(payload);
    b
}

pub async fn read_frame<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> std::io::Result<Frame> {
    let mut head = [0u8; 9];
    r.read_exact(&mut head).await?;
    let channel = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let len = u32::from_le_bytes([head[5], head[6], head[7], head[8]]) as usize;
    if len > MAX_PAYLOAD {
        return Err(std::io::Error::other(format!("a frame of {len} bytes is over herdr-core's limit")));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await?;
    Ok(Frame { channel, kind: head[4], payload })
}

/// A framed connection's writing side.
struct Writer(OwnedWriteHalf);

impl Writer {
    async fn frame(&mut self, channel: u32, kind: u8, payload: &[u8]) -> std::io::Result<()> {
        self.0.write_all(&encode(channel, kind, payload)).await?;
        self.0.flush().await
    }

    async fn rpc(&mut self, id: u64, method: &str, params: Value) -> std::io::Result<()> {
        let m = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.frame(0, DATA, m.to_string().as_bytes()).await
    }
}

/// A connection switched to framed mode (`hello` with `framed: true`), split, with what was read past the reply.
async fn framed(core: &Core) -> Result<(BufReader<OwnedReadHalf>, Writer), String> {
    let conn = core.connect().await.map_err(|e| e.message().to_string())?;
    let (r, mut w) = conn.into_split();
    let hello = json!({"jsonrpc": "2.0", "id": 0, "method": "hello", "params": {"generation": 1, "framed": true}});
    w.write_all(format!("{hello}\n").as_bytes()).await.map_err(|e| format!("hello: {e}"))?;
    let mut r = BufReader::new(r);
    let mut line = String::new();
    r.read_line(&mut line).await.map_err(|e| format!("hello: {e}"))?;
    let v: Value = serde_json::from_str(&line).unwrap_or_default();
    if let Some(e) = v.get("error") {
        return Err(crate::hc::classify(e).message().to_string());
    }
    if v.pointer("/result/framed") != Some(&json!(true)) {
        return Err("herdr-core didn't switch the connection to framed mode".into());
    }
    Ok((r, Writer(w)))
}

/// The last `lines` lines of `terminal.read`'s text, without blank lines at its end: `(text, truncated)`.
pub fn scrollback_of(text: &str, lines: usize) -> (String, bool) {
    let lines = lines.clamp(1, SCROLLBACK_MAX);
    let all: Vec<&str> = text.lines().collect();
    let end = all.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
    let start = end.saturating_sub(lines);
    (all[start..end].join("\n"), start > 0)
}

/// Text pasted as a terminal's keyboard pastes it: bracketed, so the program takes newlines as part of the paste.
pub fn paste_bytes(text: &str) -> Vec<u8> {
    format!("\u{1b}[200~{text}\u{1b}[201~").into_bytes()
}

/// `terminal.attach`'s params for a mode: an observer at any size, input passively at the terminal's own size (so it
/// never resizes it), control at the caller's.
pub fn attach_params(a: &Args, t: &Terminal) -> Value {
    let (cols, rows) = match a.mode {
        Mode::Control => (a.cols, a.rows),
        _ if t.cols > 0 && t.rows > 0 => (t.cols, t.rows),
        _ => (a.cols, a.rows),
    };
    json!({
        "terminal": a.terminal,
        "cols": cols,
        "rows": rows,
        "observe": a.mode == Mode::Observe,
        "resumed": a.mode == Mode::Input,
        "resize_notifications": a.mode == Mode::Observe,
    })
}

/// How long between two steps of a [`type_into`], so the program takes each (a key after a paste) on its own.
const STEP_PAUSE: std::time::Duration = std::time::Duration::from_millis(350);

/// Types into a terminal as its person's keyboard would, for the node's safe typing (`SESSION_KEYS`, sc-13524). It
/// joins the terminal passively (`resumed`, at the terminal's own size, so nothing is resized), writes each chunk a
/// moment apart, then leaves. herdr-core's `terminal.send` can't do this: it waits at most 60 seconds for a person's
/// draft, then pastes after it and presses Enter, which sends the draft too.
pub async fn type_into(core: &Core, terminal: &str, chunks: &[Vec<u8>]) -> Result<(), Failure> {
    let t = Terminal::from_value(&core.call("terminal.get", json!({"terminal": terminal})).await?).unwrap_or_default();
    if t.state == "finished" {
        return Err(Failure::NotHere(format!("{terminal} has finished")));
    }
    let (mut r, mut w) = framed(core).await.map_err(Failure::Other)?;
    let io = |e: std::io::Error| Failure::Other(format!("typing into {terminal}: {e}"));
    let a = Args { mode: Mode::Input, terminal: terminal.into(), cols: 80, rows: 24, socket: core.socket.clone() };
    w.rpc(1, "terminal.attach", attach_params(&a, &t)).await.map_err(io)?;
    let reply = tokio::time::timeout(crate::hc::CALL_TIMEOUT, async {
        loop {
            let f = read_frame(&mut r).await?;
            if f.channel != 0 || f.kind != DATA {
                continue;
            }
            let v: Value = serde_json::from_slice(&f.payload).unwrap_or_default();
            if v.get("id") == Some(&json!(1)) {
                return Ok::<Value, std::io::Error>(v);
            }
        }
    })
    .await
    .map_err(|_| Failure::Other(format!("herdr-core didn't let this plugin join {terminal} in time")))?
    .map_err(io)?;
    if let Some(e) = reply.get("error") {
        return Err(crate::hc::classify(e));
    }
    let channel = reply
        .pointer("/result/channel")
        .and_then(Value::as_u64)
        .and_then(|c| u32::try_from(c).ok())
        .ok_or_else(|| Failure::Other("herdr-core's attach named no channel".into()))?;
    for (i, chunk) in chunks.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(STEP_PAUSE).await;
        }
        if !chunk.is_empty() {
            w.frame(channel, DATA, chunk).await.map_err(io)?;
        }
    }
    // herdr-core drops what it queued for this viewer and answers with an empty CLOSE; nothing waits for it.
    let _ = w.frame(channel, CLOSE, &[]).await;
    Ok(())
}

/// The last `lines` lines of a terminal's screen and scrollback, as plain text (`terminal.read`).
pub async fn screen(core: &Core, terminal: &str, lines: usize) -> Result<String, Failure> {
    let lines = lines.clamp(1, SCROLLBACK_MAX);
    let v = core.call("terminal.read", json!({"terminal": terminal, "lines": lines})).await?;
    Ok(scrollback_of(v.get("text").and_then(Value::as_str).unwrap_or_default(), lines).0)
}

/// Why a stream closed, from herdr-core's CLOSE payload (`{"reason":"exited","exit_code":0,…}`).
fn close_reason(payload: &[u8]) -> String {
    let v: Value = serde_json::from_slice(payload).unwrap_or_default();
    match v.get("reason").and_then(Value::as_str) {
        Some("exited") => match v.get("exit_code").and_then(Value::as_i64) {
            Some(c) => format!("the program exited with code {c}"),
            None => "the program exited".into(),
        },
        Some(r) => r.to_string(),
        None => "herdr-core closed the terminal".into(),
    }
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut out = Stream::default();
    let core = Core { socket: a.socket.clone() };
    let t = match core.call("terminal.get", json!({"terminal": a.terminal})).await {
        Ok(v) => Terminal::from_value(&v).unwrap_or_default(),
        Err(e) => return Ok(out.refuse("not_found", e.message()).await?),
    };
    if t.state == "finished" {
        return Ok(out.refuse("not_found", &format!("{} has finished", a.terminal)).await?);
    }
    let (mut r, mut w) = match framed(&core).await {
        Ok(c) => c,
        Err(m) => return Ok(out.refuse("not_found", &m).await?),
    };
    w.rpc(1, "terminal.attach", attach_params(&a, &t)).await?;
    let reply = loop {
        let f = read_frame(&mut r).await?;
        if f.channel != 0 || f.kind != DATA {
            continue;
        }
        let v: Value = serde_json::from_slice(&f.payload).unwrap_or_default();
        if v.get("id") == Some(&json!(1)) {
            break v;
        }
    };
    if let Some(e) = reply.get("error") {
        let f = crate::hc::classify(e);
        let code = if matches!(f, Failure::NotHere(_)) { "not_found" } else { "refused" };
        return Ok(out.refuse(code, f.message()).await?);
    }
    let result = reply.get("result").cloned().unwrap_or_default();
    let Some(channel) = result.get("channel").and_then(Value::as_u64).and_then(|c| u32::try_from(c).ok()) else {
        return Ok(out.refuse("refused", "herdr-core's attach named no channel").await?);
    };
    let (mut width, mut height) = match a.mode {
        Mode::Control => (u64::from(a.cols), u64::from(a.rows)),
        _ => {
            let at = |k: &str, or: u16| {
                result.pointer(&format!("/terminal/{k}")).and_then(Value::as_u64).unwrap_or(u64::from(or))
            };
            (at("cols", a.cols), at("rows", a.rows))
        }
    };
    // The first paint follows, drawn over a cleared screen.
    out.open(a.mode.name(), width, height, b64.encode("\u{1b}[H\u{1b}[2J")).await?;

    let (tx, mut frames) = tokio::sync::mpsc::channel::<std::io::Result<Frame>>(64);
    let reader = tokio::spawn(async move {
        loop {
            let f = read_frame(&mut r).await;
            let done = f.is_err();
            if tx.send(f).await.is_err() || done {
                break;
            }
        }
    });
    let control = a.mode == Mode::Control;
    let typing = a.mode != Mode::Observe;
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    // Scrollback requests on channel 0, by their JSON-RPC id: the caller's id and how many lines.
    let mut reads: HashMap<u64, (Value, usize)> = HashMap::new();
    let mut next_id = 2u64;
    let mut seq = 0u64;
    let result = loop {
        tokio::select! {
            f = frames.recv() => {
                let f = match f {
                    Some(Ok(f)) => f,
                    Some(Err(_)) | None => break ("closed", "herdr-core closed the connection".to_string()),
                };
                match (f.channel, f.kind) {
                    (c, DATA) if c == channel => {
                        if !f.payload.is_empty() {
                            seq += 1;
                            out.emit(json!({"type": "terminal.frame", "seq": seq, "full": false, "width": width, "height": height, "encoding": "ansi", "bytes": b64.encode(&f.payload)})).await?;
                        }
                        let n = u32::try_from(f.payload.len()).unwrap_or(u32::MAX);
                        w.frame(channel, CREDIT, &n.to_le_bytes()).await?;
                    }
                    (c, CLOSE) if c == channel => break ("closed", close_reason(&f.payload)),
                    (c, RESIZE | SIZE_CONTROL) if c == channel && f.payload.len() >= 4 => {
                        width = u64::from(u16::from_le_bytes([f.payload[0], f.payload[1]]));
                        height = u64::from(u16::from_le_bytes([f.payload[2], f.payload[3]]));
                    }
                    (0, DATA) => {
                        let v: Value = serde_json::from_slice(&f.payload).unwrap_or_default();
                        let Some((id, lines)) = v.get("id").and_then(Value::as_u64).and_then(|n| reads.remove(&n)) else { continue };
                        let reply = match (v.pointer("/result/text").and_then(Value::as_str), v.get("error")) {
                            (Some(text), None) => {
                                let (text, truncated) = scrollback_of(text, lines);
                                json!({"type": "terminal.scrollback", "text": text, "truncated": truncated, "id": id})
                            }
                            (_, e) => {
                                let m = e.map(crate::hc::classify).map_or("herdr-core didn't read the terminal".to_string(), |f| f.message().to_string());
                                json!({"type": "terminal.error", "code": "command_failed", "message": m, "id": id})
                            }
                        };
                        out.emit(reply).await?;
                    }
                    _ => {}
                }
            }
            line = input.next_line() => {
                let Ok(Some(line)) = line else { break ("detached", "detached".to_string()) };
                let v: Value = serde_json::from_str(&line).unwrap_or_default();
                let id = v.get("id").cloned().unwrap_or(Value::Null);
                match v.get("type").and_then(Value::as_str) {
                    Some("terminal.release") => break ("detached", "detached".to_string()),
                    Some("terminal.input") if control => {
                        let data = match (v.get("text").and_then(Value::as_str), v.get("bytes").and_then(Value::as_str)) {
                            (Some(t), _) => Some(t.as_bytes().to_vec()),
                            (None, Some(b)) => b64.decode(b).ok(),
                            _ => None,
                        };
                        if let Some(data) = data.filter(|d| !d.is_empty()) {
                            w.frame(channel, DATA, &data).await?;
                        }
                    }
                    Some("terminal.resize") if control => {
                        let size = |k: &str| v.get(k).and_then(Value::as_u64).and_then(|n| u16::try_from(n).ok());
                        if let (Some(c), Some(r)) = (size("cols"), size("rows")) {
                            let mut p = c.to_le_bytes().to_vec();
                            p.extend_from_slice(&r.to_le_bytes());
                            w.frame(channel, RESIZE, &p).await?;
                            (width, height) = (u64::from(c), u64::from(r));
                        }
                    }
                    Some("terminal.scrollback") => {
                        let lines = v.get("lines").and_then(Value::as_u64).map_or(200, |n| usize::try_from(n).unwrap_or(SCROLLBACK_MAX)).clamp(1, SCROLLBACK_MAX);
                        reads.insert(next_id, (id, lines));
                        w.rpc(next_id, "terminal.read", json!({"terminal": a.terminal, "lines": lines})).await?;
                        next_id += 1;
                    }
                    Some("terminal.keys" | "terminal.paste") if !typing => {
                        out.emit(json!({"type": "terminal.error", "code": "command_failed", "message": "this terminal was opened to watch, not to type", "id": id})).await?;
                    }
                    Some("terminal.keys") => {
                        let keys = v.get("keys").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
                        match keys_bytes(keys) {
                            Ok(data) => {
                                if !data.is_empty() {
                                    w.frame(channel, DATA, data.as_bytes()).await?;
                                }
                                out.emit(json!({"type": "terminal.typed", "id": id})).await?;
                            }
                            Err(m) => out.emit(json!({"type": "terminal.error", "code": "command_failed", "message": m, "id": id})).await?,
                        }
                    }
                    Some("terminal.paste") => match v.get("text").and_then(Value::as_str) {
                        Some(text) => {
                            w.frame(channel, DATA, &paste_bytes(text)).await?;
                            out.emit(json!({"type": "terminal.typed", "id": id})).await?;
                        }
                        None => out.emit(json!({"type": "terminal.error", "code": "command_failed", "message": "a paste with no text", "id": id})).await?,
                    },
                    _ => {}
                }
            }
        }
    };
    if result.0 == "detached" {
        // herdr-core drops what it queued for this viewer and answers with an empty CLOSE; nothing waits for it.
        let _ = w.frame(channel, CLOSE, &[]).await;
    }
    reader.abort();
    out.close(result.0, &result.1).await?;
    Ok(())
}
