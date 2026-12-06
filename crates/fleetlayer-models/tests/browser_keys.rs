//! The browser keys model (`src/browser_keys.rs`): a challenge signs in once, a dashboard that heard "no" shows no more
//! pages, and the idle sweep spares a key used since it looked.

use fleetlayer_models::browser_keys::{BrowserKeys, NO_PAGE_AFTER_NO, ONE_USE, SWEEP_SPARES_USED};
use stateright::{Checker, Model};

const FIXED: BrowserKeys = BrowserKeys { sweep_rechecks_idle: true, newest_answer_kept: true };

#[test]
fn with_the_fixes_every_rule_holds() {
    FIXED.checker().spawn_bfs().join().assert_properties();
}

#[test]
fn a_sweep_that_revokes_what_it_read_as_idle_revokes_a_key_used_since() {
    let checker = BrowserKeys { sweep_rechecks_idle: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(SWEEP_SPARES_USED).is_some());
    assert!(checker.discovery(ONE_USE).is_none());
}

#[test]
fn an_older_yes_that_replaces_a_newer_no_shows_a_page_after_it() {
    let checker = BrowserKeys { newest_answer_kept: false, ..FIXED }.checker().spawn_bfs().join();
    assert!(checker.discovery(NO_PAGE_AFTER_NO).is_some());
}

/// Prints the shortest runs that break each rule: `cargo test -p fleetlayer-models --test browser_keys -- --ignored
/// --nocapture`.
#[test]
#[ignore]
fn show_runs() {
    use fleetlayer_models::shortest;
    let sweep = BrowserKeys { sweep_rechecks_idle: false, ..FIXED };
    println!("{:#?}\n", shortest(&sweep, SWEEP_SPARES_USED).map(|r| r.into_iter().map(|(_, a)| a).collect::<Vec<_>>()));
    let stale = BrowserKeys { newest_answer_kept: false, ..FIXED };
    println!("{:#?}", shortest(&stale, NO_PAGE_AFTER_NO).map(|r| r.into_iter().map(|(_, a)| a).collect::<Vec<_>>()));
}
