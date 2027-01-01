//! CircleCI pipelines that start with a setup workflow (dynamic config, sc-10612). The setup workflow generates the
//! real config and continues the pipeline into it, so its success is only the first of the commit's results. CircleCI
//! sends no event when a workflow starts, and its webhooks don't mark a setup workflow either (no field says so; the
//! continued workflows share the setup's pipeline), so a setup workflow is known by its name ([`is_setup_workflow`]).
//!
//! When one succeeds, the pipeline gets a stand-in run that stays pending until another workflow of the same pipeline
//! reports: a commit's subscriptions keep waiting their whole `--within` for it, instead of settling on the setup's
//! result alone.
//!
//! A setup workflow with any other name (cigen's is `main`, sc-13503) is known by what follows it: the workflows it
//! continues into are made only once it has stopped. A job's result from a workflow made after another workflow of
//! its pipeline succeeded and stopped is a continued workflow's, and is waited for like a rerun's (below). A workflow
//! that runs beside the first (made with it, as a deploy workflow waiting at an approval job is) still isn't.
//!
//! A job's result says its workflow is running ([`running`], sc-10706): a workflow rerun or a second pipeline on the
//! same commit (a watchdog's cloud rerun, "rerun from failed") is waited for from its first job's result, though
//! CircleCI sends nothing when it starts and the job's success itself isn't passed on. Only a workflow the commit has
//! already reported once under that name: a job's result can't tell a workflow on hold (an approval job, which can
//! wait hours) from one still running, and a first workflow settles as it always did.

use fleetlayer_protocol::ext::Event;
use serde_json::Value;

use std::collections::HashMap;

use axum::http::HeaderMap;

use super::circleci_run_id;
use crate::App;
use crate::db::{self, CommitRun};

/// Whether a CircleCI workflow's name is a setup workflow's: `setup`, or `setup` with `workflow`, `wf`, `config` or
/// `dynamic` (`setup-workflow`, `setup_config`, `dynamic-setup`), in any case.
pub fn is_setup_workflow(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let other = |w: &str| matches!(w, "workflow" | "workflows" | "wf" | "config" | "dynamic");
    match words.as_slice() {
        ["setup"] => true,
        ["setup", w] | [w, "setup"] => other(w),
        _ => false,
    }
}

/// The stand-in run of a CircleCI workflow result's pipeline: pending (`waiting`) after a setup workflow that
/// succeeded, completed after any other workflow of the pipeline. None for anything else (a setup that failed
/// continues nothing; an event without its pipeline).
pub fn continuation(e: &Event) -> Option<CommitRun> {
    if e.kind != "circleci.workflow-completed" {
        return None;
    }
    let b = &e.body;
    let s = |k: &str| b.get(k).and_then(Value::as_str);
    let workflow = s("workflow").unwrap_or("workflow");
    let status = match (is_setup_workflow(workflow), s("status")) {
        (true, Some("success")) => "waiting",
        (true, _) => return None,
        (false, _) => "completed",
    };
    Some(CommitRun {
        repo: s("project")?.to_string(),
        sha: s("sha")?.to_string(),
        run_id: circleci_run_id(s("pipelineId")?)?,
        workflow: format!("the workflows {workflow} continues into"),
        attempt: 1,
        status: status.into(),
    })
}

/// A workflow a CircleCI job's result says is going ([`running`]).
#[derive(Debug, Clone)]
pub struct Running {
    /// The workflow as a run that's going (`in_progress`, keyed by the workflow as its result will be).
    pub run: CommitRun,
    /// Its pipeline's ID and when the workflow was made, when the job's result says: it was continued from a workflow
    /// of the pipeline that had stopped by then.
    pub made: Option<(String, jiff::Timestamp)>,
}

/// The workflow a CircleCI job's result belongs to, as a run that's going: its result, when it comes, completes it.
/// None for anything but a job's result.
pub fn running(e: &Event) -> Option<Running> {
    if e.kind != "circleci.job-completed" {
        return None;
    }
    let s = |k: &str| e.body.get(k).and_then(Value::as_str);
    let run = CommitRun {
        repo: s("project")?.to_string(),
        sha: s("sha").filter(|h| super::commit_subject(&format!("x@{h}")).is_some())?.to_string(),
        run_id: circleci_run_id(s("workflowId")?)?,
        workflow: s("workflow").unwrap_or("workflow").to_string(),
        attempt: 1,
        status: "in_progress".into(),
    };
    let made = s("pipelineId").zip(s("workflowCreatedAt").and_then(|t| t.parse().ok())).map(|(p, t)| (p.into(), t));
    Some(Running { run, made })
}

