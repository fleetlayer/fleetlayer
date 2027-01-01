//! The event kinds a watch or a subscription may name (sc-13422). A watch on a kind nothing sends waits silently until
//! it expires: three watches on `--kind pull_request.merged` on a `github` channel missed their merges on 24 Dec 2026,
//! since GitHub's events come in on the webhook endpoint's channel (`ci`) as `github.<X-GitHub-Event>`. So a kind that
//! names a GitHub event GitHub doesn't send, or a GitHub event without its `github.` prefix, is refused with the kind
//! to use, and so is a channel named after a source that nothing comes in on.
//!
//! "Tell me when this pull request merges" is the most common watch, so a closed pull request also answers to
//! `github.pull_request.closed`, and a merged one to `github.pull_request.merged` too.

use fleetlayer_protocol::ext::Event;
use fleetlayer_protocol::rpc::RpcError;

use crate::db::Db;

/// What a merged pull request's `github.pull_request` event also answers to.
pub const MERGED: &str = "github.pull_request.merged";
/// What a closed pull request's (merged or not) also answers to.
pub const CLOSED: &str = "github.pull_request.closed";

/// GitHub's webhook events (the `X-GitHub-Event` header). One GitHub adds later is taken once an event of it is stored.
const GITHUB_EVENTS: &[&str] = &[
    "branch_protection_configuration",
    "branch_protection_rule",
    "check_run",
    "check_suite",
    "code_scanning_alert",
    "commit_comment",
    "create",
    "custom_property",
    "custom_property_values",
    "delete",
    "dependabot_alert",
    "deploy_key",
    "deployment",
    "deployment_protection_rule",
    "deployment_review",
    "deployment_status",
    "discussion",
    "discussion_comment",
    "fork",
    "github_app_authorization",
    "gollum",
    "installation",
    "installation_repositories",
    "installation_target",
    "issue_comment",
    "issue_dependencies",
    "issues",
    "label",
    "marketplace_purchase",
    "member",
    "membership",
    "merge_group",
    "meta",
    "milestone",
    "org_block",
    "organization",
    "package",
    "page_build",
    "personal_access_token_request",
    "ping",
    "project",
    "project_card",
    "project_column",
    "projects_v2",
    "projects_v2_item",
    "projects_v2_status_update",
    "public",
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "pull_request_review_thread",
    "push",
    "registry_package",
    "release",
    "repository",
    "repository_advisory",
    "repository_dispatch",
    "repository_import",
    "repository_ruleset",
    "repository_vulnerability_alert",
    "secret_scanning_alert",
    "secret_scanning_alert_location",
    "secret_scanning_scan",
    "security_advisory",
    "security_and_analysis",
    "sponsorship",
    "star",
    "status",
    "sub_issues",
    "team",
    "team_add",
    "watch",
    "workflow_dispatch",
    "workflow_job",
    "workflow_run",
];

/// Sources whose name someone may take for a channel, with the prefix of their kinds and their name.
const SOURCES: &[(&str, &str, &str)] = &[
    ("github", "github.", "GitHub"),
    ("circleci", "circleci.", "CircleCI"),
    ("sentry", "sentry.", "Sentry"),
    ("alertmanager", "alertmanager.", "Alertmanager"),
];

/// The kinds `e` answers to besides its own.
fn also(e: &Event) -> [Option<&'static str>; 2] {
    if e.kind != "github.pull_request" || e.body["action"].as_str() != Some("closed") {
        return [None, None];
    }
    [Some(CLOSED), (e.body["merged"].as_bool() == Some(true)).then_some(MERGED)]
}

/// Whether `e` is of kind `k`: its own, or one it also answers to.
pub fn answers(e: &Event, k: &str) -> bool {
    k == e.kind || also(e).contains(&Some(k))
}

/// The kinds `e` also answers to, for matching in SQL (NULL matches nothing).
pub fn also_binds(e: &Event) -> (Option<&'static str>, Option<&'static str>) {
    let [a, b] = also(e);
    (a, b)
}

/// Whether `k` names something GitHub sends: an event, or a kind Fleetlayer makes of one.
fn github_kind(k: &str) -> bool {
    matches!(k, MERGED | CLOSED | crate::hooks_blocked::BLOCKED)
        || k.strip_prefix("github.").is_some_and(|e| GITHUB_EVENTS.contains(&e))
}

async fn seen(db: &Db, tenant: &str, channel: &str, kind: Option<&str>) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM events WHERE tenant = ? AND channel = ? AND (? IS NULL OR kind = ?) LIMIT 1",
    )
    .bind(tenant)
    .bind(channel)
    .bind(kind)
    .bind(kind)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .is_some()
}

/// The channels a source's events have come in on, at most three.
async fn channels_of(db: &Db, tenant: &str, prefix: &str) -> Vec<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT channel FROM events WHERE tenant = ? AND substr(kind, 1, length(?)) = ? LIMIT 3",
    )
    .bind(tenant)
    .bind(prefix)
    .bind(prefix)
    .fetch_all(db)
    .await
    .unwrap_or_default()
}

