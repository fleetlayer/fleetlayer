use super::*;

const T0: i64 = 1_796_000_000_000;

fn reading(node: &str, at: i64, source: &str, week: f64, resets: i64) -> Past {
    Past {
        kind: "claude.usage".into(),
        key: "acct-1".into(),
        node: node.into(),
        at,
        data: json!({"sevenDay": {"pct": week, "resetsAt": iso(resets)}, "source": source}),
    }
}

/// An account polled every five minutes, its week rising by `per_hour` from `start`.
fn steady(key: &str, from: i64, to: i64, start: f64, per_hour: f64, resets: i64) -> Vec<Past> {
    let mut out = vec![];
    let mut t = from;
    while t <= to {
        let pct = (start + per_hour * (t - from) as f64 / HOUR as f64).floor();
        let mut r = reading("hub", t, "poll", pct, resets);
        r.key = key.into();
        out.push(r);
        t += 5 * MIN;
    }
    out
}

#[test]
fn a_steady_burn_gives_its_rate_and_when_it_runs_out() {
    let now = T0 + 30 * HOUR;
    let resets = now + 3 * DAY;
    let rows = steady("a", T0, now, 10.0, 2.0, resets);
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let w = &t["accounts"][0]["windows"]["sevenDay"];
    assert_eq!(w["pct"], 70.0);
    let rate = w["ratePerHour"].as_f64().unwrap();
    assert!((rate - 2.0).abs() < 0.3, "{rate}");
    let avg = w["avgPerHour"].as_f64().unwrap();
    assert!((avg - 2.0).abs() < 0.1, "{avg}");
    // 30 points left at 2 an hour: about 15 hours, well before the reset in 3 days.
    let out = ms(w["runsOutAt"].as_str().unwrap()).unwrap();
    assert!((out - (now + 15 * HOUR)).abs() < 3 * HOUR, "{}", iso(out));
    assert_eq!(w["beforeReset"], true);
    assert_eq!(t["accounts"][0]["binding"], "sevenDay");
    assert!(w.get("_runsOut").is_none(), "private fields stay out of the answer");
    let series = t["accounts"][0]["series"].as_array().unwrap();
    assert!(series.len() > 200 && series.len() <= 290, "{}", series.len());
}

#[test]
fn polls_win_over_sessions_so_the_series_doesnt_jitter() {
    let resets = T0 + 3 * DAY;
    let mut rows = vec![];
    for i in 0..24 {
        let t = T0 + i * 5 * MIN;
        rows.push(reading("hub", t, "poll", 50.0, resets));
        // A session a minute later that rounds a point higher.
        rows.push(reading("laptop", t + MIN, "session", 51.0, resets));
    }
    rows.sort_by_key(|r| r.at);
    let refs: Vec<&Past> = rows.iter().collect();
    let merged = merge(&refs);
    assert!(merged.iter().all(|p| p.windows["sevenDay"].0 == 50.0));
    // Without a poll in the last 15 minutes, the newest reading counts.
    let late = reading("laptop", T0 + 3 * HOUR, "session", 52.0, resets);
    let mut more = refs.clone();
    more.push(&late);
    assert_eq!(merge(&more).last().unwrap().windows["sevenDay"].0, 52.0);
}

#[test]
fn a_reset_or_a_bigger_plan_starts_the_slope_again() {
    let reset = T0 + 10 * HOUR;
    // Climbing fast until the reset, then slowly in the new week.
    let mut rows = steady("a", T0, reset - 5 * MIN, 20.0, 5.0, reset);
    rows.extend(steady("a", reset, reset + 4 * HOUR, 0.0, 1.0, reset + WEEK));
    let now = reset + 4 * HOUR;
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let avg = t["accounts"][0]["windows"]["sevenDay"]["avgPerHour"].as_f64().unwrap();
    assert!(avg < 1.5, "the old week's climb isn't in the new week's average: {avg}");

    // A plan change: the figure drops from 80 to 40 with the same reset (100% now means more).
    let resets = T0 + 5 * DAY;
    let mut rows = steady("a", T0, T0 + 5 * HOUR, 70.0, 2.0, resets);
    rows.extend(steady("a", T0 + 5 * HOUR + 5 * MIN, T0 + 8 * HOUR, 40.0, 1.0, resets));
    let plans = vec![
        Past {
            kind: "claude.signin_age".into(),
            key: "a".into(),
            node: "hub".into(),
            at: T0,
            data: json!({"tier": "max_5x"}),
        },
        Past {
            kind: "claude.signin_age".into(),
            key: "a".into(),
            node: "hub".into(),
            at: T0 + 5 * HOUR + MIN,
            data: json!({"tier": "max_20x"}),
        },
    ];
    let now = T0 + 8 * HOUR;
    let t = trend(&rows, &[], &plans, &[], now, now - DAY);
    let a = &t["accounts"][0];
    let avg = a["windows"]["sevenDay"]["avgPerHour"].as_f64().unwrap();
    assert!((avg - 1.0).abs() < 0.3, "{avg}");
    assert_eq!(a["plans"].as_array().unwrap().len(), 2);
    assert_eq!(a["plans"][1]["tier"], "max_20x");
}

