//! The sealed names wire model (`src/sealed_wire.rs`): a plane that seals never receives a clear name.

use fleetlayer_models::sealed_wire::{NO_CLEAR_NAME, SealedWire};
use stateright::{Checker, Model};

const FIXED: SealedWire = SealedWire { refuse_after_sealing: true, count_from_naming: true, node_seals_itself: false };

#[test]
fn with_both_fixes_a_plane_that_seals_never_receives_a_clear_name() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn a_node_that_seals_itself_never_sends_a_clear_name_even_without_them() {
    let model = SealedWire { refuse_after_sealing: false, count_from_naming: false, node_seals_itself: true };
    assert!(model.checker().spawn_bfs().join().discovery(NO_CLEAR_NAME).is_none());
}

#[test]
fn a_request_that_waited_out_the_restart_sends_its_tab() {
    let model = SealedWire { refuse_after_sealing: false, ..FIXED };
    assert!(model.checker().spawn_bfs().join().discovery(NO_CLEAR_NAME).is_some());
}

#[test]
fn a_count_taken_when_the_wait_starts_misses_a_link_that_came_back_first() {
    let model = SealedWire { count_from_naming: false, ..FIXED };
    assert!(model.checker().spawn_bfs().join().discovery(NO_CLEAR_NAME).is_some());
}

/// Prints the shortest runs: `cargo test -p fleetlayer-models --test sealed_wire -- --ignored --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{sealed_wire::sequence_diagram, shortest};
    for model in [SealedWire { refuse_after_sealing: false, ..FIXED }, SealedWire { count_from_naming: false, ..FIXED }]
    {
        println!("{}\n", sequence_diagram(shortest(&model, NO_CLEAR_NAME).unwrap()));
    }
}
