//! An approval `for: once` goes only to the call that waited for it (sc-12208): a run's, a tool call's or a
//! `secrets run`'s own nonce, while it still waits. An approval given after its caller stopped waiting grants nothing,
//! and the next identical call asks again.

use super::*;
use fleetlayer_protocol::link::{ToolCall, ToolCallDecision};

const W1: &str = "waiter-one-0123456789abcdef";
const W2: &str = "waiter-two-0123456789abcdef";

/// A command stream on laptop for recipes@laptop, under the built-in default (every run asks, once).
async fn runs() -> (App, String) {
    let (app, _) = example().await;
    let stream =
        app.streams.create(&app.db, "default", "command:deploy", "laptop", "laptop", "recipes@laptop").await.unwrap();
    (app, stream)
}

fn run(stream: &str, hash: &str, waiter: Option<&str>) -> ToolCall {
    ToolCall {
        stream_id: stream.into(),
        targets: vec![],
        args_hash: hash.into(),
        detail: Some("deploy --app web".into()),
        justification: None,
        audit: Some("deploy --app web".into()),
        peek: None,
        always_ask: false,
        waiter: waiter.map(str::to_string),
        withdraw: false,
    }
}

async fn ask(app: &App, c: ToolCall) -> ToolCallDecision {
    crate::link::command_call(app, "default", "laptop", c).await.unwrap()
}

async fn approve(app: &App, id: &str) -> bool {
    crate::approvals::decide(&app.db, "default", id, true, None, "admin").await.unwrap().is_some()
}

/// The run that gave up, approved after: the next identical run, waiting with its own nonce, asks again; only the
/// waiter the request was filed with spends it, once, and only for the arguments the person saw.
#[tokio::test]
async fn a_once_approval_goes_only_to_the_run_that_waited_for_it() {
    let (app, s) = runs().await;
    let first = ask(&app, run(&s, "h1", Some(W1))).await;
    assert_eq!(first.decision, "pending", "{}", first.reason);
    let id = first.approval.unwrap();
    // Another run with the same arguments meanwhile waits on a request of its own.
    let other = ask(&app, run(&s, "h1", Some(W2))).await;
    assert_eq!(other.decision, "pending");
    assert_ne!(other.approval.as_deref(), Some(id.as_str()), "never the first run's request");
    assert!(approve(&app, &id).await);
    let d = ask(&app, run(&s, "h1", Some(W2))).await;
    assert_eq!(d.decision, "pending", "another waiter doesn't spend it: {}", d.reason);
    // The right waiter with other arguments doesn't either: the person approved what they saw.
    let d = ask(&app, run(&s, "h2", Some(W1))).await;
    assert_eq!(d.decision, "pending", "{}", d.reason);
    assert_ne!(d.approval.as_deref(), Some(id.as_str()));
    // Its own waiter spends it, once.
    assert_eq!(ask(&app, run(&s, "h1", Some(W1))).await.decision, "allowed");
    let again = ask(&app, run(&s, "h1", Some(W1))).await;
    assert_eq!(again.decision, "pending", "spent: {}", again.reason);
    assert_ne!(again.approval.as_deref(), Some(id.as_str()));
}

/// Ten asks with the same waiter at once, on an approved request: one runs.
#[tokio::test]
async fn redeems_at_once_run_once() {
    let (app, s) = runs().await;
    let id = ask(&app, run(&s, "h1", Some(W1))).await.approval.unwrap();
    assert!(approve(&app, &id).await);
    let all = futures::future::join_all((0..10).map(|_| ask(&app, run(&s, "h1", Some(W1))))).await;
    assert_eq!(all.iter().filter(|d| d.decision == "allowed").count(), 1);
}

/// A waiter that stops says so: its requests are withdrawn, pending or approved, for good. An Allow then says it's no
/// longer waiting and grants nothing; the next ask, with the same nonce or another, files a new request.
#[tokio::test]
async fn a_withdrawn_request_grants_nothing() {
    let (app, s) = runs().await;
    let id = ask(&app, run(&s, "h1", Some(W1))).await.approval.unwrap();
    let w = ask(&app, ToolCall { withdraw: true, ..run(&s, "h1", Some(W1)) }).await;
    assert_eq!(w.decision, "withdrawn", "{}", w.reason);
    assert!(!approve(&app, &id).await, "an Allow on a withdrawn request decides nothing");
    let why = crate::approvals::withdrawn(&app.db, "default", &id).await.unwrap().unwrap();
    assert!(why.contains("no longer waiting"), "{why}");
    let next = ask(&app, run(&s, "h1", Some(W1))).await;
    assert_eq!(next.decision, "pending");
    assert_ne!(next.approval.as_deref(), Some(id.as_str()), "withdrawn is final");
    // Approved, then the waiter stops before spending it: withdrawn too.
    let id = next.approval.unwrap();
    assert!(approve(&app, &id).await);
    ask(&app, ToolCall { withdraw: true, ..run(&s, "h1", Some(W1)) }).await;
    let d = ask(&app, run(&s, "h1", Some(W1))).await;
    assert_eq!(d.decision, "pending", "{}", d.reason);
    // A peek at a withdrawn request says so, and a withdrawal names its waiter.
    let p = ask(&app, ToolCall { peek: Some(id.clone()), ..run(&s, "h1", Some(W1)) }).await;
    assert_eq!(p.decision, "denied", "{}", p.reason);
    let none = crate::link::command_call(&app, "default", "laptop", ToolCall { withdraw: true, ..run(&s, "h1", None) });
    assert!(none.await.is_err());
}