#[test]
fn a_passed_reset_counts_as_empty_until_the_next_reading() {
    let resets = T0 + HOUR;
    let rows = steady("a", T0, T0 + 50 * MIN, 95.0, 1.0, resets);
    let now = T0 + 2 * HOUR;
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let w = &t["accounts"][0]["windows"]["sevenDay"];
    assert_eq!(w["pct"], 0.0);
    assert_eq!(ms(w["resetsAt"].as_str().unwrap()), Some(resets + WEEK));
    assert!(w["ratePerHour"].is_null());
}

#[test]
fn the_pool_runs_dry_and_comes_back_at_the_first_reset() {
    // Two accounts, 10 and 30 points left; they burn 2 points an hour between them.
    let accounts = [(90.0, Some(T0 + 50 * HOUR)), (70.0, Some(T0 + 60 * HOUR))];
    let (dry_at, back) = dry(&accounts, 2.0, T0).unwrap();
    assert!((dry_at - (T0 + 20 * HOUR)).abs() <= STEP, "{}", iso(dry_at));
    assert_eq!(back, T0 + 50 * HOUR);
    // Slower, it lasts until the first reset tops it up, and on to the horizon.
    assert_eq!(dry(&accounts, 0.5, T0), None);
    // The account resetting first is used first: its points would be lost at the reset anyway.
    let accounts = [(50.0, Some(T0 + 10 * HOUR)), (90.0, Some(T0 + 100 * HOUR))];
    // 60 left, 4 an hour: 15 hours, but the first account's 50 are back at 10 hours. After the reset: 100 + whatever
    // of the second's 10 is left, so it lasts well past 15 hours.
    let (dry_at, _) = dry(&accounts, 4.0, T0).unwrap();
    assert!(dry_at > T0 + 25 * HOUR, "{}", iso(dry_at));
}

#[test]
fn the_pool_forecast_and_series_add_up_the_accounts() {
    let now = T0 + 30 * HOUR;
    let mut rows = steady("a", T0, now, 40.0, 1.0, now + 2 * DAY);
    rows.extend(steady("b", T0, now, 50.0, 1.5, now + 3 * DAY));
    let names = vec![
        json!({"kind": "claude.signin_age", "key": "a", "node": "hub", "at": iso(now), "data": {"email": "a@x", "number": 2}}),
        json!({"kind": "claude.signin_age", "key": "b", "node": "hub", "at": iso(now), "data": {"email": "b@x", "number": 1}}),
    ];
    let t = trend(&rows, &[], &[], &names, now, now - DAY);
    assert_eq!(t["accounts"][0]["key"], "b", "in the hub's order");
    assert_eq!(t["accounts"][0]["email"], "b@x");
    let f = &t["fleets"]["claude"];
    assert_eq!(f["capacity"], 200.0);
    // a: 70 used, b: 95 used.
    assert_eq!(f["left"], 35.0);
    let avg = f["avgPerHour"].as_f64().unwrap();
    assert!((avg - 2.5).abs() < 0.2, "{avg}");
    assert!(!f["outlook"].is_null(), "35 points at 2.5 an hour run out long before the first reset in 2 days");
    let gap = f["outlook"]["gapHours"].as_f64().unwrap();
    assert!(gap > 30.0 && gap < 36.0, "{gap}");
    let last = f["series"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["left"], 35.0);
    assert_eq!(last["accounts"], 2);
}

