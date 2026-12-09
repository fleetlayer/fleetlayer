//! A pull request that can't merge by itself any more (sc-10910): GitHub's merge queue dropped it (`dequeued` for
//! anything but its merge), or its auto-merge was switched off while it's still open. Both fail no check, so no CI
//! result tells its branch's subscribers; and a queued pull request that conflicts with one merged ahead of it is
//! dequeued with its auto-merge off and never comes back by itself. Such a delivery becomes
//! `github.pull_request.blocked`, which every subscription to the branch or the pull request hears, `--failures`,
//! `--actions`, `--skip-bots` and `--skip-author` included (the queue's bot does the dropping).
//!
//! The dequeue and the auto-merge switching off come as two deliveries a second apart: they share a repeat key (the
//! pull request, its head commit and the ten minutes they fall in), so a subscriber hears one.

use fleetlayer_protocol::ext::Event;
use serde_json::Value;

/// The kind a blocked pull request's event has.
pub const BLOCKED: &str = "github.pull_request.blocked";

/// A `dequeued` reason that means the pull request merged, not that it was dropped.
const MERGED_REASONS: [&str; 3] = ["merge", "merged", "already_merged"];

/// Whether a `dequeued` reason means the queue merged the pull request.
pub(crate) fn merged_reason(reason: &str) -> bool {
    MERGED_REASONS.contains(&reason.to_ascii_lowercase().as_str())
}

/// Whether a `pull_request` delivery says the pull request can no longer merge by itself.
fn blocked(j: &Value) -> bool {
    let s = |p: &str| j.pointer(p).and_then(Value::as_str);
    let open = s("/pull_request/state") != Some("closed")
        && j.pointer("/pull_request/merged").and_then(Value::as_bool) != Some(true);
    match s("/action") {
        Some("dequeued") => open && !s("/reason").is_some_and(merged_reason),
        Some("auto_merge_disabled") => open,
        _ => false,
    }
}

/// Make a `github.pull_request` event from delivery `j` the blocked kind, with a summary that says what to do, when
/// it is one.
pub fn mark(event: &mut Event, j: &Value) {
    if event.kind != "github.pull_request" || !blocked(j) {
        return;
    }
    let b = &event.body;
    let s = |k: &str| b.get(k).and_then(Value::as_str);
    let (Some(repo), Some(n)) = (s("repository"), b.get("number").and_then(Value::as_i64)) else { return };
    let what = if s("action") == Some("dequeued") { "dropped from the merge queue" } else { "auto-merge switched off" };
    let why = s("reason").map(|r| format!(" ({})", fleetlayer_protocol::ext::one_line(r))).unwrap_or_default();
    let on = event.subject.as_deref().unwrap_or(repo);
    let title = s("title").map(|t| format!(" \"{t}\"")).unwrap_or_default();
    let url = s("url").map(|u| format!(" {u}")).unwrap_or_default();
    event.summary = format!(
        "PR #{n} blocked on {on}{title}: {what}{why}, so it won't merge by itself. Rebase onto the default branch if it \
         conflicts, push, and turn auto-merge on again (gh pr merge --auto).{url}"
    );
    let bucket = event.at.as_second() / 600;
    event.dedupe_key = Some(format!("github:blocked:{repo}#{n}@{}:{bucket}", s("sha").unwrap_or("-")));
    event.kind = BLOCKED.into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn delivery(action: &str, reason: Option<&str>, state: &str, merged: bool) -> Value {
        json!({"action": action, "reason": reason, "sender": {"login": "github-merge-queue[bot]", "type": "Bot"},
               "repository": {"full_name": "acme/app"},
               "pull_request": {"number": 51, "title": "Fix login", "state": state, "merged": merged,
                                "html_url": "https://github.com/acme/app/pull/51",
                                "head": {"ref": "fix-login", "sha": "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432"}}})
    }

    fn event(j: &Value) -> Event {
        let mut h = axum::http::HeaderMap::new();
        h.insert("x-github-event", "pull_request".parse().unwrap());
        h.insert("x-github-delivery", "d1".parse().unwrap());
        crate::hooks::to_event("ci", &h, &Default::default(), &serde_json::to_vec(j).unwrap())
    }

    #[test]
    fn a_pull_request_dropped_from_the_queue_or_left_without_auto_merge_is_blocked() {
        let e = event(&delivery("dequeued", Some("MERGE_CONFLICT"), "open", false));
        assert_eq!(e.kind, BLOCKED);
        assert_eq!(e.subject.as_deref(), Some("acme/app@fix-login"));
        assert_eq!(e.body["reason"], "MERGE_CONFLICT");
        assert!(
            e.summary.starts_with(
                "PR #51 blocked on acme/app@fix-login \"Fix login\": dropped from the merge queue \
                                       (MERGE_CONFLICT), so it won't merge by itself."
            ),
            "{}",
            e.summary
        );
        assert!(e.summary.ends_with("https://github.com/acme/app/pull/51"), "{}", e.summary);
        let off = event(&delivery("auto_merge_disabled", None, "open", false));
        assert_eq!(off.kind, BLOCKED);
        assert!(off.summary.contains(": auto-merge switched off, so"), "{}", off.summary);
        assert_eq!(e.dedupe_key, off.dedupe_key, "the pair a conflict brings reaches a subscriber once");
    }

    #[test]
    fn a_merge_or_a_closed_pull_request_is_not_blocked() {
        for (action, reason, state, merged) in [
            ("dequeued", Some("MERGE"), "open", false),
            ("dequeued", Some("ALREADY_MERGED"), "open", false),
            ("dequeued", None, "closed", true),
            ("auto_merge_disabled", None, "closed", false),
            ("enqueued", None, "open", false),
            ("opened", None, "open", false),
        ] {
            let e = event(&delivery(action, reason, state, merged));
            assert_eq!(e.kind, "github.pull_request", "{action} {reason:?} {state}");
            assert_eq!(e.dedupe_key.as_deref(), Some("github:d1"));
        }
    }

    #[test]
    fn every_subscription_to_the_branch_hears_it_whatever_its_filters() {
        let e = event(&delivery("dequeued", Some("CI_FAILURE"), "open", false));
        let sub = |f: fn(&mut crate::db::Subscription)| {
            let mut s = crate::db::Subscription {
                channel: "ci".into(),
                subject: Some("acme/app@fix-login".into()),
                target: "w@n".into(),
                ..Default::default()
            };
            f(&mut s);
            s
        };
        assert!(sub(|s| s.failures = true).wants(&e));
        assert!(sub(|s| s.skip_bots = true).wants(&e));
        assert!(sub(|s| s.actions = vec!["opened".into()]).wants(&e));
        assert!(sub(|s| s.skip_authors = vec!["github-merge-queue[bot]".into()]).wants(&e));
        assert!(sub(|s| s.kinds = vec!["github.pull_request".into()]).wants(&e), "a pull request's event");
        assert!(sub(|s| s.kinds = vec![BLOCKED.into()]).wants(&e));
        assert!(!sub(|s| s.kinds = vec!["github.workflow_run".into()]).wants(&e));
    }
}
