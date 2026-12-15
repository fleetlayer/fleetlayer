use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use async_trait::async_trait;
use fleetlayer_protocol::ext::{Event, Reading};
use fleetlayer_protocol::link::AccessDecision;
use fleetlayer_protocol::rpc::RpcError;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};

use crate::engine::*;
use crate::runner::{self, Authority, Paths};
use crate::settings::{self, Settings, payload_key};

#[path = "people_tests.rs"]
mod people;
#[path = "session_long_tests.rs"]
mod session_long;
#[path = "wake_tests.rs"]
mod wake;

const SETTINGS: &str = r#"
kinds:
  build-server:
    slots: 2
    ttl: 2h
    idle: 30m
  gmail-filter:
    approval: true
    ttl: 24h
    max_per_holder: 2
    events: leases
    payload:
      required: [account, query]
      fields:
        account: '^[a-z0-9_-]{1,40}$'
        query: 'from:\S+'
"#;

fn s() -> Settings {
    settings::parse(SETTINGS).unwrap()
}

fn t0() -> Timestamp {
    "2026-11-28T12:00:00Z".parse().unwrap()
}

fn mins(m: i64) -> SignedDuration {
    SignedDuration::from_mins(m)
}

fn build(holder: &str, wait: bool) -> Request {
    Request {
        kind: "build-server".into(),
        reason: "cargo test for leases".into(),
        holder: holder.into(),
        wait,
        ..Default::default()
    }
}

fn started(changes: &[Change]) -> Vec<u64> {
    changes.iter().filter_map(|c| if let Change::Started { lease, .. } = c { Some(lease.id) } else { None }).collect()
}

fn ended(changes: &[Change]) -> Vec<(u64, EndReason)> {
    changes
        .iter()
        .filter_map(|c| if let Change::Ended { ended, .. } = c { Some((ended.lease.id, ended.why)) } else { None })
        .collect()
}

fn fleet(sessions: &[(&str, &str, &str, Timestamp)]) -> FleetView {
    let mut f = FleetView::default();
    for (node, tab, status, since) in sessions {
        f.online.insert(node.to_string());
        f.sessions.insert(
            (node.to_string(), tab.to_string()),
            SessionInfo {
                resting: matches!(*status, "idle" | "done" | "blocked"),
                blocked: *status == "blocked",
                since: Some(*since),
            },
        );
    }
    f
}

#[test]
fn settings_are_checked_all_at_once() {
    let bad = r#"
kinds:
  Bad Name: { slots: 1 }
  zero: { slots: 0 }
  short: { ttl: 10s }
  approve: { approval: true }
  long: { ttl: 2d, max_ttl: 1d }
"#;
    let e = settings::parse(bad).unwrap_err();
    for want in ["'Bad Name'", "'zero'", "'short'", "'approve'", "'long'"] {
        assert!(e.contains(want), "{want} in {e}");
    }
    let s = s();
    assert_eq!(s.kinds["build-server"].slots, Some(2));
    assert_eq!(s.kinds["gmail-filter"].stuck_after, SignedDuration::from_hours(24), "defaults to the ttl");
    assert!(settings::parse("").unwrap().kinds.is_empty());
}

#[test]
fn payloads_are_checked_and_keyed_whatever_their_order() {
    let k = &s().kinds["gmail-filter"];
    let a = k.check_payload(Some(&json!({"account": "work", "query": "from:ci@example.com"}))).unwrap().unwrap();
    let b = k.check_payload(Some(&json!({"query": "from:ci@example.com", "account": "work"}))).unwrap().unwrap();
    assert_eq!(payload_key(&a), payload_key(&b));
    assert_eq!(payload_key(&a).len(), 16);
    for (p, want) in [
        (json!({"account": "work"}), "needs 'query'"),
        (json!({"account": "work", "query": "label:x"}), "doesn't match"),
        (json!({"account": "work", "query": "from:x", "extra": "y"}), "isn't one of"),
        (json!({"account": 3, "query": "from:x"}), "must be a string"),
    ] {
        let e = k.check_payload(Some(&p)).unwrap_err();
        assert!(e.contains(want), "{p}: {e}");
    }
    assert!(k.check_payload(None).unwrap_err().contains("needs a payload"));
    assert!(
        s().kinds["build-server"].check_payload(Some(&json!({"a": "b"}))).unwrap_err().contains("takes no payload")
    );
}

/// Each lease gets a fencing number when it starts, higher than any before it, even from a state file started afresh;
/// a check holds only for the lease's own number while it's held and not run out (sc-9592).
#[test]
fn fencing_numbers_rise_and_a_check_holds_only_for_the_current_holder() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (b, _) = e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    let fence = |e: &Engine, id: u64| e.get(id).and_then(|l| l.fence);
    let (fa, fb) = (fence(&e, a).unwrap(), fence(&e, b).unwrap());
    assert!(fb > fa, "{fa} then {fb}");
    assert!(fa >= u64::try_from(t0().as_millisecond()).unwrap(), "at least the time: a new state file can't go back");
    assert_eq!(fence(&e, c), None, "waiting: no number yet");
    assert_eq!(e.check(a, fa, t0()), Ok(()));
    assert!(e.check(a, fb, t0()).unwrap_err().contains("not"), "another lease's number");
    assert!(e.check(c, fb, t0()).unwrap_err().contains("isn't held"));
    // a ends; c starts with a higher number, and a's number no longer holds.
    let ch = e.release(&s, a, Some("a@laptop"), t0() + mins(1)).unwrap();
    assert_eq!(started(&ch), vec![c]);
    let fc = fence(&e, c).unwrap();
    assert!(fc > fb);
    assert!(e.check(a, fa, t0() + mins(1)).unwrap_err().contains("ended"));
    assert!(e.check(99, 1, t0()).unwrap_err().contains("no lease #99"));
    // Past its limit, before the tick that ends it: no longer current.
    assert!(e.check(b, fb, t0() + mins(3 * 60)).unwrap_err().contains("ran out"));
    // The numbers survive a restart, and a state file started afresh still gives higher ones (from the clock).
    let saved: State = serde_json::from_str(&serde_json::to_string(&e.state).unwrap()).unwrap();
    assert_eq!(saved.last_fence, fc);
    let mut fresh = Engine::new(State::default(), t0() + mins(5));
    let (d, _) = fresh.acquire(&s, build("d@laptop", false), t0() + mins(5)).unwrap();
    assert!(fence(&fresh, d).unwrap() > fc);
}

/// A waiter nobody waits on any more (its process died, or it's still reconnecting after the authority restarted)
/// keeps its place but isn't given a slot: the next one who's there gets it. A dead one leaves the line after the
/// grace (sc-8644).
#[test]
fn a_waiter_nobody_waits_on_isnt_given_a_slot() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (_b, _) = e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let tied = |holder: &str| Request { tie: Some(Tie::Process { pid: 4242 }), ..build(holder, true) };
    let (c, _) = e.acquire(&s, tied("-@agents"), t0()).unwrap();
    let (d, _) = e.acquire(&s, build("d@laptop", true), t0() + mins(1)).unwrap();
    assert!(e.attach(c) && e.attach(d));
    // c's process goes (its connection closes); a minute later a slot frees: d, who's there, gets it.
    e.detach(&s, c, t0() + mins(2));
    let ch = e.release(&s, a, Some("a@laptop"), t0() + mins(3)).unwrap();
    assert_eq!(started(&ch), vec![d]);
    assert_eq!(e.position(c), Some(1), "it keeps its place");
    // Nobody came back for it: it leaves the line after the grace.
    let ch = e.tick(&s, None, t0() + mins(2) + PROCESS_GRACE + mins(1));
    assert!(ended(&ch).iter().any(|(id, _)| *id == c), "{:?}", ended(&ch));
    assert!(e.get(c).is_none_or(|l| l.phase != Phase::Waiting));
}

/// A priority request (a deploy someone is waiting on) goes ahead of everyone waiting, never ahead of a holder, and
/// only for a caller the settings' `priority:` list names (sc-8636).
#[test]
fn a_priority_request_goes_to_the_front_of_the_line_and_only_for_whom_the_settings_allow() {
    let s = settings::parse(&format!("{SETTINGS}priority: [\"-@agents\", \"deploy@*\"]\n")).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (b, _) = e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    let (d, _) = e.acquire(&s, build("d@laptop", true), t0() + mins(1)).unwrap();
    // Someone the list doesn't name can't jump.
    let jump = |holder: &str| Request { priority: true, fallback_pid: Some(4242), ..build(holder, true) };
    match e.acquire(&s, jump("c2@laptop"), t0() + mins(2)) {
        Err(Refusal::Invalid(why)) => assert!(why.contains("may not ask for priority"), "{why}"),
        other => panic!("{other:?}"),
    }
    // The deployer's script can: it's first in line, behind the holders.
    let (p, _) = e.acquire(&s, jump("-@agents"), t0() + mins(3)).unwrap();
    assert!(e.attach(p), "its caller waits on it, as `lease run` does");
    assert_eq!(e.get(p).unwrap().phase, Phase::Waiting, "never ahead of a holder");
    assert_eq!((e.position(p), e.position(c), e.position(d)), (Some(1), Some(2), Some(3)));
    // A slot frees: the priority request takes it.
    let ch = e.release(&s, a, Some("a@laptop"), t0() + mins(4)).unwrap();
    assert_eq!(started(&ch), vec![p]);
    assert_eq!((e.position(c), e.position(d)), (Some(1), Some(2)));
    // Two priority requests go in the order they came.
    let (q, _) = e.acquire(&s, jump("deploy@server"), t0() + mins(5)).unwrap();
    let (r, _) = e.acquire(&s, jump("-@agents"), t0() + mins(6)).unwrap();
    assert_eq!((e.position(q), e.position(r), e.position(c)), (Some(1), Some(2), Some(3)));
    let _ = b;
}

#[test]
fn slots_are_handed_out_first_come_first_served() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let (a, ch) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    assert_eq!(started(&ch), vec![a]);
    let (b, _) = e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    assert_eq!(e.get(b).unwrap().phase, Phase::Held);
    // Full: without --wait it's refused, naming who holds.
    match e.acquire(&s, build("c@laptop", false), t0()) {
        Err(Refusal::Busy { holders, waiting, .. }) => {
            assert_eq!(holders.len(), 2);
            assert!(holders[0].contains("a@laptop") && holders[0].contains("cargo test"), "{holders:?}");
            assert_eq!(waiting, 0);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(e.state.leases.len(), 2, "a refused request leaves nothing behind");
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    let (d, _) = e.acquire(&s, build("d@server", true), t0() + mins(1)).unwrap();
    assert_eq!((e.position(c), e.position(d)), (Some(1), Some(2)));
    // b releases: c, the first in line, gets the slot; d moves up.
    let ch = e.release(&s, b, Some("b@laptop"), t0() + mins(5)).unwrap();
    assert_eq!(ended(&ch), vec![(b, EndReason::Released)]);
    assert_eq!(started(&ch), vec![c]);
    assert_eq!(e.position(d), Some(1));
    // Only its holder may release it: not another node, not another session on its node.
    assert!(e.release(&s, a, Some("x@server"), t0()).unwrap_err().contains("only its holder"));
    assert!(e.release(&s, a, Some("other-tab@laptop"), t0()).unwrap_err().contains("a@laptop's"));
    e.release(&s, a, Some("a@laptop"), t0()).unwrap();
    assert_eq!(e.get(d).unwrap().phase, Phase::Held);
    // Releasing your own again is fine; someone else's that ended is refused, naming whose it was.
    assert!(e.release(&s, a, Some("a@laptop"), t0()).unwrap().is_empty());
    assert!(e.release(&s, a, Some("c@laptop"), t0()).unwrap_err().contains("was a@laptop's"));
    // The node's admin (no caller) may release any; a script on the node releases its own (`-@laptop`).
    e.release(&s, d, None, t0()).unwrap();
    let script = Request { tie: Some(Tie::Process { pid: 4242 }), ..build("-@laptop", false) };
    let (x, _) = e.acquire(&s, script, t0()).unwrap();
    e.release(&s, x, Some("-@laptop"), t0()).unwrap();
    assert!(e.release(&s, 999, None, t0()).is_err());
}

/// Held-but-idle time: a lease held while its session rests counts it, and a wait behind such a holder isn't a real
/// wait (more room wouldn't have saved it).
#[test]
fn held_but_idle_time_is_counted_apart_from_real_waits() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (_b, _) = e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    // a's session goes idle 5 minutes in; c waits from 6 minutes.
    e.tick(
        &s,
        Some(&fleet(&[("laptop", "a", "idle", t0() + mins(5)), ("laptop", "b", "working", t0())])),
        t0() + mins(6),
    );
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0() + mins(6)).unwrap();
    e.tick(
        &s,
        Some(&fleet(&[
            ("laptop", "a", "idle", t0() + mins(5)),
            ("laptop", "b", "working", t0()),
            ("laptop", "c", "working", t0()),
        ])),
        t0() + mins(16),
    );
    assert_eq!(e.held_idle_secs("build-server", t0(), t0() + mins(16)), 11 * 60);
    assert!(e.real_waits("build-server", t0(), mins(5), t0() + mins(16)).is_empty(), "behind an idle holder");
    // a releases at 20: c starts; its wait is recorded as behind an idle holder.
    e.release(&s, a, Some("a@laptop"), t0() + mins(20)).unwrap();
    assert_eq!(e.get(c).unwrap().phase, Phase::Held);
    assert!(e.state.waits.back().unwrap().behind_idle);
    assert_eq!(e.held_idle_secs("build-server", t0(), t0() + mins(20)), 15 * 60, "a's idle time, to its end");
    assert_eq!(e.held_idle_secs("build-server", t0(), t0() + mins(40)), 15 * 60, "and no more after it");
    // A wait with every holder at work is a real one.
    let (d, _) = e.acquire(&s, build("d@laptop", true), t0() + mins(21)).unwrap();
    e.tick(
        &s,
        Some(&fleet(&[
            ("laptop", "b", "working", t0()),
            ("laptop", "c", "working", t0()),
            ("laptop", "d", "working", t0()),
        ])),
        t0() + mins(35),
    );
    let real = e.real_waits("build-server", t0(), mins(10), t0() + mins(35));
    assert_eq!(real, vec![("d@laptop".to_string(), 14 * 60)]);
    let _ = d;
}

const PER: &str = r#"
kinds:
  component:
    slots: 1
    per: component
    payload:
      required: [component]
      fields:
        component: '[a-z0-9_-]{1,40}(/[a-z0-9_-]{1,40})?'
"#;

fn claim(holder: &str, component: &str, wait: bool) -> Request {
    Request {
        kind: "component".into(),
        reason: "plan and apply".into(),
        holder: holder.into(),
        payload: Some(json!({ "component": component })),
        wait,
        ..Default::default()
    }
}

