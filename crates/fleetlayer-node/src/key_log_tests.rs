//! A node reads the key log itself and takes a record only as its subject's newest: the key an admin vouched for, its
//! own witnesses and quorum, every leaf giving the signed root, page by page, and what it keeps tied to the plane root.

use std::sync::Mutex as StdMutex;

use fleetlayer_plane::envelope::{EdSigner, Signer as _};
use fleetlayer_plane::root::Admin;
use fleetlayer_tlog::key_leaf::{KeyLeaf, Kind};
use fleetlayer_tlog::{Checkpoint, CosignerKey, MemoryTree, NoteSigner};

use super::*;

const NOW: i64 = 1_765_000_000;

fn admin(seed: u8) -> EdSigner {
    EdSigner::new(fleetlayer_plane::Key::from_seed(&[seed; 32]))
}

fn root_named(id: &str, admins: Vec<Admin>) -> Root {
    Root {
        root: id.into(),
        plane: "fp_x".into(),
        version: 1,
        hash: "h".into(),
        at: 0,
        recovery: "r".into(),
        admins,
        recovered: false,
    }
}

fn hash_of(subject: &str, seq: u64) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(format!("{subject} {seq}")))
}

fn policy(seq: u64, held: bool) -> Record {
    Record { kind: "policy".into(), subject: "default".into(), seq, hash: hash_of("default", seq), held }
}

/// A plane's key log, as a node reads it.
/// What a test does to a page of leaves before the node reads it.
type Mangle = fn(&mut Vec<l::KeyLeafWire>);

struct Fake {
    plane_root: String,
    leaves: StdMutex<Vec<Opaque>>,
    tree: StdMutex<MemoryTree>,
    signer: NoteSigner,
    witness: CosignerKey,
    /// When the witness cosigned (none: not at all).
    cosigned: StdMutex<Option<u64>>,
    bindings: Vec<serde_json::Value>,
    /// Leaves served changed: one swapped, one more, one fewer.
    mangle: StdMutex<Option<Mangle>>,
    /// Serves no key log (an older plane).
    old: bool,
    /// Every request fails with this (a plane that stops answering, or read limits used up).
    fail: StdMutex<Option<String>>,
    /// The size of the checkpoint served to a node that asks for its witnesses' (none: the newest).
    witnessed: StdMutex<Option<u64>>,
    /// Asking for a checkpoint panics (a bug in a refresh).
    panics: StdMutex<bool>,
}

impl Fake {
    fn new(plane_root: &str, signer_seed: u8, binder: &EdSigner) -> Fake {
        let signer = NoteSigner::from_seed(&format!("fleetlayer-keys-v2/{signer_seed:016x}"), &[signer_seed; 32]).unwrap();
        let b = fleetlayer_plane::key_log::Binding::make(plane_root, &signer.verifier().to_string(), binder, NOW - 10).unwrap();
        Fake {
            plane_root: plane_root.into(),
            leaves: StdMutex::new(vec![]),
            tree: StdMutex::new(MemoryTree::new()),
            signer,
            witness: CosignerKey::from_seed("witness.example/w1", &[6; 32]).unwrap(),
            cosigned: StdMutex::new(Some(NOW as u64 - 5)),
            bindings: vec![serde_json::to_value(b).unwrap()],
            mangle: StdMutex::new(None),
            old: false,
            fail: StdMutex::new(None),
            witnessed: StdMutex::new(None),
            panics: StdMutex::new(false),
        }
    }

    fn push_opaque(&self, o: Opaque) {
        self.tree.lock().unwrap().push(&o.encode().unwrap());
        self.leaves.lock().unwrap().push(o);
    }

    fn log(&self, kind: Kind, subject: &str, seq: u64) {
        let leaf =
            KeyLeaf { root: self.plane_root.clone(), kind, subject: subject.into(), seq, hash: hash_of(subject, seq) };
        self.push_opaque(leaf.opaque().unwrap());
    }

    fn others(&self, n: u64) {
        for i in 0..n {
            self.log(Kind::ChainLink, &format!("fc_{i}"), 1);
        }
    }

    fn witnesses(&self) -> Witnesses {
        Witnesses { keys: vec![self.witness.cosigner()], quorum: 1, max_lag: 3600 }
    }

