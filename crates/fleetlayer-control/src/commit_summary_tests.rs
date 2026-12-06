//! A commit subscription without `--each` (sc-10358): a failure at once, the rest as one summary when every run
//! completed; re-subscribing shows what's in without replaying it.

use serde_json::json;

use super::tests::commits::{fleet, hook, sub, taken};
use super::tests::run;
use super::*;

fn gathering(target: &str) -> Subscription {
    Subscription { each: false, ..sub(target) }
}

#[tokio::test]
async fn a_failure_comes_at_once_and_the_rest_as_one_summary() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering("pusher@laptop"), None).await.unwrap();
    subscribe(&app, "default", &sub("each@laptop"), None).await.unwrap();
    for (d, w, id) in [("d1", "CI", 1), ("d2", "Site", 2), ("d3", "Lint", 3)] {
        hook(&app, &ep, d, run(w, id, "requested", None)).await;
    }
    hook(&app, &ep, "d4", run("Site", 2, "completed", Some("success"))).await;
    let got = taken(&inbox).await;
    assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["each"], "a success waits: {got:?}");

    hook(&app, &ep, "d5", run("CI", 1, "completed", Some("failure"))).await;
    let mut got = taken(&inbox).await;
    got.sort();
    assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["each", "pusher"], "a failure at once");
    assert!(got[1].1.contains("CI failure"), "{}", got[1].1);

    hook(&app, &ep, "d6", run("Lint", 3, "completed", Some("skipped"))).await;
    let got = taken(&inbox).await;
    let mine: Vec<&str> = got.iter().filter(|g| g.0 == "pusher").map(|g| g.1.as_str()).collect();
    assert_eq!(mine.len(), 1, "{got:?}");
    assert!(mine[0].contains("ci for fleetlayer/fleetlayer@1a2b3c4 is done: passed: Site; failed: CI."), "{}", mine[0]);
    assert!(!mine[0].contains("Lint"), "a skipped run isn't named: {}", mine[0]);
    assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty(), "both ended");
}

#[tokio::test]
async fn a_cancelled_run_names_the_push_that_took_over() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering("pusher@laptop"), None).await.unwrap();
    hook(&app, &ep, "d1", run("CI", 1, "requested", None)).await;
    let newer = "ffffffffffffffffffffffffffffffffffffffff";
    let mut next = run("Lint", 9, "completed", Some("success"));
    next["workflow_run"]["head_sha"] = json!(newer);
    hook(&app, &ep, "d2", next).await;
    hook(&app, &ep, "d3", run("CI", 1, "completed", Some("cancelled"))).await;
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].1.contains("cancelled: CI"), "{}", got[0].1);
    assert!(got[0].1.contains(&format!("fleetlayer subscribe ci --commit {newer}")), "{}", got[0].1);
}

#[tokio::test]
async fn subscribing_after_the_results_shows_them_without_messages() {
    let (app, inbox, ep) = fleet().await;
    hook(&app, &ep, "d1", run("CI", 1, "requested", None)).await;
    hook(&app, &ep, "d2", run("Site", 2, "completed", Some("success"))).await;
    hook(&app, &ep, "d3", run("CI", 1, "completed", Some("failure"))).await;
    taken(&inbox).await;

    let r = subscribe(&app, "default", &gathering("late@laptop"), None).await.unwrap();
    assert_eq!(r["commit"]["gathered"], true);
    assert_eq!(r["commit"]["delivered"], json!([]));
    assert_eq!(
        r["commit"]["results"],
        json!([{"workflow": "Site", "conclusion": "success"}, {"workflow": "CI", "conclusion": "failure"}])
    );
    assert!(taken(&inbox).await.is_empty(), "nothing replayed");
    let later = db::now_ms() + RERUN_GRACE_SECS as i64 * 1000 + 1000;
    expire_commit_subscriptions(&app, later).await.unwrap();
    assert!(taken(&inbox).await.is_empty(), "its answer was the summary");
    assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
}

#[tokio::test]
async fn a_summary_that_cant_be_told_is_tried_again() {
    let (app, inbox, ep) = fleet().await;
    subscribe(&app, "default", &gathering("pusher@laptop"), None).await.unwrap();
    hook(&app, &ep, "r1", run("CI", 1, "requested", None)).await;
    inbox.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    hook(&app, &ep, "r2", run("CI", 1, "completed", Some("success"))).await;
    assert_eq!(db::subscriptions(&app.db, "default").await.unwrap().len(), 1, "kept to try again");

    inbox.refuse.store(false, std::sync::atomic::Ordering::SeqCst);
    let t1 = db::now_ms() + COMMIT_RETRY_SECS * 1000 + 1000;
    assert_eq!(expire_commit_subscriptions(&app, t1).await.unwrap(), 0);
    let got = taken(&inbox).await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].1.contains("is done: passed: CI."), "{}", got[0].1);
    assert!(db::subscriptions(&app.db, "default").await.unwrap().is_empty());
}
