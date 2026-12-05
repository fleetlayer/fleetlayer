//! The local message model (`src/local_send.rs`): each message to a session of the same fleet reaches it at most once,
//! and the sender is never told "delivered" for one that wasn't, or "not delivered" for one that was.

use fleetlayer_models::local_send::{Ids, LAST_WORD_TRUE, LocalSend, RECEIVED_AT_MOST_ONCE};
use stateright::{Checker, Model};

const FIXED: LocalSend = LocalSend {
    ids: Ids::WhileUnsure,
    claim_then_settle: true,
    timeout_may_arrive: true,
    seen_survives_restart: true,
    deadline: true,
    refused_resend_may_arrive: true,
};

#[test]
fn with_every_fix_each_message_arrives_once_and_the_sender_is_told_the_truth() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn a_new_id_for_each_send_delivers_a_resend_twice() {
    let checker = LocalSend { ids: Ids::Fresh, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(RECEIVED_AT_MOST_ONCE).is_some());
}

#[test]
fn the_first_sends_id_for_the_same_text_swallows_a_second_message() {
    let checker = LocalSend { ids: Ids::Sticky, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(LAST_WORD_TRUE).is_some());
    assert!(checker.discovery(RECEIVED_AT_MOST_ONCE).is_none());
}

#[test]
fn an_id_recorded_before_trying_answers_a_resend_delivered_when_nothing_went_in() {
    let checker = LocalSend { claim_then_settle: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(LAST_WORD_TRUE).is_some());
}

#[test]
fn a_timeout_that_reads_as_failed_misleads_the_sender() {
    let checker = LocalSend { timeout_may_arrive: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(LAST_WORD_TRUE).is_some());
}

#[test]
fn ids_forgotten_in_a_restart_deliver_a_resend_twice() {
    let checker = LocalSend { seen_survives_restart: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(RECEIVED_AT_MOST_ONCE).is_some());
}

#[test]
fn a_send_that_outlives_its_sender_contradicts_the_answer_to_its_resend() {
    let checker = LocalSend { deadline: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(LAST_WORD_TRUE).is_some());
}

#[test]
fn a_refused_resend_that_reads_as_not_delivered_lets_the_next_send_deliver_it_again() {
    let checker = LocalSend { refused_resend_may_arrive: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(LAST_WORD_TRUE).is_some() || checker.discovery(RECEIVED_AT_MOST_ONCE).is_some());
}

/// Prints the shortest runs that break each rule: `cargo test -p fleetlayer-models --test local_send -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{local_send::sequence_diagram, shortest};
    for (name, model, rule) in [
        ("fresh", LocalSend { ids: Ids::Fresh, ..FIXED }, RECEIVED_AT_MOST_ONCE),
        ("sticky", LocalSend { ids: Ids::Sticky, ..FIXED }, LAST_WORD_TRUE),
        ("recorded-first", LocalSend { claim_then_settle: false, ..FIXED }, LAST_WORD_TRUE),
        ("timeout", LocalSend { timeout_may_arrive: false, ..FIXED }, LAST_WORD_TRUE),
        ("restart", LocalSend { seen_survives_restart: false, ..FIXED }, RECEIVED_AT_MOST_ONCE),
        ("outlived", LocalSend { deadline: false, ..FIXED }, LAST_WORD_TRUE),
        ("refused-resend", LocalSend { refused_resend_may_arrive: false, ..FIXED }, LAST_WORD_TRUE),
    ] {
        println!("{name}:\n{}\n", sequence_diagram(shortest(&model, rule).unwrap()));
    }
}
