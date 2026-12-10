use super::*;
use fleetlayer_tlog::key_leaf::{Marked, TRANSITION};

const ROOT: &str = "fr_test";

fn leaf(kind: Kind, subject: &str, seq: u64, h: char) -> Opaque {
    Opaque { tag: tag(ROOT, kind, subject, seq).unwrap(), hash: h.to_string().repeat(64) }
}

fn head(subject: &str, seq: u64, h: char) -> Head {
    Head { subject: subject.into(), seq, hash: h.to_string().repeat(64) }
}

fn cp(leaves: &[Opaque]) -> Checkpoint {
    let mut f = Frontier::new();
    for l in leaves {
        f.push(l.leaf_hash().unwrap());
    }
    Checkpoint {
        origin: "fleetlayer-keys-v2/test".into(),
        size: leaves.len() as u64,
        root: f.root(),
        extensions: vec![],
    }
}

/// The fleet key at version 2, one tenant's policy at 3, one chain at 1: all logged.
fn log() -> (Head, Subjects, Vec<Opaque>) {
    let leaves = vec![
        leaf(Kind::Root, ROOT, 1, 'a'),
        leaf(Kind::Policy, "default", 1, 'b'),
        leaf(Kind::Root, ROOT, 2, 'c'),
        leaf(Kind::ChainLink, "fc_1", 1, 'd'),
        leaf(Kind::Policy, "default", 2, 'e'),
        leaf(Kind::Policy, "default", 3, 'f'),
    ];
    let s =
        Subjects { policies: vec![head("default", 3, 'f')], chains: vec![head("fc_1", 1, 'd')], annotations: vec![] };
    (head(ROOT, 2, 'c'), s, leaves)
}

fn not_asked() -> FirstLate {
    FirstLate::Refused("not asked".into())
}

fn run(root: &Head, s: &Subjects, leaves: &[Opaque]) -> Report {
    analyse(ROOT, root, s, leaves, &BTreeMap::new(), 0, &not_asked()).0
}

/// `kind` `subject` record `seq`'s leaf with hash `h`, and its marker saying it went in as `what`.
fn marked(what: Marked, kind: Kind, subject: &str, seq: u64, h: char) -> [Opaque; 2] {
    let l = fleetlayer_tlog::KeyLeaf {
        root: ROOT.into(),
        kind,
        subject: subject.into(),
        seq,
        hash: h.to_string().repeat(64),
    };
    [fleetlayer_tlog::key_leaf::marker(what, &l).unwrap().opaque().unwrap(), l.opaque().unwrap()]
}

#[test]
fn a_whole_log_checks_out() {
    let (root, s, leaves) = log();
    let r = run(&root, &s, &leaves);
    assert!(r.findings.is_empty(), "{:?}", r.findings);
    assert!(continuity(&leaves, &cp(&leaves), None).findings.is_empty());
}

#[test]
fn a_gap_in_a_subjects_records_is_a_finding() {
    let (root, s, mut leaves) = log();
    leaves.remove(4); // policy 2
    let r = run(&root, &s, &leaves);
    assert_eq!(r.findings.len(), 1, "{:?}", r.findings);
    assert!(r.findings[0].contains("no leaf for policy default record 2, a gap before record 3"), "{:?}", r.findings);
}

#[test]
fn a_hidden_head_is_a_finding() {
    let (root, mut s, mut leaves) = log();
    // The log holds policy 4, the plane serves 3.
    leaves.push(leaf(Kind::Policy, "default", 4, '9'));
    let r = run(&root, &s, &leaves);
    assert!(r.findings.iter().any(|f| f.contains("record 4 (leaf 6), newer than the record 3")), "{:?}", r.findings);
    // The plane serves a head the log doesn't hold, or holds with another hash.
    leaves.pop();
    s.chains[0] = head("fc_1", 2, 'd');
    s.policies[0].hash = "0".repeat(64);
    let r = run(&root, &s, &leaves);
    assert!(
        r.findings.iter().any(|f| f.contains("no leaf for chain-link fc_1 record 2, the newest")),
        "{:?}",
        r.findings
    );
    assert!(r.findings.iter().any(|f| f.contains("policy default record 3 with another hash")), "{:?}", r.findings);
}

