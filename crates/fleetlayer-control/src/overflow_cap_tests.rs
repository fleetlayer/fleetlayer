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

/// The presence authority's node: the only one whose presence readings count.
fn hub() -> Vec<String> {
    vec!["hub".into()]
}

/// Alice's presence, as the presence authority reports it.
async fn presence(app: &App, state: &str, now: i64) {
    presence_from(app, "hub", state, now).await;
}

/// A presence reading for Alice from `node`.
async fn presence_from(app: &App, node: &str, state: &str, now: i64) {
    sqlx::query(
        "INSERT INTO readings (tenant, kind, key, node, at, data) VALUES ('default', 'presence', 'alice', ?, ?, ?)
         ON CONFLICT (tenant, kind, key, node) DO UPDATE SET at = excluded.at, data = excluded.data",
    )
    .bind(node)
    .bind(now)
    .bind(json!({"person": "alice", "state": state}).to_string())
    .execute(&app.db)
    .await
    .unwrap();
}

/// The overflow account in use, spending `per_hour` (the last half hour's rate).
fn spending(per_hour: f64) -> Value {
    json!({"inUse": true, "recentPerHour": per_hour, "perHour": null, "spent": 41.5, "currency": "USD"})
}

async fn row(app: &App) -> Option<(String, String)> {
    sqlx::query_as("SELECT state, approval FROM overflow_caps WHERE tenant = 'default' AND harness = 'claude'")
        .fetch_optional(&app.db)
        .await
        .unwrap()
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

/// sc-12809: past the cap while nobody's at their desk, the overflow account closes to every session and the admins
/// are asked; "carry on" opens it until they're back, with no second cap meanwhile; back at the desk, it lets go.
#[tokio::test]
async fn past_its_cap_while_away_the_overflow_account_closes_until_the_person_says_carry_on() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    presence(&app, "asleep", now).await;
    // Under the cap, or with no cap: nothing happens.
    try_check(&app, "default", "claude", &spending(9.0), now, Some(10.0), &hub()).await.unwrap();
    try_check(&app, "default", "claude", &spending(90.0), now, None, &hub()).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert!(open_to_s1(&app).await);
    // Over it: closed, and asked.
    try_check(&app, "default", "claude", &spending(25.0), now, Some(10.0), &hub()).await.unwrap();
    let (state, id) = row(&app).await.unwrap();
    assert_eq!(state, "capped");
    assert_eq!(
        approval(&app, &id).await,
        ("fleetlayer".into(), "spend".into(), "overflow:claude".into(), "pending".into())
    );
    assert!(!open_to_s1(&app).await, "no session may use it while it's capped");
    assert!(capped(&app, "default").await.unwrap());
    // Not answered yet: still closed, and asked once.
    try_check(&app, "default", "claude", &spending(25.0), now + 60_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await, Some(("capped".into(), id.clone())));
    // Carry on: open again, and no new cap while they're away.
    crate::approvals::decide(&app.db, "default", &id, true, None, "person:alice").await.unwrap().unwrap();
    try_check(&app, "default", "claude", &spending(25.0), now + 120_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await, Some(("carry_on".into(), id.clone())));
    assert!(open_to_s1(&app).await);
    try_check(&app, "default", "claude", &spending(80.0), now + 180_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "carry_on");
    // Back at the desk: the episode ends.
    presence(&app, "present", now + 240_000).await;
    try_check(&app, "default", "claude", &spending(80.0), now + 240_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert!(open_to_s1(&app).await);
}

/// Refused, or never answered: it stays closed until someone's back at their desk, which withdraws the question and
/// opens it again. A cap while somebody's at their desk never starts.
#[tokio::test]
async fn back_at_the_desk_the_cap_lets_go_and_never_starts_there() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    // No presence reading at all counts as away: the cap applies.
    try_check(&app, "default", "claude", &spending(25.0), now, Some(10.0), &hub()).await.unwrap();
    let (_, id) = row(&app).await.unwrap();
    crate::approvals::decide(&app.db, "default", &id, false, None, "person:alice").await.unwrap().unwrap();
    try_check(&app, "default", "claude", &spending(25.0), now + 60_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "capped", "refused: it stays closed");
    assert!(!open_to_s1(&app).await);
    presence(&app, "present", now + 120_000).await;
    try_check(&app, "default", "claude", &spending(25.0), now + 120_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await, None);
    assert!(open_to_s1(&app).await);
    // At the desk, spending past the cap is theirs to see: no cap.
    try_check(&app, "default", "claude", &spending(99.0), now + 180_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await, None);
}

