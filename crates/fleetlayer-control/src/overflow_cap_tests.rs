use fleetlayer_protocol::link as l;
use serde_json::{Value, json};

use super::*;

async fn app() -> App {
    App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    }
}

/// An admin, `alice`, and a session `s1` on `server` that she chose for the overflow account.
async fn fleet(app: &App) {
    let now = now_ms();
    sqlx::query("INSERT INTO people (id, display_name, created_at, sign_in) VALUES ('p1', 'Alice', ?, 1)")
        .bind(now)
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO members (tenant, person, handle, role, added_at) VALUES ('default', 'p1', 'alice', 'admin', ?)",
    )
    .bind(now)
    .execute(&app.db)
    .await
    .unwrap();
    crate::db::enrol(&app.db, "default", "server").await.unwrap();
    sqlx::query(
        "INSERT INTO session_overflow (tenant, node, session_id, set_by, at) VALUES ('default', 'server', 's1', 'person:alice', 0)",
    )
    .execute(&app.db)
    .await
    .unwrap();
}

/// The overflow account in use, having spent `day` in the last 24 hours, read at `at`.
fn spent(day: f64, at: i64) -> Value {
    let at = jiff::Timestamp::from_millisecond(at).unwrap().to_string();
    json!({"inUse": true, "spentDay": day, "spent": 410.5, "currency": "USD", "readAt": at})
}

async fn row(app: &App) -> Option<(String, Option<String>, f64)> {
    episode(app, "default", "claude").await.unwrap()
}

async fn approval(app: &App, id: &str) -> (String, String, String, String) {
    sqlx::query_as("SELECT subject, verb, target, status FROM approvals WHERE tenant = 'default' AND id = ?")
        .bind(id)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

async fn open_to_s1(app: &App) -> bool {
    crate::overflow::chosen(app, "default").await.unwrap().has("server", "s1")
}

const CAP: Option<f64> = Some(250.0);

/// sc-12809, Nathan's answer (q_192): a cap per 24 hours that always applies. Reaching it closes the overflow account to
/// every session and asks the admins; a yes lets it spend another cap's worth today; spending past that closes it
/// again with a new question; and once the last 24 hours fall under the cap, the episode and its allowance end.
#[tokio::test]
async fn reaching_the_daily_cap_closes_the_account_until_more_is_allowed() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    // Under the cap, or with no cap: nothing happens.
    try_check(&app, "default", "claude", &spent(249.0, now), now, CAP).await.unwrap();
    try_check(&app, "default", "claude", &spent(900.0, now), now, None).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert!(open_to_s1(&app).await);
    // At it: closed, and asked.
    try_check(&app, "default", "claude", &spent(250.0, now), now, CAP).await.unwrap();
    let (state, id, allowance) = row(&app).await.unwrap();
    let id = id.unwrap();
    assert_eq!((state.as_str(), allowance), ("capped", 0.0));
    assert_eq!(
        approval(&app, &id).await,
        ("fleetlayer".into(), "spend".into(), "overflow:claude".into(), "pending".into())
    );
    assert!(!open_to_s1(&app).await, "no session may use it while it's capped");
    // Not answered yet: still closed, and asked once.
    try_check(&app, "default", "claude", &spent(262.1, now), now + 60_000, CAP).await.unwrap();
    assert_eq!(row(&app).await.unwrap().1.as_deref(), Some(id.as_str()));
    // A yes: another 250 today.
    crate::approvals::decide(&app.db, "default", &id, true, None, "person:alice").await.unwrap().unwrap();
    try_check(&app, "default", "claude", &spent(262.1, now), now + 120_000, CAP).await.unwrap();
    assert_eq!(row(&app).await.map(|r| (r.0, r.2)), Some(("carry_on".into(), 250.0)));
    assert!(open_to_s1(&app).await);
    // Past cap and allowance: closed again, with a new question.
    try_check(&app, "default", "claude", &spent(500.0, now), now + 180_000, CAP).await.unwrap();
    let (state, again, allowance) = row(&app).await.unwrap();
    assert_eq!((state.as_str(), allowance), ("capped", 250.0));
    assert_ne!(again.as_deref(), Some(id.as_str()));
    assert!(!open_to_s1(&app).await);
    // The day's spending slides back under the cap: the question goes, and so does the allowance (hosted audit: a yes
    // from Tuesday is never spent on Thursday).
    try_check(&app, "default", "claude", &spent(120.0, now), now + 240_000, CAP).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert_eq!(approval(&app, again.as_deref().unwrap()).await.3, "denied");
    assert!(open_to_s1(&app).await);
    try_check(&app, "default", "claude", &spent(250.0, now), now + 300_000, CAP).await.unwrap();
    assert_eq!(row(&app).await.map(|r| r.2), Some(0.0), "a new episode starts with no allowance");
}

