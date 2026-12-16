//! Outside agents through the control plane's routes (sc-12800, sc-12802): what they send, and the answers sessions
//! give them.

use fleetlayer_protocol::ext::From;
use fleetlayer_protocol::link::SendRequest;

use super::start::{deliveries, fleet};
use super::*;

const KIWI_TO_REVIEW: &str =
    "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: kiwi@muse, can: message, to: review@home }\n";

async fn kiwi(app: &App) -> crate::outside_agents::OutsideAgent {
    crate::people::person_add(&app.db, "default", "masha", Some("Masha"), "admin").await.unwrap();
    let (kiwi, _) = crate::outside_agents::add(
        &app.db,
        "default",
        "Kiwi@muse",
        "person:masha",
        Some("Kiwi, Masha's Muse agent"),
        "admin",
    )
    .await
    .unwrap();
    kiwi
}

/// A session's message to `to`, sent from `node`, answering `reply_to`.
fn answer(tab: &str, to: &str, reply_to: Option<&str>, text: &str) -> SendRequest {
    SendRequest {
        to: to.into(),
        delivery_id: format!("d-{}", rand::random::<u32>()),
        deadline_ms: None,
        from: From { label: format!("{tab} (home)"), name: Some(tab.into()), ..Default::default() },
        text: text.into(),
        justification: None,
        untrusted: false,
        subkind: None,
        queue: false,
        repeat_key: None,
        address: None,
        reply_to: reply_to.map(String::from),
    }
}

async fn count(app: &App, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string())).fetch_one(&app.db).await.unwrap()
}

/// An outside agent's message (sc-12800) is decided like its person's agents' (sc-8177): refused where the policy
/// allows nothing, and arriving as outside data, under the title and address from its record, where a rule allows it.
#[tokio::test]
async fn an_outside_agents_message_needs_a_rule_and_arrives_as_outside_data() {
    let (app, home) = fleet().await;
    crate::people::person_add(&app.db, "default", "masha", Some("Masha"), "admin").await.unwrap();
    let (kiwi, _) = crate::outside_agents::add(
        &app.db,
        "default",
        "Kiwi@muse",
        "person:masha",
        Some("Kiwi, Masha's Muse agent"),
        "admin",
    )
    .await
    .unwrap();
    crate::authz::store(&app.db, "default", "version: 2\ndefault: deny\nask: []\n").await.unwrap();
    let e = crate::outside_agents::send(&app, &kiwi, "review@home", "hi".into(), None).await.unwrap_err();
    assert!(e.message.to_lowercase().contains("kiwi@muse"), "{}", e.message);
    assert!(deliveries(&home).await.is_empty(), "no rule allows it");

    crate::authz::store(
        &app.db,
        "default",
        "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: kiwi@muse, can: message, to: review@home }\n",
    )
    .await
    .unwrap();
    let too_long = "x".repeat(crate::outside_agents::OUTSIDE_AGENT_MAX_TEXT + 1);
    assert!(crate::outside_agents::send(&app, &kiwi, "review@home", too_long, None).await.is_err());
    let id =
        crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "Masha bought a watch strap", None).await.unwrap();
    assert!(id.starts_with("m_") && id.len() == 18, "{id}");
    let got = deliveries(&home).await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["deliveryId"], id.as_str(), "the agent's message ID is the delivery's");
    let audited: Vec<String> = sqlx::query_scalar(
        "SELECT reason FROM audit_log WHERE verb = 'outside_agent.message' AND decision = 'allowed'",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    assert!(audited.iter().any(|r| r.contains(&id) && r.contains("203.0.113.7")), "{audited:?}");
    let d = &got[0];
    assert_eq!(d["outsideData"], true, "{d}");
    assert_eq!(d["from"]["label"], format!("Kiwi, Masha's Muse agent (message {id})"), "{d}");
    assert_eq!(d["from"]["name"], "Kiwi@muse", "{d}");
    assert!(
        crate::outside_agents::send(&app, &kiwi, "planning@laptop", "hi".into(), None).await.is_err(),
        "only its target"
    );
    // Everything else the plane asks (outside-data marking, proposals, pages) counts it as untrusted, whatever
    // the policy's `untrusted:` list says (hosted audit, #584).
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\nuntrusted: []\n").await.unwrap();
    assert!(crate::authz::untrusted(&app, "default", "kiwi@muse").await);
    assert!(crate::authz::untrusted(&app, "default", "KIWI@Muse").await);
    assert!(!crate::authz::untrusted(&app, "default", "review@home").await);
}