/// A waiter that goes quiet (killed, its machine gone) for two minutes leaves its request withdrawn, and so does one
/// that has waited longer than any waiter may; a peek keeps a waiting one alive.
#[tokio::test]
async fn a_quiet_waiter_is_withdrawn() {
    let (app, s) = runs().await;
    let id = ask(&app, run(&s, "h1", Some(W1))).await.approval.unwrap();
    let back = |id: String, col: &'static str, ms: i64| {
        let db = app.db.clone();
        async move {
            let q = match col {
                "waited_at" => "UPDATE approvals SET waited_at = waited_at - ? WHERE id = ?",
                _ => "UPDATE approvals SET created_at = created_at - ? WHERE id = ?",
            };
            sqlx::query(q).bind(ms).bind(id).execute(&db).await.unwrap();
        }
    };
    back(id.clone(), "waited_at", 60_000).await;
    // Looking a minute later keeps it.
    let p = ask(&app, ToolCall { peek: Some(id.clone()), ..run(&s, "h1", Some(W1)) }).await;
    assert_eq!(p.decision, "pending", "{}", p.reason);
    back(id.clone(), "waited_at", crate::approvals::WAITER_QUIET_MS + 1_000).await;
    assert!(!approve(&app, &id).await, "quiet for two minutes: withdrawn");
    assert!(crate::approvals::withdrawn(&app.db, "default", &id).await.unwrap().is_some());
    // Waiting all along, but for longer than any waiter may.
    let id = ask(&app, run(&s, "h1", Some(W2))).await.approval.unwrap();
    back(id.clone(), "created_at", crate::approvals::WAITER_MAX_MS + 1_000).await;
    assert!(!approve(&app, &id).await);
}

/// A refusal holds for every waiter for its hour; an approval held for a while is anyone's, as before.
#[tokio::test]
async fn refusals_and_standing_approvals_hold_for_every_waiter() {
    let (app, s) = runs().await;
    let id = ask(&app, run(&s, "h1", Some(W1))).await.approval.unwrap();
    crate::approvals::decide(&app.db, "default", &id, false, None, "admin").await.unwrap().unwrap();
    assert_eq!(ask(&app, run(&s, "h1", Some(W2))).await.decision, "denied", "a new nonce doesn't dodge a refusal");
    store(
        &app.db,
        "default",
        "version: 2\ndefault: allow\nask:\n  - { who: \"*\", can: run, to: \"command:*\", for: 10m }\n",
    )
    .await
    .unwrap();
    let id = ask(&app, run(&s, "h2", Some(W1))).await.approval.unwrap();
    assert!(approve(&app, &id).await);
    assert_eq!(ask(&app, run(&s, "h2", Some(W2))).await.decision, "allowed", "held ten minutes, for anyone's run");
    assert_eq!(ask(&app, run(&s, "h2", Some(W2))).await.decision, "allowed");
}

/// A node from before waiters can't redeem an approval `for: once`: it's told to upgrade, failing closed, rather than
/// left waiting. A nonce that couldn't be random is refused.
#[tokio::test]
async fn a_node_without_a_waiter_is_told_to_upgrade() {
    let (app, s) = runs().await;
    let d = ask(&app, run(&s, "h1", None)).await;
    assert_eq!(d.decision, "denied", "{}", d.reason);
    assert!(d.reason.contains("too old"), "{}", d.reason);
    assert!(crate::approvals::list(&app.db, "default", false).await.unwrap().is_empty(), "nothing filed");
    let short = crate::link::command_call(&app, "default", "laptop", run(&s, "h1", Some("short")));
    assert!(short.await.is_err());
}

/// A tool call through the gate and a `secrets run` (one nonce across its asks, each on a new stream) follow the same
/// rule: the caller that gave up doesn't hand its approval to the next one.
#[tokio::test]
async fn a_tool_call_approved_after_giving_up_asks_again() {
    let (app, _) = example().await;
    store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let call = |stream: &str, waiter: &str| ToolCall {
        stream_id: stream.into(),
        targets: vec!["reveal/ab12".into()],
        args_hash: "h1".into(),
        detail: Some("{\"refs\":[\"op://infra/db/password\"],\"why\":\"apply\"}".into()),
        justification: None,
        audit: None,
        peek: None,
        always_ask: true,
        waiter: Some(waiter.into()),
        withdraw: false,
    };
    let open = || app.streams.create(&app.db, "default", "1password", "laptop", "laptop", "recipes@laptop");
    let ask = |c: ToolCall| crate::link::tool_call(&app, "default", "laptop", c);
    // A `secrets run` asks on one stream, then again on another with the same nonce: the same request.
    let (s1, s2) = (open().await.unwrap(), open().await.unwrap());
    let id = ask(call(&s1, W1)).await.unwrap().approval.unwrap();
    assert_eq!(ask(call(&s2, W1)).await.unwrap().approval.as_deref(), Some(id.as_str()));
    // It gives up and goes quiet; approved after, the next run's ask (a new nonce) is its own request.
    sqlx::query("UPDATE approvals SET waited_at = waited_at - ? WHERE id = ?")
        .bind(crate::approvals::WAITER_QUIET_MS + 1_000)
        .bind(&id)
        .execute(&app.db)
        .await
        .unwrap();
    assert!(crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap().is_none());
    let s3 = open().await.unwrap();
    let d = ask(call(&s3, W2)).await.unwrap();
    assert_eq!(d.decision, "pending", "{}", d.reason);
    assert_ne!(d.approval.as_deref(), Some(id.as_str()));
    // Approved while it waits: it goes through, once.
    assert!(
        crate::approvals::decide(&app.db, "default", d.approval.as_deref().unwrap(), true, None, "admin")
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(ask(call(&s3, W2)).await.unwrap().decision, "allowed");
    assert_eq!(ask(call(&s3, W2)).await.unwrap().decision, "pending");
}