#[tokio::test]
async fn the_warning_goes_out_once_and_the_all_clear_after() {
    let app = App {
        db: crate::db::open_memory().await.unwrap(),
        links: Default::default(),
        hook_limits: Default::default(),
        admin_token_hash: Default::default(),
        streams: Default::default(),
        authz: Default::default(),
        audit: crate::audit::Audit::new(None),
    };
    let now = crate::db::now_ms();
    crate::readings::publish(
        &app,
        "default",
        "hub",
        vec![json!({"kind": "claude.signin_age", "key": "a", "at": iso(now - 30 * HOUR), "data": {"tier": "max_5x"}})],
    )
    .await
    .unwrap();
    for r in steady("a", now - 30 * HOUR, now, 20.0, 2.5, now + 3 * DAY) {
        crate::readings::publish(
            &app,
            "default",
            "hub",
            vec![json!({"kind": r.kind, "key": r.key, "at": iso(r.at), "data": r.data})],
        )
        .await
        .unwrap();
    }
    let kinds = |app: &App| {
        let db = app.db.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT kind FROM events WHERE channel = 'usage' ORDER BY id")
                .fetch_all(&db)
                .await
                .unwrap()
        }
    };
    check_now(&app, "default", now).await.unwrap();
    check_now(&app, "default", now + MIN).await.unwrap();
    assert_eq!(kinds(&app).await, vec!["usage.forecast"]);
    // A bigger plan: plenty left again, and the old plan's pace says nothing about the new allowance. (A plain reset
    // keeps the pace, which at 2.5 an hour still runs one account dry in a week.)
    crate::readings::publish(
        &app,
        "default",
        "hub",
        vec![
            json!({"kind": "claude.signin_age", "key": "a", "at": iso(now + MIN + 30_000), "data": {"tier": "max_20x"}}),
            json!({"kind": "claude.usage", "key": "a", "at": iso(now + 2 * MIN),
                "data": {"sevenDay": {"pct": 1.0, "resetsAt": iso(now + 7 * DAY)}, "source": "poll"}}),
        ],
    )
    .await
    .unwrap();
    check_now(&app, "default", now + 3 * MIN).await.unwrap();
    assert_eq!(kinds(&app).await, vec!["usage.forecast", "usage.ok"]);
}

#[tokio::test]
async fn the_history_keeps_a_reading_every_five_minutes_and_every_change() {
    let db = crate::db::open_memory().await.unwrap();
    let data = |pct: f64, at: i64| json!({"sevenDay": {"pct": pct}, "at": at, "source": "poll"});
    let put = |at: i64, pct: f64| {
        let db = db.clone();
        async move {
            crate::readings::remember_for_test(&db, "claude.usage", at, &data(pct, at)).await;
        }
    };
    put(T0, 10.0).await;
    put(T0 + MIN, 10.0).await; // same, too soon: skipped
    put(T0 + 2 * MIN, 11.0).await; // changed: kept
    put(T0 + 7 * MIN + 1, 11.0).await; // five minutes on: kept
    let rows = crate::readings::history(&db, "default", ".usage", 0).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.at - T0).collect::<Vec<_>>(), vec![0, 2 * MIN, 7 * MIN + 1]);
    // A plan only when it changes.
    for (i, tier) in ["max_5x", "max_5x", "max_20x"].iter().enumerate() {
        crate::readings::remember_for_test(
            &db,
            "claude.signin_age",
            T0 + i as i64 * HOUR,
            &json!({"tier": tier, "daysLeft": i}),
        )
        .await;
    }
    let plans = crate::readings::history(&db, "default", ".signin_age", 0).await.unwrap();
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[0].data, json!({"tier": "max_5x"}));
}

#[test]
fn another_harness_names_its_accounts_and_plans_in_its_usage_readings() {
    let now = T0 + 6 * HOUR;
    let resets = now + 3 * DAY;
    let mut rows = vec![];
    for (i, (pct, tier)) in [(60.0, "plus"), (61.0, "plus"), (20.0, "pro"), (21.0, "pro")].iter().enumerate() {
        rows.push(Past {
            kind: "codex.usage".into(),
            key: "acct-c".into(),
            node: "laptop".into(),
            at: T0 + i as i64 * HOUR,
            data: json!({"sevenDay": {"pct": pct, "resetsAt": iso(resets)}, "source": "session", "email": "c@x", "tier": tier}),
        });
    }
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let a = &t["accounts"][0];
    assert_eq!(a["kind"], "codex");
    assert_eq!(a["email"], "c@x");
    assert_eq!(a["tier"], "pro");
    assert_eq!(a["plans"].as_array().unwrap().len(), 2);
    assert!(t["fleets"]["codex"].is_object());
    assert!(t["fleets"].get("claude").is_none());
}

