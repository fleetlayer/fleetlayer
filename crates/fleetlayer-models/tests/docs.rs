//! The internals page's diagrams are drawn from the models. This fails when the page and a model differ, and prints
//! the block to paste into the page.

use fleetlayer_models::leases::{self, Guard, Leases, NO_STALE_WRITE};
use fleetlayer_models::local_send::{self, Ids, LocalSend, RECEIVED_AT_MOST_ONCE};
use fleetlayer_models::peer_link::{self, NO_FORK_PINNED, PeerLink};
use fleetlayer_models::peer_send::{self, DELIVERED_AT_MOST_ONCE, LAST_WORD_TRUE, PeerSend};
use fleetlayer_models::questions::{self, ONCE, ONE_ANSWER, Questions, RIGHT_VERSION};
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

    // the shortest runs in which a question's answer is taken for the wrong version, by two devices, or arrives twice
    let asked = Questions {
        answers_name_their_version: true,
        written_before_taken: true,
        delivery_id_is_the_question: true,
        questions_outlive_sessions: true,
        answer_resumes_ended: true,
    };
    let any_version =
        fleetlayer_models::shortest(&Questions { answers_name_their_version: false, ..asked }, RIGHT_VERSION)
            .expect("an answer to an old version");
    let unwritten = fleetlayer_models::shortest(&Questions { written_before_taken: false, ..asked }, ONE_ANSWER)
        .expect("two answers taken");
    let no_id = fleetlayer_models::shortest(&Questions { delivery_id_is_the_question: false, ..asked }, ONCE)
        .expect("the answer twice");

    // the shortest run in which a check before the write lets an ended lease's write land
    let stale = fleetlayer_models::shortest(&Leases { guard: Guard::Check, clock_may_lag: false }, NO_STALE_WRITE)
        .expect("a stale write");

    // the shortest run in which keeping a card for its longer history pins a fork
    let fork = fleetlayer_models::shortest(&PeerLink { keep_checks_pinned: false }, NO_FORK_PINNED).expect("a fork");

    // the shortest runs that deliver a message twice, and that tell its sender "not delivered" for one that was
    let twice = PeerSend { fx_from_first_send: false, pending_answered_as_pending: true, unsure_kept: true };
    let twice = fleetlayer_models::shortest(&twice, DELIVERED_AT_MOST_ONCE).expect("delivered twice");
    let misled = PeerSend { fx_from_first_send: true, pending_answered_as_pending: false, unsure_kept: true };
    let misled = fleetlayer_models::shortest(&misled, LAST_WORD_TRUE).expect("misled");
    let unsure = PeerSend { fx_from_first_send: true, pending_answered_as_pending: true, unsure_kept: false };
    let unsure = fleetlayer_models::shortest(&unsure, DELIVERED_AT_MOST_ONCE).expect("unsure");

    // the shortest runs that deliver a resend twice, swallow a second "yes", and in which a send outlives its sender
    let fixed = LocalSend {
        ids: Ids::WhileUnsure,
        claim_then_settle: true,
        timeout_may_arrive: true,
        seen_survives_restart: true,
        deadline: true,
        refused_resend_may_arrive: true,
    };
    let local_twice = fleetlayer_models::shortest(&LocalSend { ids: Ids::Fresh, ..fixed }, RECEIVED_AT_MOST_ONCE)
        .expect("received twice");
    let swallowed = fleetlayer_models::shortest(&LocalSend { ids: Ids::Sticky, ..fixed }, local_send::LAST_WORD_TRUE)
        .expect("swallowed");
    let outlived = LocalSend { deadline: false, ..fixed };
    let outlived = fleetlayer_models::shortest(&outlived, local_send::LAST_WORD_TRUE).expect("outlived");

    use fleetlayer_models::usage_holds::{self, UsageHolds};
    let holds = UsageHolds {
        keep_until_delivered: true,
        new_wait_behind_release: true,
        report_failed: true,
        pass_by_notice_mark: true,
    };
    let in_memory = UsageHolds { keep_until_delivered: false, ..holds };
    let in_memory = fleetlayer_models::shortest(&in_memory, usage_holds::NOTHING_LOST_UNSAID).expect("lost");
    let overtaken = UsageHolds { new_wait_behind_release: false, ..holds };
    let overtaken = fleetlayer_models::shortest(&overtaken, usage_holds::IN_ORDER).expect("overtaken");
    let past = UsageHolds { pass_by_notice_mark: false, ..holds };
    let past = fleetlayer_models::shortest(&past, usage_holds::HOLD_KEPT).expect("past the hold");

    use fleetlayer_models::handoff_switch::{self, HandoffSwitch};
    let switch =
        HandoffSwitch { keep_unsure_handoff: true, resume_only_when_sure: true, switch_survives_restart: true };
    let note_deleted = HandoffSwitch { keep_unsure_handoff: false, ..switch };
    let note_deleted = fleetlayer_models::shortest(&note_deleted, handoff_switch::NOTE_READABLE).expect("note");
    let two_in_tab = HandoffSwitch { resume_only_when_sure: false, ..switch };
    let two_in_tab = fleetlayer_models::shortest(&two_in_tab, handoff_switch::ONE_IN_THE_TAB).expect("two");
    let forgotten = HandoffSwitch { switch_survives_restart: false, ..switch };
    let forgotten = fleetlayer_models::shortest(&forgotten, handoff_switch::WORK_CARRIES_ON).expect("forgotten");

    use fleetlayer_models::browser_keys::{self, BrowserKeys};
    let keys = BrowserKeys { sweep_rechecks_idle: true, newest_answer_kept: true };
    let swept = BrowserKeys { sweep_rechecks_idle: false, ..keys };
    let swept = fleetlayer_models::shortest(&swept, browser_keys::SWEEP_SPARES_USED).expect("swept");
    let old_yes = BrowserKeys { newest_answer_kept: false, ..keys };
    let old_yes = fleetlayer_models::shortest(&old_yes, browser_keys::NO_PAGE_AFTER_NO).expect("an old yes");

    use fleetlayer_models::sealed_address::{self, SealedAddress};
    use fleetlayer_models::sealed_directory::{self, SealedDirectory};
    use fleetlayer_models::sealed_wire::{self, SealedWire};
    let wire = SealedWire { refuse_after_sealing: true, count_from_naming: true, node_seals_itself: false };
    let wire_gap = SealedWire { count_from_naming: false, ..wire };
    let wire_gap = fleetlayer_models::shortest(&wire_gap, sealed_wire::NO_CLEAR_NAME).expect("a clear name");
    let directory = SealedDirectory {
        sender_is_named_node: true,
        keep_highest: true,
        drop_clear_names: true,
        reader_restarts: false,
    };
    let restarted = SealedDirectory { reader_restarts: true, ..directory };
    let restarted = fleetlayer_models::shortest(&restarted, sealed_directory::NO_ROLLBACK).expect("rolled back");
    let address = SealedAddress { names_the_target: true, sealed_for_the_message: true, id_kept_while_fresh: true };
    let replayed = SealedAddress { id_kept_while_fresh: false, ..address };
    let replayed = fleetlayer_models::shortest(&replayed, sealed_address::ONCE).expect("twice");
    use fleetlayer_models::session_rules::{self, SessionRules};
    let rules = SessionRules {
        check_kept: true,
        keep_newest: true,
        one_at_a_time: true,
        kept_on_disk: true,
        window_after_taken: true,
    };
    let older = SessionRules { keep_newest: false, ..rules };
    let older = fleetlayer_models::shortest(&older, session_rules::REFUSED_STAYS_REFUSED).expect("older rules");
    let raced = SessionRules { one_at_a_time: false, ..rules };
    let raced = fleetlayer_models::shortest(&raced, session_rules::REFUSED_STAYS_REFUSED).expect("a race");
    let early = SessionRules { window_after_taken: false, ..rules };
    let early = fleetlayer_models::shortest(&early, session_rules::REPLY_AFTER_DELIVERY).expect("an early window");

    // the map of which section covers which part: each edge names a section, which must be on the page
    let sections = [
        ("device", "Device", "server", "Sync server", "Folder sync", "Folder sync: no write is lost"),
        (
            "holder",
            "Lock holder",
            "authority",
            "Lease authority",
            "Leases",
            "Leases: a lock that ran out can't finish its write",
        ),
        (
            "plane",
            "Control plane",
            "peer",
            "Another fleet's control plane",
            "Key history",
            "Connected fleets: a peer's key history only grows",
        ),
        (
            "plane",
            "Control plane",
            "peer",
            "Another fleet's control plane",
            "Messages to it",
            "Connected fleets: a message is delivered once, and the sender told the truth",
        ),
        (
            "sender",
            "Sending session",
            "node",
            "Target's node",
            "Messages",
            "A message to a session: it arrives once, and the sender is told the truth",
        ),
        (
            "node",
            "Target's node",
            "session",
            "Paused session",
            "Held messages",
            "Messages held for a paused session: none lost, none twice, in order",
        ),
        (
            "node",
            "Target's node",
            "plane",
            "Control plane",
            "Switching agents",
            "Switching a session's agent: one session in the tab, and it can read its note",
        ),
        (
            "node",
            "Target's node",
            "plane",
            "Control plane",
            "Sealed names",
            "Sealed names: the control plane never reads a session's name",
        ),
        (
            "node",
            "Target's node",
            "plane",
            "Control plane",
            "Rules for single sessions",
            "Rules for single sessions: the node checks what the control plane can't read",
        ),
        (
            "dashboard",
            "View-only dashboard",
            "plane",
            "Control plane",
            "Browser keys",
            "Browser keys: a key that can't sign in shows nothing more",
        ),
    ];
    let mut map = vec!["flowchart LR".to_string()];
    let mut named = std::collections::BTreeSet::new();
    for (from, from_name, to, to_name, short, heading) in sections {
        assert!(page.contains(&format!("\n## {heading}\n")), "the map names a section the page hasn't: {heading}");
        let node = |id: &str, name: &str, named: &mut std::collections::BTreeSet<String>| {
            if named.insert(id.to_string()) { format!("{id}[\"{name}\"]") } else { id.to_string() }
        };
        let (a, b) = (node(from, from_name, &mut named), node(to, to_name, &mut named));
        map.push(format!("    {a} -- \"{short}\" --- {b}"));
    }
    let map = map.join("\n");

    let diagrams = [
        ("internals-map", map),
        ("browser-keys-states", browser_keys::state_diagram()),
        ("sealed-wire-states", sealed_wire::state_diagram()),
        ("sealed-wire-gap", sealed_wire::sequence_diagram(wire_gap)),
        ("sealed-directory-states", sealed_directory::state_diagram()),
        ("sealed-directory-restart", sealed_directory::sequence_diagram(restarted)),
        ("sealed-address-states", sealed_address::state_diagram()),
        ("sealed-address-replay", sealed_address::sequence_diagram(replayed)),
        ("session-rules-states", session_rules::state_diagram()),
        ("session-rules-older", session_rules::sequence_diagram(older)),
        ("session-rules-race", session_rules::sequence_diagram(raced)),
        ("session-rules-window", session_rules::sequence_diagram(early)),
        ("browser-keys-swept", browser_keys::sequence_diagram(swept)),
        ("browser-keys-stale", browser_keys::sequence_diagram(old_yes)),
        ("leases-states", leases::state_diagram()),
        ("peer-link-states", peer_link::state_diagram()),
        ("peer-send-states", peer_send::state_diagram()),
        ("local-send-states", local_send::state_diagram()),
        ("usage-holds-states", fleetlayer_models::usage_holds::state_diagram()),
        ("handoff-switch-states", fleetlayer_models::handoff_switch::state_diagram()),
        ("sync-folder-steps", step_diagram()),
        ("sync-folder-lost-merge", sequence_diagram(run)),
        ("leases-check-only", leases::sequence_diagram(stale)),
        ("peer-link-fork", peer_link::sequence_diagram(fork)),
        ("peer-send-twice", peer_send::sequence_diagram(twice)),
        ("peer-send-misled", peer_send::sequence_diagram(misled)),
        ("peer-send-unsure", peer_send::sequence_diagram(unsure)),
        ("local-send-twice", local_send::sequence_diagram(local_twice)),
        ("local-send-swallowed", local_send::sequence_diagram(swallowed)),
        ("local-send-outlived", local_send::sequence_diagram(outlived)),
        ("usage-holds-in-memory", usage_holds::sequence_diagram(in_memory)),
        ("usage-holds-overtaken", usage_holds::sequence_diagram(overtaken)),
        ("usage-holds-subkind", usage_holds::sequence_diagram(past)),
        ("handoff-switch-note-deleted", handoff_switch::sequence_diagram(note_deleted)),
        ("handoff-switch-two-in-tab", handoff_switch::sequence_diagram(two_in_tab)),
        ("handoff-switch-forgotten", handoff_switch::sequence_diagram(forgotten)),
        ("questions-states", questions::state_diagram()),
        ("questions-any-version", questions::sequence_diagram(any_version)),
        ("questions-unwritten", questions::sequence_diagram(unwritten)),
        ("questions-no-id", questions::sequence_diagram(no_id)),
    ];
    for (name, diagram) in diagrams {
        assert_eq!(
            block(&page, name),
            Some(diagram.as_str()),
            "docs/internals.md's {name} diagram differs from the model; the block is:\n\n<!-- generated: {name} -->\n```mermaid\n{diagram}\n```\n<!-- end generated -->\n"
        );
    }
}