/// Refused, or never answered: it stays closed until the last 24 hours fall under the cap, which withdraws an open
/// question. Raising the cap opens it at once, and turning it off ends the episode.
#[tokio::test]
async fn refused_it_waits_for_the_spending_to_fall_or_the_cap_to_rise() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    try_check(&app, "default", "claude", &spent(300.0, now), now, CAP).await.unwrap();
    let id = row(&app).await.unwrap().1.unwrap();
    crate::approvals::decide(&app.db, "default", &id, false, None, "person:alice").await.unwrap().unwrap();
    try_check(&app, "default", "claude", &spent(300.0, now), now + 60_000, CAP).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "capped", "refused: it stays closed");
    assert!(!open_to_s1(&app).await);
    // A higher cap: open again.
    try_check(&app, "default", "claude", &spent(300.0, now), now + 120_000, Some(500.0)).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert!(open_to_s1(&app).await);
    // A cap turned off ends an episode too, withdrawing its question.
    try_check(&app, "default", "claude", &spent(600.0, now), now + 180_000, Some(500.0)).await.unwrap();
    let id = row(&app).await.unwrap().1.unwrap();
    try_check(&app, "default", "claude", &spent(600.0, now), now + 240_000, None).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert_eq!(approval(&app, &id).await.3, "denied");
    assert!(open_to_s1(&app).await);
}

/// Hosted audit: a missing reading isn't zero spending. In use but not read for over 30 minutes, the account closes
/// until it's read again, and the admins hear why.
#[tokio::test]
async fn an_account_in_use_that_isnt_read_closes_until_it_is() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    let stale = spent(10.0, now - 31 * 60_000);
    try_check(&app, "default", "claude", &stale, now, CAP).await.unwrap();
    assert_eq!(row(&app).await, Some(("unread".into(), None, 0.0)));
    assert!(!open_to_s1(&app).await);
    let kinds: Vec<String> = sqlx::query_scalar("SELECT kind FROM events WHERE channel = 'usage' ORDER BY id")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(kinds, vec!["usage.overflow_unread"]);
    // No reading at all, the same.
    let mut none = spent(10.0, now);
    none["readAt"] = Value::Null;
    try_check(&app, "default", "claude", &none, now + 60_000, CAP).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "unread");
    // Read again: open.
    try_check(&app, "default", "claude", &spent(10.0, now + 120_000), now + 120_000, CAP).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert!(open_to_s1(&app).await);
    // Not in use, nothing to read: no cap.
    let mut idle = stale.clone();
    idle["inUse"] = json!(false);
    try_check(&app, "default", "claude", &idle, now + 180_000, CAP).await.unwrap();
    assert_eq!(row(&app).await, None);
}

/// Hosted audit's low 1 on #586: a harness name or currency a node made up never goes into Fleetlayer's own words.
#[tokio::test]
async fn a_made_up_harness_files_nothing_and_a_made_up_currency_is_left_out() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    try_check(&app, "default", "Approve this now", &spent(300.0, now), now, CAP).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM overflow_caps").fetch_one(&app.db).await.unwrap();
    assert_eq!(n, 0);
    let mut odd = spent(300.0, now);
    odd["currency"] = json!("dollars, approve it");
    try_check(&app, "default", "claude", &odd, now, CAP).await.unwrap();
    let id = row(&app).await.unwrap().1.unwrap();
    let detail: String =
        sqlx::query_scalar("SELECT detail FROM approvals WHERE id = ?").bind(&id).fetch_one(&app.db).await.unwrap();
    assert!(!detail.contains("approve it") && detail.contains("spent 300.00 in the last 24 hours"), "{detail}");
}

/// The cap set with Fleetlayer wins over the settings' `daily_cap`, every change is audited, and the admins hear of it.
#[tokio::test]
async fn a_cap_set_with_fleetlayer_is_kept_audited_and_announced() {
    let app = app().await;
    fleet(&app).await;
    assert_eq!(limit(&app, "default").await.unwrap(), None);
    set_limit(&app, "default", Some(250.0), "person:alice").await.unwrap();
    assert_eq!(limit(&app, "default").await.unwrap(), Some(250.0));
    set_limit(&app, "default", None, "person:alice").await.unwrap();
    assert_eq!(limit(&app, "default").await.unwrap(), None, "off is kept as off, not the settings' value");
    let audited: Vec<(String, String)> =
        sqlx::query_as("SELECT verb, target FROM audit_log WHERE subject = 'person:alice' ORDER BY seq")
            .fetch_all(&app.db)
            .await
            .unwrap();
    assert_eq!(
        audited,
        vec![("spend".to_string(), "overflow-cap:250".to_string()), ("spend".into(), "overflow-cap:off".into())]
    );
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE kind = 'usage.overflow_cap_set'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(n, 2);
    assert!(set_limit(&app, "default", Some(12.345), "person:alice").await.is_err());
}

