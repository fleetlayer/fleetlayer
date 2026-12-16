use super::*;

const LIMIT_ID: &str = "screen-limit-1";

fn session(id: &str, tab: &str, at: &str, prompt_id: &str) -> Value {
    json!({"sessionId": id, "meta": {"tab": tab, "status": "blocked",
        "prompt": {"id": prompt_id, "kind": "question", "source": "screen", "at": at}}})
}

#[test]
fn only_live_sessions_on_the_usage_limit_menu_wait_and_each_says_if_it_was_chosen() {
    assert!(LIMIT_ID.starts_with(fleetlayer_protocol::ext::USAGE_LIMIT_PROMPT));
    let mut ended = session("e", "old", "2026-12-16T00:00:00Z", LIMIT_ID);
    ended["ended"] = json!("2026-12-16T01:00:00Z");
    let mut codex = session("c", "cx", "2026-12-16T00:05:00Z", LIMIT_ID);
    codex["meta"]["harness"] = json!("codex");
    // A harness name a node made up is no list's: it never reaches a screen or a push.
    let mut odd = session("o", "odd", "2026-12-16T00:06:00Z", LIMIT_ID);
    odd["meta"]["harness"] = json!("<b>x");
    let sessions = vec![
        ("workers".to_string(), session("b", "docs", "2026-12-16T00:10:00Z", LIMIT_ID)),
        ("workers".to_string(), session("a", "api", "2026-12-16T00:01:00Z", LIMIT_ID)),
        // A question of its own is the person's to answer, not this.
        ("laptop".to_string(), session("q", "web", "2026-12-16T00:02:00Z", "p1")),
        ("laptop".to_string(), ended),
        ("laptop".to_string(), codex),
        ("laptop".to_string(), odd),
    ];
    let chosen = crate::overflow::Chosen::for_test(&[("workers", "b")]);
    let w = waiting(&sessions, &chosen);
    let claude: Vec<(&str, bool)> =
        w["claude"].iter().map(|s| (s["tab"].as_str().unwrap(), s["chosen"] == json!(true))).collect();
    assert_eq!(claude, [("api", false), ("docs", true)], "oldest first");
    assert_eq!(w["codex"].len(), 1);
    assert_eq!(w.len(), 2);
}

#[test]
fn only_an_account_whose_extra_usage_can_pay_is_offered() {
    let pool = |ready: bool| json!({"overflow": {"email": "spare@example.com", "ready": ready}});
    assert!(payer(&pool(true), false).is_some());
    assert!(payer(&pool(false), false).is_none(), "extra usage off or at its monthly limit");
    assert!(payer(&pool(true), true).is_none(), "over the daily cap");
    assert!(payer(&json!({}), false).is_none(), "no overflow account");
}

#[test]
fn the_headline_is_the_status_lines_words() {
    let now = 1_796_126_400_000; // 2026-12-01T12:00:00Z
    let h = 3_600_000;
    assert_eq!(
        headline("claude", 17, Some(now + 9 * h), now),
        "Claude usage is back at 21:00 UTC, in 9 hours. 17 sessions are waiting for it."
    );
    assert_eq!(
        headline("claude", 1, Some(now + 40 * 60_000), now).split(". ").nth(1),
        Some("1 session is waiting for it.")
    );
    assert_eq!(headline("codex", 2, None, now), "2 sessions are waiting for Codex usage.");
}

#[test]
fn an_item_carries_what_the_screens_show() {
    let now = 1_796_126_400_000;
    let pool = json!({"roomAt": "2026-12-01T21:00:00Z",
        "overflow": {"email": "spare@example.com", "ready": true, "currency": "USD", "spent": 576.4, "limit": 1000.0,
            "avgPerHour": 4.2}});
    let list = vec![json!({"node": "workers", "sessionId": "a", "tab": "api", "chosen": false, "at": now - 60_000})];
    let i = item("claude", list, &pool, &pool["overflow"], now);
    assert_eq!(i["id"], "limits:claude");
    assert_eq!(i["kind"], "limits");
    assert_eq!(i["askedAt"], now - 60_000);
    assert!(i["done"].is_null(), "nothing to tick done: the sessions are ticked");
    let l = &i["limits"];
    assert_eq!(
        (l["account"].as_str(), l["left"].as_f64(), l["perHour"].as_f64()),
        (Some("spare@example.com"), Some(423.6), Some(4.2))
    );
    assert_eq!(l["sessions"], json!([{"node": "workers", "sessionId": "a", "tab": "api", "chosen": false}]));
}

/// Nobody but an admin sees it, and a fleet whose every session may use the overflow account has nothing to choose.
#[tokio::test]
async fn a_member_gets_no_item() {
    let app = crate::notifications::tests::app().await;
    let s = session("a", "api", "2026-12-16T00:01:00Z", LIMIT_ID);
    crate::db::upsert_session(&app.db, DEFAULT_TENANT, "workers", &s).await.unwrap();
    assert!(items(&app, DEFAULT_TENANT, "sam").await.is_empty());
}
