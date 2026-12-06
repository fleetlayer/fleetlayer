//! Alerts about nodes' links (sc-10344): a node refused at its hello, and a node whose token keeps opening links that
//! never prove its keys. Both reach the `access` channel, which an agent listens to, and `/healthz`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::App;

/// How many of a node's links may close without being welcomed (evicted, refused, or silent past their hello's wait)
/// within [`MISUSE_WINDOW`] before it's taken as its token in someone else's hands.
pub const MISUSE_COUNT: usize = 5;
pub const MISUSE_WINDOW: Duration = Duration::from_secs(60);
/// How long `/healthz` reports a node flagged for it, and how long before it's announced again.
pub const MISUSE_QUIET: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct Watch {
    /// When each node's links closed unwelcomed lately.
    closed: std::sync::Mutex<HashMap<(String, String), Vec<Instant>>>,
    /// Nodes flagged for links that don't prove its keys, and when.
    flagged: std::sync::Mutex<HashMap<(String, String), Instant>>,
}

impl Watch {
    /// A link of `node` closed unwelcomed at `now`: whether that makes [`MISUSE_COUNT`] within [`MISUSE_WINDOW`] and
    /// the node wasn't flagged within [`MISUSE_QUIET`] (it's flagged now).
    fn closed_unwelcomed(&self, tenant: &str, node: &str, now: Instant) -> bool {
        let key = (tenant.to_string(), node.to_string());
        let mut closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        // Nodes gone quiet are forgotten, so the map holds only nodes with recent trouble.
        closed.retain(|_, at| {
            at.retain(|t| now.duration_since(*t) < MISUSE_WINDOW);
            !at.is_empty()
        });
        let at = closed.entry(key.clone()).or_default();
        at.push(now);
        if at.len() < MISUSE_COUNT {
            return false;
        }
        at.clear();
        let mut flagged = self.flagged.lock().unwrap_or_else(|e| e.into_inner());
        if flagged.get(&key).is_some_and(|t| now.duration_since(*t) < MISUSE_QUIET) {
            return false;
        }
        flagged.insert(key, now);
        true
    }

    /// Nodes flagged within [`MISUSE_QUIET`].
    pub fn flagged(&self, tenant: Option<&str>) -> Vec<(String, String)> {
        let mut flagged = self.flagged.lock().unwrap_or_else(|e| e.into_inner());
        flagged.retain(|_, t| t.elapsed() < MISUSE_QUIET);
        let mut out: Vec<_> = flagged.keys().filter(|(t, _)| tenant.is_none_or(|x| x == t)).cloned().collect();
        out.sort();
        out
    }
}

/// A link of `node` closed before its hello was welcomed. Enough of them, on a node that has proved its sign key
/// (whose own builds prove it every time), and its token is most likely in someone else's hands: announced on
/// `access`, and on `/healthz` for a while. On a node that hasn't proved it yet (a build from before proofs, or just
/// joined), where a copied token still links on its own, the same is announced, saying it can't tell yet.
pub fn closed_unwelcomed(app: &Arc<App>, tenant: &str, node: &str) {
    if !app.links.alerts.closed_unwelcomed(tenant, node, Instant::now()) {
        return;
    }
    let (app, tenant, node) = (app.clone(), tenant.to_string(), node.to_string());
    tokio::spawn(async move {
        let proven = crate::db::sign_key_proven(&app.db, &tenant, &node).await.unwrap_or(true);
        tracing::warn!(node, proven, "a node's token keeps opening links that don't prove its keys");
        let summary = if proven {
            format!(
                "{node}'s token keeps opening links that don't prove its keys ({MISUSE_COUNT} within a minute): most \
                 likely a copy of the token in someone else's hands, which can keep the node from linking. Join it \
                 again with a join token (or enrol it again with node add): that replaces the token and ends it. A \
                 machine whose keys were remade shows this too, and the same join fixes it"
            )
        } else {
            format!(
                "{node}'s links keep closing before their hello is welcomed ({MISUSE_COUNT} within a minute). It can't \
                 be told yet whether that's the node: it hasn't proved its sign key since it was enrolled or updated, \
                 so a copy of its token still links on its own. If its build is current and it isn't reconnecting \
                 after a fault, join it again with a join token, which replaces the token"
            )
        };
        publish(&app, &tenant, "node.token_misused", &node, summary).await;
    });
}

/// `node`'s hello was refused, for a new reason: announced on `access` (sc-10344). `unproven`: the refused link was
/// never the node's, so anyone holding its token could have sent it.
pub fn refused(app: &Arc<App>, tenant: &str, node: &str, reason: &str, unproven: bool) {
    let summary = if unproven {
        format!("{node} isn't linked, and a link with its token was refused (it never proved it was the node): {reason}")
    } else {
        format!("{node} was refused at its hello and can't link whatever it runs: {reason}")
    };
    let (app, tenant, node) = (app.clone(), tenant.to_string(), node.to_string());
    tokio::spawn(async move { publish(&app, &tenant, "node.link_refused", &node, summary).await });
}

async fn publish(app: &App, tenant: &str, kind: &str, node: &str, summary: String) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: kind.into(),
        subject: Some(format!("-@{node}")),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary,
        body: json!({"node": node}),
    };
    if let Err(e) = crate::route::publish(app, tenant, e, "fleetlayer access control").await {
        tracing::warn!(kind, node, "publishing a link alert: {}", e.message);
    }
}

/// `/healthz`'s lines for nodes refused at their hello (sc-10344), forgetting nodes removed meanwhile (`node remove`
/// runs in another process).
pub async fn refused_warnings(app: &App) -> Vec<String> {
    let mut out = vec![];
    for ((tenant, node), (reason, _, was_linked)) in app.links.refused_all() {
        if !crate::db::node_exists(&app.db, &tenant, &node).await.unwrap_or(true) {
            app.links.forget_refused(&tenant, &node);
            continue;
        }
        let whose = if was_linked { "" } else { " (a link that never proved it was the node's)" };
        out.push(format!("{node} can't link: its hello was refused{whose}: {reason}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_is_flagged_after_enough_unwelcomed_links_within_a_minute_and_once_a_while() {
        let w = Watch::default();
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        // Spread over more than a minute: never enough at once.
        for i in 0..10 {
            assert!(!w.closed_unwelcomed("t", "build", at(i * 20)));
        }
        let start = 1000;
        for i in 0..MISUSE_COUNT as u64 - 1 {
            assert!(!w.closed_unwelcomed("t", "build", at(start + i)));
        }
        assert!(w.closed_unwelcomed("t", "build", at(start + 10)), "the fifth within a minute flags it");
        assert_eq!(w.flagged(Some("t")), [("t".to_string(), "build".to_string())]);
        // More soon after: not announced again.
        for i in 0..MISUSE_COUNT as u64 {
            assert!(!w.closed_unwelcomed("t", "build", at(start + 20 + i)));
        }
        // Another node is counted on its own.
        assert!(!w.closed_unwelcomed("t", "other", at(start + 30)));
        // Past the quiet spell, again.
        let later = start + MISUSE_QUIET.as_secs() + 1;
        for i in 0..MISUSE_COUNT as u64 - 1 {
            assert!(!w.closed_unwelcomed("t", "build", at(later + i)));
        }
        assert!(w.closed_unwelcomed("t", "build", at(later + 10)));
    }
}