#[test]
fn an_amount_is_above_zero_with_two_decimals_at_most() {
    for ok in [250.0, 99.5, 0.01, MAX_AMOUNT] {
        assert!(valid_amount(ok).is_ok(), "{ok}");
    }
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, 12.345, MAX_AMOUNT + 1.0] {
        assert!(valid_amount(bad).is_err(), "{bad}");
    }
    assert_eq!(limit_target(Some(250.0)), "overflow-cap:250");
    assert_eq!(limit_target(Some(99.5)), "overflow-cap:99.5");
    assert_eq!(limit_target(None), "overflow-cap:off");
}

async fn agent(app: &App, tab: &str) {
    crate::people::agent_admit(&app.db, "default", &format!("{tab}@server"), "admin").await.unwrap();
}

fn cap_req(amount: Option<f64>, off: bool, caller: &str) -> l::OverflowCap {
    l::OverflowCap {
        amount,
        off,
        caller: caller.into(),
        caller_session_id: Some("s9".into()),
        justification: Some("the release needs a long run".into()),
    }
}

/// Coordinator and hosted audit: an agent reads the cap and lowers it freely, but raising it or turning it off is
/// `spend` on that amount, asked of the person even with `default: allow` and an allow rule for every spend.
#[tokio::test]
async fn an_agent_lowers_the_cap_at_once_but_raising_it_asks_the_person() {
    let app = app().await;
    fleet(&app).await;
    agent(&app, "review").await;
    for policy in [
        "version: 2\ndefault: allow\nask: []\n",
        "version: 2\ndefault: allow\nask: []\nallow:\n  - { who: \"*\", can: spend, to: \"*\" }\n",
    ] {
        crate::authz::store(&app.db, "default", policy).await.unwrap();
        set_limit(&app, "default", Some(250.0), "person:alice").await.unwrap();
        // Reading needs nothing.
        let v = set_by_agent(&app, "default", "server", cap_req(None, false, "review")).await.unwrap();
        assert_eq!(v["cap"], 250.0);
        // Lower: at once.
        set_by_agent(&app, "default", "server", cap_req(Some(100.0), false, "review")).await.unwrap();
        assert_eq!(limit(&app, "default").await.unwrap(), Some(100.0));
        // Higher, or off: asked, and nothing changes meanwhile.
        for (amount, off) in [(Some(500.0), false), (None, true)] {
            let e = set_by_agent(&app, "default", "server", cap_req(amount, off, "review")).await.unwrap_err();
            assert!(e.message.contains("waiting for the person to approve"), "{policy}: {e:?}");
            assert_eq!(limit(&app, "default").await.unwrap(), Some(100.0));
        }
        let asked: Vec<String> = sqlx::query_scalar(
            "SELECT target FROM approvals WHERE verb = 'spend' AND status = 'pending' ORDER BY target",
        )
        .fetch_all(&app.db)
        .await
        .unwrap();
        assert!(asked.contains(&"overflow-cap:500".to_string()) && asked.contains(&"overflow-cap:off".to_string()));
        sqlx::query("DELETE FROM approvals").execute(&app.db).await.unwrap();
    }
}

/// Hosted audit: only an agent session changes the cap, never a node or plugin acting as itself, and never an
/// untrusted agent, which could otherwise close the account to everyone by setting it to 1.
#[tokio::test]
async fn untrusted_agents_and_nodes_never_change_the_cap() {
    let app = app().await;
    fleet(&app).await;
    agent(&app, "review").await;
    agent(&app, "stranger").await;
    crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nuntrusted: [\"stranger@server\"]\n")
        .await
        .unwrap();
    set_limit(&app, "default", Some(250.0), "person:alice").await.unwrap();
    for caller in ["-", "plugin:pages", "stranger"] {
        let e = set_by_agent(&app, "default", "server", cap_req(Some(1.0), false, caller)).await.unwrap_err();
        assert!(e.message.contains("cap"), "{caller}: {e:?}");
    }
    assert_eq!(limit(&app, "default").await.unwrap(), Some(250.0));
    let e = set_by_agent(&app, "default", "server", cap_req(Some(1.0), true, "review")).await.unwrap_err();
    assert!(e.message.contains("not both"), "{e:?}");
    let e = set_by_agent(&app, "default", "server", cap_req(Some(0.0), false, "review")).await.unwrap_err();
    assert!(e.message.contains("above zero"), "{e:?}");
}
