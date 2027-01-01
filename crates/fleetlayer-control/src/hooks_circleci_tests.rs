//! CircleCI's workflow results and a commit's subscriptions: the pipeline settles before the summary, and a setup
//! workflow's success waits for the workflows it continued into (sc-10612).

use serde_json::json;

use super::tests::commits::{fleet, taken};
use super::*;

const SHA: &str = "4c9e2b7a1f0d3e5c6b8a9d7e2f1c0b3a4d5e6f70";

fn gathering(subject: &str, target: &str) -> Subscription {
    Subscription {
        channel: "ci".into(),
        subject: Some(subject.into()),
        target: target.into(),
        start: None,
        ..Default::default()
    }
}

fn fixture(name: &str) -> Value {
    let path = format!("{}/src/fixtures/webhooks/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
}

/// Deliver a CircleCI workflow result to the endpoint, as its reader reads it.
async fn deliver(app: &Arc<App>, ep: &db::Endpoint, body: &Value) {
    let mut h = HeaderMap::new();
    h.insert("circleci-event-type", "workflow-completed".parse().unwrap());
    let mut cci = ep.clone();
    cci.config.reader = Some(Reader::Circleci);
    for e in read(&cci, &h, &HashMap::new(), body.to_string().as_bytes()) {
        handle(app.clone(), "default".into(), cci.clone(), e, "circleci webhook".into()).await;
    }
}

/// CircleCI's workflow result reaches the commit's subscriber: a success in the summary a little later, once the
/// pipeline settled (CircleCI never says a workflow started, so nothing is pending); with --each at once.
#[tokio::test]
async fn a_circleci_workflow_reaches_the_commits_subscriber() {
    let (app, inbox, ep) = fleet().await;
    let sha = "1dc6aa69429bff4806ad6afe58d3d8f57e25973e";
    subscribe(&app, "default", &gathering(&format!("example-org/app@{sha}"), "pusher@laptop"), None).await.unwrap();
    let mut body = fixture("circleci-workflow-completed.json");
    body["workflow"]["status"] = json!("success");
    deliver(&app, &ep, &body).await;
    assert!(taken(&inbox).await.is_empty(), "a success is gathered");
    assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "waits for the pipeline's others");
    let later = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, later).await.unwrap(), 0, "no missing result to tell");
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "the summary: {got:?}");
    assert_eq!(got[0].0, "pusher");
    assert!(got[0].1.contains("ci for example-org/app@1dc6aa6 is done: passed: "), "{}", got[0].1);
    assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
}

/// A setup workflow's success (dynamic config) doesn't settle the commit: its subscription waits past the settling
/// time for the workflows the setup continued into, and the summary names them all once they report.
#[tokio::test]
async fn a_setup_workflow_waits_for_the_workflows_it_continued_into() {
    let (app, inbox, ep) = fleet().await;
    let subject = format!("example-org/app@{SHA}");
    subscribe(&app, "default", &gathering(&subject, "pusher@laptop"), None).await.unwrap();
    deliver(&app, &ep, &fixture("circleci-setup-workflow-completed.json")).await;
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", SHA).await.unwrap();
    assert_eq!(pending, ["the workflows setup-workflow continues into"]);

    // The main workflow takes longer than the settling time: nothing ends meanwhile.
    let settled = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, settled).await.unwrap(), 0);
    assert!(taken(&inbox).await.is_empty(), "no summary of the setup alone");
    assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "still waiting");

    // A subscription made now hears that more is coming.
    let r = subscribe(&app, "default", &gathering(&subject, "late@laptop"), None).await.unwrap();
    assert_eq!(r["commit"]["pending"], json!(["the workflows setup-workflow continues into"]));
    assert_eq!(r["commit"]["rerunGrace"], json!(false));

    deliver(&app, &ep, &fixture("circleci-continued-workflow-completed.json")).await;
    let later = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, later).await.unwrap(), 0);
    let got = taken(&inbox).await;
    let mine: Vec<&str> = got.iter().filter(|g| g.0 == "pusher").map(|g| g.1.as_str()).collect();
    assert_eq!(mine.len(), 1, "{got:?}");
    assert!(mine[0].contains("ci for example-org/app@4c9e2b7 is done: passed: setup-workflow, main."), "{}", mine[0]);
    assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
}

