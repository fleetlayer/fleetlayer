//! Every ordering of two people writing and deleting one file on two devices while their mirrors run, step by step.

use fleetlayer_models::sync_folder::{Fixes, NO_WRITE_IS_LOST, SyncFolder, explain};
use stateright::{Checker, Model};

fn check(fixes: Fixes, first_link: bool) -> Option<String> {
    let model = SyncFolder { fixes, writes: 2, deletes: 1, first_link };
    let checker = model.checker().spawn_bfs().join();
    eprintln!("{fixes:?} first_link={first_link}: {} states", checker.unique_state_count());
    checker.discovery(NO_WRITE_IS_LOST).map(|path| explain(path.into_vec()))
}

#[test]
fn no_write_is_lost_with_the_mirrors_guards() {
    for first_link in [false, true] {
        if let Some(run) = check(Fixes::ALL, first_link) {
            panic!("a write was lost (first link: {first_link}):\n{run}");
        }
    }
}

/// Each guard is needed: without it, the checker finds a run that loses a write.
#[test]
fn each_guard_prevents_a_lost_write() {
    let without = [
        ("swap then check", Fixes { swap_then_check: false, ..Fixes::ALL }),
        ("note what it saw", Fixes { note_what_it_saw: false, ..Fixes::ALL }),
        ("mirror skips unseen delete", Fixes { mirror_skips_unseen_delete: false, ..Fixes::ALL }),
        ("engine keeps unseen edit", Fixes { engine_keeps_unseen_edit: false, ..Fixes::ALL }),
        ("merge keeps its base", Fixes { merge_keeps_its_base: false, ..Fixes::ALL }),
        ("written merge stays pending", Fixes { written_merge_stays_pending: false, ..Fixes::ALL }),
    ];
    for (name, fixes) in without {
        let found = check(fixes, false).or_else(|| check(fixes, true));
        assert!(found.is_some(), "without {name}, no run loses a write");
    }
}

#[test]
fn an_edit_reaches_the_other_device() {
    let model = SyncFolder { fixes: Fixes::ALL, writes: 1, deletes: 0, first_link: false };
    let checker = model.checker().spawn_bfs().join();
    assert!(checker.discovery("an edit reaches the other device").is_some());
}

/// Prints the shortest run that loses a write with no guards, for reading (`--ignored --nocapture`).
#[test]
#[ignore]
fn show_runs_without_guards() {
    let without = [
        Fixes { swap_then_check: false, ..Fixes::ALL },
        Fixes { note_what_it_saw: false, ..Fixes::ALL },
        Fixes { mirror_skips_unseen_delete: false, ..Fixes::ALL },
        Fixes { engine_keeps_unseen_edit: false, ..Fixes::ALL },
        Fixes { merge_keeps_its_base: false, ..Fixes::ALL },
        Fixes { written_merge_stays_pending: false, ..Fixes::ALL },
    ];
    for fixes in without {
        for first_link in [false, true] {
            println!("== {fixes:?} first_link={first_link}\n{}", check(fixes, first_link).unwrap_or("none".into()));
        }
    }
}
