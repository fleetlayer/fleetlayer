//! The questions model (`src/questions.rs`): one answer wins, it stays taken, it answers the version it was given for,
//! the session receives it once, and the question outlives its session: only its agent or a person ends it unanswered,
//! and an answer to an ended session resumes it.

use fleetlayer_models::questions::{
    NEVER_DROPPED, ONCE, ONE_ANSWER, ONLY_ASKER_OR_PERSON, Questions, RIGHT_VERSION, TAKEN_STAYS_TAKEN,
};
use stateright::{Checker, Model};

const FIXED: Questions = Questions {
    answers_name_their_version: true,
    written_before_taken: true,
    delivery_id_is_the_question: true,
    questions_outlive_sessions: true,
    answer_resumes_ended: true,
};

#[test]
fn with_every_check_one_answer_wins_and_arrives_once() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn each_check_is_needed() {
    let any_version = Questions { answers_name_their_version: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(any_version.discovery(RIGHT_VERSION).is_some());
    let unwritten = Questions { written_before_taken: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(unwritten.discovery(TAKEN_STAYS_TAKEN).is_some());
    assert!(unwritten.discovery(ONE_ANSWER).is_some(), "after the restart, a second device's answer is taken too");
    let no_id = Questions { delivery_id_is_the_question: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(no_id.discovery(ONCE).is_some());
    assert!(no_id.discovery(ONE_ANSWER).is_none());
    // Before 8 Dec 2026: a session that ended, or a node that didn't list it yet, took the question with it.
    let swept = Questions { questions_outlive_sessions: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(swept.discovery(ONLY_ASKER_OR_PERSON).is_some());
    let dropped = Questions { answer_resumes_ended: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(dropped.discovery(NEVER_DROPPED).is_some());
    assert!(dropped.discovery(ONLY_ASKER_OR_PERSON).is_none());
}

/// Prints the shortest runs: `cargo test -p fleetlayer-models --test questions -- --ignored --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{questions::sequence_diagram, shortest};
    for (model, property) in [
        (Questions { answers_name_their_version: false, ..FIXED }, RIGHT_VERSION),
        (Questions { written_before_taken: false, ..FIXED }, ONE_ANSWER),
        (Questions { delivery_id_is_the_question: false, ..FIXED }, ONCE),
        (Questions { questions_outlive_sessions: false, ..FIXED }, ONLY_ASKER_OR_PERSON),
        (Questions { answer_resumes_ended: false, ..FIXED }, NEVER_DROPPED),
    ] {
        println!("{}\n", sequence_diagram(shortest(&model, property).unwrap()));
    }
}
