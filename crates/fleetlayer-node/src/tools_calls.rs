//! The caller's browser calls still waiting for their answers (sc-10647).
//!
//! Playwright MCP runs tool calls concurrently. An agent that sends `browser_navigate` and `browser_focus` together
//! (Claude Code sends a turn's tool calls at once) had the focus marker evaluated in whatever tab was Playwright's
//! current one before the navigation chose or opened its tab: an `about:blank` tab came to the front and the page
//! stayed behind. The node's own calls in the caller's tab (`browser_focus`, `browser_fill_secret`) wait here for the
//! calls the caller sent before them, so they run in the tab those calls left current.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

/// The longest the node's own call waits for the caller's earlier ones: a call that never answers (the server lost
/// it) mustn't stop the tab from being shown.
pub const WAIT_AT_MOST: Duration = Duration::from_secs(30);

/// The caller's calls sent to the server and not answered yet, by their JSON-RPC ID (as JSON text).
#[derive(Default)]
pub struct Calls {
    waiting: Mutex<HashSet<String>>,
    answered: tokio::sync::Notify,
}

impl Calls {
    /// The caller's call `line` went to the server.
    pub fn sent(&self, line: &str) {
        let Some(id) = id_of(line) else { return };
        if let Ok(mut w) = self.waiting.lock() {
            w.insert(id);
        }
    }

    /// A line from the server: if it answers one of the caller's calls, that one is done.
    pub fn heard(&self, line: &str) {
        let Ok(mut w) = self.waiting.lock() else { return };
        if w.is_empty() || !(line.contains("\"result\"") || line.contains("\"error\"")) {
            return;
        }
        if let Some(id) = id_of(line)
            && w.remove(&id)
        {
            drop(w);
            self.answered.notify_waiters();
        }
    }

    /// Wait until every call sent before now is answered, at most `limit`. False when it gave up waiting.
    pub async fn settled(&self, limit: Duration) -> bool {
        let before: HashSet<String> = self.waiting.lock().map(|w| w.clone()).unwrap_or_default();
        if before.is_empty() {
            return true;
        }
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let answered = self.answered.notified();
            tokio::pin!(answered);
            answered.as_mut().enable();
            let left = self.waiting.lock().map(|w| w.iter().any(|id| before.contains(id))).unwrap_or(false);
            if !left {
                return true;
            }
            if tokio::time::timeout_at(deadline, answered).await.is_err() {
                return false;
            }
        }
    }
}

/// A JSON-RPC message's ID, as JSON text (`5`, `"a"`); None without one.
fn id_of(line: &str) -> Option<String> {
    /// Only the ID: the rest of an answer (a page's snapshot) is skipped, not built.
    #[derive(serde::Deserialize)]
    struct Id {
        id: Option<Value>,
    }
    match serde_json::from_str::<Id>(line).ok()?.id? {
        Value::Null => None,
        id => Some(id.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn waits_for_the_calls_sent_before_it_and_no_others() {
        crate::test_watchdog::watch();
        let c = std::sync::Arc::new(Calls::default());
        assert!(c.settled(Duration::from_millis(10)).await, "nothing sent: no wait");
        c.sent(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"browser_navigate"}}"#);
        c.sent(r#"{"jsonrpc":"2.0","id":"b","method":"tools/call"}"#);
        // A notification from the server, and an answer to someone else's ID, change nothing.
        c.heard(r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#);
        c.heard(r#"{"jsonrpc":"2.0","id":"1","result":{}}"#);
        assert!(!c.settled(Duration::from_millis(20)).await, "two still waiting");
        let waiter = tokio::spawn({
            let c = c.clone();
            async move { c.settled(Duration::from_secs(5)).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        c.heard(r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#);
        // A call sent after the wait began isn't waited for.
        c.sent(r#"{"jsonrpc":"2.0","id":9,"method":"tools/call"}"#);
        assert!(!waiter.is_finished());
        c.heard(r#"{"jsonrpc":"2.0","id":"b","error":{"code":1,"message":"x"}}"#);
        assert!(waiter.await.unwrap());
        assert!(!c.settled(Duration::from_millis(10)).await, "9 is still waiting");
    }
}