/// Refuse a channel or kinds nothing sends, saying what to use instead. A kind or channel that events have come in on
/// is always taken.
pub async fn check(db: &Db, tenant: &str, channel: &str, kinds: &[String]) -> Result<(), RpcError> {
    if let Some((_, prefix, name)) = SOURCES.iter().find(|(c, ..)| *c == channel)
        && !seen(db, tenant, channel, None).await
    {
        let on = channels_of(db, tenant, prefix).await;
        let there = match on.as_slice() {
            [] => "the channel its webhook endpoint names (fleetlayer endpoints)".to_string(),
            [one] => format!("channel {one} here"),
            many => format!("channels {} here", many.join(", ")),
        };
        return Err(RpcError::invalid_params(format!(
            "nothing comes in on channel {channel}: {name}'s events come in on {there}, with kinds {prefix}<event>"
        )));
    }
    for k in kinds {
        if github_kind(k) || seen(db, tenant, channel, Some(k)).await {
            continue;
        }
        let pr = "a pull request's events are github.pull_request (its action in the body), and a closed one is also \
                  github.pull_request.closed, a merged one github.pull_request.merged";
        let hint = if github_kind(&format!("github.{k}")) {
            format!("GitHub's kinds start with github.: use --kind github.{k}")
        } else if let Some(rest) = k.strip_prefix("github.") {
            if rest.starts_with("pull_request.") {
                pr.to_string()
            } else {
                format!(
                    "GitHub sends no {rest} event: its kinds are github.<X-GitHub-Event> (github.push, github.workflow_run)"
                )
            }
        } else if k.starts_with("pull_request.") {
            pr.to_string()
        } else {
            continue;
        };
        return Err(RpcError::invalid_params(format!("nothing sends kind {k}: {hint}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(channel: &str, kind: &str, body: serde_json::Value) -> Event {
        Event {
            channel: channel.into(),
            kind: kind.into(),
            subject: Some("org/repo@fix".into()),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: "x".into(),
            body,
        }
    }

    fn pr(action: &str, merged: bool) -> Event {
        event(
            "ci",
            "github.pull_request",
            json!({"action": action, "merged": merged, "repository": "org/repo", "number": 946}),
        )
    }

    #[test]
    fn a_closed_pull_request_answers_to_closed_and_a_merged_one_to_merged() {
        let merged = pr("closed", true);
        assert!(answers(&merged, "github.pull_request") && answers(&merged, CLOSED) && answers(&merged, MERGED));
        let closed = pr("closed", false);
        assert!(answers(&closed, CLOSED) && !answers(&closed, MERGED));
        let opened = pr("opened", false);
        assert!(answers(&opened, "github.pull_request") && !answers(&opened, CLOSED) && !answers(&opened, MERGED));
    }

    #[tokio::test]
    async fn kinds_and_channels_nothing_sends_are_refused_with_what_to_use() {
        let db = crate::db::open_memory().await.unwrap();
        let kinds = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let err = |r: Result<(), RpcError>| r.unwrap_err().message;
        // The watches of 24 Dec.
        let e = err(check(&db, "t", "github", &kinds(&["pull_request.merged"])).await);
        assert!(e.contains("nothing comes in on channel github") && e.contains("fleetlayer endpoints"), "{e}");
        let e = err(check(&db, "t", "ci", &kinds(&["pull_request.merged", "pull_request.closed"])).await);
        assert!(e.contains("use --kind github.pull_request.merged"), "{e}");
        let e = err(check(&db, "t", "ci", &kinds(&["workflow_run"])).await);
        assert!(e.contains("use --kind github.workflow_run"), "{e}");
        let e = err(check(&db, "t", "ci", &kinds(&["github.pull_request.opened"])).await);
        assert!(e.contains("github.pull_request.merged"), "{e}");
        let e = err(check(&db, "t", "ci", &kinds(&["github.workflow"])).await);
        assert!(e.contains("GitHub sends no workflow event"), "{e}");
        // What GitHub sends, and what Fleetlayer makes of it.
        let ok = ["github.pull_request", MERGED, CLOSED, crate::hooks_blocked::BLOCKED, "github.workflow_run"];
        check(&db, "t", "ci", &kinds(&ok)).await.unwrap();
        // Kinds that aren't GitHub's are any channel's own (a generic endpoint's ?kind=, session.idle).
        check(&db, "t", "alerts", &kinds(&["webhook", "session.idle", "deploy.done"])).await.unwrap();
        // Once something comes in on a channel or of a kind, it's taken.
        let bot = event("github", "github.pull_request.merged_by_bot", json!({}));
        crate::db::add_event(&db, "t", &bot, "test").await.unwrap();
        check(&db, "t", "github", &kinds(&["github.pull_request.merged_by_bot"])).await.unwrap();
        // And a source's channel named, once its events have come in elsewhere.
        crate::db::add_event(&db, "u", &pr("closed", true), "test").await.unwrap();
        let e = err(check(&db, "u", "github", &[]).await);
        assert!(e.contains("come in on channel ci here, with kinds github.<event>"), "{e}");
    }
}
