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
    assert!(
        mine[0].contains("ci for example-org/app@4c9e2b7 is done: passed: setup-workflow, main."),
        "{}",
        mine[0]
    );
    assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
}

/// A setup workflow whose continued workflows never report: the subscription ends at its deadline, saying what it
/// still waited for, so its session checks for itself.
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
    assert!(
        got[0].1.contains("(the workflows setup-workflow continues into still pending as far as Fleetlayer heard)"),
        "{}",
        got[0].1
    );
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