/// A session answers an outside agent by the ID of a message it sent that session (sc-12802): never without one, never
/// another session's, at most five answers a message. The answers wait in the agent's inbox, under the sender's
/// address and the plane's label for it, and each is audited with what it answers.
#[tokio::test]
async fn a_session_answers_an_outside_agent_by_its_message_id() {
    let (app, home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    let id =
        crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "Has the strap shipped?", None).await.unwrap();
    assert_eq!(deliveries(&home).await.len(), 1);

    let e = send(&app, "default", "home", answer("review", "kiwi@muse", None, "yes")).await.unwrap_err();
    assert!(e.message.to_lowercase().contains("kiwi@muse"), "writing first takes a rule: {}", e.message);
    let e = send(&app, "default", "home", answer("review", "kiwi@muse", Some("m_nope"), "yes")).await.unwrap_err();
    assert!(e.message.contains("isn't a message"), "{}", e.message);
    let e = send(&app, "default", "laptop", answer("planning", "kiwi@muse", Some(&id), "yes")).await.unwrap_err();
    assert!(e.message.contains("isn't a message"), "only the session it went to: {}", e.message);

    for n in 0..crate::outside_inbox::REPLIES_PER_MESSAGE {
        send(&app, "default", "home", answer("review", "Kiwi@Muse", Some(&id), &format!("answer {n}"))).await.unwrap();
    }
    let e = send(&app, "default", "home", answer("review", "kiwi@muse", Some(&id), "one more")).await.unwrap_err();
    assert!(e.message.contains("isn't a message"), "five answers a message: {}", e.message);
    assert_eq!(deliveries(&home).await.len(), 1, "an answer never goes to a node");

    let inbox = crate::outside_inbox::read(&app.db, &kiwi.id, 0).await.unwrap();
    assert_eq!(inbox.len(), 5);
    assert_eq!(inbox[0]["from"], "review@home");
    assert_eq!(inbox[0]["fromTitle"], "review (home)");
    assert_eq!(inbox[0]["inReplyTo"], id.as_str());
    assert_eq!(inbox[0]["text"], "answer 0");
    let after = inbox[2]["id"].as_i64().unwrap();
    assert_eq!(crate::outside_inbox::read(&app.db, &kiwi.id, after).await.unwrap().len(), 2);
    let audited = count(&app, "SELECT COUNT(*) FROM audit_log WHERE verb = 'outside_agent.reply'").await;
    assert!(audited >= 1, "answers are audited");
    let reason: String = sqlx::query_scalar("SELECT reason FROM audit_log WHERE verb = 'outside_agent.reply' LIMIT 1")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(reason.contains(&id), "{reason}");

    // The reply window between sessions never reaches an outside agent: a session it wrote to isn't "replying".
    assert!(!crate::acl::replying(&app.db, "default", "review@home", "kiwi@muse").await.unwrap());
    // A message that isn't to an outside agent takes no --reply-to.
    let e = send(&app, "default", "home", answer("review", "planning@laptop", Some(&id), "x")).await.unwrap_err();
    assert!(e.message.contains("--reply-to"), "{}", e.message);
}