/// Two processes of one session asking for the same claim, each tied to itself: the second waits its turn rather than
/// getting the first's lease (3 Dec 2026: two merge scripts in one session both "held" main-merge). The same process
/// asking again, or a session-tied request, still gets the lease it has.
#[test]
fn a_lease_tied_to_a_process_isnt_handed_to_another_process_of_the_session() {
    let s = settings::parse(PER).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let tied =
        |pid: u32| Request { tie: Some(Tie::Process { pid }), ..claim("visualci features@agents", "main", true) };
    let (a, ch) = e.acquire(&s, tied(100), t0()).unwrap();
    assert_eq!(started(&ch), vec![a]);
    let (b, ch) = e.acquire(&s, tied(200), t0()).unwrap();
    assert_ne!(a, b, "another process: a lease of its own");
    assert!(started(&ch).is_empty());
    assert_eq!(e.get(b).unwrap().phase, Phase::Waiting, "it waits its turn");
    assert!(e.attach(b), "its caller waits on it, as `acquire --wait` does");
    assert_eq!(e.acquire(&s, tied(100), t0()).unwrap().0, a, "the same process: the lease it has");
    let ch = e.release(&s, a, Some("visualci features@agents"), t0() + mins(1)).unwrap();
    assert_eq!(started(&ch), vec![b], "its turn once the first is released");
}

#[test]
fn slots_counted_per_field_make_a_lock_per_named_thing() {
    let s = settings::parse(PER).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, ch) = e.acquire(&s, claim("a@laptop", "racks/us", false), t0()).unwrap();
    assert_eq!(started(&ch), vec![a]);
    assert_eq!(e.get(a).unwrap().group.as_deref(), Some("racks/us"));
    // Another component doesn't wait
    let (b, ch) = e.acquire(&s, claim("b@laptop", "racks/eu", false), t0()).unwrap();
    assert_eq!(started(&ch), vec![b]);
    // The same one does, naming only its own holder
    match e.acquire(&s, claim("c@laptop", "racks/us", false), t0()) {
        Err(Refusal::Busy { holders, waiting, .. }) => {
            assert_eq!(holders.len(), 1, "{holders:?}");
            assert!(holders[0].contains("a@laptop"), "{holders:?}");
            assert_eq!(waiting, 0);
        }
        other => panic!("{other:?}"),
    }
    let (c, _) = e.acquire(&s, claim("c@laptop", "racks/us", true), t0()).unwrap();
    let (d, ch) = e.acquire(&s, claim("d@laptop", "dns", true), t0() + mins(1)).unwrap();
    // d's component is free: it starts at once, past c who waits on another one
    assert_eq!(started(&ch), vec![d]);
    let (f, _) = e.acquire(&s, claim("f@laptop", "racks/eu", true), t0() + mins(2)).unwrap();
    assert_eq!((e.position(c), e.position(f)), (Some(1), Some(1)), "each component has its own line");
    assert_eq!(e.holders_for(c).len(), 1);
    // a releases racks/us: c starts; f still waits for b
    let ch = e.release(&s, a, Some("a@laptop"), t0() + mins(5)).unwrap();
    assert_eq!(started(&ch), vec![c]);
    assert_eq!(e.get(f).unwrap().phase, Phase::Waiting);
    let ch = e.release(&s, b, Some("b@laptop"), t0() + mins(6)).unwrap();
    assert_eq!(started(&ch), vec![f]);
}

#[test]
fn a_per_value_has_one_spelling() {
    let s = settings::parse(PER).unwrap();
    let k = &s.kinds["component"];
    let a = k.check_payload(Some(&json!({"component": " ./Racks//US/ "}))).unwrap().unwrap();
    assert_eq!(a["component"], "racks/us");
    let b = k.check_payload(Some(&json!({"component": "racks/us"}))).unwrap().unwrap();
    assert_eq!(payload_key(&a), payload_key(&b), "the same lock, and the same approval");
    let mut e = Engine::new(State::default(), t0());
    let (x, _) = e.acquire(&s, claim("a@laptop", "Racks/US", false), t0()).unwrap();
    assert_eq!(e.get(x).unwrap().group.as_deref(), Some("racks/us"));
    assert!(matches!(e.acquire(&s, claim("b@laptop", "racks//us", false), t0()), Err(Refusal::Busy { .. })));
}

#[test]
fn leases_from_before_per_count_against_every_group() {
    let before = settings::parse(
        r#"
kinds:
  component:
    slots: 1
    payload:
      required: [component]
      fields:
        component: '[a-z0-9_-]{1,40}(/[a-z0-9_-]{1,40})?'
"#,
    )
    .unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&before, claim("a@laptop", "racks/us", false), t0()).unwrap();
    // Its field was renamed since: it has no group under the settings now
    e.state.leases.get_mut(&a).unwrap().payload = Some(json!({"module": "racks/us"}));
    let now = settings::parse(PER).unwrap();
    // A group-less held lease holds every group's one slot
    let (b, ch) = e.acquire(&now, claim("b@laptop", "dns", true), t0()).unwrap();
    assert!(started(&ch).is_empty(), "it waits for the lease from before");
    let ch = e.release(&now, a, Some("a@laptop"), t0() + mins(1)).unwrap();
    assert_eq!(started(&ch), vec![b]);
}

#[test]
fn a_stuck_line_is_reported_per_group() {
    let s = settings::parse(&PER.replace("slots: 1", "slots: 1\n    stuck_after: 30m")).unwrap();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, claim("a@laptop", "racks/us", false), t0()).unwrap();
    e.acquire(&s, claim("b@laptop", "dns", false), t0()).unwrap();
    e.acquire(&s, claim("c@laptop", "racks/us", true), t0()).unwrap();
    let stuck = e.stuck(&s, t0() + mins(31));
    assert_eq!(stuck.len(), 1, "{stuck:?}");
    assert_eq!((stuck[0].0.as_str(), stuck[0].1.as_str()), ("component", "component racks/us"));
    assert!(stuck[0].3[0].contains("a@laptop"), "{stuck:?}");
}

#[test]
fn a_long_queue_that_keeps_moving_isnt_stuck() {
    let s = settings::parse(&PER.replace("slots: 1", "slots: 1\n    stuck_after: 30m")).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, claim("a@laptop", "racks/us", false), t0()).unwrap();
    let (b, _) = e.acquire(&s, claim("b@laptop", "racks/us", true), t0()).unwrap();
    e.acquire(&s, claim("c@laptop", "racks/us", true), t0()).unwrap();
    // The slot changes hands at 20 minutes: c has been in line 40 minutes at 40, but the queue moved 20 minutes ago
    e.release(&s, a, Some("a@laptop"), t0() + mins(20)).unwrap();
    assert!(e.stuck(&s, t0() + mins(40)).is_empty(), "it moved 20 minutes ago");
    // Nothing changes hands for 30 minutes after that: stuck, counted from the handover
    let stuck = e.stuck(&s, t0() + mins(51));
    assert_eq!(stuck.len(), 1, "{stuck:?}");
    assert_eq!(stuck[0].2, t0() + mins(20));
    assert!(stuck[0].3[0].contains("b@laptop"), "{stuck:?}");
    let _ = b;
}

#[test]
fn per_needs_slots_and_a_required_field() {
    let e = settings::parse(
        r#"
kinds:
  noslots: { per: x, payload: { required: [x], fields: { x: '.*' } } }
  notrequired: { slots: 1, per: x, payload: { fields: { x: '.*' } } }
  nopattern: { slots: 1, per: x, payload: { required: [x], others: true } }
"#,
    )
    .unwrap_err();
    assert!(e.contains("'nopattern'") && e.contains("needs a pattern"), "{e}");
    assert!(e.contains("'noslots'") && e.contains("needs slots"), "{e}");
    assert!(e.contains("'notrequired'") && e.contains("required fields"), "{e}");
}

#[test]
fn a_waiting_session_that_stops_waiting_leaves_the_queue() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    assert!(e.attach(c));
    let ch = e.detach(&s, c, t0() + mins(1));
    assert_eq!(ended(&ch), vec![(c, EndReason::Cancelled)]);
    assert!(e.get(c).is_none());
}

#[test]
fn leases_end_at_their_ttl() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let mut r = build("a@laptop", false);
    r.ttl = Some(mins(30));
    let (a, _) = e.acquire(&s, r, t0()).unwrap();
    assert_eq!(e.get(a).unwrap().expires_at, Some(t0() + mins(30)));
    let f = fleet(&[("laptop", "a", "working", t0())]);
    assert!(ended(&e.tick(&s, Some(&f), t0() + mins(29))).is_empty());
    assert_eq!(ended(&e.tick(&s, Some(&f), t0() + mins(30))), vec![(a, EndReason::Expired)]);
    // Longer than the kind allows is refused.
    let mut r = build("a@laptop", false);
    r.ttl = Some(SignedDuration::from_hours(25));
    assert!(matches!(e.acquire(&s, r, t0()), Err(Refusal::Invalid(m)) if m.contains("longer than")));
}

#[test]
fn a_session_holder_that_dies_or_idles_loses_its_lease() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (b, _) = e.acquire(&s, build("b@server", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    // a's session stops running: gone after the grace, and c moves up. b's node goes offline: longer grace.
    let mut f = fleet(&[("laptop", "c", "working", t0())]);
    f.online.insert("laptop".into());
    assert!(ended(&e.tick(&s, Some(&f), t0() + mins(1))).is_empty());
    let ch = e.tick(&s, Some(&f), t0() + mins(3));
    assert_eq!(ended(&ch), vec![(a, EndReason::SessionGone)]);
    assert_eq!(started(&ch), vec![c]);
    let ch = e.tick(&s, Some(&f), t0() + mins(6));
    assert_eq!(ended(&ch), vec![(b, EndReason::NodeGone)]);
    // c goes idle: it keeps the lease for its idle limit, counted from when it went idle.
    let f = fleet(&[("laptop", "c", "idle", t0() + mins(10))]);
    assert!(ended(&e.tick(&s, Some(&f), t0() + mins(39))).is_empty());
    assert_eq!(ended(&e.tick(&s, Some(&f), t0() + mins(40))), vec![(c, EndReason::Idle)]);
    // Without the fleet (not linked), sessions are left alone.
    let (d, _) = e.acquire(&s, build("d@laptop", false), t0() + mins(41)).unwrap();
    assert!(ended(&e.tick(&s, None, t0() + mins(100))).is_empty());
    assert!(e.get(d).is_some());
}

#[test]
fn a_session_seen_again_within_the_grace_keeps_its_lease() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let mut gone = FleetView::default();
    gone.online.insert("laptop".into());
    e.tick(&s, Some(&gone), t0() + mins(1));
    e.tick(&s, Some(&fleet(&[("laptop", "a", "working", t0())])), t0() + mins(2));
    e.tick(&s, Some(&gone), t0() + mins(3));
    assert!(e.get(a).is_some(), "the grace starts again after it was seen");
}

#[test]
fn a_script_ties_its_lease_to_a_process_kept_by_a_connection() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    // A script (no session) must name a process.
    assert!(matches!(e.acquire(&s, build("-@laptop", false), t0()), Err(Refusal::Invalid(m)) if m.contains("--pid")));
    let mut r = build("-@laptop", false);
    r.tie = Some(Tie::Session);
    r.fallback_pid = Some(4242);
    let (a, _) = e.acquire(&s, r, t0()).unwrap();
    assert_eq!(e.get(a).unwrap().tie, Tie::Process { pid: 4242 });
    // Its keeper connects within the grace and holds it for hours, sessions or not.
    assert!(e.attach(a));
    assert!(ended(&e.tick(&s, Some(&FleetView::default()), t0() + mins(90))).is_empty());
    // The keeper goes away: the lease ends after the grace.
    e.detach(&s, a, t0() + mins(91));
    assert!(ended(&e.tick(&s, None, t0() + mins(92))).is_empty());
    assert_eq!(ended(&e.tick(&s, None, t0() + mins(93))), vec![(a, EndReason::ProcessGone)]);
}

#[test]
fn after_a_restart_keepers_have_the_grace_to_come_back() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let mut r = build("-@laptop", false);
    r.fallback_pid = Some(7);
    let (a, _) = e.acquire(&s, r, t0()).unwrap();
    e.attach(a);
    let saved = serde_json::to_string(&e.state).unwrap();
    let mut e = Engine::new(serde_json::from_str(&saved).unwrap(), t0() + mins(60));
    assert_eq!(e.get(a).unwrap().attached, 0);
    assert!(ended(&e.tick(&s, None, t0() + mins(61))).is_empty());
    e.attach(a);
    assert!(ended(&e.tick(&s, None, t0() + mins(70))).is_empty());
}

fn filter(holder: &str, query: &str) -> Request {
    Request {
        kind: "gmail-filter".into(),
        payload: Some(json!({"account": "work", "query": query})),
        reason: "watching CI myself while I fix it".into(),
        holder: holder.into(),
        ..Default::default()
    }
}

#[test]
fn approval_kinds_ask_first_and_share_a_claim() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let (a, ch) = e.acquire(&s, filter("a@laptop", "from:ci@example.com"), t0()).unwrap();
    assert!(ch.is_empty());
    assert_eq!(e.get(a).unwrap().phase, Phase::Asking, "asking doesn't need --wait");
    // Asking again for the same claim gets the same lease.
    assert_eq!(e.acquire(&s, filter("a@laptop", "from:ci@example.com"), t0()).unwrap().0, a);
    e.asked(a, Some("waiting for the person to approve request r1".into()), None, t0());
    let ch = e.approved(&s, a, t0() + mins(5));
    assert!(matches!(&ch[..], [Change::Started { first_of_key: true, .. }]), "{ch:?}");
    // Another session, the same claim: started too, not first.
    let (b, _) = e.acquire(&s, filter("b@server", "from:ci@example.com"), t0()).unwrap();
    let ch = e.approved(&s, b, t0() + mins(6));
    assert!(matches!(&ch[..], [Change::Started { first_of_key: false, .. }]), "{ch:?}");
    // a ends: not the last of its claim. b ends: the last, so the filter goes.
    let ch = e.release(&s, a, Some("a@laptop"), t0() + mins(7)).unwrap();
    assert!(matches!(&ch[..], [Change::Ended { last_of_key: false, was_held: true, .. }]), "{ch:?}");
    let ch = e.release(&s, b, Some("b@server"), t0() + mins(8)).unwrap();
    assert!(matches!(&ch[..], [Change::Ended { last_of_key: true, .. }]), "{ch:?}");
    // A refusal ends it; nobody answering within a day ends it.
    let (c, _) = e.acquire(&s, filter("a@laptop", "from:x@example.com"), t0()).unwrap();
    let ch = e.asked(c, None, Some("the person refused request r2".into()), t0());
    assert!(matches!(&ch[..], [Change::Ended { was_held: false, .. }]));
    assert_eq!(e.ended(c).unwrap().why, EndReason::Refused);
    let (d, _) = e.acquire(&s, filter("a@laptop", "from:y@example.com"), t0()).unwrap();
    let f = fleet(&[("laptop", "a", "idle", t0())]);
    assert!(e.tick(&s, Some(&f), t0() + mins(60)).is_empty(), "asking isn't idle");
    assert_eq!(ended(&e.tick(&s, Some(&f), t0() + mins(24 * 60))), vec![(d, EndReason::NotApproved)]);
    // At most two per holder.
    e.acquire(&s, filter("z@laptop", "from:1@example.com"), t0()).unwrap();
    e.acquire(&s, filter("z@laptop", "from:2@example.com"), t0()).unwrap();
    assert!(
        matches!(e.acquire(&s, filter("z@laptop", "from:3@example.com"), t0()), Err(Refusal::Invalid(m)) if m.contains("the most"))
    );
}