    fn note(&self, size: u64, cosign: bool) -> String {
        let root = self.tree.lock().unwrap().root(size).unwrap();
        let cp = Checkpoint { origin: self.signer.name.clone(), size, root, extensions: vec![] };
        let mut note = cp.sign(&self.signer).unwrap();
        if cosign && let Some(t) = *self.cosigned.lock().unwrap() {
            note.sigs.push(self.witness.cosign(&note.text, t));
        }
        note.to_string()
    }
}

impl Source for Fake {
    async fn checkpoint(&self, cosigned: Option<u64>, size: Option<u64>) -> Result<Option<l::KeyCheckpoint>, String> {
        if *self.panics.lock().unwrap() {
            panic!("a refresh that panics");
        }
        if let Some(e) = self.fail.lock().unwrap().clone() {
            return Err(e);
        }
        if self.old {
            return Ok(None);
        }
        let n = self.leaves.lock().unwrap().len() as u64;
        let at = size.or(cosigned.and(*self.witnessed.lock().unwrap())).unwrap_or(n);
        let checkpoint = (at > 0).then(|| self.note(at, cosigned.is_some()));
        Ok(Some(l::KeyCheckpoint {
            checkpoint,
            log_key: self.signer.verifier().to_string(),
            bindings: self.bindings.clone(),
        }))
    }

    async fn leaves(&self, from: u64, to: u64) -> Result<l::KeyLeaves, String> {
        if let Some(e) = self.fail.lock().unwrap().clone() {
            return Err(e);
        }
        let all = self.leaves.lock().unwrap();
        let mut leaves: Vec<l::KeyLeafWire> = all[from as usize..to as usize]
            .iter()
            .map(|o| l::KeyLeafWire { tag: o.tag.clone(), hash: o.hash.clone() })
            .collect();
        if let Some(m) = *self.mangle.lock().unwrap() {
            m(&mut leaves);
        }
        Ok(l::KeyLeaves { leaves })
    }
}

async fn check(dir: &Path, f: &Fake, w: Option<&Witnesses>, root: &Root, r: &[Record], now: i64) -> Result<(), Refused> {
    check_in(dir, f, w, false, root, r, now).await.map(|_| ())
}

/// What a node restart forgets: the state loaded in memory.
async fn restart(dir: &Path) {
    HOMES.lock().unwrap().remove(dir);
}

#[tokio::test]
async fn a_node_reads_the_log_from_nothing_and_takes_a_subjects_newest_version() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.others(3);
    f.log(Kind::Policy, "default", 1);
    let w = f.witnesses();
    check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW).await.unwrap();
    // Not logged yet: not taken, and not evidence.
    let e = check(dir.path(), &f, Some(&w), &root, &[policy(2, false)], NOW).await.unwrap_err();
    assert!(!e.evidence && e.why.contains("isn't in the key log"), "{e:?}");
    // Logged with another hash: evidence.
    let mut other = policy(1, false);
    other.hash = hash_of("default", 9);
    assert!(check(dir.path(), &f, Some(&w), &root, &[other], NOW).await.unwrap_err().evidence);
    // What it kept: every leaf, tied to the root.
    let k = read(&dir.path().join(STATE)).unwrap();
    assert_eq!((k.size, k.plane_root.as_deref()), (4, Some("fr_x")));
    assert_eq!(std::fs::metadata(dir.path().join(LEAVES)).unwrap().len(), 4 * 64);
}

#[tokio::test]
async fn a_logged_but_stale_head_is_refused_and_a_held_one_stops_counting_after_the_lag() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    f.log(Kind::Policy, "default", 2);
    // Version 1 sent as new, with 2 logged: refused, not evidence.
    let e = check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await.unwrap_err();
    assert!(!e.evidence && e.why.contains("version 2"), "{e:?}");
    // Held already: trusted for the lag, then not.
    check(dir.path(), &f, None, &root, &[policy(1, true)], NOW).await.unwrap();
    check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + 3600).await.unwrap();
    let e = check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + 3601).await.unwrap_err();
    assert!(e.why.contains("not trusted any more"), "{e:?}");
    // The stale mark survives a restart, and goes once the node takes the newest.
    restart(dir.path()).await;
    assert!(check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + 3601).await.is_err());
    check(dir.path(), &f, None, &root, &[policy(2, false)], NOW + 3601).await.unwrap();
    // The newest version, and the root's admin removed in a version held back: the same rule.
    let f2 = Fake::new("fr_x", 3, &a);
    f2.log(Kind::Root, "fr_x", 1);
    f2.log(Kind::Root, "fr_x", 2);
    let dir2 = tempfile::tempdir().unwrap();
    let r1 = Record { kind: "root".into(), subject: "fr_x".into(), seq: 1, hash: hash_of("fr_x", 1), held: true };
    check(dir2.path(), &f2, None, &root, std::slice::from_ref(&r1), NOW).await.unwrap();
    assert!(check(dir2.path(), &f2, None, &root, &[r1], NOW + 3601).await.is_err());
}