fn tokens_reading(key: &str, node: &str, at: i64, since: i64, input: u64, output: u64) -> Past {
    Past {
        kind: "claude.tokens".into(),
        key: key.into(),
        node: node.into(),
        at,
        data: json!({"since": since, "models": {"claude-opus-5-5": {"input": input, "output": output, "cacheRead": 0, "cacheWrite": 0}}}),
    }
}

#[test]
fn token_totals_from_several_nodes_give_tokens_and_dollars_an_hour() {
    let now = T0 + 30 * HOUR;
    let resets = now + 2 * DAY;
    let rows = steady("a", T0, now, 0.0, 3.0, resets);
    let mut tokens = vec![];
    // Two machines each spend a million input and 100k output tokens an hour on Opus 5.5: $4 + $2 an hour each.
    for node in ["laptop", "server"] {
        let mut t = T0;
        while t <= now {
            let h = (t - T0) as f64 / HOUR as f64;
            tokens.push(tokens_reading("a", node, t, T0, (h * 1e6) as u64, (h * 1e5) as u64));
            t += 5 * MIN;
        }
    }
    // The laptop restarts its count at 20 hours: nothing is lost or counted twice.
    for r in tokens.iter_mut().filter(|r| r.node == "laptop" && r.at >= T0 + 20 * HOUR) {
        let h = (r.at - (T0 + 20 * HOUR)) as f64 / HOUR as f64;
        *r = tokens_reading("a", "laptop", r.at, T0 + 20 * HOUR, (h * 1e6) as u64, (h * 1e5) as u64);
    }
    let t = trend(&rows, &tokens, &[], &[], now, now - DAY);
    let s = &t["accounts"][0]["tokens"];
    let per_hour = s["avgPerHour"].as_f64().unwrap();
    assert!((per_hour - 2.2e6).abs() < 0.05e6, "{per_hour}");
    let cost = s["avgCostPerHour"].as_f64().unwrap();
    assert!((cost - 12.0).abs() < 0.3, "{cost}");
    let f = &t["fleets"]["claude"];
    assert!((f["costPerHour"].as_f64().unwrap() - 12.0).abs() < 0.5);
    // 90 used at 3 an hour: dry in about 3 hours 20, back at the reset in 2 days: about 44.7 hours at $12.
    let gap = f["outlook"]["gapHours"].as_f64().unwrap();
    let api = f["outlook"]["apiCost"].as_f64().unwrap();
    assert!((api - gap * 12.0).abs() < gap * 0.3, "{api} for {gap} hours");
    assert!((f["apiCostToNextReset"].as_f64().unwrap() - 48.0 * 12.0).abs() < 15.0);
    let last = t["accounts"][0]["series"].as_array().unwrap().last().unwrap().clone();
    assert!(last["tokens"].as_f64().unwrap() > 2e6);
}

#[test]
fn prices_match_the_longest_prefix_and_unknown_models_are_named() {
    assert_eq!(price("claude-opus-5-5[1m]").unwrap()[0], 4.0);
    assert_eq!(price("claude-opus-5").unwrap()[0], 5.0);
    assert_eq!(price("claude-fable-5-1").unwrap()[0], 10.0);
    assert!(price("gpt-6").is_none());
    let rows = [Past {
        kind: "codex.tokens".into(),
        key: "c".into(),
        node: "n".into(),
        at: T0,
        data: json!({"since": T0, "models": {"gpt-6": {"input": 0, "output": 0}, "pi-model": {"input": 0, "costUsd": 0.0}}}),
    }];
    let refs: Vec<&Past> = rows.iter().collect();
    let s = Spend::new(&refs);
    assert_eq!(s.unpriced.iter().cloned().collect::<Vec<_>>(), vec!["gpt-6".to_string()]);
}