#[test]
fn the_queue_reports_stuck_and_unknown_kinds_are_refused() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    assert!(e.stuck(&s, t0() + mins(119)).is_empty());
    assert_eq!(e.stuck(&s, t0() + mins(120)).len(), 1);
    let mut r = build("a@laptop", false);
    r.kind = "nope".into();
    assert!(matches!(e.acquire(&s, r, t0()), Err(Refusal::Invalid(m)) if m.contains("build-server, gmail-filter")));
}

#[test]
fn the_fleet_listing_is_read_for_liveness() {
    let v = json!({
        "nodes": [{"name": "laptop", "online": true}, {"name": "server", "online": false}],
        "sessions": [
            {"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "idle", "statusChangedAt": "2026-11-28T12:00:00Z"}},
            {"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}},
            {"node": "laptop", "ended": "2026-11-28T11:00:00Z", "meta": {"tab": "gone"}},
            {"node": "laptop", "ended": null, "meta": {"tab": "stopped", "running": false}},
        ]
    });
    let f = runner::parse_fleet(&v);
    assert!(f.online.contains("laptop") && !f.online.contains("server"));
    assert!(!f.sessions[&("laptop".into(), "a".into())].resting, "the tab at work counts");
    assert_eq!(f.sessions.len(), 1);
}

// ---------------------------------------------------------------- the authority, through its socket

#[derive(Default)]
struct Fake {
    fleet: StdMutex<Value>,
    decisions: StdMutex<Vec<AccessDecision>>,
    asked: StdMutex<Vec<(String, String, bool)>>,
    events: StdMutex<Vec<Event>>,
    sent: StdMutex<Vec<(String, String)>>,
    statuses: StdMutex<Vec<Option<String>>>,
    readings: StdMutex<Vec<Reading>>,
    unlinked: StdMutex<bool>,
    /// Holders whose sessions `may_read` says no to, and who asked about whom.
    unreadable: StdMutex<Vec<String>>,
    read_asked: StdMutex<Vec<(String, String)>>,
    /// Holders whose sessions `may_close` says no to, and who asked about whom.
    unclosable: StdMutex<Vec<String>>,
    close_asked: StdMutex<Vec<(String, String)>>,
    /// What `latest` answers: capacity and presence readings.
    capacity: StdMutex<Vec<Value>>,
    latest_error: StdMutex<Option<RpcError>>,
}

#[async_trait]
impl runner::Node for Fake {
    async fn fleet(&self) -> Result<Value, RpcError> {
        Ok(self.fleet.lock().unwrap().clone())
    }
    async fn access(&self, who: &str, to: &str, _why: &str, peek: bool) -> Result<AccessDecision, RpcError> {
        self.asked.lock().unwrap().push((who.into(), to.into(), peek));
        let mut d = self.decisions.lock().unwrap();
        Ok(if d.len() > 1 { d.remove(0) } else { d[0].clone() })
    }
    async fn may_close(&self, who: &str, whose: &str) -> Result<bool, RpcError> {
        self.close_asked.lock().unwrap().push((who.into(), whose.into()));
        Ok(!self.unclosable.lock().unwrap().iter().any(|h| h == whose))
    }
    async fn may_read(&self, who: &str, whose: &str) -> Result<bool, RpcError> {
        self.read_asked.lock().unwrap().push((who.into(), whose.into()));
        Ok(!self.unreadable.lock().unwrap().iter().any(|h| h == whose))
    }
    async fn publish(&self, event: Event) -> Result<(), RpcError> {
        if *self.unlinked.lock().unwrap() {
            return Err(RpcError::not_here("server isn't linked to a control plane now"));
        }
        self.events.lock().unwrap().push(event);
        Ok(())
    }
    async fn send(&self, to: &str, text: &str) -> Result<(), RpcError> {
        self.sent.lock().unwrap().push((to.into(), text.into()));
        Ok(())
    }
    fn readings(&self, readings: Vec<Reading>) {
        self.readings.lock().unwrap().extend(readings);
    }
    fn status(&self, problem: Option<String>, _detail: Value) {
        self.statuses.lock().unwrap().push(problem);
    }
    async fn latest(&self, kinds: &[&str]) -> Result<Vec<Value>, RpcError> {
        if let Some(e) = self.latest_error.lock().unwrap().clone() {
            return Err(e);
        }
        let all = self.capacity.lock().unwrap().clone();
        Ok(all.into_iter().filter(|r| kinds.contains(&r["kind"].as_str().unwrap_or(""))).collect())
    }
}

fn decision(allowed: bool, reason: &str) -> AccessDecision {
    AccessDecision { allowed, reason: reason.into(), ..Default::default() }
}

async fn authority(dir: &std::path::Path, fake: Arc<Fake>) -> Arc<Authority> {
    std::fs::write(dir.join("leases.yaml"), SETTINGS).unwrap();
    let paths = Paths { settings: dir.join("leases.yaml"), state_dir: dir.join("state") };
    let a = Authority::open(paths.clone(), "plugin:leases@server".into(), fake).unwrap();
    std::fs::create_dir_all(&paths.state_dir).unwrap();
    let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
    tokio::spawn(a.clone().serve(listener));
    a.round().await;
    a
}

async fn eventually(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("timed out");
}

#[tokio::test]
async fn callers_wait_in_line_through_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": [
        {"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}},
        {"node": "laptop", "ended": null, "meta": {"tab": "b", "status": "working"}},
        {"node": "laptop", "ended": null, "meta": {"tab": "c", "status": "working"}},
    ]});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build-server", "reason": "cargo test for leases"});
    let one = crate::serve::ask(&sock, "acquire", Some("a@laptop"), args.clone(), |_| {}).await.unwrap();
    assert_eq!(one["lease"]["phase"], "held");
    // Its fencing number comes with it, and `check` answers whether that number still holds (sc-9592).
    let (id1, f1) = (one["lease"]["id"].as_u64().unwrap(), one["lease"]["fence"].as_u64().unwrap());
    let ok = crate::serve::ask(&sock, "check", Some("x@server"), json!({"id": id1, "fence": f1}), |_| {}).await;
    assert_eq!(ok.unwrap()["current"], true);
    let stale = crate::serve::ask(&sock, "check", None, json!({"id": id1, "fence": f1 - 1}), |_| {}).await.unwrap();
    assert_eq!(stale["current"], false);
    assert!(stale["why"].as_str().unwrap().contains("not"), "{stale}");
    crate::serve::ask(&sock, "acquire", Some("b@laptop"), args.clone(), |_| {}).await.unwrap();
    let busy = crate::serve::ask(&sock, "acquire", Some("c@laptop"), args.clone(), |_| {}).await.unwrap_err();
    assert!(busy.to_string().contains("busy") && busy.to_string().contains("a@laptop"), "{busy}");
    // c waits; it hears where it is, and gets the slot when a releases.
    let (sock2, mut wait_args) = (sock.clone(), args.clone());
    wait_args["wait"] = json!(true);
    let progress = Arc::new(StdMutex::new(vec![]));
    let p2 = progress.clone();
    let waiter = tokio::spawn(async move {
        crate::serve::ask(&sock2, "acquire", Some("c@laptop"), wait_args, |p| p2.lock().unwrap().push(p.to_string()))
            .await
    });
    eventually(|| !progress.lock().unwrap().is_empty()).await;
    assert!(progress.lock().unwrap()[0].contains("number 1 in line"), "{:?}", progress.lock().unwrap());
    let first = one["lease"]["id"].as_u64().unwrap();
    // Another node can't release it; its holder can.
    let e = crate::serve::ask(&sock, "release", Some("x@server"), json!({"id": first}), |_| {}).await.unwrap_err();
    assert!(e.to_string().contains("only its holder"));
    crate::serve::ask(&sock, "release", Some("a@laptop"), json!({"id": first}), |_| {}).await.unwrap();
    let got = waiter.await.unwrap().unwrap();
    assert_eq!(got["lease"]["holder"], "c@laptop");
    assert_eq!(got["lease"]["phase"], "held");
    // No events for a kind without a channel; no message to a caller that waited on the call.
    assert!(fake.events.lock().unwrap().is_empty());
    assert!(fake.sent.lock().unwrap().is_empty(), "{:?}", fake.sent.lock().unwrap());
    let list = crate::serve::ask(&sock, "list", None, json!({}), |_| {}).await.unwrap();
    let text = crate::list_text(&list);
    assert!(text.contains("build-server: 2 of 2 slots held"), "{text}");
    assert!(text.contains("c@laptop"), "{text}");
    let r = fake.readings.lock().unwrap().iter().rev().find(|r| r.key == "build-server").cloned().unwrap();
    assert_eq!((r.kind.as_str(), r.data["held"].as_u64()), ("lease.kind", Some(2)));
    // Each lease, for the dashboard's Leases page: the two held, and the one released in the last day with how.
    let rows = r.data["leases"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.iter().all(|l| l["phase"] == "held" && l["startedAt"].is_string()), "{rows:?}");
    assert!(rows.iter().any(|l| l["holder"] == "c@laptop"), "{rows:?}");
    let ended = r.data["ended"].as_array().unwrap();
    assert_eq!((ended.len(), ended[0]["id"].as_u64(), ended[0]["why"].as_str()), (1, Some(first), Some("released")));
    assert_eq!(ended[0]["holder"], "a@laptop");
    // Never why (sc-10318): whoever may read the node reads the reading.
    assert!(!serde_json::to_string(&r.data).unwrap().contains("cargo test for leases"), "{}", r.data);
    // The state survives a restart of the authority.
    let saved: State = serde_json::from_slice(&std::fs::read(a.paths.state_file()).unwrap()).unwrap();
    assert_eq!(saved.leases.len(), 2);
}

#[tokio::test]
async fn a_waiting_caller_that_hangs_up_leaves_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [], "sessions": []});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build-server", "reason": "cargo test for leases"});
    crate::serve::ask(&sock, "acquire", Some("a@laptop"), args.clone(), |_| {}).await.unwrap();
    crate::serve::ask(&sock, "acquire", Some("b@laptop"), args.clone(), |_| {}).await.unwrap();
    let mut w = args.clone();
    w["wait"] = json!(true);
    let sock2 = sock.clone();
    let waiter = tokio::spawn(async move { crate::serve::ask(&sock2, "acquire", Some("c@laptop"), w, |_| {}).await });
    eventually(|| a.engine.try_lock().is_ok_and(|e| e.state.leases.len() == 3)).await;
    waiter.abort();
    let _ = waiter.await;
    eventually(|| a.engine.try_lock().is_ok_and(|e| e.state.leases.len() == 2)).await;
}

#[tokio::test]
async fn an_approved_claim_starts_and_ends_with_events() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": [
        {"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}},
    ]});
    let waiting = |reason: &str| AccessDecision { pending: Some("r1".into()), ..decision(false, reason) };
    *fake.decisions.lock().unwrap() = vec![
        waiting("plugin:leases@server needs its person's approval to write ...: waiting for the person to approve"),
        waiting("waiting for the person to approve request r1"),
        decision(true, "allowed"),
    ];
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "gmail-filter", "reason": "watching CI myself while I fix it",
        "payload": {"account": "work", "query": "from:ci@example.com"}});
    let r = crate::serve::ask(&sock, "acquire", Some("a@laptop"), args, |_| {}).await.unwrap();
    assert_eq!(r["lease"]["phase"], "asking");
    let id = r["lease"]["id"].as_u64().unwrap();
    let key = r["lease"]["payloadKey"].as_str().unwrap().to_string();
    eventually(|| !fake.asked.lock().unwrap().is_empty()).await;
    eventually(|| a.engine.try_lock().is_ok_and(|e| e.get(id).and_then(|l| l.approval.clone()).is_some())).await;
    // Each round looks again (an ask runs in the background, one at a time per lease): still waiting, then approved.
    for _ in 0..100 {
        if a.engine.lock().await.get(id).is_some_and(|l| l.phase == Phase::Held) {
            break;
        }
        a.round().await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(a.engine.lock().await.get(id).unwrap().phase, Phase::Held);
    {
        let asked = fake.asked.lock().unwrap();
        assert_eq!(asked[0], ("plugin:leases@server".to_string(), format!("service:leases/gmail-filter/{key}"), false));
        assert!(asked[1].2 && asked[2].2, "later asks only look: {asked:?}");
        assert!(!asked.last().unwrap().2, "the approved use is recorded");
    }
    eventually(|| fake.events.lock().unwrap().len() == 1).await;
    let ev = fake.events.lock().unwrap()[0].clone();
    assert_eq!((ev.channel.as_str(), ev.kind.as_str()), ("leases", "lease.started"));
    // Who holds it and when, never what it claims or why (sc-10318): the applier reads those with `lease list`.
    assert_eq!(ev.body["lease"]["id"].as_u64(), Some(id));
    let (body, summary) = (ev.body.to_string(), ev.summary.clone());
    assert!(ev.body["lease"]["payload"].is_null() && !body.contains("from:ci@example.com"), "{body}");
    assert!(ev.body["lease"]["reason"].is_null() && ev.body["lease"]["payloadKey"].is_null(), "{body}");
    assert!(summary.ends_with("started for a@laptop"), "{summary}");
    assert_eq!(ev.body["firstOfKey"], true);
    // Nobody waited on the call, so the session hears it by message.
    eventually(|| !fake.sent.lock().unwrap().is_empty()).await;
    assert!(fake.sent.lock().unwrap()[0].1.contains("has started"));
    crate::serve::ask(&sock, "release", Some("a@laptop"), json!({"id": id}), |_| {}).await.unwrap();
    eventually(|| fake.events.lock().unwrap().len() == 2).await;
    let ev = fake.events.lock().unwrap()[1].clone();
    assert_eq!(ev.kind, "lease.ended");
    assert_eq!(ev.body["lastOfKey"], true);
    assert_eq!(ev.body["lease"]["why"], "released");
}

#[tokio::test]
async fn a_hold_keeps_a_process_lease_until_it_hangs_up() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [], "sessions": []});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build-server", "reason": "release build of the images", "tie": "session", "pid": 4242});
    let r = crate::serve::ask(&sock, "acquire", Some("-@laptop"), args, |_| {}).await.unwrap();
    assert_eq!(r["lease"]["tie"], json!({"kind": "process", "pid": 4242}));
    let id = r["lease"]["id"].as_u64().unwrap();
    let sock2 = sock.clone();
    let hold =
        tokio::spawn(
            async move { crate::serve::ask(&sock2, "hold", Some("-@laptop"), json!({"id": id}), |_| {}).await },
        );
    eventually(|| a.engine.try_lock().is_ok_and(|e| e.get(id).is_some_and(|l| l.attached == 1))).await;
    // Released elsewhere: the hold answers with how it ended.
    crate::serve::ask(&sock, "release", None, json!({"id": id}), |_| {}).await.unwrap();
    let out = hold.await.unwrap().unwrap();
    assert_eq!(out["ended"]["why"], "released");
}