#[tokio::test]
async fn a_version_logged_past_a_gap_is_evidence() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    f.log(Kind::Policy, "default", 3);
    let e = check(dir.path(), &f, Some(&f.witnesses()), &root, &[policy(1, true)], NOW).await.unwrap_err();
    assert!(e.evidence && e.why.contains("not version 2"), "{e:?}");
}

#[tokio::test]
async fn leaves_that_dont_give_the_signed_root_are_evidence() {
    crate::test_watchdog::watch();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let cases: [fn(&mut Vec<l::KeyLeafWire>); 3] = [
        |v| v[0].hash = "0".repeat(64),
        |v| {
            let extra = v[0].clone();
            v.push(extra);
        },
        |v| {
            v.pop();
        },
    ];
    for m in cases {
        let dir = tempfile::tempdir().unwrap();
        let f = Fake::new("fr_x", 3, &a);
        f.others(2);
        f.log(Kind::Policy, "default", 1);
        *f.mangle.lock().unwrap() = Some(m);
        let e = check(dir.path(), &f, Some(&f.witnesses()), &root, &[policy(1, false)], NOW).await.unwrap_err();
        assert!(e.evidence, "{e:?}");
        // Nothing kept from it.
        assert_eq!(read(&dir.path().join(STATE)).unwrap().size, 0);
    }
    // One record's tag twice, as the log signed it: evidence too.
    let dir = tempfile::tempdir().unwrap();
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    let again = f.leaves.lock().unwrap()[0].clone();
    f.push_opaque(again);
    let e = check(dir.path(), &f, Some(&f.witnesses()), &root, &[policy(1, false)], NOW).await.unwrap_err();
    assert!(e.evidence && e.why.contains("twice"), "{e:?}");
}

#[tokio::test]
async fn witnesses_must_cosign_freshly_once_each_and_not_from_the_future() {
    crate::test_watchdog::watch();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    let w = f.witnesses();
    for (at, ok) in [(NOW - 3601, false), (NOW + SKEW + 1, false), (NOW + SKEW, true), (NOW - 3600, true)] {
        let dir = tempfile::tempdir().unwrap();
        *f.cosigned.lock().unwrap() = Some(at as u64);
        let out = check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW).await;
        assert_eq!(out.is_ok(), ok, "cosigned at {at}: {out:?}");
    }
    // One witness's cosignature twice doesn't make a quorum of two.
    *f.cosigned.lock().unwrap() = Some(NOW as u64);
    let note = f.note(1, true);
    let mut doubled = fleetlayer_tlog::Note::parse(&note).unwrap();
    doubled.sigs.push(doubled.sigs.last().unwrap().clone());
    let reply = l::KeyCheckpoint { checkpoint: Some(doubled.to_string()), log_key: f.signer.verifier().to_string(), bindings: f.bindings.clone() };
    let one = Witnesses { keys: vec![f.witness.cosigner()], quorum: 2, max_lag: 3600 };
    assert!(check_checkpoint(&Kept::default(), Some(&one), &root, &reply, NOW).is_err());
}

#[tokio::test]
async fn a_re_pin_to_another_root_starts_again_without_evidence() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let old = Fake::new("fr_x", 3, &a);
    old.others(5);
    old.log(Kind::Policy, "default", 1);
    let root_x = root_named("fr_x", vec![a.admin().clone()]);
    check(dir.path(), &old, Some(&old.witnesses()), &root_x, &[policy(1, false)], NOW).await.unwrap();
    // A replaced plane: another root, another log key, a smaller tree.
    let b = admin(2);
    let new = Fake::new("fr_y", 4, &b);
    new.log(Kind::Policy, "default", 1);
    let root_y = root_named("fr_y", vec![b.admin().clone()]);
    check(dir.path(), &new, Some(&new.witnesses()), &root_y, &[policy(1, false)], NOW).await.unwrap();
    let k = read(&dir.path().join(STATE)).unwrap();
    assert_eq!((k.plane_root.as_deref(), k.size), (Some("fr_y"), 1));
    assert!(k.evidence.is_empty());
    // The old plane's key on the new root, with no newer binding, is evidence, and says what to do.
    let swapped = Fake::new("fr_y", 3, &b);
    swapped.log(Kind::Policy, "default", 1);
    let mut stale_binding = swapped;
    let bb = fleetlayer_plane::key_log::Binding::make("fr_y", &stale_binding.signer.verifier().to_string(), &b, NOW - 3600).unwrap();
    stale_binding.bindings = vec![serde_json::to_value(bb).unwrap()];
    restart(dir.path()).await;
    let e = check(dir.path(), &stale_binding, Some(&stale_binding.witnesses()), &root_y, &[policy(1, false)], NOW).await.unwrap_err();
    assert!(e.evidence && e.why.contains("--repin"), "{e:?}");
}