#[test]
fn an_account_with_only_token_totals_shows_its_spend() {
    let now = T0 + 10 * HOUR;
    let mut tokens = vec![];
    let mut t = T0;
    while t <= now {
        let h = (t - T0) as f64 / HOUR as f64;
        tokens.push(Past {
            kind: "pi.tokens".into(),
            key: "anthropic".into(),
            node: "laptop".into(),
            at: t,
            data: json!({"since": T0, "models": {"some-model": {"input": (h * 1000.0) as u64, "output": 0, "costUsd": h * 0.5}}}),
        });
        t += 5 * MIN;
    }
    let t = trend(&[], &tokens, &[], &[], now, now - DAY);
    let a = &t["accounts"][0];
    assert_eq!(a["kind"], "pi");
    assert!((a["tokens"]["avgCostPerHour"].as_f64().unwrap() - 0.5).abs() < 0.02);
    let f = &t["fleets"]["pi"];
    assert_eq!(f["capacity"], 0.0);
    assert!(f["outlook"].is_null());
    assert!((f["avgCostPerHour"].as_f64().unwrap() - 0.5).abs() < 0.02);
}

#[test]
fn the_overflow_account_is_marked_and_left_out_of_the_pools_capacity() {
    let now = T0 + 30 * HOUR;
    let mut rows = steady("a", T0, now, 90.0, 0.1, now + 2 * DAY);
    let mut over = steady("o", T0, now, 5.0, 0.0, now + 4 * DAY);
    over.last_mut().unwrap().data["extraUsage"] =
        json!({"is_enabled": true, "used_credits": 4100, "monthly_limit": 20000});
    rows.extend(over);
    let names = vec![json!({"kind": "claude.overflow", "key": "fleet", "node": "hub", "at": iso(now),
        "data": {"account": "o", "email": "o@x", "released": false}})];
    let t = trend(&rows, &[], &[], &names, now, now - DAY);
    let f = &t["fleets"]["claude"];
    assert_eq!(f["capacity"], 100.0, "only the subscription account counts");
    assert_eq!(f["overflow"]["account"], "o");
    assert_eq!(f["overflow"]["inUse"], false);
    assert_eq!(f["overflow"]["extraUsage"]["used_credits"], 4100, "passed on as Claude reports it");
    let o = t["accounts"].as_array().unwrap().iter().find(|a| a["key"] == "o").unwrap();
    assert_eq!(o["overflow"], true);
}

#[test]
fn the_overflow_accounts_spend_is_read_from_its_extra_usage() {
    let now = T0 + 30 * HOUR;
    let mut rows = steady("a", T0, now, 99.0, 0.0, now + 2 * DAY);
    let mut over = steady("o", T0, now, 5.0, 0.0, now + 4 * DAY);
    // Two dollars an hour for the last ten hours, in cents.
    for r in over.iter_mut() {
        let h = ((r.at - (now - 10 * HOUR)).max(0) as f64 / HOUR as f64).min(10.0);
        r.data["extraUsage"] = json!({"is_enabled": true, "monthly_limit": 50000, "used_credits": 1000.0 + h * 200.0,
            "utilization": 6.0, "currency": "USD", "decimal_places": 2, "spend_limit_reached": false});
    }
    rows.extend(over);
    let names = vec![json!({"kind": "claude.overflow", "key": "fleet", "node": "hub", "at": iso(now),
        "data": {"account": "o", "email": "o@x", "released": true}})];
    let t = trend(&rows, &[], &[], &names, now, now - DAY);
    let o = &t["fleets"]["claude"]["overflow"];
    assert_eq!(o["ready"], true);
    assert_eq!((o["spent"].as_f64(), o["limit"].as_f64()), (Some(30.0), Some(500.0)));
    assert!((o["perHour"].as_f64().unwrap() - 2.0).abs() < 0.2, "{o}");
    // Ten hours at $2 over the day's 24: about $0.83 an hour on average.
    assert!((o["avgPerHour"].as_f64().unwrap() - 0.83).abs() < 0.1, "{o}");
    assert!(o["toNextReset"].as_f64().unwrap() > 30.0, "{o}");
    // The daily cap's figure: $20 in the last 24 hours, read just now (sc-12809).
    assert!((o["spentDay"].as_f64().unwrap() - 20.0).abs() < 0.01, "{o}");
    assert_eq!(o["readAt"], json!(iso(now)));
    // Another node's figures for the same account never mix in: a drop between two nodes' readings would otherwise
    // count as a new month (hosted audit).
    let mut mixed = rows.clone();
    for r in rows.iter().filter(|r| r.key == "o") {
        let mut other = r.clone();
        other.node = "laptop".into();
        other.at += MIN;
        other.data["extraUsage"]["used_credits"] = json!(5.0);
        mixed.push(other);
    }
    let t = trend(&mixed, &[], &[], &names, now, now - DAY);
    let o = &t["fleets"]["claude"]["overflow"];
    assert!((o["spentDay"].as_f64().unwrap() - 20.0).abs() < 0.01, "{o}");
    // A new month: the credits drop to 300 cents, which count in full.
    let mut month = rows.clone();
    let mut fresh = month.iter().rfind(|r| r.key == "o").unwrap().clone();
    fresh.at = now;
    fresh.data["extraUsage"]["used_credits"] = json!(300.0);
    month.retain(|r| !(r.key == "o" && r.at == now));
    month.push(fresh);
    let t = trend(&month, &[], &[], &names, now, now - DAY);
    let day = t["fleets"]["claude"]["overflow"]["spentDay"].as_f64().unwrap();
    assert!((day - (20.0 - 2.0 / 12.0 + 3.0)).abs() < 0.05, "{day}");
    // Off, out of credits: not ready, and says why.
    let mut off = rows.clone();
    off.last_mut().unwrap().data["extraUsage"] = json!({"is_enabled": false, "disabled_reason": "out_of_credits",
        "monthly_limit": 50000, "used_credits": 0.0, "decimal_places": 2});
    let t = trend(&off, &[], &[], &names, now, now - DAY);
    let o = &t["fleets"]["claude"]["overflow"];
    assert_eq!((o["ready"].clone(), o["disabledReason"].clone()), (json!(false), json!("out_of_credits")));
}

