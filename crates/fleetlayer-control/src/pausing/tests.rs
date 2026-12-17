use super::*;

const HOUR: i64 = 60 * MIN;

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

fn pool(left_pct: f64, dry: bool) -> Pool {
    Pool { overflow_in_use: false, left_pct, dry, next_reset: None, line: "Claude usage is low".into() }
}

#[test]
fn each_tier_pauses_below_its_threshold_and_carries_on_past_the_margin() {
    let p = Pausing::default();
    // 30 / 15 / 5, margin 5; tier 1 also on the forecast.
    assert_eq!(decide(&p, "claude", 1, &pool(29.0, false), false), (true, false));
    assert_eq!(decide(&p, "claude", 2, &pool(29.0, false), false), (false, true));
    assert_eq!(decide(&p, "claude", 1, &pool(32.0, false), false), (false, false), "between: neither");
    assert_eq!(decide(&p, "claude", 1, &pool(36.0, false), false), (false, true));
    assert_eq!(decide(&p, "claude", 1, &pool(80.0, true), false), (true, false), "the forecast pauses tier 1");
    assert_eq!(decide(&p, "claude", 2, &pool(80.0, true), false), (false, true), "but not tier 2");
    assert_eq!(
        decide(&p, "claude", 7, &pool(1.0, true), false),
        (false, true),
        "a tier without a threshold never pauses"
    );
    let mut p = p;
    p.harnesses.insert("codex".into(), BTreeMap::from([(1, 60.0)]));
    assert!(decide(&p, "codex", 1, &pool(50.0, false), false).0);
    assert!(!decide(&p, "codex", 2, &pool(1.0, false), false).0, "codex's own list has no tier 2");
}

#[test]
fn a_pool_is_read_from_the_trend() {
    let t = json!({"fleets": {"claude": {"accounts": 5, "capacity": 500.0, "left": 60.0, "nextResetAt": "2026-12-05T09:00:00Z",
        "outlook": {"gapHours": 19.0}}, "pi": {"capacity": 0.0}}});
    let p = pools(&t);
    assert_eq!(p.len(), 1, "a pool with no limits (an API key) never pauses anything");
    let c = &p["claude"];
    assert!((c.left_pct - 12.0).abs() < 1e-9 && c.dry);
    assert!(c.line.contains("12% of the week left across 5 accounts, next reset 2026-12-05T09:00:00Z"), "{}", c.line);
}

/// The default tiers without pausing on the forecast, for tests of the thresholds alone. Their figures jump (80 to 90
/// in a minute) and fall back to 0 with no new reset: real use at a pace that runs a fresh week dry within a day, so
/// with the forecast on, tier 1 would rightly stay paused after the "reset". Forecast pausing is `decide`'s test, and
/// the pace's own tests cover sources that disagree (`usage::tests`).
fn thresholds_only() -> Pausing {
    Pausing { forecast: vec![], ..Pausing::default() }
}

/// A week's readings for one account at `pct`, the hub's polls every five minutes for the last two hours.
async fn usage_at(app: &App, pct: f64, now: i64) {
    let mut t = now - 2 * HOUR;
    while t <= now {
        let r = json!({"kind": "claude.usage", "key": "acct", "at": jiff::Timestamp::from_millisecond(t).unwrap().to_string(),
            "data": {"sevenDay": {"pct": pct, "resetsAt": jiff::Timestamp::from_millisecond(now + 3 * 24 * HOUR).unwrap().to_string()},
                     "source": "poll"}});
        crate::readings::publish(app, "default", "hub", vec![r]).await.unwrap();
        t += 5 * MIN;
    }
}

async fn session(app: &App, id: &str, tab: &str, status: &str) {
    let s = json!({"sessionId": id, "meta": {"harness": "claude", "tab": tab, "status": status, "running": true}, "ended": null});
    crate::db::upsert_session(&app.db, "default", "server", &s).await.unwrap();
}

async fn tier(app: &App, id: &str, t: i64) {
    sqlx::query("INSERT INTO session_tiers (tenant, node, session_id, tier, unpaused, set_by, at) VALUES ('default', 'server', ?, ?, 0, 'test', 0)")
        .bind(id)
        .bind(t)
        .execute(&app.db)
        .await
        .unwrap();
}

async fn paused_ids(app: &App) -> Vec<String> {
    set_for(app, "default", "server").await.into_iter().map(|p| p.session_id).collect()
}