/// A tenant whose policy was at 5 when logging began: only its head is logged, backfilled with its marker before
/// anything was taken, and the audit log says so too.
fn backfilled() -> (Head, Subjects, Vec<Opaque>) {
    let (root, mut s, leaves) = log();
    let mut all = marked(Marked::Backfill, Kind::Policy, "acme", 5, '5').to_vec();
    all.extend(leaves);
    s.policies.push(head("acme", 5, '5'));
    s.annotations.push(note("backfill", "policy", "acme", 5));
    (root, s, all)
}

#[test]
fn a_backfill_is_read_from_its_marker_in_the_log() {
    let (root, s, leaves) = backfilled();
    let (r, seen) = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 0, &not_asked());
    assert!(r.findings.is_empty(), "{:?}", r.findings);
    assert!(r.notes.iter().any(|n| n == "marked in the key log: backfill:policy:acme:5 (leaf 1)"), "{:?}", r.notes);
    assert!(
        r.notes.iter().any(|n| n.contains("policy acme: records 1 to 4 not logged, explained by its backfill")),
        "{:?}",
        r.notes
    );
    assert_eq!(seen.get("backfill:policy:acme:5"), Some(&1));
    assert!(analyse(ROOT, &root, &s, &leaves, &seen, 8, &not_asked()).0.findings.is_empty(), "the next run");
    // The plane's word alone explains nothing: without the marker it's a gap, and the audit log disagrees.
    let mut bare = leaves.clone();
    bare.remove(0);
    let r = run(&root, &s, &bare);
    assert!(
        r.findings.iter().any(|f| f.contains("policy acme records 1 to 4, a gap before record 5")),
        "{:?}",
        r.findings
    );
    assert!(
        r.findings.iter().any(|f| f.contains("audit log says backfill:policy:acme:5, and the key log has no marker")),
        "{:?}",
        r.findings
    );
    // A marker the audit log doesn't back.
    let mut quiet = s.clone();
    quiet.annotations.clear();
    assert!(
        run(&root, &quiet, &leaves)
            .findings
            .iter()
            .any(|f| f.contains("marks backfill:policy:acme:5, and the control plane's audit log doesn't"))
    );
    // A kept mark that moved or went.
    let moved: BTreeMap<String, u64> = [("backfill:policy:acme:5".to_string(), 3)].into();
    let r = analyse(ROOT, &root, &s, &leaves, &moved, 8, &not_asked()).0;
    assert!(r.findings.iter().any(|f| f.contains("moved from leaf 3 to 1")), "{:?}", r.findings);
    let r = analyse(ROOT, &root, &quiet, &bare, &seen, 7, &not_asked()).0;
    assert!(r.findings.iter().any(|f| f.contains("no longer marks leaf 1")), "{:?}", r.findings);
}

#[test]
fn a_marker_names_its_leaf_exactly_and_sits_just_before_it() {
    let (root, s, leaves) = backfilled();
    // Another leaf's bytes.
    let mut other = leaves.clone();
    other[0] = marked(Marked::Backfill, Kind::Policy, "acme", 5, '6')[0].clone();
    assert!(run(&root, &s, &other).findings.iter().any(|f| f.contains("doesn't name the bytes of leaf 1")));
    // Not just before it, with no transition: moved to the end of the log.
    let mut away = leaves.clone();
    let m = away.remove(0);
    away.push(m);
    assert!(
        run(&root, &s, &away).findings.iter().any(|f| f.contains("neither just before leaf 0")),
        "{:?}",
        run(&root, &s, &away).findings
    );
    // A way the monitor doesn't know is no marker: it matches nothing.
    let (root, s, mut leaves) = log();
    leaves.push(Opaque { tag: tag(ROOT, Kind::Marker, "imported:policy:default", 1).unwrap(), hash: "1".repeat(64) });
    assert!(run(&root, &s, &leaves).findings.iter().any(|f| f.starts_with("leaf 6 (tag ")));
    // A marker at the end naming a record the log doesn't hold.
    let (root, s, mut leaves) = log();
    leaves.push(marked(Marked::Rebuild, Kind::Policy, "default", 4, '4')[0].clone());
    assert!(run(&root, &s, &leaves).findings.iter().any(|f| f.starts_with("leaf 6 (tag ")));
}