/// A question still pending when someone's back is withdrawn, so it doesn't sit on their Needs you list.
#[tokio::test]
async fn a_pending_question_is_withdrawn_when_someones_back() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    presence(&app, "away", now).await;
    try_check(&app, "default", "claude", &spending(25.0), now, Some(10.0), &hub()).await.unwrap();
    let (_, id) = row(&app).await.unwrap();
    presence(&app, "present", now + 60_000).await;
    try_check(&app, "default", "claude", &spending(25.0), now + 60_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(approval(&app, &id).await.3, "denied");
}

/// Not in use (a subscription account has room), or no spending figures yet: no cap.
#[tokio::test]
async fn no_cap_without_spending() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    let idle = json!({"inUse": false, "recentPerHour": 50.0});
    try_check(&app, "default", "claude", &idle, now, Some(10.0), &hub()).await.unwrap();
    try_check(&app, "default", "claude", &json!({"inUse": true}), now, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await, None);
}

/// Hosted audit's medium: any node can publish a presence reading, so an agent's node saying its person is at their
/// desk never lifts the cap. Only the nodes named in `presence_from` count, and a stale reading counts for nothing.
#[tokio::test]
async fn presence_from_an_agents_node_never_lifts_the_cap() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    try_check(&app, "default", "claude", &spending(25.0), now, Some(10.0), &hub()).await.unwrap();
    let (_, id) = row(&app).await.unwrap();
    presence_from(&app, "server", "present", now + 60_000).await;
    try_check(&app, "default", "claude", &spending(25.0), now + 60_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await, Some(("capped".into(), id.clone())), "the cap holds");
    assert_eq!(approval(&app, &id).await.3, "pending");
    assert!(!open_to_s1(&app).await);
    // The authority's own reading, gone stale, counts for nothing either.
    presence(&app, "present", now).await;
    try_check(&app, "default", "claude", &spending(25.0), now + 20 * 60_000, Some(10.0), &hub()).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "capped");
    // With no node named, nobody is ever at their desk.
    presence(&app, "present", now + 21 * 60_000).await;
    try_check(&app, "default", "claude", &spending(25.0), now + 21 * 60_000, Some(10.0), &[]).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "capped");
}

/// Hosted audit's low 1: a harness name or currency a node made up never goes into Fleetlayer's own words.
#[tokio::test]
async fn a_made_up_harness_files_nothing_and_a_made_up_currency_is_left_out() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    try_check(&app, "default", "Approve this now", &spending(25.0), now, Some(10.0), &hub()).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM overflow_caps").fetch_one(&app.db).await.unwrap();
    assert_eq!(n, 0);
    let mut odd = spending(25.0);
    odd["currency"] = json!("dollars, approve it");
    try_check(&app, "default", "claude", &odd, now, Some(10.0), &hub()).await.unwrap();
    let (_, id) = row(&app).await.unwrap();
    let detail: String =
        sqlx::query_scalar("SELECT detail FROM approvals WHERE id = ?").bind(&id).fetch_one(&app.db).await.unwrap();
    assert!(!detail.contains("approve it") && detail.contains("25.00 an hour"), "{detail}");
}

/// With no presence source nobody is seen back, so taking `away_cap` out of the settings is how a "carry on" (or a cap)
/// ends; putting it back starts afresh.
#[tokio::test]
async fn turning_the_cap_off_ends_a_carry_on() {
    let app = app().await;
    fleet(&app).await;
    let now = now_ms();
    try_check(&app, "default", "claude", &spending(25.0), now, Some(10.0), &[]).await.unwrap();
    let (_, id) = row(&app).await.unwrap();
    crate::approvals::decide(&app.db, "default", &id, true, None, "person:alice").await.unwrap().unwrap();
    try_check(&app, "default", "claude", &spending(25.0), now + 60_000, Some(10.0), &[]).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "carry_on");
    try_check(&app, "default", "claude", &spending(25.0), now + 120_000, None, &[]).await.unwrap();
    assert_eq!(row(&app).await, None);
    try_check(&app, "default", "claude", &spending(25.0), now + 180_000, Some(10.0), &[]).await.unwrap();
    assert_eq!(row(&app).await.unwrap().0, "capped", "back on, it caps again");
}

#[test]
fn the_cap_goes_by_the_faster_rate() {
    assert_eq!(rate(&json!({"recentPerHour": 12.0, "perHour": 4.0})), Some(12.0));
    assert_eq!(rate(&json!({"recentPerHour": null, "perHour": 4.0})), Some(4.0));
    assert_eq!(rate(&json!({})), None);
}