#[tokio::test]
async fn the_walk_keeps_its_place_across_restarts_and_far_behind_goes_on_at_the_next_ask() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.others(MAX_WALK + 1500);
    f.log(Kind::Policy, "default", 1);
    let w = f.witnesses();
    let e = check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW).await.unwrap_err();
    assert!(!e.evidence && e.why.contains("catching up"), "{e:?}");
    assert_eq!(read(&dir.path().join(STATE)).unwrap().size, MAX_WALK);
    // A torn leaf at the end of the file, as a crash could leave: cut, and the walk goes on from what was kept.
    std::fs::OpenOptions::new().append(true).open(dir.path().join(LEAVES)).unwrap().write_all(&[7; 40]).unwrap();
    restart(dir.path()).await;
    check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW).await.unwrap();
    assert_eq!(read(&dir.path().join(STATE)).unwrap().size, MAX_WALK + 1501);
}

#[tokio::test]
async fn an_older_plane_is_taken_unchecked_only_where_nothing_was_relied_on() {
    crate::test_watchdog::watch();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let mut f = Fake::new("fr_x", 3, &a);
    f.old = true;
    let dir = tempfile::tempdir().unwrap();
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await.unwrap();
    // With witnesses, or hosted: refused.
    let w = f.witnesses();
    assert!(check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW).await.is_err());
    assert!(check_in(dir.path(), &f, None, true, &root, &[policy(1, false)], NOW).await.is_err());
    f.old = false;
    f.log(Kind::Policy, "default", 1);
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW + REUSE).await.unwrap();
    // Once a key was kept: what was checked still answers for the lag (no downgrade: nothing unchecked is taken), and
    // after it the old plane is refused.
    f.old = true;
    restart(dir.path()).await;
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW + REUSE + 1).await.unwrap();
    let e = check(dir.path(), &f, None, &root, &[policy(1, false)], NOW + REUSE + LAG_WITHOUT_WITNESSES + 1).await.unwrap_err();
    assert!(e.why.contains("doesn't serve the key log"), "{e:?}");
}

/// A plane set up before the key log has no admin binding for its key until an admin runs `fleetlayer plane root
/// key-log`: a node that trusts it and has no witnesses goes on taking signed records (as before the log), never one
/// with witnesses or a hosted one, and once a key was kept, a binding that's gone doesn't let anything through.
#[tokio::test]
async fn an_unvouched_log_is_taken_unchecked_only_by_a_trusting_node_that_kept_no_key() {
    crate::test_watchdog::watch();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let mut f = Fake::new("fr_x", 3, &a);
    let bound = std::mem::take(&mut f.bindings);
    let dir = tempfile::tempdir().unwrap();
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await.unwrap();
    let w = f.witnesses();
    assert!(check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW).await.is_err());
    assert!(check_in(dir.path(), &f, None, true, &root, &[policy(1, false)], NOW).await.is_err());
    assert_eq!(read(&dir.path().join(STATE)).unwrap().key, None, "nothing is kept from an unvouched log");
    // Vouched for: checked from then on, and a binding that later goes missing doesn't make it unchecked again.
    f.bindings = bound;
    f.log(Kind::Policy, "default", 1);
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW + REUSE).await.unwrap();
    f.bindings.clear();
    restart(dir.path()).await;
    let e = check(dir.path(), &f, None, &root, &[policy(2, false)], NOW + REUSE + LAG_WITHOUT_WITNESSES + 1)
        .await
        .unwrap_err();
    assert!(e.why.contains("vouched"), "{e:?}");
}