#[test]
fn a_backfill_marks_only_a_fleet_keys_or_tenants_first_leaf_before_anything_taken() {
    // A chain is never backfilled.
    let (root, mut s, leaves) = log();
    let mut all = marked(Marked::Backfill, Kind::ChainLink, "fc_2", 3, '3').to_vec();
    all.extend(leaves);
    s.chains.push(head("fc_2", 3, '3'));
    s.annotations.push(note("backfill", "chain-link", "fc_2", 3));
    let r = run(&root, &s, &all);
    assert!(
        r.findings.iter().any(|f| f.contains("only a fleet key's or tenant's first leaf ever is")),
        "{:?}",
        r.findings
    );
    assert!(r.findings.iter().any(|f| f.contains("chain-link fc_2 records 1 to 2, a gap")), "{:?}", r.findings);
    // Nor a tenant's later record.
    let (root, mut s, mut leaves) = log();
    let m = marked(Marked::Backfill, Kind::Policy, "default", 2, 'e')[0].clone();
    leaves.insert(4, m);
    s.annotations.push(note("backfill", "policy", "default", 2));
    assert!(run(&root, &s, &leaves).findings.iter().any(|f| f.contains("only a fleet key's or tenant's first leaf")));
    // Backfill after a leaf logged as taken.
    let (root, mut s, mut leaves) = log();
    leaves.extend(marked(Marked::Backfill, Kind::Policy, "acme", 5, '5'));
    s.policies.push(head("acme", 5, '5'));
    s.annotations.push(note("backfill", "policy", "acme", 5));
    assert!(run(&root, &s, &leaves).findings.iter().any(|f| f.contains("backfills leaf 7 after leaf 0")));
}

#[test]
fn a_leaf_no_listed_subject_explains_is_a_finding() {
    // A chain the plane leaves out of its list: only its leaves give it away.
    let (root, s, mut leaves) = log();
    leaves.push(leaf(Kind::ChainLink, "fc_hidden", 1, '7'));
    let r = run(&root, &s, &leaves);
    assert_eq!(r.findings.len(), 1, "{:?}", r.findings);
    assert!(r.findings[0].starts_with("leaf 6 (tag "), "{:?}", r.findings);
    // The same record twice.
    let (root, s, mut leaves) = log();
    leaves.push(leaves[0].clone());
    assert!(run(&root, &s, &leaves).findings.iter().any(|f| f.contains("tag twice")));
    // A head no log could hold isn't walked.
    let (_, s, leaves) = log();
    assert!(run(&head(ROOT, u64::MAX, 'c'), &s, &leaves).findings.iter().any(|f| f.contains("which no log can hold")));
}

#[test]
fn a_fork_between_two_checkpoints_is_a_finding() {
    let (_, _, leaves) = log();
    let first = cp(&leaves[..4]);
    let kept = Some((first.size, first.root));
    assert!(continuity(&leaves, &cp(&leaves), kept).findings.is_empty(), "a log that grew");
    assert!(continuity(&leaves[..4], &cp(&leaves[..4]), kept).findings.is_empty(), "the same log");
    // The plane rewrote leaf 2 and signed the new tree.
    let mut other = leaves.clone();
    other[2] = leaf(Kind::Root, ROOT, 2, '0');
    let r = continuity(&other, &cp(&other), kept);
    assert!(r.findings[0].contains("forked: its first 4 leaves"), "{:?}", r.findings);
    let r = continuity(&other[..4], &cp(&other[..4]), kept);
    assert!(r.findings[0].contains("forked: a checkpoint of 4 leaves"), "{:?}", r.findings);
    let r = continuity(&leaves[..3], &cp(&leaves[..3]), kept);
    assert!(r.findings[0].contains("shrank"), "{:?}", r.findings);
    // Leaves that don't give the checkpoint's root, or too few of them.
    let r = continuity(&other, &cp(&leaves), None);
    assert!(r.findings[0].contains("don't give the root"), "{:?}", r.findings);
    let r = continuity(&leaves[..5], &cp(&leaves), None);
    assert!(r.findings[0].contains("served 5 leaves for a checkpoint of 6"), "{:?}", r.findings);
}

#[test]
fn the_state_file_is_the_health_the_node_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = fleetlayer_plane::key_log_monitor::path(dir.path(), "fp_x");
    let mut st = State { log_key: Some("k".into()), size: 6, root: "00".repeat(32), ..Default::default() };
    st.health = Health {
        plane: "fp_x".into(),
        url: "https://plane.test".into(),
        every: 3600,
        clean_at: 10,
        ..Default::default()
    };
    st.health.findings = vec!["a gap".into()];
    st.annotations.insert("backfill:policy:acme:5".into(), 6);
    write_state(&path, &st).unwrap();
    assert_eq!(read_state(&path).unwrap(), Some(st));
    let p = fleetlayer_plane::key_log_monitor::problems(dir.path(), 20);
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].contains("found a problem with control plane fp_x: a gap"), "{p:?}");
}