#[tokio::test]
async fn a_lease_past_its_ttl_tells_its_holder_and_capacity_not_the_nodes_health() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": [
        {"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}}]});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build-server", "reason": "cargo test for leases", "ttl": "2h"});
    let r = crate::serve::ask(&sock, "acquire", Some("a@laptop"), args, |_| {}).await.unwrap();
    let id = r["lease"]["id"].as_u64().unwrap();
    a.engine.lock().await.state.leases.get_mut(&id).unwrap().expires_at = Some(Timestamp::now() - mins(1));
    a.round().await;
    a.round().await;
    // The node's health stays green: nothing is wrong with the authority.
    let last = fake.statuses.lock().unwrap().last().cloned().flatten();
    assert!(last.is_none(), "{last:?}");
    // The holder hears it, with its TTL and what to do next time.
    eventually(|| {
        fake.sent.lock().unwrap().iter().any(|(to, t)| to == "a@laptop" && t.contains("ran into its TTL of 2h"))
    })
    .await;
    let sent = fake.sent.lock().unwrap().clone();
    let (_, text) = sent.iter().find(|(_, t)| t.contains("ran into its TTL")).unwrap();
    assert!(text.contains(&format!("lease #{id}")) && text.contains("--ttl"), "{text}");
    // And whoever watches capacity hears it as lease.expired, once.
    eventually(|| fake.events.lock().unwrap().iter().any(|e| e.kind == "lease.expired")).await;
    let events = fake.events.lock().unwrap().clone();
    let expired: Vec<_> = events.iter().filter(|e| e.kind == "lease.expired").collect();
    assert_eq!(expired.len(), 1);
    let e = expired[0];
    assert_eq!((e.channel.as_str(), e.subject.as_deref()), ("capacity", Some("build-server")));
    assert_eq!(e.body["ttlSecs"], 7200);
    assert_eq!(e.body["lease"]["id"].as_u64(), Some(id));
}

#[test]
fn the_expired_message_says_how_long_it_was_held() {
    let mut e = Engine::new(State::default(), t0());
    let mut r = build("a@laptop", false);
    r.ttl = Some(mins(30));
    let (id, _) = e.acquire(&s(), r, t0()).unwrap();
    let f = fleet(&[("laptop", "a", "working", t0())]);
    let changes = e.tick(&s(), Some(&f), t0() + mins(30));
    let ended = changes
        .iter()
        .find_map(|c| match c {
            crate::engine::Change::Ended { ended, .. } if ended.lease.id == id => Some(ended),
            _ => None,
        })
        .unwrap();
    let text = runner::expired_text(ended);
    assert!(text.contains("ran into its TTL of 30m after 30m"), "{text}");
}

#[tokio::test]
async fn an_end_event_the_node_couldnt_send_is_kept_and_sent_later() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [], "sessions": []});
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "gmail-filter", "reason": "watching CI myself while I fix it", "tie": "process",
        "pid": 4242, "payload": {"account": "work", "query": "from:ci@example.com"}});
    let r = crate::serve::ask(&sock, "acquire", Some("-@laptop"), args, |_| {}).await.unwrap();
    let id = r["lease"]["id"].as_u64().unwrap();
    eventually(|| fake.events.lock().unwrap().len() == 1).await;
    // The node loses its link; the lease ends meanwhile.
    *fake.unlinked.lock().unwrap() = true;
    crate::serve::ask(&sock, "release", None, json!({"id": id}), |_| {}).await.unwrap();
    eventually(|| a.engine.try_lock().is_ok_and(|e| e.state.outbox.len() == 1)).await;
    a.round().await;
    assert_eq!(fake.events.lock().unwrap().len(), 1, "not sent while unlinked");
    // It survives a restart of the authority (it's in the state file).
    let saved: State = serde_json::from_slice(&std::fs::read(a.paths.state_file()).unwrap()).unwrap();
    assert_eq!(saved.outbox.len(), 1);
    assert_eq!(saved.outbox[0].kind, "lease.ended");
    // Linked again: the next round sends it, once.
    *fake.unlinked.lock().unwrap() = false;
    a.round().await;
    a.round().await;
    let events = fake.events.lock().unwrap().clone();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].kind, "lease.ended");
    assert_eq!(events[1].body["lastOfKey"], true);
    assert!(a.engine.lock().await.state.outbox.is_empty());
}

// ---------------------------------------------------------------- the review's findings

#[test]
fn a_waiter_whose_caller_was_cut_off_by_a_restart_leaves_the_queue() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    e.attach(c);
    let saved = serde_json::to_string(&e.state).unwrap();
    let e = Engine::new(serde_json::from_str(&saved).unwrap(), t0() + mins(1));
    assert!(e.get(c).is_none(), "nobody waits for it any more");
    assert_eq!(e.ended(c).unwrap().why, EndReason::Cancelled);
    assert_eq!(e.state.leases.len(), 2, "the held ones stay");
}

#[test]
fn payload_patterns_match_whole_values_and_hidden_characters_are_refused() {
    let k = &s().kinds["gmail-filter"];
    // 'from:\S+' must be the whole query, not a fragment of it.
    let e = k.check_payload(Some(&json!({"account": "work", "query": "label:x from:a@b.com"}))).unwrap_err();
    assert!(e.contains("doesn't match"), "{e}");
    let e = k.check_payload(Some(&json!({"account": "work", "query": "from:a@b.com\u{200b}"}))).unwrap_err();
    assert!(e.contains("invisible") && e.contains("U+200B"), "{e}");
    let long = format!("from:{}", "a".repeat(700));
    assert!(k.check_payload(Some(&json!({"account": "work", "query": long}))).unwrap_err().contains("longer than"));
}

#[test]
fn approval_answers_are_read_from_their_fields_never_their_wording() {
    use crate::runner::{Decided, decided};
    let d = |pending: Option<&str>, refused: Option<&str>, not_asked: bool, reason: &str| AccessDecision {
        allowed: false,
        rules: vec![],
        reason: reason.into(),
        pending: pending.map(Into::into),
        refused: refused.map(Into::into),
        not_asked,
    };
    assert_eq!(decided(&d(Some("ap_1"), None, false, "whatever words")), Decided::Pending("ap_1".into()));
    assert_eq!(
        decided(&d(None, Some("ap_1"), false, "waiting for the person to approve request ap_1")),
        Decided::Refused
    );
    assert_eq!(decided(&d(None, None, true, "")), Decided::NotAsked);
    assert_eq!(
        decided(&d(None, None, false, "waiting for the person to approve request ap_9. Try again")),
        Decided::Refused,
        "words alone say nothing"
    );
}

#[tokio::test]
async fn a_lease_of_a_kind_removed_since_it_started_still_ends_with_an_event() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [], "sessions": []});
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "gmail-filter", "reason": "watching CI myself while I fix it", "tie": "process",
        "pid": 4242, "payload": {"account": "work", "query": "from:ci@example.com"}});
    let r = crate::serve::ask(&sock, "acquire", Some("-@laptop"), args, |_| {}).await.unwrap();
    let id = r["lease"]["id"].as_u64().unwrap();
    eventually(|| fake.events.lock().unwrap().len() == 1).await;
    let epoch = a.engine.lock().await.state.epoch.clone();
    assert_eq!(epoch.len(), 8);
    assert_eq!(
        fake.events.lock().unwrap()[0].dedupe_key.as_deref(),
        Some(format!("lease:plugin:leases@server:{epoch}:{id}:started").as_str())
    );
    // The kind goes from the settings; its held lease ends later, and the filter's owner still hears it.
    std::fs::write(dir.path().join("leases.yaml"), "kinds:\n  build-server:\n    slots: 1\n").unwrap();
    a.round().await;
    crate::serve::ask(&sock, "release", None, json!({"id": id}), |_| {}).await.unwrap();
    eventually(|| fake.events.lock().unwrap().len() == 2).await;
    let ev = fake.events.lock().unwrap()[1].clone();
    assert_eq!((ev.kind.as_str(), ev.channel.as_str(), ev.body["seq"].as_u64()), ("lease.ended", "leases", Some(2)));
}

#[tokio::test]
async fn an_unreadable_state_file_starts_from_its_backup() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [], "sessions": []});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build-server", "reason": "cargo test for leases", "tie": "process", "pid": 4242});
    crate::serve::ask(&sock, "acquire", Some("-@laptop"), args.clone(), |_| {}).await.unwrap();
    crate::serve::ask(&sock, "list", None, json!({}), |_| {}).await.unwrap();
    let paths = a.paths.clone();
    // A second change, so the backup holds the first lease; then the file is cut short, as a power cut can leave it.
    crate::serve::ask(&sock, "acquire", Some("-@server"), args, |_| {}).await.unwrap();
    std::fs::write(paths.state_file(), b"{\"next").unwrap();
    let again = Authority::open(paths.clone(), "plugin:leases@server".into(), fake.clone()).unwrap();
    assert!(!again.engine.lock().await.state.leases.is_empty(), "started from the backup");
    std::fs::write(paths.state_file().with_extension("json.bak"), b"nope").unwrap();
    let e = Authority::open(paths, "plugin:leases@server".into(), fake).err().unwrap().to_string();
    assert!(e.contains("no readable backup"), "{e}");
}

// ---------------------------------------------------------------- admission by headroom

const ADMIT: &str = r#"
kinds:
  laptop-build:
    slots: 2
    admit:
      machine: laptop
      memory_free: 4G
"#;

fn laptop_build(holder: &str, wait: bool) -> Request {
    Request {
        kind: "laptop-build".into(),
        reason: "cargo build on the laptop".into(),
        holder: holder.into(),
        wait,
        ..Default::default()
    }
}

fn verdict(why: Option<&str>) -> std::collections::BTreeMap<String, (String, Option<String>)> {
    [("laptop-build".to_string(), ("laptop".to_string(), why.map(str::to_string)))].into_iter().collect()
}

#[test]
fn a_kind_without_room_starts_nobody_and_never_ends_a_held_lease() {
    let s = settings::parse(ADMIT).unwrap();
    assert!(settings::parse("kinds:\n  x:\n    admit: { machine: m }\n").unwrap_err().contains("needs slots"));
    let mut e = Engine::new(State::default(), t0());
    // Before the runner has read the machine: no room.
    let busy = e.acquire(&s, laptop_build("a@laptop", false), t0()).unwrap_err();
    assert!(busy.to_string().contains("hasn't been read yet"), "{busy}");
    e.set_room(verdict(Some("laptop is strained: memory 92% used")));
    let busy = e.acquire(&s, laptop_build("a@laptop", false), t0()).unwrap_err();
    assert_eq!(
        busy.to_string(),
        "no room to start it now: laptop is strained: memory 92% used: add --wait to wait for room"
    );
    let (a, ch) = e.acquire(&s, laptop_build("a@laptop", true), t0()).unwrap();
    assert!(started(&ch).is_empty());
    assert!(started(&e.tick(&s, None, t0() + mins(1))).is_empty());
    // Room: it starts at the next round.
    e.set_room(verdict(None));
    assert_eq!(started(&e.tick(&s, None, t0() + mins(2))), vec![a]);
    // Room lost again: the held lease runs on, a new one waits.
    e.set_room(verdict(Some("laptop is on battery")));
    let ch = e.tick(&s, None, t0() + mins(3));
    assert!(ended(&ch).is_empty());
    assert_eq!(e.get(a).unwrap().phase, Phase::Held);
    let (b, _) = e.acquire(&s, laptop_build("b@laptop", true), t0() + mins(3)).unwrap();
    assert_eq!(e.get(b).unwrap().phase, Phase::Waiting);
    // A verdict about another machine (the settings changed under it) is no room.
    let moved = settings::parse(&ADMIT.replace("machine: laptop", "machine: studio")).unwrap();
    e.set_room(verdict(None));
    assert!(started(&e.tick(&moved, None, t0() + mins(4))).is_empty());
    assert_eq!(started(&e.tick(&s, None, t0() + mins(4))), vec![b]);
}

#[tokio::test]
async fn the_authority_reads_the_machine_and_tells_holders_once_when_room_goes() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": [
        {"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}},
    ]});
    let cap = |state: &str, free_gb: u64| {
        json!({"kind": "capacity.host", "key": "laptop", "node": "laptop", "at": Timestamp::now().to_string(),
            "data": {"state": state, "reasons": ["memory 92% used"], "memAvailable": free_gb << 30,
                     "power": {"onBattery": false}}})
    };
    *fake.capacity.lock().unwrap() = vec![cap("ok", 12)];
    let a = authority(dir.path(), fake.clone()).await;
    std::fs::write(dir.path().join("leases.yaml"), ADMIT).unwrap();
    a.round().await;
    let sock = a.paths.socket();
    let args = json!({"kind": "laptop-build", "reason": "cargo build on the laptop"});
    let got = crate::serve::ask(&sock, "acquire", Some("a@laptop"), args, |_| {}).await.unwrap();
    assert_eq!(got["lease"]["phase"], "held");
    let id = got["lease"]["id"].as_u64().unwrap();
    let no_room_told = || fake.sent.lock().unwrap().iter().filter(|(_, t)| t.contains("No room")).count();
    // Room unknown (no reading, or the readings can't be read): nothing starts, nobody is told.
    fake.capacity.lock().unwrap().clear();
    a.round().await;
    assert!(a.engine.lock().await.no_room["laptop-build"].contains("no capacity reading for laptop"));
    *fake.latest_error.lock().unwrap() = Some(RpcError::refused("not granted"));
    a.round().await;
    assert!(a.engine.lock().await.no_room["laptop-build"].contains("reading.subscribe grant"));
    assert_eq!(no_room_told(), 0);
    *fake.latest_error.lock().unwrap() = None;
    // The laptop gets busy with something else: one message, the lease stays; hovering around the line doesn't
    // message again.
    *fake.capacity.lock().unwrap() = vec![cap("strained", 2)];
    a.round().await;
    a.round().await;
    *fake.capacity.lock().unwrap() = vec![cap("ok", 12)];
    a.round().await;
    *fake.capacity.lock().unwrap() = vec![cap("strained", 2)];
    a.round().await;
    let sent = fake.sent.lock().unwrap().clone();
    let told: Vec<&(String, String)> = sent.iter().filter(|(_, t)| t.contains("No room")).collect();
    assert_eq!(told.len(), 1, "{sent:?}");
    assert_eq!(told[0].0, "a@laptop");
    assert!(
        told[0].1.contains("laptop is strained: memory 92% used") && told[0].1.contains(&format!("#{id}")),
        "{}",
        told[0].1
    );
    assert_eq!(a.engine.lock().await.get(id).unwrap().phase, Phase::Held);
    let list = crate::serve::ask(&sock, "list", None, json!({}), |_| {}).await.unwrap();
    let text = crate::list_text(&list);
    assert!(text.contains("no room, starts nobody: laptop is strained"), "{text}");
    let r = fake.readings.lock().unwrap().iter().rev().find(|r| r.key == "laptop-build").cloned().unwrap();
    assert_eq!(r.data["machine"], "laptop");
    assert!(r.data["room"].as_str().unwrap().contains("strained"));
}

