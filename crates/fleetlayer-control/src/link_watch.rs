//! Watching a linked node: pings, its token checked at each, and a ping at once after a request to it goes
//! unanswered.

use super::*;

/// How a linked node is watched: pinged every `every`, given `wait` to answer.
#[derive(Clone, Copy)]
pub(super) struct Pings {
    pub(super) every: Duration,
    pub(super) wait: Duration,
}

pub(super) const PINGS: Pings = Pings { every: PING_EVERY, wait: PING_WAIT };

/// Watch a linked node until its link must close: its token withdrawn without a kick reaching this link (`node remove`,
/// `rotate-token`, a person's removal: commands that run in another process), unchecked several pings running, or the
/// node no longer answering.
pub(super) async fn watch_node(
    app: Arc<App>,
    (tenant, name): (String, String),
    conn: u64,
    token_hash: String,
    peer: Peer,
    pings: Pings,
) -> Ended {
    let db = app.db.clone();
    let mut missed = 0;
    let mut db_errors = 0;
    let mut recorded = std::time::Instant::now();
    let mut dropped = 0;
    // A request to the node that goes unanswered (a send, a transcript read) pings it at once, and one that
    // misses that ping too is dropped then: a sleeping laptop shows offline within seconds of the first
    // send that timed out, instead of taking more sends until its pings run out.
    let mut unanswered = peer.unanswered();
    loop {
        let probing = tokio::select! {
            _ = tokio::time::sleep(pings.every) => false,
            _ = peer.unanswered_after(unanswered) => true,
        };
        // A revocation takes effect on an open link within one ping (sc-9592's revocation target).
        // A database error isn't a withdrawal: a slow disk mustn't drop every link (the next ping asks again).
        // But a link whose token can't be checked several pings running closes: it fails closed.
        let mut counts_as = app.links.link_tokens_of(conn);
        if counts_as.is_empty() {
            counts_as.push(token_hash.clone());
        }
        let mut valid = Ok(false);
        for h in &counts_as {
            match token_still_valid(&db, &tenant, &name, h).await {
                Ok(true) => {
                    valid = Ok(true);
                    break;
                }
                Ok(false) => {}
                Err(e) => valid = Err(e),
            }
        }
        match valid {
            Ok(true) => db_errors = 0,
            Ok(false) => return Ended::Withdrawn,
            Err(e) => {
                db_errors += 1;
                tracing::warn!(node = %name, "checking a linked node's token: {e}");
                if db_errors >= UNCHECKED_PINGS {
                    return Ended::Unchecked;
                }
            }
        }
        let now_dropped = peer.dropped_out();
        if now_dropped > dropped {
            tracing::warn!(node = %name, dropped = now_dropped - dropped, "readings for a node that reads slowly were dropped to keep its queue under its cap");
            dropped = now_dropped;
        }
        let answered = peer.request_within::<_, Value>(ext::method::PING, &json!({}), pings.wait).await;
        // The ping's own timeout, and any request's during it, are covered by its answer.
        unanswered = peer.unanswered();
        match answered {
            Ok(_) => {
                missed = 0;
                // "Last seen" follows a linked node, not only the moment it linked: written every few minutes,
                // not at every ping (a write for every node every 30 seconds queued up on a slow disk).
                if recorded.elapsed() >= LAST_SEEN_EVERY {
                    match db::node_alive(&db, &tenant, &name).await {
                        Ok(()) => recorded = std::time::Instant::now(),
                        Err(e) => tracing::warn!(node = %name, "recording that a node answered: {e}"),
                    }
                }
            }
            Err(_) if probing => return Ended::Unanswered,
            Err(_) => {
                missed += 1;
                if missed >= MISSED_PINGS {
                    return Ended::Silent;
                }
            }
        }
    }
}