fn ask(witnesses: &[&str], no_witnesses: bool, rewitness: bool) -> Ask {
    Ask {
        url: "https://plane.test".into(),
        admin_token_file: "t".into(),
        witnesses: witnesses.iter().map(|w| w.to_string()).collect(),
        quorum: None,
        rewitness,
        no_witnesses,
        accept: false,
        checkpoint: None,
        every: 3600,
    }
}

#[test]
fn no_witnesses_are_pinned_only_when_the_person_says_so() {
    let base = "https://plane.test";
    // A first run that names none is refused with the command to run, address included.
    let mut st = State::default();
    let why = pin_witnesses(&mut st, &ask(&[], false, false), base).unwrap_err();
    assert!(why.contains("--url https://plane.test --admin-token-file <file> --witness"), "{why}");
    assert!(why.contains("--no-witnesses"), "{why}");
    assert!(pin_witnesses(&mut st, &ask(&["w"], true, false), base).unwrap_err().contains("opposite"));
    let mut q = ask(&["a", "b"], false, false);
    q.quorum = Some(3);
    assert!(pin_witnesses(&mut st, &q, base).unwrap_err().contains("can't be met"));
    q.quorum = Some(0);
    assert!(pin_witnesses(&mut st, &q, base).unwrap_err().contains("can't be met"));
    // Said explicitly: pinned, and every run says it checked without witnesses.
    let notes = pin_witnesses(&mut st, &ask(&[], true, false), base).unwrap();
    assert!(st.health.no_witnesses && st.quorum == 0, "{st:?}");
    assert!(notes.iter().any(|n| n.starts_with("checked without witnesses")), "{notes:?}");
    st.log_key = Some("k".into());
    let notes = pin_witnesses(&mut st, &ask(&[], false, false), base).unwrap();
    assert!(notes.iter().any(|n| n.starts_with("checked without witnesses")), "{notes:?}");
    // Witnesses pinned: later runs need the same ones, or --rewitness.
    let mut st = State::default();
    pin_witnesses(&mut st, &ask(&["a", "b"], false, false), base).unwrap();
    assert_eq!((st.quorum, st.health.no_witnesses), (2, false));
    st.log_key = Some("k".into());
    assert!(pin_witnesses(&mut st, &ask(&[], false, false), base).unwrap().is_empty(), "the pinned ones, unnamed");
    assert!(pin_witnesses(&mut st, &ask(&["a", "b"], false, false), base).is_ok());
    assert!(
        pin_witnesses(&mut st, &ask(&["a", "c"], false, false), base).unwrap_err().contains("aren't the witnesses")
    );
    assert!(pin_witnesses(&mut st, &ask(&[], true, false), base).unwrap_err().contains("aren't the witnesses"));
    pin_witnesses(&mut st, &ask(&["c"], false, true), base).unwrap();
    assert_eq!(st.witnesses, vec!["c".to_string()]);
}

fn note(what: &str, kind: &str, subject: &str, seq: u64) -> Annotation {
    Annotation { what: what.into(), kind: kind.into(), subject: subject.into(), seq }
}

/// Version 1's leaves logged again first, each with its marker: the fleet key's first and the chain's first and
/// third (version 1 left a gap at 2), then records taken.
fn rebuilt() -> (Head, Subjects, Vec<Opaque>) {
    let mut leaves = vec![];
    leaves.extend(marked(Marked::Rebuild, Kind::Root, ROOT, 1, 'a'));
    leaves.extend(marked(Marked::Rebuild, Kind::ChainLink, "fc_1", 1, 'd'));
    leaves.extend(marked(Marked::Rebuild, Kind::ChainLink, "fc_1", 3, '9'));
    leaves.extend([leaf(Kind::Policy, "default", 1, 'b'), leaf(Kind::Root, ROOT, 2, 'c')]);
    let s = Subjects {
        policies: vec![head("default", 1, 'b')],
        chains: vec![head("fc_1", 3, '9')],
        annotations: vec![
            note("rebuild", "root", ROOT, 1),
            note("rebuild", "chain-link", "fc_1", 1),
            note("rebuild", "chain-link", "fc_1", 3),
        ],
    };
    (head(ROOT, 2, 'c'), s, leaves)
}

