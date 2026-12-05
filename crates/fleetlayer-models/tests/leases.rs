//! The leases model (`src/leases.rs`): a lock's fencing numbers keep an ended lease's write from landing after the
//! next holder's, where a check before the write doesn't.

use fleetlayer_models::leases::{FENCES_RISE, Guard, Leases, NO_STALE_WRITE};
use stateright::{Checker, Model};

#[test]
fn a_stored_fencing_number_stops_every_stale_write() {
    let checker = Leases { guard: Guard::Fence, clock_may_lag: false }.checker().spawn_bfs().join();
    checker.assert_properties();
    assert!(checker.unique_state_count() > 1_000);
}

#[test]
fn a_check_before_the_write_lets_a_stale_write_land() {
    let checker = Leases { guard: Guard::Check, clock_may_lag: false }.checker().spawn_bfs().join();
    assert!(checker.discovery(NO_STALE_WRITE).is_some());
    assert!(checker.discovery(FENCES_RISE).is_none());
}

#[test]
fn a_restart_before_the_clock_passes_the_numbers_given_repeats_one() {
    let checker = Leases { guard: Guard::Fence, clock_may_lag: true }.checker().spawn_bfs().join();
    assert!(checker.discovery(FENCES_RISE).is_some());
    assert!(checker.discovery(NO_STALE_WRITE).is_some());
}