#[test]
fn the_pools_pace_counts_use_from_before_a_reset() {
    // Two accounts, 2 points an hour each for two days. Account a resets 4 hours ago and goes on at the same pace.
    let now = T0 + 48 * HOUR;
    let reset = now - 4 * HOUR;
    let mut rows = steady("a", T0, reset - 5 * MIN, 0.0, 2.0, reset);
    rows.extend(steady("a", reset, now, 0.0, 2.0, reset + WEEK));
    rows.extend(steady("b", T0, now, 0.0, 2.0, now + 3 * DAY));
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let f = &t["fleets"]["claude"];
    let pace = f["pacePerHour"].as_f64().unwrap();
    assert!((pace - 4.0).abs() < 0.3, "both accounts' use counts, the reset's too: {pace}");
    let avg = f["avgPerHour"].as_f64().unwrap();
    assert!((avg - 4.0).abs() < 0.3, "{avg}");
    assert_eq!(f["basis"], "the last 2 days' pace", "two days of history: the basis says so");
}

#[test]
fn the_basis_names_the_span_the_pace_covers() {
    assert_eq!(basis(40 * MIN), "the last hour's pace");
    assert_eq!(basis(HOUR), "the last hour's pace");
    assert_eq!(basis(5 * HOUR + 10 * MIN), "the last 5 hours' pace");
    assert_eq!(basis(DAY - 20 * MIN), "the last day's pace");
    assert_eq!(basis(DAY + 5 * HOUR), "the last day's pace");
    assert_eq!(basis(2 * DAY), "the last 2 days' pace");
    assert_eq!(basis(3 * DAY), "the last 3 days' pace");
    assert_eq!(basis(5 * DAY), "the last 3 days' pace", "never more than the window");
}

#[test]
fn the_outlook_holds_steady_across_a_reset() {
    // Three accounts, 1.5 points an hour each. Account a resets at `reset`; the outlook just before and an hour after
    // name nearly the same run-out (it used to jump a day or more later, with a's spend before its reset forgotten).
    let reset = T0 + 60 * HOUR;
    let outlook = |now: i64| {
        let mut rows = steady("a", T0, (reset - 5 * MIN).min(now), 0.0, 1.5, reset);
        if now >= reset {
            rows.extend(steady("a", reset, now, 0.0, 1.5, reset + WEEK));
        }
        rows.extend(steady("b", T0, now, 0.0, 1.5, T0 + 6 * DAY));
        rows.extend(steady("c", T0, now, 0.0, 1.5, T0 + 6 * DAY + 12 * HOUR));
        let t = trend(&rows, &[], &[], &[], now, now - DAY);
        let f = &t["fleets"]["claude"]["outlook"];
        assert!(f.is_object(), "it runs dry: {}", t["fleets"]["claude"]);
        ms(f["dryAt"].as_str().unwrap()).unwrap()
    };
    let (before, after) = (outlook(reset - 10 * MIN), outlook(reset + HOUR));
    assert!((after - before).abs() <= 2 * HOUR, "before {}, after {}", iso(before), iso(after));
}

