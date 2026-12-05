//! The internals page's diagrams are drawn from the models. This fails when the page and a model differ, and prints
//! the block to paste into the page.

use fleetlayer_models::leases::{self, Guard, Leases, NO_STALE_WRITE};
use fleetlayer_models::peer_link::{self, NO_FORK_PINNED, PeerLink};
use fleetlayer_models::peer_send::{self, DELIVERED_AT_MOST_ONCE, LAST_WORD_TRUE, PeerSend};
use fleetlayer_models::sync_folder::{Fixes, NO_WRITE_IS_LOST, SyncFolder, sequence_diagram, step_diagram};

/// The Mermaid block named `name` in `page`.
fn block<'a>(page: &'a str, name: &str) -> Option<&'a str> {
    let start = format!("<!-- generated: {name} -->\n```mermaid\n");
    let from = page.find(&start)? + start.len();
    let to = from + page[from..].find("\n```\n<!-- end generated -->")?;
    Some(&page[from..to])
}

#[test]
fn the_internals_page_shows_the_models() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/internals.md");
    let page = std::fs::read_to_string(path).unwrap();

    // the shortest run that loses a write when a merge written to disk isn't kept pending
    let model = SyncFolder {
        fixes: Fixes { written_merge_stays_pending: false, ..Fixes::ALL },
        writes: 2,
        deletes: 1,
        first_link: false,
    };
    let run = fleetlayer_models::shortest(&model, NO_WRITE_IS_LOST).expect("a lost write");

    // the shortest run in which a check before the write lets an ended lease's write land
    let stale = fleetlayer_models::shortest(&Leases { guard: Guard::Check, clock_may_lag: false }, NO_STALE_WRITE)
        .expect("a stale write");

    // the shortest run in which keeping a card for its longer history pins a fork
    let fork = fleetlayer_models::shortest(&PeerLink { keep_checks_pinned: false }, NO_FORK_PINNED).expect("a fork");

    // the shortest runs that deliver a message twice, and that tell its sender "not delivered" for one that was
    let twice = PeerSend { fx_from_first_send: false, pending_answered_as_pending: true };
    let twice = fleetlayer_models::shortest(&twice, DELIVERED_AT_MOST_ONCE).expect("delivered twice");
    let misled = PeerSend { fx_from_first_send: true, pending_answered_as_pending: false };
    let misled = fleetlayer_models::shortest(&misled, LAST_WORD_TRUE).expect("misled");

    let diagrams = [
        ("sync-folder-steps", step_diagram()),
        ("sync-folder-lost-merge", sequence_diagram(run)),
        ("leases-check-only", leases::sequence_diagram(stale)),
        ("peer-link-fork", peer_link::sequence_diagram(fork)),
        ("peer-send-twice", peer_send::sequence_diagram(twice)),
        ("peer-send-misled", peer_send::sequence_diagram(misled)),
    ];
    for (name, diagram) in diagrams {
        assert_eq!(
            block(&page, name),
            Some(diagram.as_str()),
            "docs/internals.md's {name} diagram differs from the model; the block is:\n\n<!-- generated: {name} -->\n```mermaid\n{diagram}\n```\n<!-- end generated -->\n"
        );
    }
}