/// A refresh that fails while the last good check is too old to answer from is on the node's health (deliveries are
/// refused); one that fails while the last check still answers isn't, nor is evidence (kept on its own).
#[test]
fn a_failing_refresh_is_on_health_only_while_it_stops_deliveries() {
    let failed = not_yet("the key log's witnesses didn't cosign");
    let fresh = Kept { checked_at: NOW - 10, ..Kept::default() };
    let old = Kept { checked_at: NOW - 61, ..Kept::default() };
    assert_eq!(failing_line(Some(&failed), &fresh, 60, NOW), None);
    let line = failing_line(Some(&failed), &old, 60, NOW).unwrap();
    assert!(line.contains("didn't cosign") && line.contains("refuses deliveries"), "{line}");
    assert!(failing_line(Some(&failed), &Kept::default(), 60, NOW).is_some(), "never checked");
    assert_eq!(failing_line(None, &old, 60, NOW), None);
    assert_eq!(failing_line(Some(&evidence("x")), &old, 60, NOW), None);
    // A reason from a remote reply goes on health as one plain, short line.
    let remote = not_yet(format!("witness said: \x1b[31mred\nnext{}", "x".repeat(1000)));
    let line = failing_line(Some(&remote), &old, 60, NOW).unwrap();
    assert!(!line.chars().any(char::is_control), "{line:?}");
    assert!(line.chars().count() < MAX_REASON + 150, "{}", line.len());
}

#[tokio::test]
async fn evidence_is_kept_once_until_acknowledged() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    keep_evidence(dir.path(), "the key log's tree shrank", NOW).unwrap();
    keep_evidence(dir.path(), "the key log's tree shrank", NOW + 1).unwrap();
    restart(dir.path()).await;
    let k = read(&dir.path().join(STATE)).unwrap();
    assert_eq!(k.evidence.len(), 1, "once");
    assert_eq!(ack_in(dir.path(), false).await.unwrap(), 1);
    let k = read(&dir.path().join(STATE)).unwrap();
    assert!(k.evidence.is_empty());
    assert_eq!(k.acknowledged[0].why, "the key log's tree shrank");
}

/// sc-11064, high 1: a plane that stops answering, or read limits used up by others, leaves the node on what it
/// checked for the lag after that check's moment, never refusing at once; after the lag, it says why.
#[tokio::test]
async fn a_failing_plane_leaves_held_records_trusted_for_the_lag_only() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await.unwrap();
    *f.fail.lock().unwrap() = Some("429 Too Many Requests".into());
    for at in [NOW + REUSE, NOW + 1800, NOW + LAG_WITHOUT_WITNESSES] {
        check(dir.path(), &f, None, &root, &[policy(1, true)], at).await.unwrap();
    }
    // Across a restart too: the check's moment is kept.
    restart(dir.path()).await;
    check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + 100).await.unwrap();
    let e = check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + LAG_WITHOUT_WITNESSES + 1).await.unwrap_err();
    assert!(!e.evidence && e.why.contains("429"), "{e:?}");
    // A version not read before isn't taken on what was read.
    f.log(Kind::Policy, "default", 2);
    assert!(check(dir.path(), &f, None, &root, &[policy(2, false)], NOW + 200).await.is_err());
    // Once the plane answers again, the node catches up.
    *f.fail.lock().unwrap() = None;
    check(dir.path(), &f, None, &root, &[policy(2, false)], NOW + LAG_WITHOUT_WITNESSES + 10).await.unwrap();
}

/// With witnesses, the lag runs from their cosignatures, not from when the node asked.
#[tokio::test]
async fn with_witnesses_the_lag_runs_from_their_cosignatures() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    let w = f.witnesses();
    *f.cosigned.lock().unwrap() = Some(NOW as u64 - 3000);
    check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW).await.unwrap();
    assert_eq!(read(&dir.path().join(STATE)).unwrap().checked_at, NOW - 3000);
    *f.fail.lock().unwrap() = Some("unreachable".into());
    check(dir.path(), &f, Some(&w), &root, &[policy(1, true)], NOW + 600).await.unwrap();
    assert!(check(dir.path(), &f, Some(&w), &root, &[policy(1, true)], NOW + 601).await.is_err());
}

