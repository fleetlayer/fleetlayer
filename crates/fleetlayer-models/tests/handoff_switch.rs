//! The switch model (`src/handoff_switch.rs`): never two sessions in the tab, a new session can always read its note,
//! and the work carries on in one session.

use fleetlayer_models::handoff_switch::{HandoffSwitch, NOTE_READABLE, ONE_IN_THE_TAB, WORK_CARRIES_ON};
use stateright::{Checker, Model};

const FIXED: HandoffSwitch =
    HandoffSwitch { keep_unsure_handoff: true, resume_only_when_sure: true, switch_survives_restart: true };

#[test]
fn with_every_fix_one_session_carries_on_and_reads_its_note() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn a_handoff_deleted_on_a_timeout_leaves_the_new_session_without_its_note() {
    let checker = HandoffSwitch { keep_unsure_handoff: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(NOTE_READABLE).is_some());
}

#[test]
fn resuming_on_any_error_puts_two_sessions_in_the_tab() {
    let checker = HandoffSwitch { resume_only_when_sure: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(ONE_IN_THE_TAB).is_some());
}

#[test]
fn a_switch_forgotten_in_a_restart_leaves_no_session() {
    let checker = HandoffSwitch { switch_survives_restart: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(WORK_CARRIES_ON).is_some());
}

/// Prints the shortest runs that break each rule: `cargo test -p fleetlayer-models --test handoff_switch -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{handoff_switch::sequence_diagram, shortest};
    for (name, model, rule) in [
        ("note-deleted", HandoffSwitch { keep_unsure_handoff: false, ..FIXED }, NOTE_READABLE),
        ("two-in-tab", HandoffSwitch { resume_only_when_sure: false, ..FIXED }, ONE_IN_THE_TAB),
        ("forgotten", HandoffSwitch { switch_survives_restart: false, ..FIXED }, WORK_CARRIES_ON),
    ] {
        println!("{name}:\n{}\n", sequence_diagram(shortest(&model, rule).unwrap()));
    }
}