#[tokio::test]
async fn or_takes_whichever_kind_starts_first_and_withdraws_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": [
        {"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}},
        {"node": "laptop", "ended": null, "meta": {"tab": "b", "status": "working"}},
        {"node": "laptop", "ended": null, "meta": {"tab": "c", "status": "working"}},
        {"node": "laptop", "ended": null, "meta": {"tab": "d", "status": "working"}},
    ]});
    let cap = |state: &str| {
        json!({"kind": "capacity.host", "key": "laptop", "node": "laptop", "at": Timestamp::now().to_string(),
            "data": {"state": state, "reasons": [], "memAvailable": 16u64 << 30, "power": {"onBattery": false}}})
    };
    *fake.capacity.lock().unwrap() = vec![cap("ok")];
    let a = authority(dir.path(), fake.clone()).await;
    std::fs::write(dir.path().join("leases.yaml"), format!("{SETTINGS}{}", ADMIT.trim_start_matches("\nkinds:\n")))
        .unwrap();
    a.round().await;
    let sock = a.paths.socket();
    let ask = |who: &'static str, wait: bool| {
        let sock = sock.clone();
        async move {
            let args = json!({"kind": "build-server", "or": ["laptop-build"], "reason": "cargo build", "wait": wait});
            crate::serve::ask(&sock, "acquire", Some(who), args, |_| {}).await
        }
    };
    let build = json!({"kind": "build-server", "reason": "cargo test for leases"});
    for who in ["a@laptop", "b@laptop"] {
        crate::serve::ask(&sock, "acquire", Some(who), build.clone(), |_| {}).await.unwrap();
    }
    // The build server is full: the laptop has room, so that's what c gets, at once.
    let got = ask("c@laptop", false).await.unwrap();
    assert_eq!(got["lease"]["kind"], "laptop-build");
    // The laptop gets busy too: without --wait, d hears why each kind can't start.
    *fake.capacity.lock().unwrap() = vec![cap("strained")];
    a.round().await;
    let e = ask("d@laptop", false).await.unwrap_err().to_string();
    assert!(e.contains("build-server is full") && e.contains("laptop-build has no room"), "{e}");
    // With --wait, d queues for both, and takes the build server when a slot frees; its laptop place is withdrawn.
    let waiter = tokio::spawn(ask("d@laptop", true));
    eventually(|| {
        a.engine.try_lock().is_ok_and(|e| e.state.leases.values().filter(|l| l.holder == "d@laptop").count() == 2)
    })
    .await;
    let first = a.engine.lock().await.state.leases.values().find(|l| l.holder == "a@laptop").unwrap().id;
    crate::serve::ask(&sock, "release", Some("a@laptop"), json!({"id": first}), |_| {}).await.unwrap();
    let got = waiter.await.unwrap().unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["phase"].as_str()), (Some("build-server"), Some("held")));
    let engine = a.engine.lock().await;
    let mine: Vec<&Lease> = engine.state.leases.values().filter(|l| l.holder == "d@laptop").collect();
    assert_eq!(mine.len(), 1, "the laptop place is gone");
    let gone = engine.state.ended.iter().rev().find(|e| e.lease.holder == "d@laptop").unwrap();
    assert_eq!((gone.lease.kind.as_str(), gone.why), ("laptop-build", EndReason::Cancelled));
    drop(engine);
    // A caller that stops waiting takes its places with it.
    let waiter = tokio::spawn(ask("c@laptop", true));
    eventually(|| {
        a.engine.try_lock().is_ok_and(|e| e.state.leases.values().filter(|l| l.holder == "c@laptop").count() == 3)
    })
    .await;
    waiter.abort();
    eventually(|| {
        a.engine.try_lock().is_ok_and(|e| e.state.leases.values().filter(|l| l.holder == "c@laptop").count() == 1)
    })
    .await;
    // One kind that doesn't exist refuses the whole request and leaves nothing queued.
    let args = json!({"kind": "build-server", "or": ["nope"], "reason": "cargo build", "wait": true});
    let e = crate::serve::ask(&sock, "acquire", Some("c@laptop"), args, |_| {}).await.unwrap_err();
    assert!(e.to_string().contains("nope:"), "{e}");
    assert_eq!(a.engine.lock().await.state.leases.values().filter(|l| l.holder == "c@laptop").count(), 1);
    // Kinds the person approves can't be alternatives.
    let args = json!({"kind": "build-server", "or": ["gmail-filter"], "reason": "cargo build"});
    let e = crate::serve::ask(&sock, "acquire", Some("c@laptop"), args, |_| {}).await.unwrap_err();
    assert!(e.to_string().contains("without approval"), "{e}");
}

#[test]
fn finished_waits_become_queue_figures() {
    let s = settings::parse(
        "kinds:\n  build-server:\n    slots: 1\n    extra_capacity: { per_hour: 0.45, currency: EUR, what: a second build VM }\n",
    )
    .unwrap();
    assert_eq!(s.kinds["build-server"].extra_capacity.as_ref().unwrap().currency, "EUR");
    assert!(
        settings::parse("kinds:\n  x:\n    slots: 1\n    extra_capacity: { per_hour: 1, currency: euro, what: y }\n")
            .is_err()
    );
    let mut e = Engine::new(State::default(), t0());
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (b, _) = e.acquire(&s, build("b@laptop", true), t0()).unwrap();
    // a starts at once (no wait); b waits ten minutes on the call.
    e.release(&s, a, None, t0() + mins(10)).unwrap();
    assert_eq!(e.get(b).unwrap().phase, Phase::Held);
    let (_c, _) = e.acquire(&s, build("c@laptop", true), t0() + mins(10)).unwrap();
    let w = e.wait_stats("build-server", t0() - mins(60), t0() + mins(16));
    assert_eq!((w.count, w.p50_secs, w.longest_secs), (1, 600, 600));
    // b's ten minutes, and c's six so far.
    assert_eq!(w.agent_hours_lost, 0.27);
    // Old waits drop out of the window.
    assert_eq!(e.wait_stats("build-server", t0() + mins(11), t0() + mins(16)).count, 0);
    let saved: State = serde_json::from_value(serde_json::to_value(&e.state).unwrap()).unwrap();
    assert_eq!(saved.waits.len(), 1);
}

#[test]
fn approval_waits_and_withdrawn_twins_dont_count_and_old_state_files_load() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    let claim = Request {
        kind: "gmail-filter".into(),
        reason: "watch CI for the release".into(),
        holder: "a@laptop".into(),
        payload: Some(json!({"account": "work", "query": "from:ci@example.com"})),
        wait: true,
        ..Default::default()
    };
    let (id, _) = e.acquire(&s, claim, t0()).unwrap();
    e.approved(&s, id, t0() + mins(30));
    assert_eq!(e.get(id).unwrap().phase, Phase::Held);
    assert!(e.state.waits.is_empty(), "a wait for the person isn't queue time");
    // A lease withdrawn after it started (its --or twin started too) takes its wait with it.
    let (a, _) = e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (_b, _) = e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, build("c@laptop", true), t0()).unwrap();
    e.release(&s, a, None, t0() + mins(5)).unwrap();
    assert_eq!(e.state.waits.len(), 1);
    e.withdraw(&s, c, "another kind it asked for started first", t0() + mins(5));
    assert!(e.state.waits.is_empty());
}

fn script_wait(pid: u32, key: Option<&str>) -> Request {
    let mut r = build("-@worker", true);
    r.fallback_pid = Some(pid);
    r.request_key = key.map(str::to_string);
    r
}

#[test]
fn a_retry_with_the_same_request_key_keeps_its_place_in_line() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, script_wait(7, Some("901-abc")), t0()).unwrap();
    e.attach(c);
    // The CLI's connection drops (the authority's node went offline for a moment), and someone else joins the line.
    e.detach(&s, c, t0() + SignedDuration::from_secs(10));
    let (d, _) = e.acquire(&s, script_wait(8, Some("902-def")), t0() + SignedDuration::from_secs(12)).unwrap();
    assert!(ended(&e.tick(&s, None, t0() + SignedDuration::from_secs(40))).is_empty());
    // The CLI asks again with the same key: the same request, still first in line.
    let (again, changes) =
        e.acquire(&s, script_wait(7, Some("901-abc")), t0() + SignedDuration::from_secs(45)).unwrap();
    assert_eq!(again, c);
    assert!(changes.is_empty());
    assert_eq!((e.position(c), e.position(d)), (Some(1), Some(2)));
    assert_eq!(e.state.leases.len(), 4, "no second request in line");
    // A different key from the same holder is a different request.
    let (other, _) = e.acquire(&s, script_wait(7, Some("903-ghi")), t0() + SignedDuration::from_secs(46)).unwrap();
    assert_ne!(other, c);
}

#[test]
fn a_waiter_nobody_waits_on_leaves_the_line_after_the_wait_grace() {
    // Talira's probe: one process ran `acquire --wait` three times and each run was killed, leaving three waiters.
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    let (held, _) = e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let mut probes = vec![];
    for (i, key) in [None, Some("1-a"), Some("1-b")].into_iter().enumerate() {
        let at = t0() + SignedDuration::from_secs(i as i64);
        let (id, _) = e.acquire(&s, script_wait(4242, key), at).unwrap();
        e.attach(id);
        e.detach(&s, id, at + SignedDuration::from_secs(5));
        probes.push(id);
    }
    assert!(ended(&e.tick(&s, None, t0() + SignedDuration::from_secs(60))).is_empty(), "within the grace");
    let gone = ended(&e.tick(&s, None, t0() + SignedDuration::from_secs(70)));
    assert_eq!(gone, probes.iter().map(|id| (*id, EndReason::Cancelled)).collect::<Vec<_>>());
    // Nobody is left in line to take the slot that comes free.
    e.release(&s, held, None, t0() + mins(2)).unwrap();
    assert!(e.state.leases.values().all(|l| l.phase == Phase::Held));
    assert_eq!(e.state.leases.len(), 1);
}

#[test]
fn a_keyed_session_request_keeps_its_place_while_its_caller_reconnects() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let mut r = build("c@laptop", true);
    r.request_key = Some("77-k".into());
    let (c, _) = e.acquire(&s, r.clone(), t0()).unwrap();
    e.attach(c);
    assert!(e.detach(&s, c, t0()).is_empty(), "kept for the grace");
    let (again, _) = e.acquire(&s, r, t0() + SignedDuration::from_secs(20)).unwrap();
    assert_eq!(again, c);
    e.attach(c);
    assert!(ended(&e.tick(&s, None, t0() + mins(5))).is_empty(), "waited on again");
    // Without a key, a session's request leaves the line as soon as its caller stops waiting (as before).
    let (d, _) = e.acquire(&s, build("d@laptop", true), t0() + mins(5)).unwrap();
    e.attach(d);
    assert_eq!(ended(&e.detach(&s, d, t0() + mins(5))), vec![(d, EndReason::Cancelled)]);
}

#[test]
fn a_keyed_waiter_survives_a_restart_of_the_authority_for_the_grace() {
    let s = s();
    let mut e = Engine::new(State::default(), t0());
    e.acquire(&s, build("a@laptop", false), t0()).unwrap();
    e.acquire(&s, build("b@laptop", false), t0()).unwrap();
    let (c, _) = e.acquire(&s, script_wait(7, Some("901-abc")), t0()).unwrap();
    let (d, _) = e.acquire(&s, script_wait(8, None), t0()).unwrap();
    e.attach(c);
    e.attach(d);
    let saved = serde_json::to_string(&e.state).unwrap();
    let mut e = Engine::new(serde_json::from_str(&saved).unwrap(), t0() + mins(1));
    assert!(e.get(d).is_none(), "no key: its caller can't find it again");
    let (again, _) =
        e.acquire(&s, script_wait(7, Some("901-abc")), t0() + mins(1) + SignedDuration::from_secs(20)).unwrap();
    assert_eq!((again, e.position(c)), (c, Some(1)));
}

#[tokio::test]
async fn a_cli_retry_after_its_connection_was_lost_rejoins_its_own_request() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [], "sessions": []});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build-server", "reason": "cargo test for leases"});
    let first = crate::serve::ask(&sock, "acquire", Some("a@laptop"), args.clone(), |_| {}).await.unwrap();
    crate::serve::ask(&sock, "acquire", Some("b@laptop"), args.clone(), |_| {}).await.unwrap();
    let mut w = args.clone();
    w["wait"] = json!(true);
    w["tie"] = json!("process");
    w["pid"] = json!(4242);
    w["requestKey"] = json!("5150-0a1b2c3d4e5f");
    // The first try hears its request's ID beside the progress line, and is then cut off.
    let heard = Arc::new(StdMutex::new(vec![]));
    let (sock2, w2, h2) = (sock.clone(), w.clone(), heard.clone());
    let waiter = tokio::spawn(async move {
        crate::serve::ask_with(&sock2, "acquire", Some("-@worker"), w2, |_, l| h2.lock().unwrap().push(l.clone())).await
    });
    eventually(|| !heard.lock().unwrap().is_empty()).await;
    let in_line = heard.lock().unwrap()[0].clone();
    assert_eq!(in_line[0]["phase"], "waiting");
    assert_eq!(in_line[0]["position"], 1);
    let id = in_line[0]["id"].as_u64().unwrap();
    waiter.abort();
    let _ = waiter.await;
    eventually(|| a.engine.try_lock().is_ok_and(|e| e.get(id).is_some_and(|l| l.attached == 0))).await;
    // The retry, with the same key: the same request, and it gets the slot when one comes free.
    let heard = Arc::new(StdMutex::new(vec![]));
    let (sock2, h2) = (sock.clone(), heard.clone());
    let retry = tokio::spawn(async move {
        crate::serve::ask_with(&sock2, "acquire", Some("-@worker"), w, |_, l| h2.lock().unwrap().push(l.clone())).await
    });
    eventually(|| !heard.lock().unwrap().is_empty()).await;
    assert_eq!(heard.lock().unwrap()[0][0]["id"], id);
    assert_eq!(a.engine.lock().await.state.leases.len(), 3, "one request in line, not two");
    let held = first["lease"]["id"].as_u64().unwrap();
    crate::serve::ask(&sock, "release", Some("a@laptop"), json!({"id": held}), |_| {}).await.unwrap();
    let got = retry.await.unwrap().unwrap();
    assert_eq!((got["lease"]["id"].as_u64(), got["lease"]["phase"].as_str()), (Some(id), Some("held")));
}

/// A kind with an `alert`: real waits past it publish one `lease.slow` on the `capacity` channel with the numbers,
/// nothing more while it stays slow, and `lease.ok` once they clear. Waits behind an idle holder don't count.
#[tokio::test]
async fn real_waits_past_a_kinds_alert_publish_once_and_clear() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let a = authority(dir.path(), fake.clone()).await;
    let with_alert =
        SETTINGS.replace("    idle: 30m\n", "    idle: 30m\n    alert: { wait: 10m, count: 3, within: 1h }\n");
    std::fs::write(dir.path().join("leases.yaml"), with_alert).unwrap();
    let now = Timestamp::now();
    let wait = |lease: u64, mins_waited: i64, behind_idle: bool| Wait {
        lease,
        kind: "build-server".into(),
        requested_at: now - SignedDuration::from_mins(mins_waited + 1),
        started_at: now - SignedDuration::from_mins(1),
        blocked: true,
        behind_idle,
    };
    {
        let mut e = a.engine.lock().await;
        e.state.waits.extend([wait(1, 12, false), wait(2, 15, false), wait(3, 20, true), wait(4, 5, false)]);
    }
    a.round().await;
    let slow = |f: &Fake| f.events.lock().unwrap().iter().filter(|e| e.kind == "lease.slow").count();
    assert_eq!(slow(&fake), 0, "two real waits of 10m+; the one behind an idle holder and the short one don't count");
    a.engine.lock().await.state.waits.push_back(wait(5, 11, false));
    a.round().await;
    eventually(|| slow(&fake) == 1).await;
    let e = fake.events.lock().unwrap().iter().find(|e| e.kind == "lease.slow").cloned().unwrap();
    assert_eq!((e.channel.as_str(), e.subject.as_deref()), ("capacity", Some("build-server")));
    assert_eq!(e.body["waits"].as_array().unwrap().len(), 3);
    assert_eq!(e.body["alert"]["count"], 3);
    a.round().await;
    assert_eq!(slow(&fake), 1, "once while it stays slow");
    a.engine.lock().await.state.waits.clear();
    a.round().await;
    eventually(|| fake.events.lock().unwrap().iter().any(|e| e.kind == "lease.ok")).await;
}

