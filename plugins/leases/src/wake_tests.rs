//! When a pool's member that's down is woken (`Engine::wake_rule`): members full of holders keep `overflow_after`,
//! members that all refuse for room (a strained laptop) cost only ROOM_HOLD. And `up_when_node_back`: a down kind whose
//! box someone started again is marked up when its node comes back online. A member with `wakeable: false` is passed
//! over.

use super::*;

const ROOMY: &str = "kinds:\n  laptop:\n    slots: 2\n    admit: {machine: laptop}\n  own:\n    slots: 1\n  box1:\n    slots: 2\n  box2:\n    slots: 2\npools:\n  build:\n    members:\n      - {kind: laptop, tier: 1}\n      - {kind: box1, tier: 2}\n      - {kind: box2, tier: 3}\n    overflow_after: 5m\n";

fn down(e: &mut Engine, kind: &str) {
    e.state.down.insert(kind.into(), Down { since: t0(), by: "infra@n".into(), reason: "paused: idle".into() });
}

fn laptop_room(e: &mut Engine, why: Option<&str>) {
    e.set_room([("laptop".to_string(), ("laptop".to_string(), why.map(str::to_string)))].into());
}

fn secs(s: i64) -> SignedDuration {
    SignedDuration::from_secs(s)
}

#[test]
fn a_pool_whose_up_members_all_refuse_for_room_wakes_the_next_box_after_a_minute() {
    let s = settings::parse(ROOMY).unwrap();
    let mut e = Engine::new(State::default(), t0());
    down(&mut e, "box1");
    down(&mut e, "box2");
    laptop_room(&mut e, Some("laptop is strained"));
    e.note_room(&s, t0());
    // Just strained: the overflow wait still applies, so a flicker wakes nothing.
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(30)), Some((mins(5), true)));
    e.note_room(&s, t0() + secs(61));
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(61)), Some((ROOM_HOLD, true)));
    // Tiers aren't compressed: box2 waits until box1 is up.
    assert_eq!(e.wake_rule(&s, "box2", t0() + secs(61)).map(|w| w.1), Some(false));
    // The laptop that's up isn't a pool member that's down.
    assert_eq!(e.wake_rule(&s, "laptop", t0() + secs(61)), None);

    // Fine again for a moment: the minute starts over.
    laptop_room(&mut e, None);
    e.note_room(&s, t0() + secs(70));
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(70)), Some((mins(5), false)), "the laptop has room: no wake");
    laptop_room(&mut e, Some("laptop is strained"));
    e.note_room(&s, t0() + secs(80));
    e.note_room(&s, t0() + secs(120));
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(120)).map(|w| w.0), Some(mins(5)), "40 seconds, not a minute");
    e.note_room(&s, t0() + secs(141));
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(141)).map(|w| w.0), Some(ROOM_HOLD));
}

#[test]
fn members_full_of_holders_keep_the_overflow_wait() {
    // `own` has no admission: full of holders, a slot frees soon, so the strained laptop beside it doesn't hurry box1.
    let yaml = ROOMY.replace(
        "      - {kind: laptop, tier: 1}\n",
        "      - {kind: own, tier: 0}\n      - {kind: laptop, tier: 1}\n",
    );
    let s = settings::parse(&yaml).unwrap();
    let mut e = Engine::new(State::default(), t0());
    down(&mut e, "box1");
    down(&mut e, "box2");
    laptop_room(&mut e, Some("laptop is strained"));
    let r = Request { kind: "own".into(), reason: "cargo build".into(), holder: "a@n".into(), ..Default::default() };
    e.acquire(&s, r, t0()).unwrap();
    for t in [0, 61, 600] {
        e.note_room(&s, t0() + secs(t));
    }
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(600)), Some((mins(5), true)));
    // With the own machine paused too, every member that's up refuses for room: the lowest one down goes after a
    // minute, and box1 still waits for it.
    down(&mut e, "own");
    e.note_room(&s, t0() + secs(601));
    e.note_room(&s, t0() + secs(662));
    assert_eq!(e.wake_rule(&s, "own", t0() + secs(662)), Some((ROOM_HOLD, true)));
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(662)).map(|w| w.1), Some(false));
}

/// sc-10880: a memory gate held the own machines (tier 0) down for hours, and the paused box at tier 1 was never
/// woken because a lower member was down. A member with `wakeable: false` is passed over, and gets no pool wake.
#[test]
fn a_member_waking_cannot_bring_back_is_passed_over() {
    let gated = ROOMY.replace("  own:\n    slots: 1\n", "  own:\n    slots: 1\n    wakeable: false\n").replace(
        "      - {kind: laptop, tier: 1}\n",
        "      - {kind: own, tier: 0}\n      - {kind: laptop, tier: 1}\n",
    );
    let s = settings::parse(&gated).unwrap();
    let mut e = Engine::new(State::default(), t0());
    for k in ["own", "box1", "box2"] {
        down(&mut e, k);
    }
    laptop_room(&mut e, Some("laptop is strained"));
    e.note_room(&s, t0());
    e.note_room(&s, t0() + secs(61));
    assert_eq!(e.wake_rule(&s, "own", t0() + secs(61)), None, "nothing wakes the gated machine");
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(61)), Some((ROOM_HOLD, true)));
    // Tiers above still go one at a time: box2 waits for box1.
    assert_eq!(e.wake_rule(&s, "box2", t0() + secs(61)).map(|w| w.1), Some(false));

    // Without the setting the old order holds: box1 waits for `own`.
    let s = settings::parse(&gated.replace("    wakeable: false\n", "")).unwrap();
    assert_eq!(e.wake_rule(&s, "box1", t0() + secs(61)).map(|w| w.1), Some(false));
    assert!(settings::parse(&gated.replace("wakeable: false", "wakeable: maybe")).is_err());
}