/// A setup workflow whose continued workflows never report (on hold for an approval: CircleCI sends nothing, sc-11901):
/// the subscription ends at its deadline saying nothing failed and it's most likely waiting for an approval.
#[tokio::test]
async fn a_continuation_that_never_reports_is_told_at_the_deadline() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering(&format!("example-org/app@{SHA}"), "pusher@laptop"), Some(600))
        .await
        .unwrap();
    deliver(&app, &ep, &fixture("circleci-setup-workflow-completed.json")).await;
    let past = db::now_ms() + 601 * 1000;
    assert_eq!(expire_commit_subscriptions(&app, past).await.unwrap(), 1);
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "{got:?}");
    let t = &got[0].1;
    assert!(
        t.contains(
            "ci for example-org/app@4c9e2b7: nothing failed (setup-workflow passed), and the workflows \
        setup-workflow continues into hadn't finished within 10 minutes."
        ),
        "{t}"
    );
    assert!(t.contains("most likely on hold for an approval") && !t.contains("gh api"), "{t}");
}

/// A CircleCI run pending with no result heard at all could be a webhook that's down: the usual "no result" ending,
/// never "nothing failed".
#[tokio::test]
async fn a_pending_circleci_run_with_nothing_heard_ends_as_no_result() {
    let (app, inbox, _ep) = fleet().await;
    subscribe(&app, "default", &gathering(&format!("example-org/app@{SHA}"), "pusher@laptop"), Some(600))
        .await
        .unwrap();
    let run = db::CommitRun {
        repo: "example-org/app".into(),
        sha: SHA.into(),
        run_id: circleci_run_id("7b1e3c52-0d9a-4f6b-9c3e-2a8f5d4b6e10").unwrap(),
        workflow: "main".into(),
        attempt: 1,
        status: "in_progress".into(),
    };
    db::seed_run(&app.db, "default", "ci", &run).await.unwrap();
    assert!(db::pending_only_circleci(&app.db, "default", "ci", "example-org/app", SHA).await.unwrap());
    let past = db::now_ms() + 601 * 1000;
    assert_eq!(expire_commit_subscriptions(&app, past).await.unwrap(), 1);
    let got = taken(&inbox).await;
    let t = &got[0].1;
    assert!(t.contains("(main still pending as far as Fleetlayer heard)") && !t.contains("approval"), "{t}");
}

/// With a CircleCI workflow of the commit that failed, a pending one is no hold to report: the usual "no result" ending.
#[tokio::test]
async fn a_pending_continuation_beside_a_failure_ends_as_no_result() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering(&format!("example-org/app@{SHA}"), "pusher@laptop"), Some(600))
        .await
        .unwrap();
    deliver(&app, &ep, &fixture("circleci-setup-workflow-completed.json")).await;
    // Another pipeline of the commit, whose workflow failed.
    let mut failed = fixture("circleci-continued-workflow-completed.json");
    failed["workflow"]["status"] = json!("failed");
    failed["pipeline"]["id"] = json!("0e2d4c6b-8a9f-4e1d-b3c5-7a9e1f3d5b70");
    deliver(&app, &ep, &failed).await;
    let past = db::now_ms() + 601 * 1000;
    expire_commit_subscriptions(&app, past).await.unwrap();
    let got = taken(&inbox).await;
    let end = got.iter().find(|g| g.1.contains("within 10 minutes")).unwrap_or_else(|| panic!("{got:?}"));
    assert!(end.1.contains("still pending as far as Fleetlayer heard") && !end.1.contains("approval"), "{}", end.1);
}

/// A setup workflow that failed continued nothing: the commit settles on it as on any other workflow.
#[tokio::test]
async fn a_failed_setup_workflow_settles_as_before() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering(&format!("example-org/app@{SHA}"), "pusher@laptop"), None).await.unwrap();
    let mut body = fixture("circleci-setup-workflow-completed.json");
    body["workflow"]["status"] = json!("failed");
    deliver(&app, &ep, &body).await;
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "a failure at once: {got:?}");
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", SHA).await.unwrap();
    assert!(pending.is_empty(), "{pending:?}");
}

