//! One summary per commit (sc-10358): a commit subscription without `--each` hears a failure at once, on its own, and
//! the rest as one message once every run of the commit completed: what passed, what failed, what was cancelled (and
//! the newer push that usually took over). A skipped run, and a run a workflow replaced with another of its own (a
//! cancelled Site run whose next run passed), are never messages.

use fleetlayer_protocol::ext::Event;
use serde_json::{Value, json};

use crate::App;
use crate::db;

/// A workflow's outcome for the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub workflow: String,
    pub conclusion: String,
    pub branch: Option<String>,
    pub at: i64,
}

/// Cancelled (GitHub's spelling, or CircleCI's `canceled`).
fn cancelled(conclusion: &str) -> bool {
    matches!(conclusion, "cancelled" | "canceled")
}

/// A run that did nothing to report on its own: cancelled, or skipped (CircleCI's `not_run`).
fn weak(conclusion: &str) -> bool {
    cancelled(conclusion) || matches!(conclusion, "skipped" | "not_run")
}

fn failed(conclusion: &str) -> bool {
    crate::hooks::FAILED_RUN.contains(&conclusion) || crate::readers::CIRCLECI_FAILURES.contains(&conclusion)
}

/// Each workflow's outcome, from its runs' results oldest first: the newest that ran wins; a cancelled or skipped run
/// counts only when no run of that workflow did more.
pub fn outcomes(results: &[Event]) -> Vec<Outcome> {
    let mut out: Vec<Outcome> = vec![];
    for e in results {
        let s = |k: &str| e.body.get(k).and_then(Value::as_str);
        let o = Outcome {
            workflow: s("workflow").unwrap_or("workflow").to_string(),
            conclusion: s("conclusion").or_else(|| s("status")).unwrap_or("unknown").to_string(),
            branch: s("branch").map(str::to_string),
            at: e.at.as_millisecond(),
        };
        match out.iter_mut().find(|x| x.workflow == o.workflow) {
            Some(x) if weak(&o.conclusion) && !weak(&x.conclusion) => {}
            Some(x) => *x = o,
            None => out.push(o),
        }
    }
    out
}

/// The summary's words. `newer`: the commit that replaced a cancelled run, when one is known.
pub fn text(channel: &str, repo: &str, sha: &str, outcomes: &[Outcome], newer: Option<&str>) -> String {
    let short = &sha[..7.min(sha.len())];
    let names = |f: &dyn Fn(&str) -> bool| -> Vec<&str> {
        outcomes.iter().filter(|o| f(&o.conclusion)).map(|o| o.workflow.as_str()).collect()
    };
    let passed = names(&|c| !failed(c) && !weak(c));
    let failures = names(&failed);
    let cancels = names(&cancelled);
    let mut parts = vec![];
    if !passed.is_empty() {
        parts.push(format!("passed: {}", passed.join(", ")));
    }
    if !failures.is_empty() {
        parts.push(format!("failed: {}", failures.join(", ")));
    }
    if !cancels.is_empty() {
        let why = match newer {
            Some(n) => format!(
                "a newer push usually takes over: {repo}@{} has runs since; follow it with fleetlayer subscribe \
                 {channel} --commit {n}",
                &n[..7.min(n.len())]
            ),
            None => "a newer push usually takes over".to_string(),
        };
        parts.push(format!("cancelled: {} ({why})", cancels.join(", ")));
    }
    if parts.is_empty() {
        parts.push("no runs that did anything (every one was skipped)".into());
    }
    format!("{channel} for {repo}@{short} is done: {}. This subscription has ended.", parts.join("; "))
}

/// The commit's outcomes and summary, from its completed runs' event IDs.
pub async fn summary(
    app: &App,
    tenant: &str,
    channel: &str,
    repo: &str,
    sha: &str,
    done: &[i64],
) -> anyhow::Result<(Vec<Outcome>, String)> {
    let mut results = vec![];
    for id in done {
        if let Some((e, _)) = db::event(&app.db, *id).await? {
            results.push(e);
        }
    }
    let mut list = outcomes(&results);
    // A CircleCI workflow that waits at an approval job after a job failed never reports: its failed jobs are failures
    // of the commit all the same (sc-12555).
    for job in db::failed_jobs_of_pending(&app.db, tenant, channel, repo, sha).await? {
        list.push(Outcome { workflow: job, conclusion: "failed".into(), branch: None, at: db::now_ms() });
    }
    let first_cancel = list.iter().filter(|o| cancelled(&o.conclusion)).min_by_key(|o| o.at);
    let newer = match first_cancel {
        Some(o) => match &o.branch {
            Some(b) => db::newer_commit(&app.db, tenant, channel, repo, b, sha, o.at - 3_600_000).await?,
            None => None,
        },
        None => None,
    };
    let words = text(channel, repo, sha, &list, newer.as_deref());
    Ok((list, words))
}

/// The outcomes as the subscribe answer shows them.
pub fn shown(list: &[Outcome]) -> Value {
    Value::Array(list.iter().map(|o| json!({"workflow": o.workflow, "conclusion": o.conclusion})).collect())
}

/// Tell `target` the commit's summary. False when it couldn't be told (offline): it's tried again later.
pub async fn tell(app: &App, tenant: &str, channel: &str, subject: &str, target: &str, words: &str) -> bool {
    tell_as(app, tenant, &format!("commit-summary-{channel}-{subject}-{target}"), channel, subject, target, words).await
}