#[test]
fn rebuilt_leaves_come_first_and_keep_version_1s_gaps_between_them() {
    let (root, s, leaves) = rebuilt();
    let r = run(&root, &s, &leaves);
    assert!(r.findings.is_empty(), "{:?}", r.findings);
    assert!(
        r.notes.iter().any(|n| n.contains("chain-link fc_1: record 2 not logged by the log's first version")),
        "{:?}",
        r.notes
    );
    // A gap next to a leaf logged as taken isn't version 1's.
    let (root, mut s, mut leaves) = rebuilt();
    leaves.push(leaf(Kind::ChainLink, "fc_1", 5, '8'));
    s.chains[0] = head("fc_1", 5, '8');
    assert!(
        run(&root, &s, &leaves).findings.iter().any(|f| f.contains("chain-link fc_1 record 4, a gap before record 5"))
    );
    // A rebuilt pair after a record taken.
    let (root, s, mut leaves) = rebuilt();
    let pair: Vec<Opaque> = leaves.drain(4..6).collect();
    leaves.extend(pair);
    assert!(
        run(&root, &s, &leaves)
            .findings
            .iter()
            .any(|f| f.contains("marked as logged again from its first version, after leaf"))
    );
}

/// A log older than markers: version 1's fleet key logged again and a tenant backfilled, with no markers, then a
/// record taken, then the transition block naming the two.
fn upgraded() -> (Head, Subjects, Vec<Opaque>) {
    let r1 = marked(Marked::Rebuild, Kind::Root, ROOT, 1, 'a');
    let b5 = marked(Marked::Backfill, Kind::Policy, "acme", 5, '5');
    let mut leaves = vec![r1[1].clone(), b5[1].clone(), leaf(Kind::Root, ROOT, 2, 'c')];
    let late = vec![r1[0].clone(), b5[0].clone()];
    let t = fleetlayer_tlog::key_leaf::transition(ROOT, &late).opaque().unwrap();
    leaves.push(t);
    leaves.extend(late);
    let s = Subjects {
        policies: vec![head("acme", 5, '5')],
        chains: vec![],
        annotations: vec![note("rebuild", "root", ROOT, 1), note("backfill", "policy", "acme", 5)],
    };
    (head(ROOT, 2, 'c'), s, leaves)
}

#[test]
fn a_transition_block_names_what_a_log_older_than_markers_logged_late() {
    let (root, s, leaves) = upgraded();
    let kept: BTreeMap<String, u64> =
        [("rebuild:root:fr_test:1".to_string(), 0), ("backfill:policy:acme:5".to_string(), 1)].into();
    // A device that followed the log and kept the same explanations: clean, and nothing dropped.
    let (r, seen) = analyse(ROOT, &root, &s, &leaves, &kept, 3, &not_asked());
    assert!(r.findings.is_empty(), "{:?}", r.findings);
    assert_eq!(seen, kept);
    // One that followed it and kept none, or another leaf: a late marker it never kept is a finding.
    let r = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 3, &not_asked()).0;
    assert!(
        r.findings
            .iter()
            .any(|f| f.contains("names backfill:policy:acme:5 (leaf 1) as logged late, which this device never kept")),
        "{:?}",
        r.findings
    );
    let mut other = kept.clone();
    other.insert("backfill:policy:acme:5".into(), 2);
    assert!(
        analyse(ROOT, &root, &s, &leaves, &other, 3, &not_asked())
            .0
            .findings
            .iter()
            .any(|f| f.contains("where this device kept leaf 2"))
    );
    // A device that first sees it: only as its witnesses held it before markers, or with no witnesses at all.
    let r = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 0, &FirstLate::Witnessed).0;
    assert!(r.findings.is_empty(), "{:?}", r.findings);
    assert!(r.notes.iter().any(|n| n.contains("acme:5 (leaf 1), witnessed before markers existed")), "{:?}", r.notes);
    let r = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 0, &FirstLate::NoWitnesses).0;
    assert!(r.notes.iter().any(|n| n.contains("on the control plane's word")), "{:?}", r.notes);
    let r = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 0, &FirstLate::Refused("not before markers".into())).0;
    assert!(r.findings.iter().any(|f| f.contains("as logged late, and not before markers")), "{:?}", r.findings);
}

