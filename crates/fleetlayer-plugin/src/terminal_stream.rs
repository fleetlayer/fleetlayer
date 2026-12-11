//! The helper's side of the terminal stream format (`docs/protocol.md`, "Terminals"): one JSON line per message on
//! stdout, with frames numbered in order.

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

/// What a terminal helper writes to the node.
pub struct Stream {
    out: tokio::io::Stdout,
    seq: u64,
}

impl Default for Stream {
    fn default() -> Self {
        Stream { out: tokio::io::stdout(), seq: 0 }
    }
}

impl Stream {
    /// One message, flushed straight away.
    pub async fn emit(&mut self, v: Value) -> std::io::Result<()> {
        self.out.write_all(format!("{v}\n").as_bytes()).await?;
        self.out.flush().await
    }

    /// `terminal.opened` in `mode`, answering each key press and paste, then the first full frame.
    pub async fn open(&mut self, mode: &str, width: u64, height: u64, bytes_b64: String) -> std::io::Result<()> {
        self.emit(
            json!({"type": "terminal.opened", "mode": mode, "width": width, "height": height, "typed_replies": true}),
        )
        .await?;
        self.emit(Self::full(0, width, height, bytes_b64)).await
    }

    /// The next full frame.
    pub async fn frame(&mut self, width: u64, height: u64, bytes_b64: String) -> std::io::Result<()> {
        self.seq += 1;
        self.emit(Self::full(self.seq, width, height, bytes_b64)).await
    }

    /// The terminal couldn't be opened: why, then the end of the stream.
    pub async fn refuse(&mut self, code: &str, message: &str) -> std::io::Result<()> {
        self.emit(json!({"type": "terminal.error", "message": message})).await?;
        self.close(code, message).await
    }

    /// The end of the stream.
    pub async fn close(&mut self, code: &str, reason: &str) -> std::io::Result<()> {
        self.emit(json!({"type": "terminal.closed", "code": code, "reason": reason})).await
    }

    fn full(seq: u64, width: u64, height: u64, bytes_b64: String) -> Value {
        json!({"type": "terminal.frame", "seq": seq, "full": true, "width": width, "height": height, "encoding": "ansi", "bytes": bytes_b64})
    }
}