/// Forbids still decide an answer: a deny naming the outside agent refuses one with a good `--reply-to` (hosted audit).
#[tokio::test]
async fn a_deny_naming_the_outside_agent_refuses_an_answer() {
    let (app, _home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    let id = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "hi", None).await.unwrap();
    let deny = format!("{KIWI_TO_REVIEW}deny:\n  - {{ who: review@home, can: message, to: kiwi@muse }}\n");
    crate::authz::store(&app.db, "default", &deny).await.unwrap();
    assert!(send(&app, "default", "home", answer("review", "kiwi@muse", Some(&id), "yes")).await.is_err());
    assert!(crate::outside_inbox::read(&app.db, &kiwi.id, 0).await.unwrap().is_empty());
    // A rule naming the agent allows writing to it first, with no message to answer.
    let open = format!("{KIWI_TO_REVIEW}  - {{ who: review@home, can: message, to: kiwi@muse }}\n");
    crate::authz::store(&app.db, "default", &open).await.unwrap();
    send(&app, "default", "home", answer("review", "kiwi@muse", None, "news")).await.unwrap();
    assert_eq!(crate::outside_inbox::read(&app.db, &kiwi.id, 0).await.unwrap().len(), 1);
}

/// The agent's own message ID: a retry of a delivered message answers its ID and delivers nothing, a retry of a refused
/// one is decided again, and the same ID with another text is refused.
#[tokio::test]
async fn an_outside_agents_own_id_never_delivers_twice() {
    let (app, home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", "version: 2\ndefault: deny\nask: []\n").await.unwrap();
    let send_o1 = |text: &'static str| {
        let (app, kiwi) = (app.clone(), kiwi.clone());
        async move { crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", text, Some("o1")).await }
    };
    assert!(send_o1("hi").await.is_err(), "no rule yet");
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    let id = send_o1("hi").await.unwrap();
    assert_eq!(send_o1("hi").await.unwrap(), id, "the same message: its ID again");
    assert_eq!(deliveries(&home).await.len(), 1, "delivered once");
    let e = send_o1("bye").await.unwrap_err();
    assert!(e.contains("another message"), "{e}");
    // A rule taken away: the replay still answers the first ID (it tells the agent nothing new), nothing more is sent.
    crate::authz::store(&app.db, "default", "version: 2\ndefault: deny\nask: []\n").await.unwrap();
    assert_eq!(send_o1("hi").await.unwrap(), id);
    assert_eq!(deliveries(&home).await.len(), 1);
    assert!(crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "x", Some("bad id")).await.is_err());
}

/// The inbox belongs to the agent, by its ID: removing it deletes its messages and answers, and an agent added again
/// at the same address starts empty. The prune deletes what's older than 14 days.
#[tokio::test]
async fn a_removed_agent_takes_its_inbox_and_old_answers_go() {
    let (app, _home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    let id = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "hi", None).await.unwrap();
    send(&app, "default", "home", answer("review", "kiwi@muse", Some(&id), "yes")).await.unwrap();
    assert!(crate::outside_agents::remove(&app.db, "default", "kiwi@muse", "admin").await.unwrap());
    assert_eq!(count(&app, "SELECT COUNT(*) FROM outside_inbox").await, 0);
    assert_eq!(count(&app, "SELECT COUNT(*) FROM outside_sent").await, 0);
    // Rules naming it go first (sc-12800): a label the policy names can't be taken again.
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
    let (again, _) =
        crate::outside_agents::add(&app.db, "default", "kiwi@muse", "person:masha", None, "admin").await.unwrap();
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    assert_ne!(again.id, kiwi.id);
    assert!(crate::outside_inbox::read(&app.db, &again.id, 0).await.unwrap().is_empty());
    let e = send(&app, "default", "home", answer("review", "kiwi@muse", Some(&id), "yes")).await.unwrap_err();
    assert!(e.message.contains("isn't a message"), "the old agent's message: {}", e.message);

    let id = crate::door::send(&app, &again, "203.0.113.7", "review@home", "hi", None).await.unwrap();
    send(&app, "default", "home", answer("review", "kiwi@muse", Some(&id), "yes")).await.unwrap();
    assert_eq!(crate::outside_inbox::prune(&app.db).await.unwrap(), 0, "nothing old yet");
    let old = crate::db::now_ms() - 15 * 24 * 3600 * 1000;
    sqlx::query("UPDATE outside_inbox SET at = ?").bind(old).execute(&app.db).await.unwrap();
    sqlx::query("UPDATE outside_sent SET at = ?").bind(old).execute(&app.db).await.unwrap();
    assert_eq!(crate::outside_inbox::prune(&app.db).await.unwrap(), 2);
    assert_eq!(count(&app, "SELECT COUNT(*) FROM outside_inbox").await, 0);
}