/// A kind with `alert_wait_after` and `idle_after`: `lease.idle` once nobody has held or waited for a slot that long,
/// cleared the moment someone does; `lease.queue` once someone has waited that long, cleared when no one has. Each
/// once, on the kind's signals channel (`capacity` by default), with the kind as the subject.
#[tokio::test]
async fn a_kinds_queue_and_idle_signals_trip_once_and_clear() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let a = authority(dir.path(), fake.clone()).await;
    let with = SETTINGS.replace("    idle: 30m\n", "    idle: 30m\n    alert_wait_after: 5m\n    idle_after: 30m\n");
    std::fs::write(dir.path().join("leases.yaml"), with).unwrap();
    a.round().await;
    let of = |f: &Fake, kind: &str| -> Vec<fleetlayer_protocol::ext::Event> {
        f.events.lock().unwrap().iter().filter(|e| e.kind == kind).cloned().collect()
    };
    assert!(of(&fake, "lease.idle").is_empty(), "idle time starts when the authority does");
    let now = Timestamp::now();
    a.engine.lock().await.state.busy_at.insert("build-server".into(), now - mins(31));
    a.round().await;
    eventually(|| of(&fake, "lease.idle").len() == 1).await;
    let e = &of(&fake, "lease.idle")[0];
    assert_eq!((e.channel.as_str(), e.subject.as_deref()), ("capacity", Some("build-server")));
    assert_eq!(e.body["state"], "tripped");
    assert!(e.body["idleSecs"].as_u64().unwrap() >= 31 * 60);
    a.round().await;
    assert_eq!(of(&fake, "lease.idle").len(), 1, "once while it stays idle");

    // Both slots taken and one waiting: in use again at once, and after five minutes of waiting, the queue signal.
    let s = a.settings.lock().await.clone();
    {
        let mut e = a.engine.lock().await;
        for h in ["a@laptop", "b@laptop", "c@laptop"] {
            e.acquire(&s, build(h, true), now).unwrap();
        }
    }
    a.round().await;
    eventually(|| of(&fake, "lease.idle").len() == 2).await;
    assert_eq!(of(&fake, "lease.idle")[1].body["state"], "cleared");
    assert!(of(&fake, "lease.queue").is_empty(), "nobody has waited five minutes yet");
    {
        let mut e = a.engine.lock().await;
        for l in e.state.leases.values_mut().filter(|l| l.phase == Phase::Waiting) {
            l.requested_at = now - mins(6);
        }
    }
    a.round().await;
    eventually(|| of(&fake, "lease.queue").len() == 1).await;
    let q = &of(&fake, "lease.queue")[0];
    assert_eq!((q.body["state"].as_str(), q.body["waiting"].as_u64()), (Some("tripped"), Some(1)));
    assert_eq!(q.body["severity"], "warning", "marked as trouble, for the fleet's trouble fallback");
    assert!(q.body["oldestWaitSecs"].as_u64().unwrap() >= 6 * 60);
    let reading = fake.readings.lock().unwrap().iter().rev().find(|r| r.key == "build-server").cloned().unwrap();
    assert_eq!(reading.data["queueAlert"], true);
    a.round().await;
    assert_eq!(of(&fake, "lease.queue").len(), 1, "not again at once");
    // Still waiting fifteen minutes later: said once more (sc-8966: one sent across a control plane restart went
    // missing), marked as a reminder.
    a.engine.lock().await.state.queue_alerted_at.insert("build-server".into(), now - mins(16));
    a.round().await;
    eventually(|| of(&fake, "lease.queue").len() == 2).await;
    let again = &of(&fake, "lease.queue")[1];
    assert_eq!((again.body["state"].as_str(), again.body["reminder"].as_bool()), (Some("tripped"), Some(true)));
    // The waiter gives up, a minute after the reminder: still tripped, so a queue at its threshold doesn't flap.
    a.engine.lock().await.state.leases.retain(|_, l| l.phase != Phase::Waiting);
    a.round().await;
    assert_eq!(of(&fake, "lease.queue").len(), 2, "held five minutes before clearing");
    // Five minutes on: cleared.
    a.engine.lock().await.state.queue_alerted_at.insert("build-server".into(), now - mins(6));
    a.round().await;
    eventually(|| of(&fake, "lease.queue").len() == 3).await;
    assert_eq!(of(&fake, "lease.queue")[2].body["state"], "cleared");
    assert_eq!(of(&fake, "lease.queue")[2].body["severity"], "info");
    // Someone has waited past the threshold again a minute after the clear: held until the clear is five minutes old.
    {
        let s = a.settings.lock().await.clone();
        let mut e = a.engine.lock().await;
        e.acquire(&s, build("d@laptop", true), now).unwrap();
        for l in e.state.leases.values_mut().filter(|l| l.phase == Phase::Waiting) {
            l.requested_at = now - mins(6);
        }
    }
    a.round().await;
    assert_eq!(of(&fake, "lease.queue").len(), 3, "not tripped again within five minutes of clearing");
    a.engine.lock().await.state.queue_alerted_at.insert("build-server".into(), now - mins(6));
    a.round().await;
    eventually(|| of(&fake, "lease.queue").len() == 4).await;
    assert_eq!(of(&fake, "lease.queue")[3].body["state"], "tripped");
}

/// A kind marked down isn't idle: `lease.idle` never trips while it's down (however long nobody has used it), a
/// tripped one isn't cleared by going down, and its idle clock starts when it's marked up again.
#[tokio::test]
async fn a_kind_marked_down_never_trips_idle_and_its_clock_starts_when_up() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let a = authority(dir.path(), fake.clone()).await;
    let with = SETTINGS.replace("    idle: 30m\n", "    idle: 30m\n    idle_after: 30m\n");
    std::fs::write(dir.path().join("leases.yaml"), with).unwrap();
    a.round().await;
    let idle = |f: &Fake| -> Vec<fleetlayer_protocol::ext::Event> {
        f.events.lock().unwrap().iter().filter(|e| e.kind == "lease.idle").cloned().collect()
    };
    async fn down(a: &Authority) {
        let d = crate::engine::Down {
            since: Timestamp::now() - mins(60),
            by: "infra@laptop".into(),
            reason: "gone".into(),
        };
        a.engine.lock().await.state.down.insert("build-server".into(), d);
    }
    down(&a).await;
    let now = Timestamp::now();
    a.engine.lock().await.state.busy_at.insert("build-server".into(), now - mins(55));
    a.round().await;
    a.round().await;
    assert!(idle(&fake).is_empty(), "down for an hour, unused for 55 minutes: not idle");

    // Marked up: the clock starts then, not from the last use before it went down.
    a.engine.lock().await.state.down.remove("build-server");
    a.round().await;
    let since = a.engine.lock().await.state.busy_at["build-server"];
    assert!(since >= now, "the idle clock restarted while it was down");
    assert!(idle(&fake).is_empty());
    a.engine.lock().await.state.busy_at.insert("build-server".into(), Timestamp::now() - mins(31));
    a.round().await;
    eventually(|| idle(&fake).len() == 1).await;
    assert_eq!(idle(&fake)[0].body["state"], "tripped");

    // Idle and then marked down: going down doesn't clear it (nobody came back to use it).
    down(&a).await;
    a.round().await;
    a.round().await;
    assert_eq!(idle(&fake).len(), 1, "no event while it's down");
    assert!(a.engine.lock().await.state.idled.contains("build-server"));
}

/// `lease kind up|down` from a session on another node: the control plane answers this node only a look (peek) about
/// another node's agent, so that's how it asks. An allow marks it; a rule that would need the person's approval
/// refuses and says how to get it, without filing anything. A caller on this node still asks for real (and so files).
#[tokio::test]
async fn a_caller_on_another_node_marks_a_kind_with_a_look_at_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let a = authority(dir.path(), fake.clone()).await;
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed by allow[2]")];
    a.set_down("infra@laptop", "build-server", true, "paused: idle").await.unwrap();
    assert_eq!(
        fake.asked.lock().unwrap().last().unwrap(),
        &("infra@laptop".into(), "service:leases/kind/build-server".into(), true)
    );
    assert!(a.engine.lock().await.state.down.contains_key("build-server"));
    a.set_down("infra@laptop", "build-server", false, "").await.unwrap();
    assert!(!a.engine.lock().await.state.down.contains_key("build-server"));
    // Each mark is published on the kind's signals channel, saying who and that a look decided it.
    let marks = || -> Vec<fleetlayer_protocol::ext::Event> {
        fake.events.lock().unwrap().iter().filter(|e| e.kind.starts_with("lease.kind_")).cloned().collect()
    };
    eventually(|| marks().len() == 2).await;
    let m = marks();
    assert_eq!(
        (m[0].kind.as_str(), m[0].channel.as_str(), m[0].subject.as_deref()),
        ("lease.kind_down", "capacity", Some("build-server"))
    );
    assert_eq!(
        (m[0].body["by"].as_str(), m[0].body["reason"].as_str(), m[0].body["peek"].as_bool()),
        (Some("infra@laptop"), Some("paused: idle"), Some(true))
    );
    assert_eq!((m[1].kind.as_str(), m[1].body["down"].as_bool()), ("lease.kind_up", Some(false)));

    // Needs approval: refused with the way in, and it stays up.
    *fake.decisions.lock().unwrap() =
        vec![AccessDecision { allowed: false, reason: "needs approval".into(), not_asked: true, ..Default::default() }];
    let e = a.set_down("infra@laptop", "build-server", true, "paused: idle").await.unwrap_err();
    assert!(e.contains("allow it in the access policy") && e.contains("session on server"), "{e}");
    assert!(!a.engine.lock().await.state.down.contains_key("build-server"));

    // On this node: a real ask, which may file a request.
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    a.set_down("ops@server", "build-server", true, "maintenance").await.unwrap();
    assert!(!fake.asked.lock().unwrap().last().unwrap().2, "not a peek");
    eventually(|| marks().len() == 3).await;
    assert_eq!(marks()[2].body["peek"], false);
}

#[test]
fn signals_settings_are_checked() {
    let k = settings::parse("kinds:\n  b:\n    slots: 1\n    alert_wait_after: 5m\n    idle_after: 2h\n").unwrap();
    let b = &k.kinds["b"];
    assert_eq!((b.alert_wait_after, b.idle_after), (Some(mins(5)), Some(mins(120))));
    assert_eq!(b.signals, "capacity");
    assert!(settings::parse("kinds:\n  b:\n    idle_after: soon\n").unwrap_err().contains("idle_after"));
    assert!(settings::parse("kinds:\n  b:\n    signals: 'a b'\n").unwrap_err().contains("signals"));
}

const POOL: &str = "  rented:\n    slots: 1\n    ttl: 2h\n    idle: 30m\npools:\n  build:\n    members:\n      - {kind: rented, tier: 1}\n      - {kind: build-server, tier: 0}\n    overflow_after: 5m\n";

#[test]
fn pools_are_checked() {
    let s = settings::parse(&format!("{SETTINGS}{POOL}")).unwrap();
    let p = &s.pools["build"];
    assert_eq!(
        p.members.iter().map(|m| m.kind.as_str()).collect::<Vec<_>>(),
        ["build-server", "rented"],
        "lowest tier first"
    );
    assert_eq!((s.tier_in("build", "rented"), s.tier_in("build", "nope")), (Some(1), None));
    let bad = |pools: &str| settings::parse(&format!("{SETTINGS}{pools}")).unwrap_err();
    assert!(
        bad("pools:\n  build-server:\n    members: [{kind: build-server}]\n    overflow_after: 5m\n")
            .contains("a kind has this name")
    );
    assert!(
        bad("pools:\n  b:\n    members: [{kind: nope}]\n    overflow_after: 5m\n").contains("no kind is called 'nope'")
    );
    assert!(bad("pools:\n  b:\n    members: [{kind: gmail-filter}]\n    overflow_after: 5m\n").contains("approval"));
    assert!(bad("pools:\n  b:\n    members: []\n    overflow_after: 5m\n").contains("one to 16"));
    assert!(
        bad("pools:\n  b:\n    members: [{kind: build-server}]\n    overflow_after: soon\n").contains("overflow_after")
    );
}

/// Builds use whatever is free, at once (Nathan, 3 Dec 2026: box 2 up with a free slot, a build waited 15 minutes
/// behind a down laptop and a full box 1). Box 1 full, box 2 and box 3 up and free, the laptop down: the request gets
/// box 2 (the lowest tier that's free) straight away, not box 3.
#[test]
fn a_pool_request_takes_the_lowest_free_member_that_is_up_at_once() {
    let s = settings::parse(
        "kinds:\n  laptop:\n    slots: 1\n  box1:\n    slots: 1\n  box2:\n    slots: 1\n  box3:\n    slots: 1\npools:\n  build:\n    members:\n      - {kind: laptop, tier: 1}\n      - {kind: box1, tier: 2}\n      - {kind: box2, tier: 3}\n      - {kind: box3, tier: 4}\n    overflow_after: 5m\n",
    )
    .unwrap();
    let mut e = Engine::new(State::default(), t0());
    e.state.down.insert("laptop".into(), Down { since: t0(), by: "infra@n".into(), reason: "not ready".into() });
    let req = |holder: &str, kind: &str| Request {
        kind: kind.into(),
        reason: "cargo build".into(),
        holder: holder.into(),
        wait: true,
        pool: Some("build".into()),
        ..Default::default()
    };
    // box1 is taken.
    let (h, ch) = e.acquire(&s, req("a@n", "box1"), t0()).unwrap();
    assert_eq!(started(&ch), vec![h]);
    // A place in each member's line, the lowest tier first (the runner's order, stopping at the first that starts):
    // the down laptop and the full box1 start nothing, box2 starts at once.
    let (_, ch) = e.acquire(&s, req("b@n", "laptop"), t0()).unwrap();
    assert!(started(&ch).is_empty(), "the laptop is down");
    let (_, ch) = e.acquire(&s, req("b@n", "box1"), t0()).unwrap();
    assert!(started(&ch).is_empty(), "box1 is full");
    let (b2, ch) = e.acquire(&s, req("b@n", "box2"), t0()).unwrap();
    assert_eq!(started(&ch), vec![b2], "box2 is up and free: straight away, no wait for a tier");
    // The tick changes nothing: no wait for the overflow time, nothing else starts.
    assert!(started(&e.tick(&s, None, t0() + SignedDuration::from_mins(10))).is_empty());
}