#[test]
fn a_transition_block_is_one_whole_block_written_once() {
    let (root, s, leaves) = upgraded();
    let ok =
        |leaves: &[Opaque]| analyse(ROOT, &root, &s, leaves, &BTreeMap::new(), 0, &FirstLate::Witnessed).0.findings;
    assert!(ok(&leaves).is_empty());
    // A second transition matches nothing.
    let mut twice = leaves.clone();
    twice.push(Opaque { tag: tag(ROOT, Kind::Marker, TRANSITION, 2).unwrap(), hash: "1".repeat(64) });
    assert!(ok(&twice).iter().any(|f| f.starts_with("leaf 6 (tag ")), "{:?}", ok(&twice));
    // A leaf between its late markers.
    let mut between = leaves.clone();
    between.insert(5, leaf(Kind::Root, ROOT, 3, 'z'));
    assert!(ok(&between).iter().any(|f| f.contains("other leaves between its late markers")), "{:?}", ok(&between));
    // A late marker it doesn't commit to: the transition's hash over the block, as written.
    let mut short = leaves.clone();
    short[3] = fleetlayer_tlog::key_leaf::transition(ROOT, &leaves[4..5]).opaque().unwrap();
    assert!(ok(&short).iter().any(|f| f.contains("doesn't commit to the 2 late markers")), "{:?}", ok(&short));
    // A late marker naming a leaf after the transition.
    let (root, mut s, mut leaves) = upgraded();
    let p = marked(Marked::Backfill, Kind::Policy, "zeta", 2, '2');
    leaves.insert(4, p[0].clone());
    leaves.push(p[1].clone());
    s.policies.push(head("zeta", 2, '2'));
    s.annotations.push(note("backfill", "policy", "zeta", 2));
    let r = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 0, &FirstLate::Witnessed).0;
    assert!(
        r.findings.iter().any(|f| f.contains("backfill:policy:zeta:2 (leaf 4) is neither just before leaf 7")),
        "{:?}",
        r.findings
    );
    // A marker in place before a transition: a log with markers never needs one.
    let (root, mut s, leaves) = upgraded();
    let mut all = marked(Marked::Backfill, Kind::Policy, "beta", 3, '3').to_vec();
    all.extend(leaves);
    let late: Vec<Opaque> = all[6..].to_vec();
    all[5] = fleetlayer_tlog::key_leaf::transition(ROOT, &late).opaque().unwrap();
    s.policies.push(head("beta", 3, '3'));
    s.annotations.push(note("backfill", "policy", "beta", 3));
    let r = analyse(ROOT, &root, &s, &all, &BTreeMap::new(), 0, &FirstLate::Witnessed).0;
    assert!(
        r.findings.iter().any(|f| f.contains("marker in place (leaf 0) before its transition (leaf 5)")),
        "{:?}",
        r.findings
    );
}