/// Outside agents belong to a tenant: another tenant's machine may have the same name as one's label (hosted audit).
/// A message to `kiwi@muse` from a tenant whose machine is called muse reaches that machine's session, the other
/// tenant's outside agent gets nothing, and the reply window there works as for any session.
#[tokio::test]
async fn another_tenants_machine_named_like_a_label_keeps_its_messages() {
    let (app, _home) = fleet().await;
    crate::db::enrol(&app.db, "default", "muse").await.unwrap();
    crate::people::agent_admit(&app.db, "default", "*@muse", "admin").await.unwrap();
    let muse = super::start::link(&app, "muse").await;
    let other = crate::people::tenant_add(&app.db, "other", "Other", "admin").await.unwrap().id;
    crate::people::person_add(&app.db, &other, "mira", Some("Mira"), "admin").await.unwrap();
    let (theirs, _) =
        crate::outside_agents::add(&app.db, &other, "kiwi@muse", "person:mira", None, "admin").await.unwrap();
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();

    send(&app, "default", "home", answer("review", "kiwi@muse", None, "for the session")).await.unwrap();
    assert_eq!(deliveries(&muse).await.len(), 1, "the session on the machine muse");
    assert!(crate::outside_inbox::read(&app.db, &theirs.id, 0).await.unwrap().is_empty());
    crate::acl::log_message(&app.db, "default", "kiwi@muse", "review@home").await.unwrap();
    assert!(crate::acl::replying(&app.db, "default", "review@home", "kiwi@muse").await.unwrap());

    // The other tenant's rules and the outside agents' own cap never bind this tenant's session (hosted audit).
    crate::authz::store(
        &app.db,
        &other,
        "version: 2\ndefault: allow\nask: []\nlimits:\n  - { who: kiwi@muse, messages_per_hour: 1 }\n",
    )
    .await
    .unwrap();
    assert!(!crate::authz::untrusted(&app, "default", "kiwi@muse").await);
    assert!(crate::authz::untrusted(&app, &other, "kiwi@muse").await);
    for n in 0..crate::authz::OUTSIDE_AGENT_PER_HOUR + 2 {
        assert!(crate::authz::within_limits(&app, "default", "kiwi@muse", "review@home").await.is_ok(), "message {n}");
    }
}

/// Rules for single sessions decide an answer: a session whose `only` list leaves the outside agent out can't answer
/// it, with a good `--reply-to` (hosted audit).
#[tokio::test]
async fn a_session_whose_only_list_leaves_the_agent_out_cant_answer() {
    let (app, _home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    let id = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "hi", None).await.unwrap();
    let only = format!("{KIWI_TO_REVIEW}only:\n  - {{ who: review@home, can: message, to: [planning@laptop] }}\n");
    crate::authz::store(&app.db, "default", &only).await.unwrap();
    assert!(send(&app, "default", "home", answer("review", "kiwi@muse", Some(&id), "yes")).await.is_err());
    assert!(crate::outside_inbox::read(&app.db, &kiwi.id, 0).await.unwrap().is_empty());
}

/// A send under the agent's own ID that never finished (its request dropped) blocks a retry only for a couple of
/// minutes: after that the retry is decided and delivered again (hosted audit).
#[tokio::test]
async fn a_send_that_never_finished_can_be_retried() {
    let (app, home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    let id = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "hi", Some("s1")).await.unwrap();
    sqlx::query("UPDATE outside_sent SET state = 'sending', at = ?")
        .bind(crate::db::now_ms())
        .execute(&app.db)
        .await
        .unwrap();
    let e = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "hi", Some("s1")).await.unwrap_err();
    assert!(e.contains("being sent"), "{e}");
    let old = crate::db::now_ms() - crate::outside_inbox::STUCK_MS - 1000;
    sqlx::query("UPDATE outside_sent SET at = ?").bind(old).execute(&app.db).await.unwrap();
    assert_eq!(crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "hi", Some("s1")).await.unwrap(), id);
    assert_eq!(deliveries(&home).await.len(), 2, "decided and handed over again, under the same delivery ID");
}