/// A workflow rerun on the same commit (a watchdog cancelling one and starting another, sc-10706): CircleCI says
/// nothing when it starts, so its first job's result, though a success isn't passed on, marks it going. The commit's
/// subscription then waits for it past the settling time, instead of summarising the cancelled workflow alone; a
/// late job never reopens a workflow that reported.
#[tokio::test]
async fn a_rerun_is_waited_for_from_its_first_jobs_result() {
    let (app, inbox, ep) = fleet().await;
    let sha = "1dc6aa69429bff4806ad6afe58d3d8f57e25973e";
    subscribe(&app, "default", &gathering(&format!("example-org/app@{sha}"), "pusher@laptop"), None).await.unwrap();
    let mut cancelled = fixture("circleci-workflow-completed.json");
    cancelled["workflow"]["status"] = json!("canceled");
    deliver(&app, &ep, &cancelled).await;
    taken(&inbox).await;

    // The rerun: another workflow of the commit, its first job done.
    let rerun_id = "9b1f0c2d-3e4a-4b5c-8d6e-7f8091a2b3c4";
    let mut job = fixture("circleci-workflow-completed.json");
    job["id"] = json!("delivery-job");
    job["type"] = json!("job-completed");
    job["workflow"]["id"] = json!(rerun_id);
    job["workflow"]["status"] = json!("running");
    job["job"] = json!({"id": "j1", "name": "build", "number": 7, "status": "success"});
    let run = job_run(&ep, &job).expect("a job names its workflow");
    assert_eq!(run.run.status, "in_progress");
    circleci::record_running(&app, "default", "ci", Some(&run)).await;
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", sha).await.unwrap();
    assert_eq!(pending.len(), 1, "the rerun is going: {pending:?}");

    let settled = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, settled).await.unwrap(), 0);
    assert!(taken(&inbox).await.is_empty(), "no summary of the cancelled workflow alone");
    assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "still waiting");

    // The rerun reports; a job of it arriving late reopens nothing.
    let mut done = fixture("circleci-workflow-completed.json");
    done["id"] = json!("delivery-rerun");
    done["workflow"]["id"] = json!(rerun_id);
    done["workflow"]["status"] = json!("success");
    deliver(&app, &ep, &done).await;
    circleci::record_running(&app, "default", "ci", Some(&run)).await;
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", sha).await.unwrap();
    assert!(pending.is_empty(), "{pending:?}");
    let later = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, later).await.unwrap(), 0);
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "the summary: {got:?}");
    assert!(got[0].1.contains("ci for example-org/app@1dc6aa6 is done: passed: nightly."), "{}", got[0].1);
}

/// A CircleCI job's result as a delivery to `ep`, read for the workflow it says is going.
fn job_run(ep: &db::Endpoint, job: &Value) -> Option<circleci::Running> {
    let mut h = HeaderMap::new();
    h.insert("circleci-event-type", "job-completed".parse().unwrap());
    circleci::job_delivery(ep, &h, &HashMap::new(), job.to_string().as_bytes())
}

/// A first workflow's job isn't waited for: it may sit on hold (an approval job) for hours, and CircleCI's job result
/// can't say so, so the commit settles 15 minutes after its other results as it always did. An endpoint whose filters
/// drop a delivery, or that reads it as something else, seeds nothing either (its workflow's result would be dropped).
#[tokio::test]
async fn a_first_workflows_job_and_a_filtered_one_arent_waited_for() {
    let (app, inbox, ep) = fleet().await;
    let sha = "1dc6aa69429bff4806ad6afe58d3d8f57e25973e";
    subscribe(&app, "default", &gathering(&format!("example-org/app@{sha}"), "pusher@laptop"), None).await.unwrap();
    let mut build = fixture("circleci-workflow-completed.json");
    build["workflow"]["name"] = json!("build");
    build["workflow"]["status"] = json!("success");
    deliver(&app, &ep, &build).await;

    // The deploy workflow's first job done, then its approval job holds it.
    let mut job = fixture("circleci-workflow-completed.json");
    job["id"] = json!("delivery-held-job");
    job["type"] = json!("job-completed");
    job["workflow"]["id"] = json!("5d6e7f80-1a2b-4c3d-8e9f-0a1b2c3d4e5f");
    job["workflow"]["name"] = json!("deploy");
    job["job"] = json!({"id": "j1", "name": "build", "number": 8, "status": "success"});
    let run = job_run(&ep, &job).unwrap();
    circleci::record_running(&app, "default", "ci", Some(&run)).await;
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", sha).await.unwrap();
    assert!(pending.is_empty(), "{pending:?}");
    let settled = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, settled).await.unwrap(), 0);
    assert_eq!(taken(&inbox).await.len(), 1, "settled as before");

    let mut filtered = ep.clone();
    filtered.config.filters = vec!["workflow.name=nightly".into()];
    assert!(job_run(&filtered, &job).is_none(), "its filters drop the deploy workflow");
    let mut generic = ep.clone();
    generic.config.reader = Some(Reader::Generic);
    assert!(job_run(&generic, &job).is_none());
    let mut kept = ep.clone();
    kept.config.filters = vec!["workflow.name=deploy".into()];
    assert!(job_run(&kept, &job).is_some());
}