#[test]
fn sources_that_disagree_add_no_use_to_the_pace() {
    // One account, flat at 60 for a day, read by two sources whose readings win alternate buckets. One agrees; the
    // other is a stale session still showing last week (95, with last week's reset) or a figure that dips (20, same
    // reset). Neither is use.
    let now = T0 + DAY;
    let resets = now + 3 * DAY;
    let mut rows = vec![];
    let mut t = T0;
    let mut i = 0;
    while t <= now {
        let r = match i % 3 {
            0 => reading("hub", t, "poll", 60.0, resets),
            1 => reading("hub", t, "poll", 95.0, resets - WEEK),
            _ => reading("hub", t, "poll", 20.0, resets),
        };
        rows.push(Past { key: "a".into(), ..r });
        t += 5 * MIN;
        i += 1;
    }
    rows.push(Past { key: "a".into(), ..reading("hub", now, "poll", 60.0, resets) });
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let f = &t["fleets"]["claude"];
    for k in ["ratePerHour", "avgPerHour", "pacePerHour"] {
        let pace = f[k].as_f64().unwrap_or(0.0);
        assert!(pace < 0.1, "{k}: {pace} from sources that disagree");
    }
    assert!(f["outlook"].is_null(), "{f}");
}

#[test]
fn a_reset_too_far_off_to_be_real_doesnt_freeze_the_pace() {
    // 2 points an hour for a day, with one reading half way whose reset is a month away (a clock slip). The readings
    // after it still count.
    let now = T0 + DAY;
    let resets = now + 3 * DAY;
    let mut rows = steady("a", T0, now, 10.0, 2.0, resets);
    rows.push(Past { key: "a".into(), ..reading("hub", T0 + 12 * HOUR + MIN, "poll", 34.0, now + 30 * DAY) });
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let pace = t["fleets"]["claude"]["pacePerHour"].as_f64().unwrap();
    assert!((pace - 2.0).abs() < 0.2, "{pace}");
}

#[test]
fn a_reset_too_far_off_is_skipped_even_as_the_windows_first_reading() {
    let now = T0 + DAY;
    let resets = now + 3 * DAY;
    let mut rows = vec![Past { key: "a".into(), ..reading("hub", T0 - MIN, "poll", 10.0, now + 30 * DAY) }];
    rows.extend(steady("a", T0, now, 10.0, 2.0, resets));
    let t = trend(&rows, &[], &[], &[], now + MIN, now - DAY);
    let pace = t["fleets"]["claude"]["pacePerHour"].as_f64().unwrap();
    assert!((pace - 2.0).abs() < 0.2, "{pace}");
}

/// An account's reading at `at` with both windows: `(pct, resets in)` for five hours and the week.
fn both(key: &str, at: i64, five: (f64, i64), week: (f64, i64)) -> Past {
    Past {
        kind: "claude.usage".into(),
        key: key.into(),
        node: "hub".into(),
        at,
        data: json!({"fiveHour": {"pct": five.0, "resetsAt": iso(at + five.1)},
            "sevenDay": {"pct": week.0, "resetsAt": iso(at + week.1)}, "email": format!("{key}@example.com")}),
    }
}

#[test]
fn usage_is_back_when_the_first_account_the_hub_holds_has_room_again() {
    let now = T0;
    let rows = vec![
        // Its week is full for nine more hours; its five hours have room.
        both("a", now - MIN, (40.0, 3 * HOUR), (100.0, 9 * HOUR)),
        // Both windows over the rotator's marks: room once the later one resets.
        both("b", now - MIN, (95.0, HOUR), (99.0, 20 * HOUR)),
        // Sooner, but the hub stopped reading it an hour ago: not an account it holds now.
        both("c", now - HOUR, (95.0, 2 * HOUR), (99.0, 2 * HOUR)),
    ];
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    let f = &t["fleets"]["claude"];
    assert_eq!(f["roomAt"], json!(iso(now - MIN + 9 * HOUR)), "{f}");
    assert_eq!(f["roomAccount"], "a@example.com");
    // One with room: usage is back now, and the node moves the sessions within minutes.
    let mut rows = rows;
    rows.push(both("d", now - MIN, (20.0, HOUR), (60.0, DAY)));
    let t = trend(&rows, &[], &[], &[], now, now - DAY);
    assert_eq!(t["fleets"]["claude"]["roomAt"], json!(iso(now)));
    assert_eq!(t["fleets"]["claude"]["roomAccount"], "d@example.com");
}
