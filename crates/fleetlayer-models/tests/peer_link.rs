//! The peer link model (`src/peer_link.rs`): a card is kept only if its history extends the one pinned at that moment.

use fleetlayer_models::peer_link::{NO_FORK_PINNED, PeerLink};
use stateright::{Checker, Model};

#[test]
fn checking_the_pinned_history_as_it_is_kept_never_pins_a_fork() {
    PeerLink { keep_checks_pinned: true }.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn keeping_any_longer_history_pins_a_fork() {
    let checker = PeerLink { keep_checks_pinned: false }.checker().spawn_bfs().join();
    assert!(checker.discovery(NO_FORK_PINNED).is_some());
}