/// A setup workflow with a name that isn't a setup's (cigen's `main`, sc-13503) is known by what follows it: a job of
/// a workflow of its pipeline made after it stopped is a continued workflow's, so the commit waits past the settling
/// time for that workflow's result, and the summary names both.
#[tokio::test]
async fn a_setup_workflow_of_any_name_waits_for_the_workflow_made_after_it() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering(&format!("example-org/app@{SHA}"), "pusher@laptop"), None).await.unwrap();
    let mut setup = fixture("circleci-setup-workflow-completed.json");
    setup["workflow"]["name"] = json!("main");
    deliver(&app, &ep, &setup).await;
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", SHA).await.unwrap();
    assert!(pending.is_empty(), "not known for a setup by its name: {pending:?}");

    // The continued workflow's first job, its workflow made after the setup stopped (the fixture's times).
    let mut continued = fixture("circleci-continued-workflow-completed.json");
    continued["workflow"]["name"] = json!("test_build_deploy");
    let mut job = continued.clone();
    job["id"] = json!("delivery-lint");
    job["type"] = json!("job-completed");
    job["workflow"]["status"] = json!("running");
    job["job"] = json!({"id": "j1", "name": "lint", "number": 3, "status": "success"});
    let run = job_run(&ep, &job).unwrap();
    circleci::record_running(&app, "default", "ci", Some(&run)).await;
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", SHA).await.unwrap();
    assert_eq!(pending, ["test_build_deploy"]);

    // It takes longer than the settling time: nothing ends meanwhile.
    let settled = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, settled).await.unwrap(), 0);
    assert!(taken(&inbox).await.is_empty(), "no summary of the setup alone");

    deliver(&app, &ep, &continued).await;
    let later = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, later).await.unwrap(), 0);
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "the summary: {got:?}");
    assert!(
        got[0].1.contains("ci for example-org/app@4c9e2b7 is done: passed: main, test_build_deploy."),
        "{}",
        got[0].1
    );

    // A workflow made before the setup stopped ran beside it (it may wait at an approval job): not waited for.
    let mut beside = job.clone();
    beside["workflow"]["id"] = json!("0a1b2c3d-4e5f-4061-8728-394a5b6c7d8e");
    beside["workflow"]["name"] = json!("deploy");
    beside["workflow"]["created_at"] = json!("2026-12-07T00:58:10.301Z");
    let mut fresh = fixture("circleci-setup-workflow-completed.json");
    fresh["workflow"]["name"] = json!("main");
    let (app, _inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering(&format!("example-org/app@{SHA}"), "pusher@laptop"), None).await.unwrap();
    deliver(&app, &ep, &fresh).await;
    circleci::record_running(&app, "default", "ci", job_run(&ep, &beside).as_ref()).await;
    let (pending, _) = db::commit_state(&app.db, "default", "ci", "example-org/app", SHA).await.unwrap();
    assert!(pending.is_empty(), "{pending:?}");
}

/// Deliver a CircleCI job's result to the endpoint, as its reader reads it.
async fn deliver_job(app: &Arc<App>, ep: &db::Endpoint, body: &Value) {
    let mut h = HeaderMap::new();
    h.insert("circleci-event-type", "job-completed".parse().unwrap());
    let mut cci = ep.clone();
    cci.config.reader = Some(Reader::Circleci);
    for e in read(&cci, &h, &HashMap::new(), body.to_string().as_bytes()) {
        handle(app.clone(), "default".into(), cci.clone(), e, "circleci webhook".into()).await;
    }
}