/// sc-11580 (8 Dec 2026, 22:45 UTC): tier 0 full, a tier-1 member with one of its two slots free, the rest of
/// tier 1 full and a tier-2 member down. Walking the members lowest tier first, the request waits in tier 0's lines and
/// the full tier-1 ones, then starts on the free one at once. (The reported request had no place there: its checkout's
/// own .dev-host had no line for that box, so on-dev left it out and asked again; scripts/on-dev now falls back to the
/// shared dev-hosts line.)
#[test]
fn a_pool_request_takes_a_free_tier_one_member_while_tier_zero_is_full() {
    let s = settings::parse(
        "kinds:\n  dev:\n    slots: 1\n  box5:\n    slots: 1\n  box1:\n    slots: 1\n  box6:\n    slots: 2\n  box3:\n    slots: 1\npools:\n  build:\n    members:\n      - {kind: dev, tier: 0}\n      - {kind: box5, tier: 0}\n      - {kind: box1, tier: 1}\n      - {kind: box6, tier: 1}\n      - {kind: box3, tier: 2}\n    overflow_after: 5m\n",
    )
    .unwrap();
    let mut e = Engine::new(State::default(), t0());
    e.state.down.insert("box3".into(), Down { since: t0(), by: "infra@n".into(), reason: "paused: idle".into() });
    let req = |holder: &str, kind: &str| Request {
        kind: kind.into(),
        reason: "cargo test".into(),
        holder: holder.into(),
        wait: true,
        pool: Some("build".into()),
        request_key: Some(format!("{holder}-build")),
        ..Default::default()
    };
    // dev, box5 and box1 full; box6 one of two held.
    for (h, k) in [("a@n", "dev"), ("b@n", "box5"), ("c@n", "box1"), ("d@n", "box6")] {
        let (id, ch) = e.acquire(&s, req(h, k), t0()).unwrap();
        assert_eq!(started(&ch), vec![id], "{k} starts for {h}");
    }
    // The runner's walk: a place in each member's line, lowest tier first, stopping at the first that starts.
    for k in ["dev", "box5", "box1"] {
        let (_, ch) = e.acquire(&s, req("x@n", k), t0()).unwrap();
        assert!(started(&ch).is_empty(), "{k} is full");
    }
    let (x6, ch) = e.acquire(&s, req("x@n", "box6"), t0()).unwrap();
    assert_eq!(started(&ch), vec![x6], "box6 has a free slot: it starts at once, not after a wait");
}

/// A request that leaves a member out (`--exclude`) doesn't wait for it (7 Dec 2026: builds that left out the two
/// lowest-tier machines waited 25 minutes in a free box's line, because those two were free).
#[test]
fn a_pool_request_never_yields_to_a_free_member_it_left_out() {
    let s = settings::parse(
        "kinds:\n  box1:\n    slots: 1\n  box2:\n    slots: 1\npools:\n  build:\n    members:\n      - {kind: box1, tier: 0}\n      - {kind: box2, tier: 1}\n    overflow_after: 5m\n",
    )
    .unwrap();
    let mut e = Engine::new(State::default(), t0());
    let req = |holder: &str, kind: &str, key: &str| Request {
        kind: kind.into(),
        reason: "cargo build".into(),
        holder: holder.into(),
        wait: true,
        pool: Some("build".into()),
        request_key: Some(key.into()),
        ..Default::default()
    };
    // box1 is free and left out: the only place is box2's, and it starts.
    let (a, ch) = e.acquire(&s, req("a@n", "box2", "k1"), t0()).unwrap();
    assert_eq!(started(&ch), vec![a], "box1 is free, but this request has no place there");
    // Another caller takes box1.
    let (b1, ch) = e.acquire(&s, req("b@n", "box1", "k2"), t0()).unwrap();
    assert_eq!(started(&ch), vec![b1]);
    // box1 frees while a second request that left it out waits for box2.
    let ch = e.release(&s, b1, Some("b@n"), t0()).unwrap();
    assert!(started(&ch).is_empty());
    let (a2, ch) = e.acquire(&s, req("a@n", "box2", "k4"), t0()).unwrap();
    assert!(started(&ch).is_empty(), "box2 is full");
    let ch = e.release(&s, a, Some("a@n"), t0()).unwrap();
    assert_eq!(started(&ch), vec![a2], "box1 is free and left out: box2's slot goes to the one waiting for it");
}

/// A pool takes its own machine first: a lease waits in every member's line, and the rented box (tier 1) takes it the
/// moment the own machine is full. A kind marked down starts nothing. `lease run` learns which member it got from the lease's kind and pool.
#[tokio::test]
async fn a_pool_takes_its_own_machine_first_and_the_rented_box_only_as_overflow() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let sessions: Vec<Value> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|t| json!({"node": "laptop", "ended": null, "meta": {"tab": t, "status": "working"}}))
        .collect();
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": sessions});
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    let a = authority(dir.path(), fake.clone()).await;
    std::fs::write(dir.path().join("leases.yaml"), format!("{SETTINGS}{POOL}")).unwrap();
    a.round().await;
    let sock = a.paths.socket();
    let pool = |who: &'static str, wait: bool| {
        let sock = sock.clone();
        async move {
            let args = json!({"kind": "build", "reason": "cargo build", "wait": wait});
            crate::serve::ask(&sock, "acquire", Some(who), args, |_| {}).await
        }
    };
    // The own machine has room: a pool lease goes there at once.
    let got = pool("a@laptop", false).await.unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["pool"].as_str()), (Some("build-server"), Some("build")));
    let build = json!({"kind": "build-server", "reason": "cargo test for leases"});
    crate::serve::ask(&sock, "acquire", Some("b@laptop"), build, |_| {}).await.unwrap();
    // Full: the rented box is up and free, so it takes the next one at once (builds use what's free: tiers only decide
    // when to start a box that's down), and its place on the own machine goes.
    let waiter = tokio::spawn(pool("c@laptop", true));
    a.round().await;
    let got = waiter.await.unwrap().unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["phase"].as_str()), (Some("rented"), Some("held")));
    assert_eq!(a.engine.lock().await.state.leases.values().filter(|l| l.holder == "c@laptop").count(), 1);

    // The rented box is paused: marked down by its owner (the policy decides: write on service:leases/kind/rented).
    let down = json!({"kind": "rented", "down": true, "reason": "paused: idle"});
    let r = crate::serve::ask(&sock, "kind", Some("infra@laptop"), down, |_| {}).await.unwrap();
    assert_eq!(r["changed"], true);
    assert!(
        fake.asked.lock().unwrap().iter().any(|(w, t, _)| w == "infra@laptop" && t == "service:leases/kind/rented"),
        "asked as the caller"
    );
    let c = a.engine.lock().await.state.leases.values().find(|l| l.holder == "c@laptop").unwrap().id;
    crate::serve::ask(&sock, "release", Some("c@laptop"), json!({"id": c}), |_| {}).await.unwrap();
    let waiter = tokio::spawn(pool("d@laptop", true));
    eventually(|| {
        a.engine.try_lock().is_ok_and(|e| e.state.leases.values().filter(|l| l.holder == "d@laptop").count() == 2)
    })
    .await;
    a.round().await;
    assert!(
        a.engine
            .lock()
            .await
            .state
            .leases
            .values()
            .filter(|l| l.holder == "d@laptop")
            .all(|l| l.phase == Phase::Waiting),
        "a down kind starts nothing, overflow or not"
    );
    let list = crate::serve::ask(&sock, "list", None, json!({}), |_| {}).await.unwrap();
    let rented = list["kinds"].as_array().unwrap().iter().find(|k| k["name"] == "rented").unwrap().clone();
    assert_eq!(rented["down"]["reason"], "paused: idle");
    assert_eq!(list["pools"][0]["members"][1]["down"], true);
    // Up again: it starts at once.
    let up = json!({"kind": "rented", "down": false});
    crate::serve::ask(&sock, "kind", Some("infra@laptop"), up, |_| {}).await.unwrap();
    let got = waiter.await.unwrap().unwrap();
    assert_eq!(got["lease"]["kind"], "rented");

    // The own machine down: waiting for it is pointless, so the rented box takes the next one at once.
    let d = a.engine.lock().await.state.leases.values().find(|l| l.holder == "d@laptop").unwrap().id;
    crate::serve::ask(&sock, "release", Some("d@laptop"), json!({"id": d}), |_| {}).await.unwrap();
    let down = json!({"kind": "build-server", "down": true, "reason": "maintenance"});
    crate::serve::ask(&sock, "kind", Some("infra@laptop"), down, |_| {}).await.unwrap();
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), pool("e@laptop", true)).await.unwrap().unwrap();
    assert_eq!(got["lease"]["kind"], "rented");

    // The policy says no: nothing changes.
    *fake.decisions.lock().unwrap() = vec![decision(false, "denied by deny[0]")];
    let up = json!({"kind": "build-server", "down": false});
    let e = crate::serve::ask(&sock, "kind", Some("x@laptop"), up, |_| {}).await.unwrap_err();
    assert!(e.to_string().contains("refused"), "{e}");
    assert!(a.engine.lock().await.state.down.contains_key("build-server"));
}

/// sc-8988: a kind's idle caps what a request asks for (#4901 asked for two hours on a half-hour kind), and says so.
#[test]
fn a_kinds_idle_caps_the_requests() {
    let s = settings::parse("kinds:\n  heavy:\n    slots: 1\n    idle: 30m\n").unwrap();
    let mut e = Engine::new(State::default(), t0());
    let req = |idle: Option<SignedDuration>| Request {
        kind: "heavy".into(),
        reason: "cargo test".into(),
        holder: "a@n".into(),
        idle,
        ..Default::default()
    };
    let (id, _) = e.acquire(&s, req(Some(mins(120))), t0()).unwrap();
    let l = e.get(id).unwrap();
    assert_eq!((l.idle_secs, l.idle_asked_secs), (1800, Some(7200)));
    e.release(&s, id, Some("a@n"), t0()).unwrap();
    let (id, _) = e.acquire(&s, req(Some(mins(10))), t0()).unwrap();
    let l = e.get(id).unwrap();
    assert_eq!((l.idle_secs, l.idle_asked_secs), (600, None), "less is fine");
}

/// sc-8966: a kind with start_down is marked down when the authority first sees it, never on the first look (an
/// upgrade marks nothing down), and a reload never undoes a `kind up`.
#[test]
fn a_new_kind_with_start_down_starts_down_once() {
    let first = settings::parse("kinds:\n  box1:\n    slots: 1\n    start_down: \"no server yet\"\n").unwrap();
    let mut e = Engine::new(State::default(), t0());
    crate::runner::start_down(&mut e, &first, t0());
    assert!(e.state.down.is_empty(), "the first look takes every kind as seen");
    let more = settings::parse(
        "kinds:\n  box1:\n    slots: 1\n    start_down: \"no server yet\"\n  box2:\n    slots: 1\n    start_down: \"paused\"\n",
    )
    .unwrap();
    crate::runner::start_down(&mut e, &more, t0());
    assert_eq!(e.state.down.get("box2").map(|d| d.reason.as_str()), Some("paused"));
    assert!(!e.state.down.contains_key("box1"));
    e.state.down.remove("box2");
    crate::runner::start_down(&mut e, &more, t0());
    assert!(e.state.down.is_empty(), "marked up stays up");
    // Saved with the state: a restarted authority keeps what it knew.
    let back: State = serde_json::from_str(&serde_json::to_string(&e.state).unwrap()).unwrap();
    assert!(back.known_kinds.unwrap().contains("box2"));
}

/// sc-9071: a kind marked down, asked for by name. Without `alert_wait_after` nothing starts it on request, so the
/// request is refused at once and names its pool (one waited on a paused box until its caller gave up); a pool's
/// place, and `--or`, still pass over it. With `alert_wait_after` the request waits, and its `lease.queue` trips
/// after that long whatever the pool's other members are doing, so whatever starts the box hears it.
#[test]
fn a_down_kind_asked_for_by_name_is_refused_unless_something_wakes_it() {
    let s = settings::parse(&format!("{SETTINGS}{POOL}")).unwrap();
    let mut e = Engine::new(State::default(), t0());
    e.state.down.insert("rented".into(), Down { since: t0(), by: "infra@n".into(), reason: "paused: idle".into() });
    let req = |holder: &str, wait: bool, pool: Option<&str>| Request {
        kind: "rented".into(),
        reason: "cargo build".into(),
        holder: holder.into(),
        wait,
        pool: pool.map(str::to_string),
        ..Default::default()
    };
    for wait in [true, false] {
        match e.acquire(&s, req("a@n", wait, None), t0()) {
            Err(Refusal::Down(why)) => {
                assert!(why.contains("rented is down since"), "{why}");
                assert!(why.contains("paused: idle") && why.contains("`build`"), "{why}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }
    assert!(e.state.leases.is_empty(), "nothing left in line");
    // A pool's place waits in its line, as before.
    let (id, ch) = e.acquire(&s, req("b@n", true, Some("build")), t0()).unwrap();
    assert!(started(&ch).is_empty());
    assert_eq!(e.get(id).unwrap().phase, Phase::Waiting);

    // Not a pool member: it says how it gets started.
    let alone = settings::parse("kinds:\n  box:\n    slots: 1\n").unwrap();
    let mut e = Engine::new(State::default(), t0());
    e.state.down.insert("box".into(), Down { since: t0(), by: "infra@n".into(), reason: "gone".into() });
    let r = Request {
        kind: "box".into(),
        reason: "cargo build".into(),
        holder: "a@n".into(),
        wait: true,
        ..Default::default()
    };
    match e.acquire(&alone, r.clone(), t0()) {
        Err(Refusal::Down(why)) => assert!(why.contains("fleetlayer lease kind up box"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }

    // With alert_wait_after: it waits, and starts when the kind is marked up.
    let wakes = settings::parse("kinds:\n  box:\n    slots: 1\n    alert_wait_after: 2m\n").unwrap();
    let (id, ch) = e.acquire(&wakes, r, t0()).unwrap();
    assert!(started(&ch).is_empty(), "down: nothing starts");
    e.state.down.remove("box");
    assert_eq!(started(&e.tick(&wakes, None, t0() + mins(3))), vec![id]);
}

#[tokio::test]
async fn a_by_name_request_for_a_down_pool_member_trips_its_queue_signal() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let a = authority(dir.path(), fake.clone()).await;
    let pool = POOL.replace("  rented:\n    slots: 1\n", "  rented:\n    slots: 1\n    alert_wait_after: 2m\n");
    std::fs::write(dir.path().join("leases.yaml"), format!("{SETTINGS}{pool}")).unwrap();
    a.round().await;
    let queue = |f: &Fake| -> Vec<fleetlayer_protocol::ext::Event> {
        f.events.lock().unwrap().iter().filter(|e| e.kind == "lease.queue").cloned().collect()
    };
    let d = crate::engine::Down { since: Timestamp::now(), by: "infra@laptop".into(), reason: "paused: idle".into() };
    a.engine.lock().await.state.down.insert("rented".into(), d);
    // The own machine is free, so the pool's overflow would never wake the rented box: only the by-name request does.
    let s = a.settings.lock().await.clone();
    let now = Timestamp::now();
    let id = {
        let mut e = a.engine.lock().await;
        let r = Request {
            kind: "rented".into(),
            reason: "cargo build on the box".into(),
            holder: "a@laptop".into(),
            wait: true,
            ..Default::default()
        };
        e.acquire(&s, r, now).unwrap().0
    };
    a.round().await;
    assert!(queue(&fake).is_empty(), "not two minutes yet");
    a.engine.lock().await.state.leases.get_mut(&id).unwrap().requested_at = now - mins(3);
    a.round().await;
    eventually(|| queue(&fake).len() == 1).await;
    let q = &queue(&fake)[0];
    assert_eq!(
        (q.subject.as_deref(), q.body["state"].as_str(), q.body["down"].as_bool()),
        (Some("rented"), Some("tripped"), Some(true))
    );
}

/// A pool in --or (sc-9946): the caller's own kind first, then the pool's members by its tiers, each place taken for the
/// pool; the pool counts as one of the five; two pools, or a pool beside its own member, are refused.
#[tokio::test]
async fn a_pool_can_be_one_of_the_kinds_in_or() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": []});
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    let a = authority(dir.path(), fake.clone()).await;
    let mut yaml = String::from("kinds:\n  own:\n    slots: 1\n");
    for k in ["box1", "box2", "k1", "k2", "k3", "k4"] {
        yaml.push_str(&format!("  {k}:\n    slots: 1\n"));
    }
    yaml.push_str("pools:\n  build:\n    members:\n      - {kind: box2, tier: 2}\n      - {kind: box1, tier: 1}\n");
    yaml.push_str("    overflow_after: 5m\n  other:\n    members: [{kind: k4}]\n    overflow_after: 5m\n");
    std::fs::write(dir.path().join("leases.yaml"), yaml).unwrap();
    a.round().await;
    let sock = a.paths.socket();
    let ask = |who: &'static str, args: Value| {
        let sock = sock.clone();
        async move { crate::serve::ask(&sock, "acquire", Some(who), args, |_| {}).await }
    };
    let got = ask("a@laptop", json!({"kind": "own", "or": ["build"], "reason": "cargo build"})).await.unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["pool"].as_str()), (Some("own"), None));
    // Own kind full: the pool's lowest tier, taken for the pool.
    let got = ask("b@laptop", json!({"kind": "own", "or": ["build"], "reason": "cargo build"})).await.unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["pool"].as_str()), (Some("box1"), Some("build")));
    // The pool as the kind with --or beside it: the own kinds still come first.
    let got = ask("c@laptop", json!({"kind": "build", "or": ["k1"], "reason": "cargo build"})).await.unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["pool"].as_str()), (Some("k1"), None));
    let got = ask("d@laptop", json!({"kind": "build", "or": ["k1"], "reason": "cargo build"})).await.unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["pool"].as_str()), (Some("box2"), Some("build")));
    // Everything full: busy, and nothing left queued.
    let e = ask("e@laptop", json!({"kind": "own", "or": ["build"], "reason": "cargo build"})).await.unwrap_err();
    assert!(e.to_string().contains("busy"), "{e}");
    assert_eq!(a.engine.lock().await.state.leases.values().filter(|l| l.holder == "e@laptop").count(), 0);
    // Five own kinds and a pool are allowed (the pool counts as one); six own kinds aren't.
    let five = json!({"kind": "own", "or": ["k1", "k2", "k3", "box1", "other"], "reason": "cargo build"});
    let got = ask("f@laptop", five).await.unwrap();
    assert_eq!(got["lease"]["kind"].as_str(), Some("k2"));
    let six = json!({"kind": "own", "or": ["k1", "k2", "k3", "box1", "box2"], "reason": "cargo build"});
    let e = ask("f@laptop", six).await.unwrap_err();
    assert!(e.to_string().contains("at most five"), "{e}");
    let refused = |args: Value| ask("g@laptop", args);
    let e = refused(json!({"kind": "own", "or": ["build", "other"], "reason": "cargo build"})).await.unwrap_err();
    assert!(e.to_string().contains("one pool at most"), "{e}");
    let e = refused(json!({"kind": "box1", "or": ["build"], "reason": "cargo build"})).await.unwrap_err();
    assert!(e.to_string().contains("box1 is a member of the build pool"), "{e}");
}