#[tokio::test]
async fn tiers_pause_in_order_and_carry_on_after_a_reset() {
    let app = app().await;
    let now = now_ms();
    session(&app, "w2", "worker-2", "working").await;
    session(&app, "w1", "worker-1", "idle").await;
    session(&app, "main", "main", "working").await;
    tier(&app, "w2", 1).await;
    tier(&app, "w1", 2).await;
    // 80% used: 20% left, below tier 1's 30 but not tier 2's 15.
    usage_at(&app, 80.0, now).await;
    check_with(&app, "default", now, &thresholds_only()).await.unwrap();
    assert_eq!(paused_ids(&app).await, vec!["w2"]);
    let why = &set_for(&app, "default", "server").await[0].why;
    assert!(why.contains("20% of the week left"), "{why}");
    // 90% used: tier 2 goes too; the untiered session never does.
    usage_at(&app, 90.0, now + MIN).await;
    check_with(&app, "default", now + MIN, &thresholds_only()).await.unwrap();
    assert_eq!(paused_ids(&app).await, vec!["w1", "w2"]);
    // The fleet shows it.
    let mut sessions: Vec<Value> = crate::db::sessions(&app.db, "default")
        .await
        .unwrap()
        .into_iter()
        .map(|(n, mut s)| {
            s["node"] = json!(n);
            s
        })
        .collect();
    mark_sessions(&app, "default", &mut sessions).await.unwrap();
    let w2 = sessions.iter().find(|s| s["sessionId"] == "w2").unwrap();
    assert_eq!(w2["usageTier"], 1);
    assert!(w2["pausedForUsage"]["why"].as_str().unwrap().contains("usage is low"));
    assert!(sessions.iter().find(|s| s["sessionId"] == "main").unwrap().get("pausedForUsage").is_none());
    // The reset: back to 0% used, and both carry on.
    usage_at(&app, 0.0, now + 2 * MIN).await;
    check_with(&app, "default", now + 2 * MIN, &thresholds_only()).await.unwrap();
    assert!(paused_ids(&app).await.is_empty());
    let kinds: Vec<String> = sqlx::query_scalar("SELECT kind FROM events WHERE channel = 'usage' ORDER BY id")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(kinds.iter().filter(|k| *k == "usage.paused").count(), 2, "{kinds:?}");
    assert_eq!(kinds.iter().filter(|k| *k == "usage.resumed").count(), 2, "{kinds:?}");
}

#[tokio::test]
async fn a_session_carried_on_by_hand_stays_running_until_usage_crosses_again() {
    let app = app().await;
    let now = now_ms();
    session(&app, "w", "worker", "idle").await;
    tier(&app, "w", 1).await;
    usage_at(&app, 80.0, now).await;
    check_with(&app, "default", now, &thresholds_only()).await.unwrap();
    assert_eq!(paused_ids(&app).await, vec!["w"]);
    sqlx::query("UPDATE session_tiers SET unpaused = 1").execute(&app.db).await.unwrap();
    check_with(&app, "default", now + MIN, &thresholds_only()).await.unwrap();
    assert!(paused_ids(&app).await.is_empty(), "carried on");
    check_with(&app, "default", now + 2 * MIN, &thresholds_only()).await.unwrap();
    assert!(paused_ids(&app).await.is_empty(), "and stays running while usage is still low");
    // Usage recovers, then drops again: this crossing pauses it.
    usage_at(&app, 10.0, now + 3 * MIN).await;
    check_with(&app, "default", now + 3 * MIN, &thresholds_only()).await.unwrap();
    usage_at(&app, 85.0, now + 4 * MIN).await;
    check_with(&app, "default", now + 4 * MIN, &thresholds_only()).await.unwrap();
    assert_eq!(paused_ids(&app).await, vec!["w"]);
}

#[tokio::test]
async fn a_blocked_session_is_paused_but_not_interrupted() {
    let app = app().await;
    let now = now_ms();
    let s = json!({"sessionId": "b", "meta": {"harness": "claude", "tab": "blocked-one", "status": "blocked", "running": true,
        "prompt": {"id": "p", "kind": "question"}}, "ended": null});
    crate::db::upsert_session(&app.db, "default", "server", &s).await.unwrap();
    tier(&app, "b", 1).await;
    usage_at(&app, 95.0, now).await;
    check(&app, "default", now).await.unwrap();
    assert_eq!(paused_ids(&app).await, vec!["b"]);
    // Its interrupt time passes while it waits on its person: nothing to interrupt, and it stays paused.
    check(&app, "default", now + 11 * MIN).await.unwrap();
    let at: Option<i64> = sqlx::query_scalar("SELECT interrupt_at FROM usage_pauses").fetch_one(&app.db).await.unwrap();
    assert_eq!(at, None, "its time came and went");
    // The person answers and it works again: still paused (nothing automatic reaches it).
    session(&app, "b", "blocked-one", "working").await;
    check(&app, "default", now + 12 * MIN).await.unwrap();
    assert_eq!(paused_ids(&app).await, vec!["b"]);
}

