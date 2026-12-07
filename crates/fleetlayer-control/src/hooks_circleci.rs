//! CircleCI pipelines that start with a setup workflow (dynamic config, sc-10612). The setup workflow generates the
//! real config and continues the pipeline into it, so its success is only the first of the commit's results. CircleCI
//! sends no event when a workflow starts, and its webhooks don't mark a setup workflow either (no field says so; the
//! continued workflows share the setup's pipeline), so a setup workflow is known by its name ([`is_setup_workflow`]).
//!
//! When one succeeds, the pipeline gets a stand-in run that stays pending until another workflow of the same pipeline
//! reports: a commit's subscriptions keep waiting their whole `--within` for it, instead of settling on the setup's
//! result alone.

use fleetlayer_protocol::ext::Event;
use serde_json::Value;

use super::circleci_run_id;
use crate::db::CommitRun;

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn setup_workflows_are_known_by_name() {
        for n in ["setup", "Setup", "setup-workflow", "setup_workflow", "setup workflow", "dynamic-setup", "setup-config"]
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