/// A job of `workflow` (by its ID) that ended `status`, from the fixture `base`.
fn job_result(base: &str, delivery: &str, workflow: (&str, &str), job: &str, status: &str) -> Value {
    let mut j = fixture(base);
    j["id"] = json!(delivery);
    j["type"] = json!("job-completed");
    j["workflow"]["id"] = json!(workflow.0);
    j["workflow"]["name"] = json!(workflow.1);
    j["workflow"]["status"] = json!("running");
    j["job"] = json!({"id": delivery, "name": job, "number": 9, "status": status});
    j
}

/// A job that fails in a workflow still going (which then waits at an approval job, so never reports) reaches the
/// commit's subscriber at once, and the deadline names it: never "nothing failed, most likely on hold" (sc-12555).
#[tokio::test]
async fn a_failed_job_of_a_workflow_on_hold_is_heard_and_named_at_the_deadline() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering(&format!("example-org/app@{SHA}"), "pusher@laptop"), Some(600))
        .await
        .unwrap();
    deliver(&app, &ep, &fixture("circleci-setup-workflow-completed.json")).await;
    let main = ("6a7b8c9d-0e1f-4a2b-8c3d-4e5f60718293", "test_build_deploy");
    let base = "circleci-setup-workflow-completed.json";
    deliver_job(&app, &ep, &job_result(base, "d-rspec", main, "rspec_specs_amd64", "failed")).await;
    deliver_job(&app, &ep, &job_result(base, "d-image", main, "build_app_image_amd64", "failed")).await;
    deliver_job(&app, &ep, &job_result(base, "d-lint", main, "lint", "success")).await;
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 2, "each failure at once, not the success: {got:?}");
    assert!(got[0].1.contains("test_build_deploy/rspec_specs_amd64 failed"), "{}", got[0].1);

    let past = db::now_ms() + 601 * 1000;
    assert_eq!(expire_commit_subscriptions(&app, past).await.unwrap(), 1);
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "{got:?}");
    let t = &got[0].1;
    assert!(
        t.contains(
            "ci for example-org/app@4c9e2b7 is failing: Jobs failed (test_build_deploy/rspec_specs_amd64, \
             test_build_deploy/build_app_image_amd64) in a workflow that hadn't finished within 10 minutes."
        ),
        "{t}"
    );
    assert!(!t.contains("nothing failed") && !t.contains("on hold for an approval"), "{t}");
}

/// A first workflow's failed job, its workflow never reporting: the summary once the pipeline settled names it as a
/// failure beside what passed; a job of a workflow that reported is in that workflow's own result.
#[tokio::test]
async fn the_summary_names_failed_jobs_of_a_workflow_that_never_reported() {
    let (app, inbox, ep) = fleet().await;
    let sha = "1dc6aa69429bff4806ad6afe58d3d8f57e25973e";
    subscribe(&app, "default", &gathering(&format!("example-org/app@{sha}"), "pusher@laptop"), None).await.unwrap();
    let mut build = fixture("circleci-workflow-completed.json");
    build["workflow"]["name"] = json!("build");
    build["workflow"]["status"] = json!("success");
    let build_id = build["workflow"]["id"].as_str().unwrap().to_string();
    deliver(&app, &ep, &build).await;
    let base = "circleci-workflow-completed.json";
    let deploy = ("5d6e7f80-1a2b-4c3d-8e9f-0a1b2c3d4e5f", "deploy");
    deliver_job(&app, &ep, &job_result(base, "d-specs", deploy, "specs", "failed")).await;
    // A failed job of the workflow that reported success (a retried job): already in that result.
    deliver_job(&app, &ep, &job_result(base, "d-flaky", (&build_id, "build"), "flaky", "failed")).await;
    assert_eq!(taken(&inbox).await.len(), 2, "both failures at once");

    let settled = db::now_ms() + CIRCLECI_SETTLE_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, settled).await.unwrap(), 0);
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "the summary: {got:?}");
    assert!(got[0].1.contains("is done: passed: build; failed: deploy/specs."), "{}", got[0].1);
}
