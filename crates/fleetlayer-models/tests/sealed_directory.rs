//! The sealed directory model (`src/sealed_directory.rs`): a reader shows only names the session's node sealed, never
//! an older one after a newer.

use fleetlayer_models::sealed_directory::{NO_ROLLBACK, ONLY_SEALED_NAMES, SealedDirectory};
use stateright::{Checker, Model};

const FIXED: SealedDirectory =
    SealedDirectory { sender_is_named_node: true, keep_highest: true, drop_clear_names: true, reader_restarts: false };

#[test]
fn with_every_check_a_reader_shows_only_sealed_names_and_never_rolls_back() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn each_check_is_needed() {
    let forged = SealedDirectory { sender_is_named_node: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(forged.discovery(ONLY_SEALED_NAMES).is_some());
    let clear = SealedDirectory { drop_clear_names: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(clear.discovery(ONLY_SEALED_NAMES).is_some());
    let replayed = SealedDirectory { keep_highest: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(replayed.discovery(NO_ROLLBACK).is_some());
    assert!(replayed.discovery(ONLY_SEALED_NAMES).is_none());
}

#[test]
fn a_reader_that_restarts_can_be_shown_an_older_name() {
    let checker = SealedDirectory { reader_restarts: true, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(NO_ROLLBACK).is_some(), "the sequences it opened are kept in memory only");
    assert!(checker.discovery(ONLY_SEALED_NAMES).is_none());
}

/// Prints the shortest runs: `cargo test -p fleetlayer-models --test sealed_directory -- --ignored --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{sealed_directory::sequence_diagram, shortest};
    let replayed = SealedDirectory { keep_highest: false, ..FIXED };
    println!("{}\n", sequence_diagram(shortest(&replayed, NO_ROLLBACK).unwrap()));
    let forged = SealedDirectory { sender_is_named_node: false, ..FIXED };
    println!("{}\n", sequence_diagram(shortest(&forged, ONLY_SEALED_NAMES).unwrap()));
    let restarted = SealedDirectory { reader_restarts: true, ..FIXED };
    println!("{}\n", sequence_diagram(shortest(&restarted, NO_ROLLBACK).unwrap()));
}