/// A message to a session that isn't running waits for it (sc-12802), and is delivered once the session runs. Decided
/// again then: a rule taken away while it waits stops it, and the agent's inbox says so. A replay of a waiting message
/// under its own ID delivers nothing more.
#[tokio::test]
async fn a_message_waits_for_its_session_and_is_decided_again() {
    use std::sync::atomic::Ordering::SeqCst;
    let (app, home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    crate::db::upsert_session(
        &app.db,
        "default",
        "home",
        &serde_json::json!({"sessionId": "s-review", "meta": {"tab": "review"}}),
    )
    .await
    .unwrap();
    home.asleep.store(true, SeqCst);
    let id = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "strap?", Some("w1")).await.unwrap();
    assert!(crate::outside_waiting::is_waiting(&app.db, &id).await);
    assert_eq!(crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "strap?", Some("w1")).await.unwrap(), id);
    crate::outside_waiting::round(&app).await.unwrap();
    assert!(crate::outside_waiting::is_waiting(&app.db, &id).await, "still asleep");

    home.asleep.store(false, SeqCst);
    let before = deliveries(&home).await.len();
    crate::outside_waiting::round(&app).await.unwrap();
    assert!(!crate::outside_waiting::is_waiting(&app.db, &id).await);
    assert_eq!(deliveries(&home).await.len(), before + 1, "delivered once it runs");
    send(&app, "default", "home", answer("review", "kiwi@muse", Some(&id), "shipped")).await.unwrap();
    assert_eq!(count(&app, "SELECT COUNT(*) FROM outside_waiting").await, 0);

    // A rule taken away while a message waits: never delivered, and the agent hears why.
    home.asleep.store(true, SeqCst);
    let id2 = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "and the band?", None).await.unwrap();
    assert!(crate::outside_waiting::is_waiting(&app.db, &id2).await);
    crate::authz::store(&app.db, "default", "version: 2\ndefault: deny\nask: []\n").await.unwrap();
    home.asleep.store(false, SeqCst);
    let before = deliveries(&home).await.len();
    crate::outside_waiting::round(&app).await.unwrap();
    assert_eq!(deliveries(&home).await.len(), before, "the policy said no this time");
    let inbox = crate::outside_inbox::read(&app.db, &kiwi.id, 0).await.unwrap();
    let last = inbox.last().unwrap();
    assert_eq!(last["from"], "fleetlayer");
    assert_eq!(last["inReplyTo"], id2.as_str());
    assert!(last["text"].as_str().unwrap().contains("any more"), "{last}");
}

/// Waiting is bounded: five messages for one session, twenty for one agent; past that the agent is told to try later.
/// A message waiting longer than a day expires, with a line in the inbox.
#[tokio::test]
async fn waiting_is_bounded_and_expires() {
    use std::sync::atomic::Ordering::SeqCst;
    let (app, home) = fleet().await;
    let kiwi = kiwi(&app).await;
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    home.asleep.store(true, SeqCst);
    for n in 0..crate::outside_waiting::PER_TARGET {
        crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", &format!("m{n}"), None).await.unwrap();
    }
    let e = crate::door::send(&app, &kiwi, "203.0.113.7", "review@home", "one more", None).await.unwrap_err();
    assert!(e.contains("try later"), "{e}");
    assert_eq!(count(&app, "SELECT COUNT(*) FROM outside_waiting").await, crate::outside_waiting::PER_TARGET);

    sqlx::query("UPDATE outside_waiting SET until = 0").execute(&app.db).await.unwrap();
    crate::outside_waiting::round(&app).await.unwrap();
    assert_eq!(count(&app, "SELECT COUNT(*) FROM outside_waiting").await, 0);
    assert_eq!(count(&app, "SELECT COUNT(*) FROM outside_sent WHERE state = 'expired'").await, 5);
    let inbox = crate::outside_inbox::read(&app.db, &kiwi.id, 0).await.unwrap();
    assert_eq!(inbox.len(), 5);
    assert!(inbox[0]["text"].as_str().unwrap().contains("within a day"), "{}", inbox[0]);
}