/// sc-11064, medium 2: a binding dated ahead of this node's clock vouches for nothing.
#[tokio::test]
async fn a_binding_dated_in_the_future_vouches_for_nothing() {
    crate::test_watchdog::watch();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    for (at, ok) in [(NOW + SKEW + 1, false), (NOW + 1_000_000_000, false), (NOW + SKEW, true)] {
        let mut f = Fake::new("fr_x", 3, &a);
        let b = fleetlayer_plane::key_log::Binding::make("fr_x", &f.signer.verifier().to_string(), &a, at).unwrap();
        f.bindings = vec![serde_json::to_value(b).unwrap()];
        f.log(Kind::Policy, "default", 1);
        let dir = tempfile::tempdir().unwrap();
        // A node that trusts its plane and has no witnesses takes records unchecked while no binding vouches (so
        // `check` passes either way); what a future binding mustn't do is get its key kept.
        let out = check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await;
        assert!(out.is_ok(), "binding at {at}: {out:?}");
        let kept = read(&dir.path().join(STATE)).unwrap().key;
        assert_eq!(kept.is_some(), ok, "binding at {at}: kept {kept:?}");
    }
}

/// sc-11064, medium 2 and low 1: a key an admin rotated is a notice, and is kept only once its whole log is read and
/// shows the plane root's version as newest; until then the kept key and log stand.
#[tokio::test]
async fn a_rotated_key_is_kept_only_once_its_log_shows_the_root_and_is_a_notice() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let mut root = root_named("fr_x", vec![a.admin().clone()]);
    root.hash = hash_of("fr_x", 1);
    let old = Fake::new("fr_x", 3, &a);
    old.log(Kind::Root, "fr_x", 1);
    old.log(Kind::Policy, "default", 1);
    check(dir.path(), &old, None, &root, &[policy(1, false)], NOW).await.unwrap();
    let old_key = read(&dir.path().join(STATE)).unwrap().key;
    // The new key, vouched for later, whose log doesn't hold the root's version yet.
    let mut new = Fake::new("fr_x", 4, &a);
    let b = fleetlayer_plane::key_log::Binding::make("fr_x", &new.signer.verifier().to_string(), &a, NOW).unwrap();
    new.bindings = vec![serde_json::to_value(b).unwrap()];
    new.log(Kind::Policy, "default", 1);
    let at = NOW + REUSE;
    let out = check_in(dir.path(), &new, None, false, &root, &[policy(1, true)], at).await;
    // What was read with the old key still answers; the new one isn't kept.
    assert_eq!(out, Ok(None));
    let k = read(&dir.path().join(STATE)).unwrap();
    assert_eq!(k.key, old_key);
    assert!(k.evidence.is_empty());
    // Its log logs the root's version: the key is kept, as a notice.
    new.log(Kind::Root, "fr_x", 1);
    let notice = check_in(dir.path(), &new, None, false, &root, &[policy(1, true)], at + REUSE).await.unwrap();
    assert!(notice.is_some_and(|n| n.contains("changed")));
    let k = read(&dir.path().join(STATE)).unwrap();
    assert_eq!(k.key, Some(new.signer.verifier().to_string()));
    assert_eq!(k.size, 2);
    assert!(k.evidence.is_empty(), "{:?}", k.evidence);
}

/// sc-11064, low 2: a re-pin starts again, evidence and all.
#[tokio::test]
async fn evidence_from_before_a_re_pin_goes_with_the_old_root() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let old = Fake::new("fr_x", 3, &a);
    old.log(Kind::Policy, "default", 1);
    check(dir.path(), &old, None, &root_named("fr_x", vec![a.admin().clone()]), &[policy(1, false)], NOW).await.unwrap();
    keep_evidence(dir.path(), "the key log's tree shrank", NOW).unwrap();
    let b = admin(2);
    let new = Fake::new("fr_y", 4, &b);
    new.log(Kind::Policy, "default", 1);
    check(dir.path(), &new, None, &root_named("fr_y", vec![b.admin().clone()]), &[policy(1, false)], NOW).await.unwrap();
    let k = read(&dir.path().join(STATE)).unwrap();
    assert!(k.evidence.is_empty() && k.acknowledged.is_empty(), "{k:?}");
}

/// sc-11064, medium 3: each finding once while unacknowledged, and at most MAX_EVIDENCE of them.
#[tokio::test]
async fn evidence_is_kept_once_each_and_capped() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    keep_evidence(dir.path(), "a", NOW).unwrap();
    keep_evidence(dir.path(), "b", NOW).unwrap();
    keep_evidence(dir.path(), "a", NOW + 1).unwrap();
    assert_eq!(read(&dir.path().join(STATE)).unwrap().evidence.len(), 2);
    for i in 0..100 {
        keep_evidence(dir.path(), &format!("finding {i}"), NOW).unwrap();
    }
    assert_eq!(read(&dir.path().join(STATE)).unwrap().evidence.len(), MAX_EVIDENCE);
}

