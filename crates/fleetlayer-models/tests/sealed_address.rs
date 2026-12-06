//! The sealed address model (`src/sealed_address.rs`): a sealed message reaches only the session it names, once.

use fleetlayer_models::sealed_address::{ONCE, ONLY_NAMED, SealedAddress};
use stateright::{Checker, Model};

const FIXED: SealedAddress =
    SealedAddress { names_the_target: true, sealed_for_the_message: true, id_kept_while_fresh: true };

#[test]
fn with_every_check_a_sealed_message_reaches_its_session_once() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn each_check_is_needed() {
    let elsewhere = SealedAddress { names_the_target: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(elsewhere.discovery(ONLY_NAMED).is_some());
    let reused = SealedAddress { sealed_for_the_message: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(reused.discovery(ONCE).is_some());
}

#[test]
fn an_id_forgotten_while_its_address_is_fresh_lets_a_replay_in() {
    let checker = SealedAddress { id_kept_while_fresh: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(ONCE).is_some());
    assert!(checker.discovery(ONLY_NAMED).is_none());
}

/// Prints the shortest runs: `cargo test -p fleetlayer-models --test sealed_address -- --ignored --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{sealed_address::sequence_diagram, shortest};
    let forgotten = SealedAddress { id_kept_while_fresh: false, ..FIXED };
    println!("{}\n", sequence_diagram(shortest(&forgotten, ONCE).unwrap()));
    let elsewhere = SealedAddress { names_the_target: false, ..FIXED };
    println!("{}\n", sequence_diagram(shortest(&elsewhere, ONLY_NAMED).unwrap()));
}