/// The running workflow of a delivery that's a CircleCI job's result ([`running`]), read before the default filter
/// drops a job's success. Only from a delivery the endpoint reads as CircleCI's and keeps by its own filters: a
/// workflow its filters drop never reports, so it mustn't be waited for.
pub fn job_delivery(
    endpoint: &db::Endpoint,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    body: &[u8],
) -> Option<Running> {
    if headers.get("circleci-event-type").and_then(|v| v.to_str().ok()) != Some("job-completed")
        || endpoint.config.reader.is_some_and(|r| r != crate::readers::Reader::Circleci)
        || !endpoint.config.keeps(serde_json::from_slice::<Value>(body).ok().as_ref())
    {
        return None;
    }
    crate::readers::circleci_events(&endpoint.channel, headers, query, body)?.iter().find_map(running)
}

/// Record [`running`]'s run (a CircleCI job's result says its workflow is going, sc-10706) when the commit has reported
/// a workflow of that name before (a rerun, a second pipeline), or another workflow of its pipeline succeeded and
/// stopped before this one was made (a setup workflow it continued from, whatever its name: sc-13503). Only when this
/// one isn't known already (going, or done: a late job never reopens it); and give the commit's subscriptions their
/// whole time again when it's new, as a GitHub run starting does.
pub async fn record_running(app: &App, tenant: &str, channel: &str, running: Option<&Running>) {
    let Some(Running { run, made }) = running else { return };
    let _one_at_a_time = app.hook_limits.commits.lock().await;
    let commit = format!("{}@{}", run.repo, run.sha);
    let waited = async {
        if db::repeats_workflow(&app.db, tenant, channel, run).await? {
            return anyhow::Ok(true);
        }
        let Some((pipeline, at)) = made else { return Ok(false) };
        let stopped = db::pipeline_successes_stopped(&app.db, tenant, channel, run, pipeline).await?;
        Ok(stopped.iter().filter_map(|t| t.parse::<jiff::Timestamp>().ok()).any(|t| t <= *at))
    };
    match waited.await {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => return tracing::warn!("reading {commit}'s workflows: {e}"),
    }
    match db::seed_run(&app.db, tenant, channel, run).await {
        Ok(true) => {
            if let Err(e) = db::extend_commit_deadlines(&app.db, tenant, channel, &commit).await {
                tracing::warn!("moving on the deadlines of {commit}: {e}");
            }
        }
        Ok(false) => {}
        Err(e) => tracing::warn!("recording {commit}'s running workflow: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn setup_workflows_are_known_by_name() {
        for n in
            ["setup", "Setup", "setup-workflow", "setup_workflow", "setup workflow", "dynamic-setup", "setup-config"]
        {
            assert!(is_setup_workflow(n), "{n}");
        }
        for n in ["build", "setup-db", "test-setup", "workflow", "nightly", "setup-and-test", ""] {
            assert!(!is_setup_workflow(n), "{n}");
        }
    }

    fn result(workflow: &str, status: &str) -> Event {
        Event {
            channel: "ci".into(),
            kind: "circleci.workflow-completed".into(),
            subject: None,
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: String::new(),
            body: json!({"project": "example-org/app", "sha": "a".repeat(40), "workflow": workflow,
                "status": status, "pipelineId": "3f0c2f6e-91c4-4a8e-a5d1-7d5b0e9a6c21"}),
        }
    }

    #[test]
    fn a_setup_that_succeeded_leaves_its_pipeline_pending_until_another_workflow_reports() {
        let waiting = continuation(&result("setup-workflow", "success")).unwrap();
        assert_eq!(waiting.status, "waiting");
        assert_eq!(waiting.workflow, "the workflows setup-workflow continues into");
        let done = continuation(&result("test", "failed")).unwrap();
        assert_eq!(done.status, "completed");
        assert_eq!(done.run_id, waiting.run_id, "the same pipeline's stand-in");
        assert!(continuation(&result("setup", "failed")).is_none(), "a failed setup continues nothing");
        let mut other = result("setup", "success");
        other.body["pipelineId"] = Value::Null;
        assert!(continuation(&other).is_none());
    }
}