#[tokio::test]
async fn a_check_that_stopped_with_sessions_paused_is_a_health_problem() {
    let app = app().await;
    assert!(problems(&app.db).await.is_empty(), "nothing paused: nothing to watch");
    let now = now_ms();
    session(&app, "w", "worker", "idle").await;
    tier(&app, "w", 1).await;
    usage_at(&app, 90.0, now).await;
    check(&app, "default", now).await.unwrap();
    assert!(problems(&app.db).await.is_empty(), "it just ran");
    sqlx::query("UPDATE usage_checks SET at = ?").bind(now - 20 * MIN).execute(&app.db).await.unwrap();
    let p = problems(&app.db).await;
    assert!(p[0].contains("last ran 20 minutes ago: 1 paused session won't carry on"), "{p:?}");
}

#[tokio::test]
async fn dropped_messages_are_said_on_the_usage_channel() {
    let app = app().await;
    session(&app, "w", "worker", "idle").await;
    let d = l::UsageDropped {
        session_id: "w".into(),
        count: 3,
        senders: vec!["plugin scheduler (server)".into()],
        reason: "ended".into(),
    };
    dropped(&app, "default", "server", d).await;
    let (kind, summary): (String, String) =
        sqlx::query_as("SELECT kind, summary FROM events WHERE channel = 'usage'").fetch_one(&app.db).await.unwrap();
    assert_eq!(kind, "usage.dropped");
    assert_eq!(
        summary,
        "3 messages held for worker@server were dropped (from plugin scheduler (server)): it ended while paused."
    );
}

#[test]
fn only_the_sessions_the_person_chose_keep_running_on_the_overflow_account() {
    let p = Pausing::default();
    let mut spent = pool(0.0, true);
    assert!(decide(&p, "claude", 2, &spent, true).0, "the overflow account isn't in use");
    spent.overflow_in_use = true;
    assert_eq!(decide(&p, "claude", 2, &spent, false), (true, false), "by default no session spends money");
    assert_eq!(decide(&p, "claude", 2, &spent, true), (false, true));
    assert_eq!(decide(&p, "claude", 1, &spent, true), (false, true), "whatever its tier");
}

#[tokio::test]
async fn a_tier_set_to_switch_is_asked_to_move_to_a_harness_with_room_then_paused_if_it_doesnt() {
    let app = app().await;
    let now = now_ms();
    session(&app, "w", "worker", "working").await;
    tier(&app, "w", 1).await;
    usage_at(&app, 90.0, now).await;
    // Codex has plenty.
    let r = json!({"kind": "codex.usage", "key": "c", "at": jiff::Timestamp::from_millisecond(now).unwrap().to_string(),
        "data": {"sevenDay": {"pct": 10.0}, "source": "session"}});
    crate::readings::publish(&app, "default", "laptop", vec![r]).await.unwrap();
    let p = Pausing { switch: Some(Switch { to: "codex".into(), tiers: vec![1] }), ..Pausing::default() };
    check_with(&app, "default", now, &p).await.unwrap();
    assert!(paused_ids(&app).await.is_empty(), "asked to switch, not paused");
    let asked: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_switch_asks").fetch_one(&app.db).await.unwrap();
    assert_eq!(asked, 1);
    check_with(&app, "default", now + 5 * MIN, &p).await.unwrap();
    assert!(paused_ids(&app).await.is_empty(), "still within its ten minutes");
    check_with(&app, "default", now + 11 * MIN, &p).await.unwrap();
    assert_eq!(paused_ids(&app).await, vec!["w"], "didn't switch in time: paused as usual");
}

#[tokio::test]
async fn a_switch_carries_the_tier_to_the_new_session() {
    let app = app().await;
    session(&app, "old", "worker", "idle").await;
    tier(&app, "old", 2).await;
    carry_tier(&app, "default", "server", "old", "server", "new").await;
    let t: i64 =
        sqlx::query_scalar("SELECT tier FROM session_tiers WHERE session_id = 'new'").fetch_one(&app.db).await.unwrap();
    assert_eq!(t, 2);
}

