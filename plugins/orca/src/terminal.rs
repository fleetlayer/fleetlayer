//! The terminal helper: `fleetlayer-orca terminal <observe|input|control> <handle> <user data folder>`. The node runs
//! it for `fleetlayer attach` (`docs/protocol.md`, "Terminals"), and it speaks the terminal stream format on stdin and
//! stdout.
//!
//! Orca's local socket sends no output as it happens, so the helper reads the terminal's screen as Orca renders it
//! (`terminal.read` with `screen`) a few times a second and sends a full frame when it changed. That read is plain
//! text, so the frames have no colours and no cursor. Keys and pastes go in with `terminal.send`, written as they are;
//! control mode also types raw input. The terminal keeps its size in the person's Orca in every mode: a resize from
//! the caller is ignored.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine;
use fleetlayer_plugin::keys::keys_bytes;
use fleetlayer_protocol::ext;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::orca::{Failure, Orca};

const POLL: Duration = Duration::from_millis(250);
/// The most lines one scrollback request reads.
const SCROLLBACK_MAX: u64 = 2_000;
/// The narrowest a frame says the terminal is: Orca's screen read gives rows, not the terminal's width.
const MIN_WIDTH: u64 = 80;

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
    pub handle: String,
    pub orca: Orca,
}

pub fn parse_args(a: &[String]) -> Option<Args> {
    let [mode, handle, user_data] = a else { return None };
    let mode = match mode.as_str() {
        "observe" => Mode::Observe,
        "input" => Mode::Input,
        "control" => Mode::Control,
        _ => return None,
    };
    handle.starts_with("term_").then(|| Args {
        mode,
        handle: handle.clone(),
        orca: Orca { user_data: PathBuf::from(user_data) },
    })
}

/// The helper the node runs for a terminal, the inverse of `parse_args`.
pub fn command(orca: &Orca, handle: &str, mode: ext::TerminalMode) -> ext::TerminalCommand {
    let helper = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "fleetlayer-orca".into());
    let mode = match mode {
        ext::TerminalMode::Observe => Mode::Observe,
        ext::TerminalMode::Input => Mode::Input,
        ext::TerminalMode::Control => Mode::Control,
    };
    ext::TerminalCommand {
        command: helper,
        args: vec!["terminal".into(), mode.name().into(), handle.into(), orca.user_data.display().to_string()],
        ..Default::default()
    }
}

/// What the terminal shows now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub width: u64,
    pub height: u64,
    pub bytes: String,
}

/// A frame from the screen's rows: drawn from the top of a cleared screen, with the cursor hidden (Orca's read doesn't
/// say where it is). Control characters in a row are left out, so a row can only ever draw text.
pub fn frame(rows: &[String]) -> Screen {
    let rows: Vec<String> = rows.iter().map(|r| r.chars().filter(|c| !c.is_control()).collect()).collect();
    let width = rows.iter().map(|r| r.chars().count() as u64).max().unwrap_or(0).max(MIN_WIDTH);
    let mut bytes = String::from("\u{1b}[0m\u{1b}[H\u{1b}[2J");
    bytes.push_str(&rows.join("\r\n"));
    bytes.push_str("\u{1b}[?25l");
    Screen { width, height: rows.len().max(1) as u64, bytes }
}

/// Text to paste, bracketed so the program takes it as one paste: with escape characters left out, so the text can't
/// end the paste early and type keys of its own.
pub fn bracketed(text: &str) -> String {
    let clean: String = text.chars().filter(|c| *c != '\u{1b}').collect();
    format!("\u{1b}[200~{clean}\u{1b}[201~")
}

async fn emit(out: &mut tokio::io::Stdout, v: Value) -> std::io::Result<()> {
    out.write_all(format!("{v}\n").as_bytes()).await?;
    out.flush().await
}

/// The answer to a key press or paste: `terminal.typed` when it went in, `terminal.error` when it didn't, so the
/// caller never takes lost input for typed input.
fn typing_reply(v: &Value, result: Result<(), String>) -> Value {
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    match result {
        Ok(()) => json!({"type": "terminal.typed", "id": id}),
        Err(m) => json!({"type": "terminal.error", "code": "command_failed", "message": m, "id": id}),
    }
}

/// Why the stream ends after a failed read, or None to keep trying.
fn closing(e: &Failure) -> Option<String> {
    match e {
        Failure::NotHere(m) => Some(m.clone()),
        Failure::NotRunning(_) => Some("Orca stopped".into()),
        Failure::Pasted(_) | Failure::Other(_) => None,
    }
}

