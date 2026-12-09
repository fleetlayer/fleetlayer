use super::*;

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

fn run(root: &Head, s: &Subjects, leaves: &[Opaque]) -> Report {
    analyse(ROOT, root, s, leaves, &BTreeMap::new(), 0).0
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

#[test]
fn a_backfilled_leaf_is_shown_and_one_without_its_entry_is_a_finding() {
    // A tenant whose policy was at 5 when logging began: only its head is logged.
    let (root, mut s, mut leaves) = log();
    leaves.push(leaf(Kind::Policy, "acme", 5, '5'));
    s.policies.push(head("acme", 5, '5'));
    let r = run(&root, &s, &leaves);
    assert!(
        r.findings.iter().any(|f| f.contains("no leaf for policy acme records 1 to 4, a gap before record 5")),
        "{:?}",
        r.findings
    );
    s.annotations.push(Annotation { what: "backfill".into(), kind: "policy".into(), subject: "acme".into(), seq: 5 });
    let (r, seen) = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 0);
    assert!(r.findings.is_empty(), "{:?}", r.findings);
    assert!(
        r.notes.iter().any(|n| n == "explained by the control plane: backfill, policy acme record 5 (leaf 6)"),
        "{:?}",
        r.notes
    );
    assert!(
        r.notes.iter().any(|n| n.contains("policy acme: records 1 to 4 not logged, explained by its backfill")),
        "{:?}",
        r.notes
    );
    assert_eq!(seen.get("backfill:policy:acme:5"), Some(&6));
    // The next run: the same explanation is fine; one added for a leaf already checked, moved or dropped isn't.
    assert!(analyse(ROOT, &root, &s, &leaves, &seen, 7).0.findings.is_empty());
    let late = analyse(ROOT, &root, &s, &leaves, &BTreeMap::new(), 7).0;
    assert!(late.findings.iter().any(|f| f.contains("explains leaf 6 only now")), "{:?}", late.findings);
    let moved: BTreeMap<String, u64> = [("backfill:policy:acme:5".to_string(), 2)].into();
    let r = analyse(ROOT, &root, &s, &leaves, &moved, 7).0;
    assert!(r.findings.iter().any(|f| f.contains("moved from leaf 2 to 6")), "{:?}", r.findings);
    s.annotations.clear();
    let r = analyse(ROOT, &root, &s, &leaves, &seen, 7).0;
    assert!(r.findings.iter().any(|f| f.contains("no longer explains leaf 6")), "{:?}", r.findings);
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