/// An outside agent starts one of its person's sessions through the door (sc-8177): as itself, through the policy's
/// `start`, idle, with its words sent after as one of its messages, which the session answers into its inbox. It
/// isn't the session's parent. Where the policy doesn't let it start there, the refusal reads the same whether the
/// machine exists or not, and the audit has it.
#[tokio::test]
async fn an_outside_agent_starts_a_session_and_its_words_follow_as_a_message() {
    let (app, home) = fleet().await;
    let kiwi = kiwi(&app).await;
    let ask = |node: &str| crate::outside_start::Ask {
        node: Some(node.into()),
        tab: Some("errand".into()),
        cwd: Some("~/work/errand".into()),
        harness: None,
    };
    crate::authz::store(&app.db, "default", KIWI_TO_REVIEW).await.unwrap();
    for node in ["home", "nowhere"] {
        let e = crate::door::start(&app, &kiwi, "203.0.113.7", ask(node), "find the film").await.unwrap_err();
        assert_eq!(e, format!("You can't start agents on {node}. Ask the person who set you up to allow it."));
    }
    assert_eq!(count(&app, "SELECT COUNT(*) FROM audit_log WHERE verb = 'outside_agent.start'").await, 2);
    assert!(home.served.lock().await.is_empty(), "nothing reached the node");

    crate::authz::store(
        &app.db,
        "default",
        "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: kiwi@muse, can: [start, message], to: \"*@home\" }\n",
    )
    .await
    .unwrap();
    let (address, id) = crate::door::start(&app, &kiwi, "203.0.113.7", ask("home"), "find the film").await.unwrap();
    assert_eq!(address, "errand@home");
    let served = home.served.lock().await.clone();
    let start = served.iter().find(|p| p["tab"] == "errand").expect("the node was asked to start it");
    assert!(start["prompt"].is_null(), "it starts idle: {start}");
    assert_eq!(start["caller"], "Kiwi@muse", "as the agent: {start}");
    assert_eq!(start["cwd"], "~/work/errand");
    let sent = deliveries(&home).await.iter().any(|d| d["deliveryId"] == id.as_str());
    assert!(sent || crate::outside_waiting::is_waiting(&app.db, &id).await, "its words go as its message");
    assert_eq!(count(&app, "SELECT COUNT(*) FROM session_parents").await, 0, "it isn't the parent");
    send(&app, "default", "home", answer("errand", "kiwi@muse", Some(&id), "on it")).await.unwrap();
    let inbox = crate::outside_inbox::read(&app.db, &kiwi.id, 0).await.unwrap();
    assert_eq!(inbox.last().unwrap()["text"], "on it");
}

/// A read of the inbox may wait for an answer (sc-8177): woken by one landing, and back empty once its wait is up.
#[tokio::test]
async fn an_inbox_read_waits_for_an_answer() {
    let (app, _home) = fleet().await;
    let kiwi = kiwi(&app).await;
    let started = std::time::Instant::now();
    let none = crate::outside_inbox::read_waiting(&app.db, &kiwi.id, 0, std::time::Duration::from_millis(300)).await;
    assert!(none.unwrap().is_empty());
    assert!(started.elapsed() >= std::time::Duration::from_millis(300));

    let (db, agent) = (app.db.clone(), kiwi.clone());
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        crate::outside_inbox::note(&db, &agent, "m_x", "it arrived").await.unwrap();
    });
    let started = std::time::Instant::now();
    let got = crate::outside_inbox::read_waiting(&app.db, &kiwi.id, 0, std::time::Duration::from_secs(20)).await;
    assert_eq!(got.unwrap()[0]["text"], "it arrived");
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "woken, not timed out");
}
