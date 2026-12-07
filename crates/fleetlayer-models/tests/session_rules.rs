//! The rules for single sessions model (`src/session_rules.rs`): whatever rules a hostile plane attaches, a node never
//! delivers a message the newest rules it has seen refuse, and a session answers past its `only` list only a message it
//! took.

use fleetlayer_models::session_rules::{REFUSED_STAYS_REFUSED, REPLY_AFTER_DELIVERY, SessionRules};
use stateright::{Checker, Model};

const FIXED: SessionRules = SessionRules {
    check_kept: true,
    keep_newest: true,
    one_at_a_time: true,
    kept_on_disk: true,
    window_after_taken: true,
};

#[test]
fn with_every_check_a_hostile_plane_cant_undo_rules_a_node_has_seen() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn each_check_is_needed() {
    for (name, model) in [
        ("rules left off", SessionRules { check_kept: false, ..FIXED }),
        ("older rules attached", SessionRules { keep_newest: false, ..FIXED }),
        ("two messages at once", SessionRules { one_at_a_time: false, ..FIXED }),
        ("a restart", SessionRules { kept_on_disk: false, ..FIXED }),
    ] {
        let checker = model.checker().spawn_bfs().join();
        assert!(checker.discovery(REFUSED_STAYS_REFUSED).is_some(), "{name}");
    }
    let early = SessionRules { window_after_taken: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(early.discovery(REPLY_AFTER_DELIVERY).is_some());
    assert!(early.discovery(REFUSED_STAYS_REFUSED).is_none());
}

/// Prints the shortest runs: `cargo test -p fleetlayer-models --test session_rules -- --ignored --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::{session_rules::sequence_diagram, shortest};
    for model in [
        SessionRules { check_kept: false, ..FIXED },
        SessionRules { keep_newest: false, ..FIXED },
        SessionRules { one_at_a_time: false, ..FIXED },
        SessionRules { kept_on_disk: false, ..FIXED },
    ] {
        println!("{}\n", sequence_diagram(shortest(&model, REFUSED_STAYS_REFUSED).unwrap()));
    }
    let early = SessionRules { window_after_taken: false, ..FIXED };
    println!("{}\n", sequence_diagram(shortest(&early, REPLY_AFTER_DELIVERY).unwrap()));
    println!("{}", fleetlayer_models::session_rules::state_diagram());
}