#[test]
fn a_device_that_never_followed_the_log_takes_late_markers_only_witnessed_before_markers() {
    use fleetlayer_tlog::cosign::CosignerKey;
    let (_, _, leaves) = upgraded();
    let signer = fleetlayer_tlog::key_leaf::log_signer(b"a test plane's key log key");
    let log = signer.verifier();
    let w = CosignerKey::from_seed("witness.test", &[7; 32]).unwrap();
    let held = |n: usize, at: u64| {
        let mut c = cp(&leaves[..n]);
        c.origin = log.name.clone();
        let mut note = c.sign(&signer).unwrap();
        note.sigs.push(w.cosign(&note.text, at));
        note.to_string()
    };
    let ws = [w.cosigner()];
    assert_eq!(witnessed_before(&held(3, MARKER_CUTOFF - 1), 3, &leaves, &log, &ws, 1), FirstLate::Witnessed);
    assert_eq!(
        witnessed_before(&held(4, MARKER_CUTOFF - 1), 3, &leaves, &log, &ws, 1),
        FirstLate::Witnessed,
        "a later one holding them"
    );
    for (note, why) in [(held(3, MARKER_CUTOFF), "before markers existed"), (held(2, 1), "has 2 leaves")] {
        match witnessed_before(&note, 3, &leaves, &log, &ws, 1) {
            FirstLate::Refused(r) => assert!(r.contains(why), "{r}"),
            other => panic!("{other:?}"),
        }
    }
    // Its block names leaves 0 and 1, so a checkpoint of those two will do; one of only the first won't.
    assert_eq!(late_reach(&leaves, 3), Some(2));
    assert_eq!(witnessed_before(&held(2, MARKER_CUTOFF - 1), 2, &leaves, &log, &ws, 1), FirstLate::Witnessed);
    match witnessed_before(&held(1, MARKER_CUTOFF - 1), 2, &leaves, &log, &ws, 1) {
        FirstLate::Refused(r) => assert!(r.contains("has 1 leaves"), "{r}"),
        other => panic!("{other:?}"),
    }
    // A block naming a leaf logged since the cutoff (root 2, leaf 2: a policy's first leaf hiding its v1, say): no
    // checkpoint cosigned before then holds it, and one cosigned since is refused.
    let mut since = leaves[..3].to_vec();
    let late = vec![
        fleetlayer_tlog::key_leaf::marker(
            Marked::Backfill,
            &fleetlayer_tlog::KeyLeaf {
                root: ROOT.into(),
                kind: Kind::Root,
                subject: ROOT.into(),
                seq: 2,
                hash: "c".repeat(64),
            },
        )
        .unwrap()
        .opaque()
        .unwrap(),
    ];
    since.push(fleetlayer_tlog::key_leaf::transition(ROOT, &late).opaque().unwrap());
    since.extend(late);
    assert_eq!(since[2], leaf(Kind::Root, ROOT, 2, 'c'));
    assert_eq!(late_reach(&since, 3), Some(3));
    let held_since = |n: usize, at: u64| {
        let mut c = cp(&since[..n]);
        c.origin = log.name.clone();
        let mut note = c.sign(&signer).unwrap();
        note.sigs.push(w.cosign(&note.text, at));
        note.to_string()
    };
    for (note, why) in
        [(held_since(2, MARKER_CUTOFF - 1), "has 2 leaves"), (held_since(3, MARKER_CUTOFF), "before markers existed")]
    {
        match witnessed_before(&note, 3, &since, &log, &ws, 1) {
            FirstLate::Refused(r) => assert!(r.contains(why), "{r}"),
            other => panic!("{other:?}"),
        }
    }
    // A block naming nothing reaches back over nothing.
    assert_eq!(late_reach(&leaves[..4], 3), None);
    // Another history under the same size.
    let mut forged = leaves.clone();
    forged[1] = leaf(Kind::Policy, "acme", 5, '0');
    match witnessed_before(&held(3, 1), 3, &forged, &log, &ws, 1) {
        FirstLate::Refused(r) => assert!(r.contains("another history"), "{r}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_fleet_keys_standing_takes_a_backfill_marked_in_place_or_kept() {
    let r1 = marked(Marked::Backfill, Kind::Root, ROOT, 3, 'c');
    let leaves = vec![r1[0].clone(), r1[1].clone()];
    let h = head(ROOT, 3, 'c');
    assert!(root_standing(&h, &leaves, &BTreeMap::new()).findings.is_empty());
    // Without its marker, only a late one this device's monitor kept explains the gap.
    let bare = vec![r1[1].clone()];
    assert!(root_standing(&h, &bare, &BTreeMap::new()).findings.iter().any(|f| f.contains("records 1 to 2, a gap")));
    let kept: BTreeMap<String, u64> = [("backfill:root:fr_test:3".to_string(), 0)].into();
    assert!(root_standing(&h, &bare, &kept).findings.is_empty());
}

#[test]
fn accepting_never_takes_another_history() {
    // A checkpoint that doesn't extend the kept one stays a finding: the person isn't even asked.
    let (_, _, leaves) = log();
    let first = cp(&leaves[..4]);
    let mut other = leaves.clone();
    other[1] = leaf(Kind::Policy, "default", 1, '0');
    let r = continuity(&other, &cp(&other), Some((first.size, first.root)));
    assert!(!r.findings.is_empty());
    let asked = std::cell::Cell::new(false);
    let yes = || {
        asked.set(true);
        Ok(true)
    };
    assert!(!takes(true, r.findings.is_empty(), yes).unwrap());
    assert!(!asked.get(), "never asked to take another history");
    assert!(takes(true, true, || Ok(true)).unwrap(), "odd but explained leaves, accepted after review");
    assert!(!takes(true, true, || Ok(false)).unwrap());
    assert!(!takes(false, true, || unreachable!()).unwrap(), "a scheduled run never asks");
    let why = refuse_accept(Path::new("/state/key-log-monitor/fp_x.json"));
    assert!(why.contains("another history") && why.contains("remove /state/key-log-monitor/fp_x.json"), "{why}");
}
