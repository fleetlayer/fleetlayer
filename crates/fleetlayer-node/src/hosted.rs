//! What a node refuses from a control plane it doesn't trust (sc-10787, step 1).
//!
//! A plane someone else runs (a hosted cell), or someone who breaks into it, mustn't make the node act on its word
//! alone. The node knows which planes those are only from its own settings: `control.untrusted` in node.yaml, written
//! by `fleetlayer up --join … --untrusted` and defaulting to `true` for an address under fleetlayer.cloud
//! (`config::ControlConfig::untrusted`). Nothing on the link changes it, and a move keeps it (`config::set_control_url`).
//!
//! The refusals here need no signatures: they're what a node can turn down on its own until signed policy and a
//! person's signed requests decide them (steps 2 and 3). Each refusal is the caller's error, a line in the node's log
//! and audit journal, and for a day (or until a restart) a problem in the node's health (`fleetlayer status`, the heartbeat), which the
//! node reports itself, so the plane can't keep it from the person. Nothing here changes a setting the person chose.

use std::collections::BTreeMap;
use std::sync::Mutex;

use fleetlayer_protocol::rpc::RpcError;

use crate::Node;

/// How long a refusal stays in the node's health.
const SHOWN_FOR_MS: i64 = 24 * 3600 * 1000;

/// Whether this node's control plane is one it doesn't trust to decide for it.
pub fn untrusted(node: &Node) -> bool {
    node.control.as_ref().is_some_and(crate::config::ControlConfig::untrusted)
}

/// What starts a person's words typed in from a plane the node doesn't trust: until they come signed by the person's
/// device (sc-9498), the agent can't know the person wrote them, and is told so.
pub const UNSIGNED_SAY: &str = "(via the control plane, not signed by the person)";

/// A person's `text` as it's typed: marked [`UNSIGNED_SAY`] on a node that doesn't trust its plane.
pub fn unsigned_say(node: &Node, text: String) -> String {
    if untrusted(node) { format!("{UNSIGNED_SAY} {text}") } else { text }
}

/// Refused kinds of request in the past day: what was refused, how often, and when last.
#[derive(Default)]
struct Refused {
    count: u64,
    last_ms: i64,
}

static REFUSED: Mutex<BTreeMap<&'static str, Refused>> = Mutex::new(BTreeMap::new());

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The words of a refusal of `what` (a short noun phrase: "fleet instructions"), with `why` the node can't take it.
pub fn words(node_name: &str, what: &str, why: &str) -> String {
    format!(
        "{node_name} doesn't take {what} from its control plane, which its node.yaml marks as one it doesn't trust \
         (control.untrusted): {why}"
    )
}

/// Refuse `what` from the plane: logged, audited, kept in the node's health for a day, and the caller's error.
pub fn refuse(node: &Node, what: &'static str, why: &str) -> RpcError {
    let words = words(&node.name, what, why);
    record(node, what, &words);
    RpcError::refused(words)
}

/// [`refuse`] for a notification, which has nobody to answer.
pub fn refuse_notice(node: &Node, what: &'static str, why: &str) {
    record(node, what, &words(&node.name, what, why));
}

/// Something the node took from the plane on its word alone, kept in the audit journal as that.
pub fn unsigned(node: &Node, verb: &str, target: &str, detail: &str) {
    node.audit.note(verb, target, &format!("by the control plane, unsigned: {detail}"));
}

fn record(node: &Node, what: &'static str, words: &str) {
    tracing::warn!(what, "refused from the control plane: {words}");
    node.audit.note("plane-refused", what, words);
    let mut r = REFUSED.lock().unwrap_or_else(|p| p.into_inner());
    let e = r.entry(what).or_default();
    e.count += 1;
    e.last_ms = now_ms();
}

/// For the node's health: what it refused from the plane in the past day.
pub fn problems() -> Vec<String> {
    problems_at(&REFUSED.lock().unwrap_or_else(|p| p.into_inner()), now_ms())
}

fn problems_at(r: &BTreeMap<&'static str, Refused>, now: i64) -> Vec<String> {
    let recent: Vec<String> = r
        .iter()
        .filter(|(_, e)| now - e.last_ms < SHOWN_FOR_MS)
        .map(|(what, e)| if e.count == 1 { (*what).to_string() } else { format!("{what} ({} times)", e.count) })
        .collect();
    if recent.is_empty() {
        return vec![];
    }
    vec![format!(
        "refused from its untrusted control plane in the past day: {} (the node's log and audit journal say why; \
         docs/access-control.md#what-an-untrusted-control-plane-cant-make-a-node-do)",
        recent.join(", ")
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusals_show_for_a_day() {
        let mut r = BTreeMap::new();
        assert!(problems_at(&r, 0).is_empty());
        r.insert("fleet instructions", Refused { count: 1, last_ms: 1_000 });
        r.insert("a role window's opening", Refused { count: 3, last_ms: 5_000 });
        let p = problems_at(&r, 10_000);
        assert_eq!(p.len(), 1);
        assert!(p[0].contains("a role window's opening (3 times), fleet instructions"), "{}", p[0]);
        let later = problems_at(&r, 1_000 + SHOWN_FOR_MS);
        assert!(later[0].contains("opening (3 times)") && !later[0].contains("fleet instructions"), "{}", later[0]);
        assert!(problems_at(&r, 5_000 + SHOWN_FOR_MS).is_empty());
    }

    #[test]
    fn only_the_settings_mark_a_plane_untrusted() {
        let dir = tempfile::tempdir().unwrap();
        let mut node = crate::Node::for_test(dir.path());
        assert!(!untrusted(&node), "no control plane");
        let set = |node: &mut std::sync::Arc<Node>, url: &str, untrusted| {
            std::sync::Arc::get_mut(node).unwrap().control =
                Some(crate::config::ControlConfig { url: url.into(), token_file: "/t".into(), untrusted });
        };
        set(&mut node, "ws://10.0.0.5:7600/v1/link", None);
        assert!(!untrusted(&node));
        assert_eq!(unsigned_say(&node, "go".into()), "go");
        set(&mut node, "wss://acme.fleetlayer.cloud/v1/link", None);
        assert!(untrusted(&node));
        set(&mut node, "ws://10.0.0.5:7600/v1/link", Some(true));
        assert!(untrusted(&node));
        assert_eq!(unsigned_say(&node, "go".into()), format!("{UNSIGNED_SAY} go"));
        let e = refuse(&node, "fleet instructions", "they'd rewrite every agent's instructions");
        assert!(e.message.contains("n doesn't take fleet instructions"), "{}", e.message);
        assert!(problems().iter().any(|p| p.contains("fleet instructions")));
    }
}