/// A pool's members are the operator's, up to MAX_POOL: a pool of seven takes leases (the five-kind cap of a caller's
/// own --or refused every pooled build once the pool reached six, 5 Dec 2026), and --or itself still stops at five.
#[tokio::test]
async fn a_pool_of_more_than_five_members_takes_leases_and_or_stops_at_five() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}], "sessions": []});
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    let a = authority(dir.path(), fake.clone()).await;
    let mut yaml = String::from("kinds:\n");
    for i in 1..=7 {
        yaml.push_str(&format!("  box{i}:\n    slots: 1\n"));
    }
    yaml.push_str("pools:\n  build:\n    members:\n");
    for i in 1..=7 {
        yaml.push_str(&format!("      - {{kind: box{i}, tier: {i}}}\n"));
    }
    yaml.push_str("    overflow_after: 5m\n");
    std::fs::write(dir.path().join("leases.yaml"), yaml).unwrap();
    a.round().await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build", "reason": "cargo build", "wait": false});
    let got = crate::serve::ask(&sock, "acquire", Some("a@laptop"), args, |_| {}).await.unwrap();
    assert_eq!((got["lease"]["kind"].as_str(), got["lease"]["pool"].as_str()), (Some("box1"), Some("build")));
    let six = json!({"kind": "box2", "or": ["box3", "box4", "box5", "box6", "box7"], "reason": "x", "wait": false});
    let e = crate::serve::ask(&sock, "acquire", Some("b@laptop"), six, |_| {}).await.unwrap_err();
    assert!(e.to_string().contains("at most five kinds"), "{e}");
}

/// A claim its service can't apply is refused before anyone approves it, once the service has said what it takes; one
/// the service couldn't apply ends saying why, never sits held with nothing behind it (sc-10264).
#[test]
fn a_claim_its_service_cant_apply_is_refused_or_ends_saying_why() {
    let text = SETTINGS.replace("    events: leases\n", "    events: leases\n    applier: [\"-@mail-box\"]\n");
    let s = settings::parse(&text).unwrap();
    assert!(settings::parse(&SETTINGS.replace("    slots: 2\n", "    slots: 2\n    applier: [x]\n")).is_err());
    let mut e = Engine::new(State::default(), t0());
    let ask = |account: &str| Request {
        kind: "gmail-filter".into(),
        payload: Some(json!({"account": account, "query": "from:ci@example.com"})),
        reason: "watching CI myself while I fix it".into(),
        holder: "fixer@laptop".into(),
        ..Default::default()
    };
    // Before the service says anything, any value its pattern allows is taken, as before.
    let (before, _) = e.acquire(&s, ask("work"), t0()).unwrap();
    // Only the applier may say what it takes, and only values the field's pattern allows.
    let take = |e: &mut Engine, who: &str, v: &[&str]| {
        e.accept(&s, who, ("gmail-filter", "account"), v.iter().map(|v| v.to_string()).collect(), t0())
    };
    assert!(take(&mut e, "fixer@laptop", &["work"]).unwrap_err().contains("doesn't apply gmail-filter"));
    assert!(take(&mut e, "-@mail-box", &["Not Valid!"]).unwrap_err().contains("must match"));
    assert!(e.accept(&s, "-@mail-box", ("gmail-filter", "label"), vec![], t0()).is_err(), "no such field");
    assert!(take(&mut e, "-@mail-box", &["personal", "docspring", "personal"]).unwrap());
    assert!(!take(&mut e, "-@mail-box", &["docspring", "personal"]).unwrap(), "the same again changes nothing");
    match e.acquire(&s, ask("work"), t0()) {
        Err(Refusal::Invalid(m)) => {
            assert!(m.contains("can't apply account 'work': it takes docspring, personal"), "{m}")
        }
        other => panic!("{other:?}"),
    }
    let (id, _) = e.acquire(&s, ask("personal"), t0()).unwrap();
    // Saved and read back.
    let back: State = serde_json::from_str(&serde_json::to_string(&e.state).unwrap()).unwrap();
    assert_eq!(back.accepts["gmail-filter"]["account"].values, ["docspring", "personal"]);
    // Nothing to apply until it's held; then the applier says it did, or that it couldn't.
    assert!(e.applied(&s, "-@mail-box", id, None, t0()).unwrap_err().contains("isn't held"));
    e.approved(&s, id, t0());
    e.approved(&s, before, t0());
    assert!(e.applied(&s, "fixer@laptop", id, None, t0()).unwrap_err().contains("doesn't apply"));
    assert!(e.applied(&s, "-@mail-box", id, None, t0() + mins(1)).unwrap().is_empty());
    assert_eq!(e.get(id).unwrap().applied_at, Some(t0() + mins(1)));
    assert!(e.applied(&s, "-@mail-box", before, Some("x"), t0()).unwrap_err().contains("say why"));
    let ch = e.applied(&s, "-@mail-box", before, Some("account work isn't in the runner's config"), t0()).unwrap();
    assert_eq!(ended(&ch), vec![(before, EndReason::NotApplied)]);
    let gone = e.ended(before).unwrap();
    assert_eq!(gone.detail.as_deref(), Some("account work isn't in the runner's config"));
    assert_eq!(gone.by.as_deref(), Some("-@mail-box"));
    assert_eq!(serde_json::to_value(gone.why).unwrap(), "not_applied");
    assert!(e.applied(&s, "-@mail-box", before, None, t0()).unwrap_err().contains("has ended"));
    // Taking nothing refuses everything.
    assert!(take(&mut e, "-@mail-box", &[]).unwrap());
    assert!(
        matches!(e.acquire(&s, ask("personal"), t0()), Err(Refusal::Invalid(m)) if m.contains("none at the moment"))
    );
}

#[tokio::test]
async fn another_persons_lease_shows_in_the_queue_but_not_what_it_claims() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}, {"name": "hers", "online": true}],
        "sessions": [{"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}},
                     {"node": "hers", "ended": null, "meta": {"tab": "m", "status": "working"}}]});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let args = json!({"kind": "build-server", "reason": "her private build"});
    let got = crate::serve::ask(&sock, "acquire", Some("m@hers"), args, |_| {}).await.unwrap();
    let id = got["lease"]["id"].as_u64().unwrap();
    *fake.unreadable.lock().unwrap() = vec!["m@hers".into()];
    let held = |v: &Value| {
        v["kinds"].as_array().unwrap().iter().find(|k| k["name"] == "build-server").unwrap()["held"][0].clone()
    };
    // Someone who may not read her session sees that she holds a slot, not why.
    let list = crate::serve::ask(&sock, "list", Some("a@laptop"), json!({}), |_| {}).await.unwrap();
    let l = held(&list);
    assert_eq!((l["holder"].as_str(), l["hidden"].as_bool()), (Some("m@hers"), Some(true)));
    assert!(!list.to_string().contains("her private build"), "{list}");
    let shown = crate::serve::ask(&sock, "show", Some("a@laptop"), json!({"id": id}), |_| {}).await.unwrap();
    assert!(!shown.to_string().contains("her private build") && shown["lease"]["hidden"] == true, "{shown}");
    let asked = ("a@laptop".to_string(), "m@hers".to_string());
    assert_eq!(*fake.read_asked.lock().unwrap(), [asked], "asked once per holder, and the answer kept a minute");
    // She, her own node, and the node itself see it whole, without asking.
    fake.read_asked.lock().unwrap().clear();
    for who in [Some("m@hers"), Some("other@hers"), None] {
        let list = crate::serve::ask(&sock, "list", who, json!({}), |_| {}).await.unwrap();
        assert_eq!(held(&list)["reason"], "her private build", "{who:?}");
    }
    assert!(fake.read_asked.lock().unwrap().is_empty());
    // Once the policy lets a caller read her session (one person, or the same person's agents), it's whole: a caller
    // not asked about in the last minute is asked again.
    fake.unreadable.lock().unwrap().clear();
    let list = crate::serve::ask(&sock, "list", Some("b@laptop"), json!({}), |_| {}).await.unwrap();
    assert_eq!(held(&list)["reason"], "her private build");
    // Ended ones too.
    *fake.unreadable.lock().unwrap() = vec!["m@hers".into()];
    crate::serve::ask(&sock, "release", Some("m@hers"), json!({"id": id}), |_| {}).await.unwrap();
    let list = crate::serve::ask(&sock, "list", Some("a@laptop"), json!({}), |_| {}).await.unwrap();
    assert_eq!(list["ended"][0]["hidden"], true, "{list}");
    assert!(!list.to_string().contains("her private build"), "{list}");
}

#[test]
fn a_hidden_lease_keeps_nothing_drawn_from_its_payload() {
    let mut l = json!({"id": 1, "kind": "gmail-filter", "holder": "m@hers", "reason": "watching my CI",
        "payload": {"account": "personal", "query": "from:x"}, "payloadKey": "k", "group": "personal",
        "requestKey": "r", "detail": "no such account", "phase": "held"});
    runner::hide(&mut l);
    let text = l.to_string();
    for gone in ["watching my CI", "from:x", "personal", "\"k\"", "\"r\"", "no such account"] {
        assert!(!text.contains(gone), "{gone} in {text}");
    }
    assert_eq!(
        (l["holder"].as_str(), l["phase"].as_str(), l["hidden"].as_bool()),
        (Some("m@hers"), Some("held"), Some(true))
    );
}

#[test]
fn a_busy_kind_names_who_holds_it_but_only_its_own_machines_reasons() {
    let s = settings::parse(SETTINGS).unwrap();
    let mut e = Engine::new(State::default(), t0());
    let ask = |holder: &str, reason: &str| Request {
        kind: "build-server".into(),
        reason: reason.into(),
        holder: holder.into(),
        ..Default::default()
    };
    e.acquire(&s, ask("m@hers", "her private build"), t0()).unwrap();
    e.acquire(&s, ask("b@laptop", "my build"), t0()).unwrap();
    let busy = e.acquire(&s, ask("c@laptop", "another"), t0()).unwrap_err().to_string();
    assert!(busy.contains("m@hers since") && busy.contains("b@laptop since") && busy.contains("my build"), "{busy}");
    assert!(!busy.contains("her private build"), "{busy}");
}

/// `lease run` asks for its kind's longest limit (sc-13055): a command tied to its process keeps the lease while it
/// runs, up to `max_ttl`, where it used to lose it at `ttl` with the command still running. Without the ask, a lease
/// gets the kind's `ttl` as before, and an explicit `--ttl` wins.
#[test]
fn lease_run_gets_the_kinds_longest_limit() {
    let s =
        settings::parse(&SETTINGS.replace("    ttl: 2h\n    idle: 30m", "    ttl: 2h\n    max_ttl: 6h\n    idle: 30m"))
            .unwrap();
    let mut e = Engine::new(State::default(), t0());
    let tied = |ttl_max: bool, ttl: Option<SignedDuration>| Request {
        tie: Some(Tie::Process { pid: 4242 }),
        ttl_max,
        ttl,
        ..build("-@agents", false)
    };
    let expires = |e: &Engine, id: u64| e.get(id).and_then(|l| l.expires_at);
    let (run, _) = e.acquire(&s, tied(true, None), t0()).unwrap();
    assert_eq!(expires(&e, run), Some(t0() + mins(360)), "the kind's max_ttl");
    let (plain, _) = e.acquire(&s, tied(false, None), t0()).unwrap();
    assert_eq!(expires(&e, plain), Some(t0() + mins(120)), "the kind's ttl, as before");
    e.release(&s, run, None, t0()).unwrap();
    let (asked, _) = e.acquire(&s, tied(true, Some(mins(30))), t0()).unwrap();
    assert_eq!(expires(&e, asked), Some(t0() + mins(30)), "an explicit --ttl wins");
}
