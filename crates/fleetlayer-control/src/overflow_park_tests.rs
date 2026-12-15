use serde_json::json;

use crate::App;
use crate::db::now_ms;

const MIN: i64 = 60_000;
const DAY: i64 = 24 * 60 * MIN;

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

fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).unwrap().to_string()
}

async fn reading(app: &App, node: &str, kind: &str, key: &str, data: serde_json::Value, at: i64) {
    let r = json!({"kind": kind, "key": key, "at": iso(at), "data": data});
    crate::readings::publish(app, "default", node, vec![r]).await.unwrap();
}

/// An account's week at `pct`, as `node` polled it.
async fn week(app: &App, node: &str, account: &str, pct: f64, now: i64) {
    let data = json!({"sevenDay": {"pct": pct, "resetsAt": iso(now + 3 * DAY)}, "source": "poll"});
    reading(app, node, "claude.usage", account, data, now).await;
}

/// The hub says `o` is the overflow account and it's released; `a`, the other account, is at `a_pct`; the overflow
/// account itself at `o_pct`. The machine `server` runs s1 and s2, both on the overflow account.
async fn fleet(app: &App, o_pct: f64, a_pct: f64, now: i64) {
    reading(app, "hub", "claude.overflow", "fleet", json!({"account": "o", "released": true}), now).await;
    week(app, "hub", "o", o_pct, now).await;
    week(app, "hub", "a", a_pct, now).await;
    reading(app, "server", "claude.sessions", "o", json!({"sessions": ["s1", "s2"]}), now).await;
    for id in ["s1", "s2"] {
        let s = json!({"sessionId": id, "meta": {"harness": "claude", "tab": id, "status": "working", "running": true},
            "ended": null});
        crate::db::upsert_session(&app.db, "default", "server", &s).await.unwrap();
    }
}

async fn parked(app: &App) -> Vec<String> {
    sqlx::query_scalar("SELECT session_id FROM usage_pauses WHERE reason = 'overflow' ORDER BY session_id")
        .fetch_all(&app.db)
        .await
        .unwrap()
}

async fn choose(app: &App, id: &str) {
    sqlx::query("INSERT INTO session_overflow (tenant, node, session_id, set_by, at) VALUES ('default', 'server', ?, 'test', 0)")
        .bind(id)
        .execute(&app.db)
        .await
        .unwrap();
}

async fn check(app: &App, now: i64) {
    crate::pausing::check_with(app, "default", now, &crate::pausing::Pausing::default()).await.unwrap();
}

/// Hosted audit's test (sc-13039): every account spent, nobody chosen. Claude Code spends extra usage without a menu,
/// so both sessions on the overflow account are parked, and their node holds their messages.
#[tokio::test]
async fn every_account_spent_parks_the_sessions_nobody_chose() {
    let app = app().await;
    let now = now_ms();
    fleet(&app, 100.0, 99.0, now).await;
    check(&app, now).await;
    assert_eq!(parked(&app).await, ["s1", "s2"]);
    let set = crate::pausing::set_for(&app, "default", "server").await;
    assert_eq!(set.len(), 2, "the node holds both: {set:?}");
    let said: String =
        sqlx::query_scalar("SELECT summary FROM events WHERE kind = 'usage.overflow_parked' ORDER BY id LIMIT 1")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert!(said.contains("nobody chose this session"), "{said}");
}

/// A chosen session carries on until the cap closes the account; then it's parked too, and once the cap reopens it,
/// it carries on.
#[tokio::test]
async fn a_chosen_session_spends_until_the_cap_closes_the_account() {
    let app = app().await;
    let now = now_ms();
    fleet(&app, 100.0, 99.0, now).await;
    choose(&app, "s2").await;
    check(&app, now).await;
    assert_eq!(parked(&app).await, ["s1"]);
    sqlx::query("INSERT INTO overflow_caps (tenant, harness, state, since) VALUES ('default', 'claude', 'capped', 0)")
        .execute(&app.db)
        .await
        .unwrap();
    check(&app, now + MIN).await;
    assert_eq!(parked(&app).await, ["s1", "s2"], "capped: the chosen one stops too");
    sqlx::query("DELETE FROM overflow_caps").execute(&app.db).await.unwrap();
    check(&app, now + 2 * MIN).await;
    assert_eq!(parked(&app).await, ["s1"], "reopened: the chosen one carries on");
}

/// Under its own limit the overflow account is an ordinary account (#616), and while another account has room the
/// rotator moves sessions off it: nothing is parked. A parked session carries on once either is true.
#[tokio::test]
async fn nothing_is_parked_while_the_rotator_can_move_it_or_it_costs_nothing() {
    let app = app().await;
    let now = now_ms();
    fleet(&app, 99.5, 99.0, now).await;
    check(&app, now).await;
    assert!(parked(&app).await.is_empty(), "its own subscription still has room");
    week(&app, "hub", "o", 100.0, now + MIN).await;
    check(&app, now + MIN).await;
    assert_eq!(parked(&app).await, ["s1", "s2"]);
    week(&app, "hub", "a", 40.0, now + 2 * MIN).await;
    check(&app, now + 2 * MIN).await;
    assert!(parked(&app).await.is_empty(), "another account has room: they carry on, and the rotator moves them");
}

/// Hosted audit: only the hub's readings and each session's own node count. Another machine saying another account has
/// room, or naming no overflow account, or claiming the sessions, keeps nothing running.
#[tokio::test]
async fn another_machine_cant_keep_a_session_running() {
    let app = app().await;
    let now = now_ms();
    fleet(&app, 100.0, 99.0, now).await;
    week(&app, "rogue", "a", 10.0, now).await;
    reading(&app, "rogue", "claude.overflow", "fleet", json!({"account": null, "released": false}), now + 1).await;
    reading(&app, "rogue", "claude.sessions", "a", json!({"sessions": ["s1", "s2"]}), now).await;
    check(&app, now).await;
    assert_eq!(parked(&app).await, ["s1", "s2"]);
}

/// A parked session's pause is its own: the tier rules don't carry it on, and the health check watches the pause
/// check while the overflow account is in use.
#[tokio::test]
async fn the_health_check_watches_parking_while_the_overflow_account_is_in_use() {
    let app = app().await;
    let now = now_ms();
    fleet(&app, 100.0, 99.0, now).await;
    let problems = crate::pausing::problems(&app.db).await;
    assert!(problems.iter().any(|p| p.contains("overflow account is in use")), "{problems:?}");
    check(&app, now).await;
    assert!(crate::pausing::problems(&app.db).await.is_empty());
}

/// Hosted audit: an account the hub no longer reads (signed out, removed) isn't room, though its last reading's reset
/// has passed; nor is one whose token fails or that the hub found limited.
#[tokio::test]
async fn an_old_or_broken_account_is_no_room() {
    let app = app().await;
    let now = now_ms();
    fleet(&app, 100.0, 99.0, now).await;
    let old = json!({"sevenDay": {"pct": 100.0, "resetsAt": iso(now - DAY)}, "source": "poll"});
    reading(&app, "hub", "claude.usage", "gone", old, now - 3 * DAY).await;
    week(&app, "hub", "broken", 5.0, now).await;
    reading(&app, "hub", "claude.token_health", "broken", json!({"ok": false}), now).await;
    week(&app, "hub", "limited", 5.0, now).await;
    reading(&app, "hub", "claude.token_health", "limited", json!({"ok": true, "limited": true}), now).await;
    check(&app, now).await;
    assert_eq!(parked(&app).await, ["s1", "s2"]);
}