/// sc-11064, low 3: a witnessed checkpoint smaller than what the node read must match its own leaves at that size,
/// and a record past it isn't taken on it.
#[tokio::test]
async fn a_witnessed_checkpoint_behind_what_was_read_counts_up_to_its_size() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.others(3);
    f.log(Kind::Policy, "default", 1);
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await.unwrap();
    // Witnesses added, who have cosigned only the first three.
    *f.witnessed.lock().unwrap() = Some(3);
    let w = f.witnesses();
    let e = check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW + REUSE).await.unwrap_err();
    assert!(!e.evidence && e.why.contains("isn't in the key log"), "{e:?}");
    assert_eq!(read(&dir.path().join(STATE)).unwrap().checked_size, 3);
    // Once they cosign it all, it's taken.
    *f.witnessed.lock().unwrap() = None;
    check(dir.path(), &f, Some(&w), &root, &[policy(1, false)], NOW + 2 * REUSE).await.unwrap();
}

/// sc-11064, medium 4: a log bigger than the node reads is refused, plainly.
#[test]
fn a_log_past_the_size_this_node_reads_is_refused() {
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    let cp = Checkpoint { origin: f.signer.name.clone(), size: MAX_LOG + 1, root: [0; 32], extensions: vec![] };
    let reply = l::KeyCheckpoint {
        checkpoint: Some(cp.sign(&f.signer).unwrap().to_string()),
        log_key: f.signer.verifier().to_string(),
        bindings: f.bindings.clone(),
    };
    let e = check_checkpoint(&Kept::default(), None, &root, &reply, NOW).err().unwrap();
    assert!(!e.evidence && e.why.contains("more than"), "{e:?}");
}

/// sc-11064: a reply over 1 MiB is read no further.
#[tokio::test]
async fn a_reply_over_a_mebibyte_is_refused() {
    crate::test_watchdog::watch();
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let body = vec![b' '; 2 << 20];
        let head = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n", body.len());
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.write_all(&body).await;
    });
    let e = Http::new(url).unwrap().leaves(0, 1).await.unwrap_err();
    assert!(e.contains("larger than"), "{e}");
}

/// sc-11064, low 4: `ack --reset` forgets the leaves read, so a node wedged on a tree the plane replaced reads the
/// log again from the start.
#[tokio::test]
async fn ack_with_reset_reads_the_log_again() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.others(2);
    f.log(Kind::Policy, "default", 1);
    check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await.unwrap();
    // The plane's log is replaced by another one of the same size.
    let g = Fake::new("fr_x", 3, &a);
    g.others(1);
    g.log(Kind::ChainLink, "fc_other", 1);
    g.log(Kind::Policy, "default", 1);
    let e = check(dir.path(), &g, None, &root, &[policy(1, false)], NOW + LAG_WITHOUT_WITNESSES + 1).await.unwrap_err();
    assert!(e.evidence && e.why.contains("--reset"), "{e:?}");
    assert_eq!(ack_in(dir.path(), true).await.unwrap(), 1);
    let k = read(&dir.path().join(STATE)).unwrap();
    assert_eq!((k.size, k.evidence.len(), k.acknowledged.len()), (0, 0, 1));
    check(dir.path(), &g, None, &root, &[policy(1, false)], NOW + LAG_WITHOUT_WITNESSES + 2).await.unwrap();
}

