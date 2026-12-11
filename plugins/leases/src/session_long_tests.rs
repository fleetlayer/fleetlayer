//! `ttl: session` (sc-11423): a session's lease lasts while its session works, with no TTL and no idle limit. It ends
//! when the session stops or its node goes, or when the session has been blocked on the person for `stalled_after`. A
//! script's lease of the same kind keeps a TTL, and so does a session's that asks for one.

use super::*;

const LONG: &str = "kinds:\n  mail:\n    ttl: session\n    stalled_after: 6h\n    max_ttl: 12h\n";

fn mail(holder: &str) -> Request {
    Request {
        kind: "mail".into(),
        reason: "watching CI for months".into(),
        holder: holder.into(),
        ..Default::default()
    }
}

fn days(d: i64) -> SignedDuration {
    SignedDuration::from_hours(24 * d)
}

#[test]
fn ttl_session_is_parsed_and_checked() {
    let s = settings::parse(LONG).unwrap();
    let k = &s.kinds["mail"];
    assert!(k.session_long);
    assert_eq!(k.stalled_after, SignedDuration::from_hours(6));
    assert_eq!(k.ttl, settings::DEFAULT_TTL, "a script's lease keeps the default TTL");
    let k = &settings::parse("kinds:\n  mail:\n    ttl: session\n").unwrap().kinds["mail"];
    assert_eq!(k.stalled_after, settings::DEFAULT_STALLED_AFTER);
    let e = settings::parse("kinds:\n  b:\n    ttl: 2h\n    stalled_after: 1h\n").unwrap_err();
    assert!(e.contains("only for a kind with ttl: session"), "{e}");
    assert!(!super::s().kinds["build-server"].session_long);
    let e = settings::parse("kinds:\n  b:\n    slots: 1\n    ttl: session\n").unwrap_err();
    assert!(e.contains("ttl: session is for kinds without slots"), "{e}");
}

#[test]
fn a_kind_back_on_a_ttl_gives_its_session_long_leases_one() {
    let s = settings::parse(LONG).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, mail("coord@agents"), t0()).unwrap();
    let f = fleet(&[("agents", "coord", "working", t0())]);
    let back = settings::parse("kinds:\n  mail:\n    ttl: 3h\n").unwrap();
    assert!(ended(&e.tick(&back, Some(&f), t0() + days(2))).is_empty());
    let l = e.get(a).unwrap();
    assert!(!l.session_long);
    assert_eq!(l.expires_at, Some(t0() + days(2) + SignedDuration::from_hours(3)));
    assert_eq!(
        ended(&e.tick(&back, Some(&f), t0() + days(2) + SignedDuration::from_hours(3))),
        vec![(a, EndReason::Expired)]
    );
}

#[test]
fn a_session_long_lease_outlasts_days_of_rest_and_ends_when_stalled() {
    let s = settings::parse(LONG).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, ch) = e.acquire(&s, mail("coord@agents"), t0()).unwrap();
    assert_eq!(started(&ch), vec![a]);
    let l = e.get(a).unwrap();
    assert!(l.session_long && l.expires_at.is_none(), "no TTL: {l:?}");
    // Idle for days between events, waking for each one: it keeps the lease (no TTL, and resting isn't idle).
    let f = fleet(&[("agents", "coord", "idle", t0() + mins(5))]);
    assert!(ended(&e.tick(&s, Some(&f), t0() + days(40))).is_empty());
    assert!(e.get(a).unwrap().resting_since.is_none(), "its rests aren't counted as room nobody uses");
    let f = fleet(&[("agents", "coord", "working", t0() + days(40))]);
    assert!(ended(&e.tick(&s, Some(&f), t0() + days(41))).is_empty());
    // Blocked on a prompt nobody answers: it keeps the lease for stalled_after, counted from when it blocked.
    let blocked_at = t0() + days(41);
    let f = fleet(&[("agents", "coord", "blocked", blocked_at)]);
    assert!(ended(&e.tick(&s, Some(&f), blocked_at + mins(359))).is_empty());
    assert_eq!(ended(&e.tick(&s, Some(&f), blocked_at + mins(360))), vec![(a, EndReason::Stalled)]);
}

#[test]
fn a_session_long_lease_still_ends_with_its_session() {
    let s = settings::parse(LONG).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, mail("coord@agents"), t0()).unwrap();
    let mut f = fleet(&[]);
    f.online.insert("agents".into());
    assert!(ended(&e.tick(&s, Some(&f), t0() + days(3))).is_empty(), "the grace first");
    assert_eq!(ended(&e.tick(&s, Some(&f), t0() + days(3) + mins(3))), vec![(a, EndReason::SessionGone)]);
}

#[test]
fn a_script_or_a_session_asking_for_a_ttl_keeps_one() {
    let s = settings::parse(LONG).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let mut script = mail("-@agents");
    script.fallback_pid = Some(4242);
    let (p, _) = e.acquire(&s, script, t0()).unwrap();
    let l = e.get(p).unwrap();
    assert!(!l.session_long);
    assert_eq!(l.expires_at, Some(t0() + settings::DEFAULT_TTL));
    let mut asked = mail("fixer@agents");
    asked.ttl = Some(mins(90));
    let (q, _) = e.acquire(&s, asked, t0()).unwrap();
    let l = e.get(q).unwrap();
    assert!(!l.session_long);
    assert_eq!(l.expires_at, Some(t0() + mins(90)));
    // Such a lease is idle-limited as usual (and the script's, with no keeper attached here, ends with its process).
    let f = fleet(&[("agents", "fixer", "idle", t0())]);
    assert_eq!(ended(&e.tick(&s, Some(&f), t0() + mins(30))), vec![(p, EndReason::ProcessGone), (q, EndReason::Idle)]);
}

#[test]
fn a_session_long_lease_shows_it_has_no_end_time() {
    let s = settings::parse(LONG).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, mail("coord@agents"), t0()).unwrap();
    let v = serde_json::to_value(e.get(a).unwrap()).unwrap();
    assert_eq!(v["sessionLong"], true);
    assert!(v.get("expiresAt").is_none());
    // Others see that it lasts with its session, as they see when another ends.
    assert_eq!(runner::public(&v)["sessionLong"], true);
    let mut hidden = v.clone();
    runner::hide(&mut hidden);
    assert_eq!(hidden["sessionLong"], true);
}

#[test]
fn a_session_long_leases_start_message_says_how_long_it_lasts() {
    let s = settings::parse(LONG).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let mut r = mail("coord@agents");
    r.reason = "watching CI while my session runs.".into();
    let (a, _) = e.acquire(&s, r, t0()).unwrap();
    let text = runner::started_text(e.get(a).unwrap());
    assert!(
        text.contains("has started (while your session works): watching CI while my session runs. Release"),
        "{text}"
    );
    assert!(!text.contains("..") && !text.contains("until"), "{text}");
    // One with an end time names it.
    let mut r = mail("script@agents");
    r.ttl = Some(SignedDuration::from_hours(1));
    let (b, _) = e.acquire(&s, r, t0()).unwrap();
    let text = runner::started_text(e.get(b).unwrap());
    assert!(text.contains("(until ") && text.contains(" at the latest): watching CI for months. Release"), "{text}");
}