/// A session may lower its own tier, but raising it, taking it away or unpausing itself is checked as `close` on it,
/// like anyone else's change: here the policy refuses that, so an agent approved at tier 2 stays at most tier 2
/// (sc-9655).
#[tokio::test]
async fn a_session_lowers_its_own_tier_but_raising_it_needs_the_policy() {
    let app = app().await;
    crate::authz::store(
        &app.db,
        "default",
        "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: close, to: \"*\" }\n",
    )
    .await
    .unwrap();
    session(&app, "s1", "review", "working").await;
    tier(&app, "s1", 2).await;
    let own = |tier: Option<u8>, unpause: bool| l::SessionTier {
        to: "review".into(),
        tier,
        unpause,
        caller: "review".into(),
        caller_session_id: Some("s1".into()),
        justification: None,
        address: None,
    };
    let tiered = set_tier(&app, "default", "server", own(Some(1), false)).await.unwrap();
    assert_eq!(tiered.tier, Some(1), "lowering is its own choice");
    assert_eq!(set_tier(&app, "default", "server", own(Some(1), false)).await.unwrap().tier, Some(1), "so is the same");
    for (tier, unpause, what) in
        [(Some(5), false, "raising"), (None, false, "taking it away"), (None, true, "unpausing")]
    {
        let e = set_tier(&app, "default", "server", own(tier, unpause)).await.err().unwrap_or_else(|| panic!("{what}"));
        assert!(e.message.contains("may not close"), "{what}: {e:?}");
    }
    let still: i64 =
        sqlx::query_scalar("SELECT tier FROM session_tiers WHERE session_id = 's1'").fetch_one(&app.db).await.unwrap();
    assert_eq!(still, 1);
    // A session with no tier never pauses: giving itself one pauses it sooner, so that's its own choice too.
    session(&app, "s2", "other", "working").await;
    let mine = l::SessionTier {
        to: "other".into(),
        tier: Some(3),
        unpause: false,
        caller: "other".into(),
        caller_session_id: Some("s2".into()),
        justification: None,
        address: None,
    };
    assert_eq!(set_tier(&app, "default", "server", mine).await.unwrap().tier, Some(3));
}

/// Two sessions on a node can share a tab name: one naming the other by its session ID isn't acting on itself, so even
/// lowering the other's tier is checked as `close` on it (sc-9859).
#[tokio::test]
async fn a_session_sharing_a_tab_name_isnt_the_other_session() {
    let app = app().await;
    crate::authz::store(
        &app.db,
        "default",
        "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: close, to: \"*\" }\n",
    )
    .await
    .unwrap();
    session(&app, "s1", "review", "working").await;
    session(&app, "s3", "review", "working").await;
    tier(&app, "s1", 5).await;
    let from = |caller_session_id: Option<&str>| l::SessionTier {
        to: "s1".into(),
        tier: Some(1),
        unpause: false,
        caller: "review".into(),
        caller_session_id: caller_session_id.map(str::to_string),
        justification: None,
        address: None,
    };
    for (who, caller) in [("the other session", Some("s3")), ("a caller with no session", None)] {
        let e = set_tier(&app, "default", "server", from(caller)).await.err().unwrap_or_else(|| panic!("{who}"));
        assert!(e.message.contains("may not close"), "{who}: {e:?}");
    }
    assert_eq!(set_tier(&app, "default", "server", from(Some("s1"))).await.unwrap().tier, Some(1), "itself");
}

/// A tier an approved start sets (a resume with `--tier` included) takes the place of an earlier unpause: the approval
/// said that tier, so it pauses with it (sc-9655).
#[tokio::test]
async fn a_tier_set_by_an_approved_start_clears_an_earlier_unpause() {
    let app = app().await;
    session(&app, "s1", "review", "working").await;
    tier(&app, "s1", 2).await;
    sqlx::query("UPDATE session_tiers SET unpaused = 1 WHERE session_id = 's1'").execute(&app.db).await.unwrap();
    tier_new_session(&app, "default", "server", "s1", 1, "planning@laptop").await.unwrap();
    let (t, unpaused): (i64, i64) = sqlx::query_as("SELECT tier, unpaused FROM session_tiers WHERE session_id = 's1'")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!((t, unpaused), (1, 0));
}

/// A session is told the real reason it carries on: "usage is back" only when it is (sc-13287).
#[test]
fn a_session_carrying_on_is_told_why() {
    let text = |b| carry_on_text(b, Some("23% of the week left"));
    let parked = |overflow| Back::Unparked { overflow };
    assert!(text(Back::Recovered).starts_with("Usage is back (23% of the week left): carry on"));
    assert!(
        text(Back::ByHand)
            .starts_with("Someone unpaused you by hand while usage is still low (23% of the week left): carry on")
    );
    assert!(text(Back::NoTier).starts_with("Your usage tier was removed, so you won't be paused: carry on"));
    assert!(text(Back::NoFigures).starts_with("Usage figures stopped arriving, so you're no longer paused: carry on"));
    assert!(text(parked(true)).starts_with("The overflow account is open to you: carry on"));
    assert!(text(parked(false)).starts_with("An account has room again: carry on"));
    for b in [Back::ByHand, Back::NoTier, Back::NoFigures, parked(true), parked(false)] {
        assert!(!text(b).contains("Usage is back") && !text(b).contains("  "), "{b:?}");
    }
}