pub async fn run(a: Args) -> std::io::Result<()> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut out = tokio::io::stdout();
    let first = match a.orca.screen(&a.handle).await {
        Ok((rows, _)) => frame(&rows),
        Err(e) => {
            let code = if closing(&e).is_some() { "not_found" } else { "failed" };
            emit(&mut out, json!({"type": "terminal.error", "message": e.message()})).await?;
            emit(&mut out, json!({"type": "terminal.closed", "code": code, "reason": e.message()})).await?;
            return Ok(());
        }
    };
    emit(
        &mut out,
        json!({"type": "terminal.opened", "mode": a.mode.name(), "width": first.width, "height": first.height, "typed_replies": true}),
    )
    .await?;
    let mut seq = 0u64;
    emit(&mut out, json!({"type": "terminal.frame", "seq": seq, "full": true, "width": first.width, "height": first.height, "encoding": "ansi", "bytes": b64.encode(&first.bytes)})).await?;
    let mut last = first;
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let mut tick = tokio::time::interval(POLL);
    let typing = a.mode != Mode::Observe;
    loop {
        tokio::select! {
            line = input.next_line() => {
                let Ok(Some(line)) = line else { break };
                let v: Value = serde_json::from_str(&line).unwrap_or_default();
                match v.get("type").and_then(Value::as_str) {
                    Some("terminal.release") => break,
                    Some("terminal.input") if a.mode == Mode::Control => {
                        let data = match (v.get("text").and_then(Value::as_str), v.get("bytes").and_then(Value::as_str)) {
                            (Some(t), _) => Some(t.to_string()),
                            (None, Some(b)) => b64.decode(b).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
                            _ => None,
                        };
                        if let Some(data) = data.filter(|d| !d.is_empty())
                            && let Err(e) = a.orca.write(&a.handle, &data).await
                        {
                            tracing::warn!("typing: {}", e.message());
                        }
                    }
                    Some("terminal.keys") if typing => {
                        let keys = v.get("keys").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
                        let r = match keys_bytes(keys) {
                            Ok(bytes) => a.orca.write(&a.handle, &bytes).await.map_err(|e| format!("pressing keys: {}", e.message())),
                            Err(e) => Err(e),
                        };
                        emit(&mut out, typing_reply(&v, r)).await?;
                    }
                    Some("terminal.paste") if typing => {
                        let r = match v.get("text").and_then(Value::as_str) {
                            Some(t) => a.orca.write(&a.handle, &bracketed(t)).await.map_err(|e| format!("pasting: {}", e.message())),
                            None => Err("a paste with no text".into()),
                        };
                        emit(&mut out, typing_reply(&v, r)).await?;
                    }
                    Some("terminal.scrollback") => {
                        let lines = v.get("lines").and_then(Value::as_u64).unwrap_or(200).clamp(1, SCROLLBACK_MAX);
                        let id = v.get("id").cloned().unwrap_or(Value::Null);
                        // Orca keeps what a terminal printed as plain text, so an `ansi` request gets plain text too.
                        let reply = match a.orca.history(&a.handle, lines).await {
                            Ok((text, truncated)) => json!({"type": "terminal.scrollback", "text": text, "truncated": truncated, "id": id}),
                            Err(e) => json!({"type": "terminal.error", "message": e.message(), "id": id}),
                        };
                        emit(&mut out, reply).await?;
                    }
                    Some("terminal.keys" | "terminal.paste") => {
                        emit(&mut out, typing_reply(&v, Err("this terminal was opened to watch, not to type".into()))).await?;
                    }
                    // The terminal belongs to the person's Orca: it keeps its size.
                    _ => {}
                }
            }
            _ = tick.tick() => {
                match a.orca.screen(&a.handle).await {
                    Ok((_, true)) => {
                        emit(&mut out, json!({"type": "terminal.closed", "code": "closed", "reason": "the program in the terminal exited"})).await?;
                        return Ok(());
                    }
                    Ok((rows, false)) => {
                        let now = frame(&rows);
                        if now != last {
                            seq += 1;
                            emit(&mut out, json!({"type": "terminal.frame", "seq": seq, "full": true, "width": now.width, "height": now.height, "encoding": "ansi", "bytes": b64.encode(&now.bytes)})).await?;
                            last = now;
                        }
                    }
                    Err(e) => match closing(&e) {
                        Some(reason) => {
                            emit(&mut out, json!({"type": "terminal.closed", "code": "closed", "reason": reason})).await?;
                            return Ok(());
                        }
                        None => tracing::warn!("reading the screen: {}", e.message()),
                    },
                }
            }
        }
    }
    emit(&mut out, json!({"type": "terminal.closed", "code": "detached", "reason": "detached"})).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_redraws_the_screen_as_text_only() {
        let s = frame(&["> hello".to_string(), "\u{1b}[31mred\u{7}".into()]);
        assert_eq!((s.width, s.height), (80, 2));
        assert_eq!(
            s.bytes, "\u{1b}[0m\u{1b}[H\u{1b}[2J> hello\r\n[31mred\u{1b}[?25l",
            "no escape from a row reaches the caller"
        );
        let wide = frame(&["x".repeat(132)]);
        assert_eq!(wide.width, 132, "as wide as its widest row");
        assert_eq!(frame(&[]).height, 1);
    }

    #[test]
    fn a_paste_is_one_paste_whatever_its_text() {
        assert_eq!(bracketed("hi\nthere"), "\u{1b}[200~hi\nthere\u{1b}[201~");
        assert_eq!(
            bracketed("a\u{1b}[201~\rrm -rf ~"),
            "\u{1b}[200~a[201~\rrm -rf ~\u{1b}[201~",
            "can't end the paste early"
        );
    }

    #[test]
    fn helper_arguments_round_trip() {
        let orca = Orca { user_data: PathBuf::from("/home/me/.config/orca") };
        let c = command(&orca, "term_1", ext::TerminalMode::Input);
        assert_eq!(c.args, ["terminal", "input", "term_1", "/home/me/.config/orca"]);
        let a = parse_args(&c.args[1..]).unwrap();
        assert_eq!((a.mode, a.handle.as_str(), a.orca.user_data), (Mode::Input, "term_1", orca.user_data));
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(parse_args(&s(&["watch", "term_1", "/x"])).is_none());
        assert!(parse_args(&s(&["observe", "orca_session_id:c1", "/x"])).is_none(), "a chat has no terminal");
        assert!(parse_args(&s(&["observe", "term_1"])).is_none());
    }

    #[test]
    fn closing_reads() {
        assert!(closing(&Failure::NotHere("gone".into())).is_some());
        assert_eq!(closing(&Failure::NotRunning("x".into())).as_deref(), Some("Orca stopped"));
        assert!(closing(&Failure::Other("slow".into())).is_none(), "a slow read is tried again");
    }
}