#[test]
fn a_down_kind_is_marked_up_when_its_node_comes_back_after_going_offline() {
    let s = settings::parse("kinds:\n  box:\n    slots: 2\n    up_when_node_back: box-node\n").unwrap();
    let mut e = Engine::new(State::default(), t0());
    let fleet =
        |online: &[&str]| FleetView { online: online.iter().map(|n| n.to_string()).collect(), ..Default::default() };
    let off = crate::engine::NODE_OFF_FOR;
    down(&mut e, "box");
    // Marked down while the box still runs (taken out by hand): it stays down while the node stays online.
    assert!(e.nodes_back(&s, &fleet(&["box-node"]), t0()).is_empty());
    assert!(e.state.down.contains_key("box"));
    // Paused: the node goes offline. Someone starts the box without `lease kind up`: it comes back, and so does the kind.
    assert!(e.nodes_back(&s, &fleet(&[]), t0()).is_empty());
    assert!(e.nodes_back(&s, &fleet(&[]), t0() + off).is_empty());
    assert!(e.state.down_quiet.contains("box"));
    let later = t0() + off + secs(60);
    assert_eq!(e.nodes_back(&s, &fleet(&["box-node"]), later), vec![("box".to_string(), "box-node".to_string())]);
    assert!(
        !e.state.down.contains_key("box") && e.state.down_quiet.is_empty() && e.state.down_offline_since.is_empty()
    );
    // Another node's coming online means nothing.
    down(&mut e, "box");
    e.nodes_back(&s, &fleet(&[]), later);
    e.nodes_back(&s, &fleet(&[]), later + off);
    assert!(e.nodes_back(&s, &fleet(&["other"]), later + off).is_empty());
    // A kind without the setting stays down whatever its machine does.
    let plain = settings::parse("kinds:\n  box:\n    slots: 2\n").unwrap();
    assert!(e.nodes_back(&plain, &fleet(&["box-node"]), later + off).is_empty() && e.state.down_quiet.is_empty());
    assert!(e.state.down.contains_key("box"));
    let bad = settings::parse("kinds:\n  box:\n    slots: 2\n    up_when_node_back: 'two words'\n").unwrap_err();
    assert!(bad.contains("up_when_node_back"), "{bad}");
}

/// A node that drops for a moment while its box is being paused (16 Dec 2026), or that a round's fleet view misses,
/// doesn't mark the kind up: only one offline for `NODE_OFF_FOR` does, and a return sooner starts that wait again.
#[test]
fn a_node_offline_only_briefly_leaves_its_kind_down() {
    let s = settings::parse("kinds:\n  box:\n    slots: 2\n    up_when_node_back: box-node\n").unwrap();
    let mut e = Engine::new(State::default(), t0());
    let fleet =
        |online: &[&str]| FleetView { online: online.iter().map(|n| n.to_string()).collect(), ..Default::default() };
    let off = crate::engine::NODE_OFF_FOR;
    down(&mut e, "box");
    assert!(e.nodes_back(&s, &fleet(&[]), t0()).is_empty());
    assert!(e.nodes_back(&s, &fleet(&["box-node"]), t0() + secs(30)).is_empty());
    assert!(e.state.down.contains_key("box") && e.state.down_offline_since.is_empty());
    // Offline again: the wait starts over, so nearly NODE_OFF_FOR after the first drop isn't enough.
    assert!(e.nodes_back(&s, &fleet(&[]), t0() + secs(60)).is_empty());
    assert!(e.nodes_back(&s, &fleet(&[]), t0() + off).is_empty());
    assert!(!e.state.down_quiet.contains("box"));
    assert!(e.nodes_back(&s, &fleet(&["box-node"]), t0() + off + secs(5)).is_empty());
    assert!(e.state.down.contains_key("box"));
}

/// Through the authority: the round marks the kind up, says so as `lease.kind_up`, and the waiter starts there.
#[tokio::test]
async fn the_authority_marks_a_restarted_box_up_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let a = authority(dir.path(), fake.clone()).await;
    let yaml = format!("{SETTINGS}  box:\n    slots: 1\n    up_when_node_back: box-node\n");
    std::fs::write(dir.path().join("leases.yaml"), yaml).unwrap();
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "box-node", "online": false}], "sessions": []});
    a.round().await;
    down(&mut *a.engine.lock().await, "box");
    a.round().await;
    // The rounds run on the real clock: the node went offline NODE_OFF_FOR ago.
    {
        let mut e = a.engine.lock().await;
        let since = e.state.down_offline_since.get_mut("box").expect("its node's offline time is kept");
        *since = *since - crate::engine::NODE_OFF_FOR;
    }
    a.round().await;
    assert!(a.engine.lock().await.state.down_quiet.contains("box"));
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "box-node", "online": true}], "sessions": []});
    a.round().await;
    assert!(!a.engine.lock().await.state.down.contains_key("box"));
    eventually(|| fake.events.lock().unwrap().iter().any(|e| e.kind == "lease.kind_up")).await;
    let ev = fake.events.lock().unwrap().iter().find(|e| e.kind == "lease.kind_up").cloned().unwrap();
    assert_eq!(
        (ev.subject.as_deref(), ev.body["by"].as_str(), ev.body["reason"].as_str()),
        (Some("box"), Some("leases (up_when_node_back)"), Some("box-node is online again"))
    );
}