/// Tell `target` something about the commit under `delivery_id`. A node delivers an ID once in ten minutes, so a
/// message that isn't the summary needs an ID of its own, or the summary that follows it is dropped (sc-12581).
pub async fn tell_as(
    app: &App,
    tenant: &str,
    delivery_id: &str,
    channel: &str,
    subject: &str,
    target: &str,
    words: &str,
) -> bool {
    if target.starts_with("plugin:") || !crate::route::grant_holds(app, tenant, target, channel).await {
        return true;
    }
    let d = fleetlayer_protocol::link::DeliverRequest {
        name: String::new(),
        delivery_id: delivery_id.to_string(),
        deadline_ms: None,
        kind: fleetlayer_protocol::ext::DeliveryKind::Message,
        subkind: Some("subscription.summary".into()),
        untrusted: false,
        from: fleetlayer_protocol::ext::From { label: "subscriptions".into(), ..Default::default() },
        text: words.to_string(),
        outside_data: false,
        untrusted_sender: false,
        queue: true,
        repeat_key: Some(format!("subscription:{channel}:{subject}")),
        outside_token: None,
        address: None,
        usage_notice: false,
        child_last: None,
        session_rules: None,
    };
    match crate::route::deliver(app, tenant, target, d).await {
        Ok(_) => true,
        Err(e) => {
            tracing::info!(%target, %subject, "a commit's summary couldn't be told yet: {}", e.message);
            false
        }
    }
}

/// Every run of `repo@sha` completed: tell each subscription that gathers its results the summary. Answers the
/// subscriptions that gather, and those of them that couldn't be told (to keep and try again rather than end).
pub async fn send(
    app: &App,
    tenant: &str,
    channel: &str,
    repo: &str,
    sha: &str,
    done: &[i64],
) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let subject = format!("{repo}@{sha}");
    let subs = db::gathering_subscriptions(&app.db, tenant, channel, &subject).await?;
    if subs.is_empty() {
        return Ok((vec![], vec![]));
    }
    let (_, words) = summary(app, tenant, channel, repo, sha, done).await?;
    let mut untold = vec![];
    for target in &subs {
        let told = tell(app, tenant, channel, &subject, target, &words).await;
        db::set_summarized(&app.db, tenant, channel, &subject, target, told).await?;
        if !told {
            untold.push(target.clone());
        }
    }
    Ok((subs, untold))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(workflow: &str, conclusion: &str, at: i64) -> Event {
        Event {
            channel: "ci".into(),
            kind: "github.workflow_run".into(),
            subject: None,
            at: jiff::Timestamp::from_millisecond(at).unwrap(),
            dedupe_key: None,
            summary: String::new(),
            body: json!({"workflow": workflow, "conclusion": conclusion, "branch": "main"}),
        }
    }

    const SHA: &str = "b9fe28c7d082d3a05dcc7a504efa574d37af4c89";

    #[test]
    fn a_workflows_own_replacement_and_skipped_runs_dont_count() {
        let list = outcomes(&[
            run("CI", "success", 1),
            run("Site", "success", 2),
            run("Site", "cancelled", 3),
            run("Main build", "skipped", 4),
            run("Lint", "cancelled", 5),
            run("Lint", "success", 6),
        ]);
        let got: Vec<(&str, &str)> = list.iter().map(|o| (o.workflow.as_str(), o.conclusion.as_str())).collect();
        assert_eq!(got, vec![("CI", "success"), ("Site", "success"), ("Main build", "skipped"), ("Lint", "success")]);
        assert_eq!(
            text("ci", "o/r", SHA, &list, None),
            "ci for o/r@b9fe28c is done: passed: CI, Site, Lint. This subscription has ended."
        );
    }

    /// CircleCI spells it `canceled`, and a workflow that didn't run is `not_run`: neither is a pass (sc-10612).
    #[test]
    fn circleci_spellings_are_cancelled_and_skipped() {
        let list = outcomes(&[run("setup-workflow", "success", 1), run("test_build_deploy", "canceled", 2)]);
        let t = text("ci", "o/r", SHA, &list, None);
        assert!(t.contains("passed: setup-workflow; cancelled: test_build_deploy"), "{t}");
        let list = outcomes(&[run("setup-workflow", "success", 1), run("deploy", "not_run", 2)]);
        let t = text("ci", "o/r", SHA, &list, None);
        assert!(t.contains("passed: setup-workflow."), "{t}");
    }

    #[test]
    fn failures_and_cancelled_runs_are_named_with_the_newer_push() {
        let list = outcomes(&[run("CI", "failure", 1), run("Lint", "success", 2), run("macOS", "cancelled", 3)]);
        let t = text("ci", "o/r", SHA, &list, Some("0d956630fe49b423f4c2ee7ad75a8a1e921f7409"));
        assert!(t.contains("passed: Lint;"), "{t}");
        assert!(t.contains("failed: CI;"), "{t}");
        assert!(t.contains("cancelled: macOS") && t.contains("fleetlayer subscribe ci --commit 0d956630fe49"), "{t}");
        let only_skipped = outcomes(&[run("Main build", "skipped", 1)]);
        assert!(text("ci", "o/r", SHA, &only_skipped, None).contains("every one was skipped"));
    }
}
