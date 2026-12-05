//! The peer message model (`src/peer_send.rs`): a message to a connected fleet is delivered at most once, and the
//! sender is never told "not delivered" for one that was.

use fleetlayer_models::peer_send::{DELIVERED_AT_MOST_ONCE, LAST_WORD_TRUE, PeerSend};
use stateright::{Checker, Model};

#[test]
fn with_both_fixes_a_message_is_delivered_once_and_the_sender_told_the_truth() {
    PeerSend { fx_from_first_send: true, pending_answered_as_pending: true, unsure_kept: true }.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn an_id_from_the_clocks_window_delivers_a_retry_twice() {
    let model = PeerSend { fx_from_first_send: false, pending_answered_as_pending: true, unsure_kept: true };
    assert!(model.checker().spawn_bfs().join().discovery(DELIVERED_AT_MOST_ONCE).is_some());
}

#[test]
fn a_pending_id_answered_not_delivered_misleads_the_sender() {
    let model = PeerSend { fx_from_first_send: true, pending_answered_as_pending: false, unsure_kept: true };
    let checker = model.checker().spawn_bfs().join();
    assert!(checker.discovery(LAST_WORD_TRUE).is_some());
    assert!(checker.discovery(DELIVERED_AT_MOST_ONCE).is_none());
}

#[test]
fn a_delivery_that_timed_out_answered_not_delivered_delivers_a_resend_twice() {
    let model = PeerSend { fx_from_first_send: true, pending_answered_as_pending: true, unsure_kept: false };
    let checker = model.checker().spawn_bfs().join();
    assert!(checker.discovery(DELIVERED_AT_MOST_ONCE).is_some());
    assert!(checker.discovery(LAST_WORD_TRUE).is_some());
}

/// Prints the shortest runs that break each rule: `cargo test -p fleetlayer-models --test peer_send -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{peer_send::sequence_diagram, shortest};
    let twice = PeerSend { fx_from_first_send: false, pending_answered_as_pending: true, unsure_kept: true };
    println!("{}\n", sequence_diagram(shortest(&twice, DELIVERED_AT_MOST_ONCE).unwrap()));
    let misled = PeerSend { fx_from_first_send: true, pending_answered_as_pending: false, unsure_kept: true };
    println!("{}\n", sequence_diagram(shortest(&misled, LAST_WORD_TRUE).unwrap()));
    let unsure = PeerSend { fx_from_first_send: true, pending_answered_as_pending: true, unsure_kept: false };
    println!("{}", sequence_diagram(shortest(&unsure, DELIVERED_AT_MOST_ONCE).unwrap()));
}