/// sc-11064, audit round 3 (c): another tree refuses until a person acknowledges it, across restarts; another finding
/// refuses until a refresh passes, across restarts too.
#[tokio::test]
async fn a_fork_holds_until_acknowledged_and_other_findings_until_a_refresh_passes() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    check(dir.path(), &f, None, &root, &[policy(1, true)], NOW).await.unwrap();
    // More leaves than asked for: refused, kept past a restart, lifted by a refresh that passes.
    f.log(Kind::Policy, "other", 1);
    let extra: Mangle = |v| {
        let extra = v[0].clone();
        v.push(extra);
    };
    *f.mangle.lock().unwrap() = Some(extra);
    let e = check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + REUSE).await.unwrap_err();
    assert!(e.evidence && !e.fork, "{e:?}");
    assert!(read(&dir.path().join(STATE)).unwrap().unresolved.is_some());
    restart(dir.path()).await;
    *f.mangle.lock().unwrap() = None;
    check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + REUSE + 1).await.unwrap();
    assert!(read(&dir.path().join(STATE)).unwrap().unresolved.is_none());
    // Another tree of the same size under the same key: refused until acknowledged, even by the first plane after a
    // restart.
    let other = Fake::new("fr_x", 3, &a);
    other.others(2);
    let e = check(dir.path(), &other, None, &root, &[policy(1, true)], NOW + 3 * REUSE).await.unwrap_err();
    assert!(e.fork, "{e:?}");
    restart(dir.path()).await;
    let e = check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + 4 * REUSE).await.unwrap_err();
    assert!(e.fork && e.why.contains("--reset"), "{e:?}");
    assert_eq!(ack_in(dir.path(), false).await.unwrap(), 2);
    check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + 4 * REUSE).await.unwrap();
}

/// sc-11064, audit round 3 (M-A): the checks kept to date a leaf stay bounded, and merging them only ever dates a leaf
/// earlier (trusting a held record for less, never more).
#[test]
fn covered_checks_stay_bounded_and_never_date_a_leaf_later() {
    let mut k = Kept::default();
    assert_eq!(k.covered_since(0), None);
    k.cover(10, 100);
    k.cover(10, 200);
    k.cover(20, 300);
    assert_eq!((k.covered_since(9), k.covered_since(10), k.covered_since(20)), (Some(100), Some(300), None));
    for i in 0..2 * MAX_COVERED as u64 {
        k.cover(30 + i, 400 + i as i64);
    }
    assert_eq!(k.covered.len(), MAX_COVERED);
    assert_eq!(k.covered_since(0), Some(100));
    assert!(k.covered.windows(2).all(|w| w[0].0 < w[1].0));
    // A version no log could reach is refused, not overflowed.
    let r = Record { kind: "policy".into(), subject: "default".into(), seq: u64::MAX, hash: hash_of("default", 1), held: true };
    assert!(standing(&Mirror::default(), "fr_x", &r, 0).is_err());
}

/// sc-11064, audit round 3 (low): a key change cut short keeps the new binding's moment, so no older key is taken
/// meanwhile; a check dated ahead of this node's clock counts as stale.
#[tokio::test]
async fn no_older_key_after_a_change_cut_short_and_no_check_from_the_future() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let f = Fake::new("fr_x", 3, &a);
    f.log(Kind::Policy, "default", 1);
    write(dir.path(), &Kept { plane_root: Some("fr_x".into()), binding_at: NOW, ..Kept::default() }).unwrap();
    let e = check(dir.path(), &f, None, &root, &[policy(1, false)], NOW).await.unwrap_err();
    assert!(e.evidence && e.why.contains("older"), "{e:?}");
    let dir = tempfile::tempdir().unwrap();
    check(dir.path(), &f, None, &root, &[policy(1, true)], NOW).await.unwrap();
    let mut k = read(&dir.path().join(STATE)).unwrap();
    k.checked_at = NOW + SKEW + 100;
    write(dir.path(), &k).unwrap();
    restart(dir.path()).await;
    *f.fail.lock().unwrap() = Some("503".into());
    assert!(check(dir.path(), &f, None, &root, &[policy(1, true)], NOW + 1).await.is_err());
}

/// sc-11064, audit round 3 (M-C): a refresh that panics still clears the flag and wakes those waiting, so the next one
/// runs.
#[tokio::test]
async fn a_refresh_that_panics_lets_the_next_one_run() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let a = admin(1);
    let root = root_named("fr_x", vec![a.admin().clone()]);
    let h = home(dir.path()).unwrap();
    for panics in [true, false] {
        let f = Fake::new("fr_x", 3, &a);
        f.log(Kind::Policy, "default", 1);
        *f.panics.lock().unwrap() = panics;
        let done = h.done.notified();
        tokio::pin!(done);
        done.as_mut().enable();
        assert!(spawn_refresh(&h, dir.path().to_path_buf(), f, (None, false), root.clone(), NOW + i64::from(!panics) * REUSE));
        tokio::time::timeout(Duration::from_secs(10), done).await.unwrap();
        assert!(!h.refreshing.load(Ordering::SeqCst));
    }
    assert_eq!(lock(&h).kept.size, 1);
}
