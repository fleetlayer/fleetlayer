//! The usage holds model (`src/usage_holds.rs`): messages held for a paused session reach it at most once, in order,
//! none is lost without a word, and nothing a sender sends gets past the hold.

use fleetlayer_models::usage_holds::{AT_MOST_ONCE, HOLD_KEPT, IN_ORDER, NOTHING_LOST_UNSAID, UsageHolds};
use stateright::{Checker, Model};

const FIXED: UsageHolds = UsageHolds {
    keep_until_delivered: true,
    new_wait_behind_release: true,
    report_failed: true,
    pass_by_notice_mark: true,
};

#[test]
fn with_every_fix_held_messages_arrive_once_in_order_and_none_is_lost_unsaid() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn a_release_taken_into_memory_is_lost_in_a_crash() {
    let checker = UsageHolds { keep_until_delivered: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(NOTHING_LOST_UNSAID).is_some());
    assert!(checker.discovery(AT_MOST_ONCE).is_none());
}

#[test]
fn a_message_sent_during_a_release_overtakes_the_held_ones() {
    let checker = UsageHolds { new_wait_behind_release: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(IN_ORDER).is_some());
}

#[test]
fn a_held_message_that_fails_is_lost_unsaid() {
    let checker = UsageHolds { report_failed: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(NOTHING_LOST_UNSAID).is_some());
}

#[test]
fn a_sender_naming_a_usage_subkind_gets_past_the_hold() {
    let checker = UsageHolds { pass_by_notice_mark: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(HOLD_KEPT).is_some());
}

/// Prints the shortest runs that break each rule: `cargo test -p fleetlayer-models --test usage_holds -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{shortest, usage_holds::sequence_diagram};
    for (name, model, rule) in [
        ("in-memory", UsageHolds { keep_until_delivered: false, ..FIXED }, NOTHING_LOST_UNSAID),
        ("overtaken", UsageHolds { new_wait_behind_release: false, ..FIXED }, IN_ORDER),
        ("failed", UsageHolds { report_failed: false, ..FIXED }, NOTHING_LOST_UNSAID),
        ("subkind", UsageHolds { pass_by_notice_mark: false, ..FIXED }, HOLD_KEPT),
    ] {
        println!("{name}:\n{}\n", sequence_diagram(shortest(&model, rule).unwrap()));
    }
}
