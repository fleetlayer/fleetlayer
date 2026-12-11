//! The key log as nodes read it (checkpoints and leaves), admins' bindings of its key, and version 1's leaves logged
//! again.

use fleetlayer_plane::envelope::EdSigner;
use fleetlayer_tlog::key_leaf::{Kind, Opaque};
use fleetlayer_tlog::{Checkpoint, CosignerKey, Frontier, KeyLeaf, Note};

use super::*;
use crate::browser_keys::tests::{ed, now, planted};
use crate::tlog::Witness;

fn leaf(kind: Kind, subject: &str, seq: u64, c: char) -> KeyLeaf {
    KeyLeaf { root: "fr_x".into(), kind, subject: subject.into(), seq, hash: c.to_string().repeat(64) }
}

fn root_of(note: &str) -> (u64, fleetlayer_tlog::Hash) {
    let cp = Checkpoint::parse_text(&Note::parse(note).unwrap().text).unwrap();
    (cp.size, cp.root)
}

#[tokio::test]
async fn a_node_reads_the_checkpoint_it_asks_for_and_every_leaf_as_a_tag() {
    let db = crate::db::open_memory().await.unwrap();
    let wkey = CosignerKey::from_seed("witness.example/w1", &[6; 32]).unwrap();
    let log = crate::key_log::new(Some(b"secret"))
        .with_witnesses(vec![Witness { url: "http://127.0.0.1:9/".into(), key: wkey.cosigner() }]);
    let leaves = [
        leaf(Kind::Root, "fr_x", 1, 'a'),
        leaf(Kind::Policy, "default", 1, 'b'),
        leaf(Kind::Policy, "default", 2, 'c'),
    ];
    for l in &leaves[..2] {
        let mut tx = db.begin().await.unwrap();
        crate::key_log::append_to(&log, &mut tx, l).await.unwrap();
        tx.commit().await.unwrap();
    }
    // A witness cosigns the tree of 2; then a third leaf, not witnessed yet.
    let two = log.checkpoint(&db, 2).await.unwrap().unwrap();
    let c = wkey.cosign(&Note::parse(&two).unwrap().text, 1_765_000_000);
    sqlx::query("INSERT INTO key_leaf_cosignatures (size, cosigner, key_id, sig, at) VALUES (2, ?, ?, ?, 0)")
        .bind(&c.name)
        .bind(c.id as i64)
        .bind(&c.sig)
        .execute(&db)
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    crate::key_log::append_to(&log, &mut tx, &leaves[2]).await.unwrap();
    tx.commit().await.unwrap();

    // The witnessed one, with its cosignature; the latest signed; one at a size; none with two cosignatures.
    let w = checkpoint_on(&log, &db, Some(1), None).await.unwrap();
    let note = w.checkpoint.unwrap();
    assert_eq!(wkey.cosigner().cosigned(&Note::parse(&note).unwrap()), Some(1_765_000_000));
    assert_eq!(root_of(&note).0, 2);
    assert_eq!(w.log_key, log.verifier().to_string());
    assert_eq!(root_of(&checkpoint_on(&log, &db, None, None).await.unwrap().checkpoint.unwrap()).0, 3);
    let one = checkpoint_on(&log, &db, None, Some(1)).await.unwrap().checkpoint.unwrap();
    assert_eq!(root_of(&one).0, 1);
    assert!(checkpoint_on(&log, &db, Some(2), None).await.unwrap().checkpoint.is_none());
    for size in [0, 4] {
        assert_eq!(checkpoint_on(&log, &db, None, Some(size)).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    }

    // Every leaf, as a tag: hashed in order they give the checkpoint's root, and name no subject.
    let page = leaves_on(&log, &db, 0, 3).await.unwrap();
    assert_eq!(page.leaves.len(), 3);
    let mut f = Frontier::new();
    for (wire, l) in page.leaves.iter().zip(&leaves) {
        let o = Opaque { tag: wire.tag.clone(), hash: wire.hash.clone() };
        assert_eq!(o, l.opaque().unwrap());
        f.push(o.leaf_hash().unwrap());
    }
    let latest = checkpoint_on(&log, &db, None, None).await.unwrap().checkpoint.unwrap();
    assert_eq!(f.root(), root_of(&latest).1);
    assert!(!serde_json::to_string(&page).unwrap().contains("default"));
    assert_eq!(leaves_on(&log, &db, 1, 2).await.unwrap().leaves[0].tag, leaves[1].opaque().unwrap().tag);
    // Empty, backwards, past the log, too many at once: refused.
    for (from, to) in [(1, 1), (2, 1), (0, 4), (0, l::MAX_KEY_LEAVES + 1)] {
        assert_eq!(leaves_on(&log, &db, from, to).await.unwrap_err().0, StatusCode::BAD_REQUEST, "{from}..{to}");
    }
}

#[tokio::test]
async fn only_a_current_admin_binds_the_key_logs_key_and_only_this_planes_key() {
    let (app, root) = planted().await;
    let db = &app.db;
    let admin = EdSigner::new(ed(1).0);
    let key = log_key();
    let stranger = Binding::make(&root, &key, &EdSigner::new(ed(2).0), now()).unwrap();
    assert_eq!(accept(db, &stranger, now()).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let wrong = Binding::make(&root, "fleetlayer-keys/other+00000000+AAAA", &admin, now()).unwrap();
    assert_eq!(accept(db, &wrong, now()).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    let elsewhere = Binding::make("fr_other", &key, &admin, now()).unwrap();
    assert_eq!(accept(db, &elsewhere, now()).await.unwrap_err().0, StatusCode::BAD_REQUEST);
    let future = Binding::make(&root, &key, &admin, now() + 3600).unwrap();
    assert_eq!(accept(db, &future, now()).await.unwrap_err().0, StatusCode::BAD_REQUEST);

    let at = now() - 10;
    let b = Binding::make(&root, &key, &admin, at).unwrap();
    accept(db, &b, now()).await.unwrap();
    assert_eq!(bindings(db).await.unwrap(), vec![serde_json::to_value(&b).unwrap()]);
    let older = Binding::make(&root, &key, &admin, now() - 20).unwrap();
    assert_eq!(accept(db, &older, now()).await.unwrap_err().0, StatusCode::CONFLICT);
    // The same binding again is no change.
    assert!(!accept(db, &Binding::make(&root, &key, &admin, at).unwrap(), now()).await.unwrap());
    // It comes with every checkpoint.
    let r = checkpoint_on(crate::key_log::log(), db, None, None).await.unwrap();
    assert_eq!(r.bindings, vec![serde_json::to_value(&b).unwrap()]);
    assert_eq!(r.log_key, key);
}

#[test]
fn binding_posts_are_limited_per_address_and_overall() {
    let t = 1_765_000_000_000;
    for _ in 0..POSTS_PER_SOURCE {
        assert!(may_post("198.51.100.7", t));
    }
    assert!(!may_post("198.51.100.7", t), "one address, past its limit");
    assert!(may_post("198.51.100.8", t), "another address");
    assert!(may_post("198.51.100.7", t + 60_001), "a minute later");
}

#[test]
fn reads_are_limited_per_address_on_their_own() {
    let t = 1_765_000_000_000;
    for _ in 0..READS_PER_SOURCE {
        assert!(may_read("198.51.100.9", t));
    }
    assert!(!may_read("198.51.100.9", t), "one address, past its limit");
    assert!(may_post("198.51.100.9", t), "binding posts are counted apart");
    assert!(may_read("198.51.100.9", t + 60_000), "the next minute");
}

#[test]
fn ipv6_reads_are_counted_per_64_and_per_48() {
    let b = buckets("2001:db8:1:2:aaaa::1");
    assert_eq!(
        b,
        vec![("2001:db8:1:2::/64".to_string(), READS_PER_SOURCE), ("2001:db8:1::/48".to_string(), READS_PER_SITE)]
    );
    assert_eq!(buckets("::ffff:198.51.100.9"), vec![("198.51.100.9".to_string(), READS_PER_SOURCE)]);
    // One /48: each /64 to its limit, the /48 to its own.
    let mut c = Counts::new(1_000);
    let t = 1_765_000_000_000;
    let mut taken = 0;
    for i in 0..20 {
        while c.take(&buckets(&format!("2001:db8:1:{i:x}::1")), t) {
            taken += 1;
        }
    }
    assert_eq!(taken, READS_PER_SITE);
    assert!(c.take(&buckets("2001:db8:2::1"), t), "another /48");
}

#[test]
fn counts_stay_bounded_and_drop_the_oldest_when_full() {
    let mut c = Counts::new(100);
    let t = 1_765_000_000_000;
    for i in 0..100 {
        assert!(c.take(&[(format!("s{i}"), 1)], t + i));
    }
    assert!(!c.take(&[("s0".into(), 1)], t + 100), "s0 is counted this minute");
    // Full: a new source drops the tenth seen least recently and is counted.
    assert!(c.take(&[("new".into(), 1)], t + 101));
    assert!(c.seen.len() <= 100);
    assert!(!c.seen.contains_key("s5") && c.seen.contains_key("s50"));
    // A new minute: the earlier minute's counts go first.
    assert!(c.take(&[("later".into(), 1)], t + 60_000));
    for i in 0..99 {
        assert!(c.take(&[(format!("n{i}"), 1)], t + 60_001 + i));
    }
    assert!(c.seen.len() <= 100);
}

#[tokio::test]
async fn heads_taken_before_the_log_are_backfilled_once_and_never_after_a_leaf() {
    let (app, root) = planted().await;
    let db = &app.db;
    // A policy version taken before the key log existed: in signed_policies, with no leaf.
    let d = fleetlayer_plane::policy::Draft {
        root: &root,
        tenant: "default",
        version: 1,
        prev: None,
        at: now() - 50,
        root_version: 1,
        policy: "version: 2\ndefault: allow\n",
    };
    let p = fleetlayer_plane::policy::SignedPolicy::make(&d, &EdSigner::new(ed(1).0)).unwrap();
    sqlx::query("INSERT INTO signed_policies (tenant, version, hash, body, at) VALUES ('default', 1, ?, ?, ?)")
        .bind(p.hash())
        .bind(serde_json::to_string(&p).unwrap())
        .bind(p.at)
        .execute(db)
        .await
        .unwrap();
    // The root was logged when it was made: only the policy head is backfilled, and named in the audit log.
    reopen_backfill(db).await;
    let done = crate::key_log::backfill(&app).await.unwrap();
    assert_eq!(
        done,
        vec![KeyLeaf { root: root.clone(), kind: Kind::Policy, subject: "default".into(), seq: 1, hash: p.hash() }]
    );
    let audited: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'key_log.backfill'")
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(audited, 1);
    // In the log now; and a second start backfills nothing.
    let size = crate::key_log::log().signed_size(db).await.unwrap().unwrap();
    let page = leaves_on(crate::key_log::log(), db, 0, size).await.unwrap();
    assert!(page.leaves.iter().any(|w| w.tag == done[0].opaque().unwrap().tag));
    // Its marker just before it (sc-11949).
    let at = page.leaves.iter().position(|w| w.tag == done[0].opaque().unwrap().tag).unwrap();
    let m = fleetlayer_tlog::key_leaf::marker(fleetlayer_tlog::key_leaf::Marked::Backfill, &done[0])
        .unwrap()
        .opaque()
        .unwrap();
    assert_eq!(
        (page.leaves[at - 1].tag.as_str(), page.leaves[at - 1].hash.as_str()),
        (m.tag.as_str(), m.hash.as_str())
    );
    assert!(crate::key_log::backfill(&app).await.unwrap().is_empty());
    // Closed, a head with no leaf is refused, never backfilled.
    crate::key_log::close_backfill(&app).await.unwrap();
    let mut q = fleetlayer_plane::policy::Draft { tenant: "acme", ..d };
    q.at = now() - 40;
    let pa = fleetlayer_plane::policy::SignedPolicy::make(&q, &EdSigner::new(ed(1).0)).unwrap();
    sqlx::query("INSERT INTO signed_policies (tenant, version, hash, body, at) VALUES ('acme', 1, ?, ?, ?)")
        .bind(pa.hash())
        .bind(serde_json::to_string(&pa).unwrap())
        .bind(pa.at)
        .execute(db)
        .await
        .unwrap();
    let e = crate::key_log::backfill(&app).await.unwrap_err().to_string();
    assert!(e.contains("policy acme has no leaf") && e.contains("backfill closed"), "{e}");
    // The monitor's list: the heads, and the backfill as the plane explains it, with the leaf it names.
    let s = crate::key_subjects::subjects(db).await.unwrap();
    assert_eq!(
        s["policies"],
        serde_json::json!([{"subject": "acme", "seq": 1, "hash": pa.hash()}, {"subject": "default", "seq": 1, "hash": p.hash()}])
    );
    assert_eq!(s["root"]["subject"], root.as_str());
    let at = page.leaves.iter().position(|w| w.tag == done[0].opaque().unwrap().tag).unwrap();
    let a = &s["annotations"][0];
    assert_eq!(
        (a["what"].as_str(), a["kind"].as_str(), a["subject"].as_str(), a["seq"].as_i64()),
        (Some("backfill"), Some("policy"), Some("default"), Some(1))
    );
    assert_eq!(a["index"].as_u64(), Some(at as u64));
    // Read with the admin token, or an admin device's proof: subject names are no one else's to list.
    let get = |h: axum::http::HeaderMap| subjects_at(&app, "/v1/key-log/subjects", h);
    assert_eq!(get(Default::default()).await.unwrap_err().0, axum::http::StatusCode::UNAUTHORIZED);
    let mut h = axum::http::HeaderMap::new();
    h.insert("authorization", "Bearer not-the-token".parse().unwrap());
    assert_eq!(get(h).await.unwrap_err().0, axum::http::StatusCode::UNAUTHORIZED);
    let mut h = axum::http::HeaderMap::new();
    h.insert("authorization", "Bearer admin-token".parse().unwrap());
    assert_eq!(get(h).await.unwrap().0, s);
    // A key-log token reads them too, and no other scope does (sc-12369); `scope_of` gives it none, so every other
    // route refuses it.
    let bearer = |t: &str| {
        let mut h = axum::http::HeaderMap::new();
        h.insert("authorization", format!("Bearer {t}").parse().unwrap());
        h
    };
    let monitor = crate::db::add_token(&app.db, "default", "monitor", crate::db::KEY_LOG_SCOPE).await.unwrap();
    assert_eq!(get(bearer(&monitor)).await.unwrap().0, s);
    assert_eq!(crate::api::scope_of(&app, &bearer(&monitor)).await, None);
    for scope in ["read", "send", "view"] {
        let t = crate::db::add_token(&app.db, "default", scope, scope).await.unwrap();
        let e = get(bearer(&t)).await.unwrap_err();
        assert_eq!(e.0, axum::http::StatusCode::FORBIDDEN, "{scope}: {}", e.1);
    }
    // Another tenant's key-log token reads nothing here.
    let other = crate::db::add_token(&app.db, "elsewhere", "monitor", crate::db::KEY_LOG_SCOPE).await.unwrap();
    assert_eq!(get(bearer(&other)).await.unwrap_err().0, axum::http::StatusCode::UNAUTHORIZED);
}

/// Backfill open again, as on a plane that has heads from before the log (the migration closes it on a new one).
async fn reopen_backfill(db: &sqlx::SqlitePool) {
    sqlx::query("DROP TRIGGER key_log_markers_once").execute(db).await.unwrap();
    sqlx::query("UPDATE key_log_markers SET backfill_closed_at = NULL").execute(db).await.unwrap();
}

/// A log from before markers, its transition not written yet.
async fn before_markers(db: &sqlx::SqlitePool) {
    sqlx::query("DROP TRIGGER key_log_markers_once").execute(db).await.unwrap();
    sqlx::query("UPDATE key_log_markers SET transition = 'pending'").execute(db).await.unwrap();
}

/// A plane from before the key log's version 2: its version 1 rows, not logged again yet.
async fn version_1(db: &sqlx::SqlitePool, rows: &[(i64, &str, &str, i64, char)]) {
    sqlx::query("DELETE FROM key_log_rebuilt").execute(db).await.unwrap();
    for (seq, kind, subject, rseq, c) in rows {
        sqlx::query(
            "INSERT INTO key_log (seq, kind, subject, record_seq, hash, at, sig) VALUES (?, ?, ?, ?, ?, 0, x'00')",
        )
        .bind(seq)
        .bind(kind)
        .bind(subject)
        .bind(rseq)
        .bind(c.to_string().repeat(64))
        .execute(db)
        .await
        .unwrap();
    }
}

async fn append_with(db: &sqlx::SqlitePool, l: KeyLeaf, rebuilding: bool) -> anyhow::Result<()> {
    let mut tx = db.begin().await.unwrap();
    let out = if rebuilding {
        crate::key_log::append_rebuilt(&mut tx, &l).await
    } else {
        crate::key_log::append(&mut tx, &l).await
    };
    tx.commit().await.unwrap();
    out.map(|_| ())
}

#[tokio::test]
async fn version_1s_leaves_are_logged_again_once_in_order_and_never_twice() {
    let (app, root) = planted().await;
    let db = &app.db;
    let before = crate::key_log::log().signed_size(db).await.unwrap().unwrap_or(0);
    version_1(
        db,
        &[(1, "chain-link", "fc_y", 1, 'a'), (2, "policy", "default", 1, 'b'), (3, "chain-link", "fc_y", 2, 'c')],
    )
    .await;
    // A run cut short after the first: it goes on from there.
    let first =
        KeyLeaf { root: root.clone(), kind: Kind::ChainLink, subject: "fc_y".into(), seq: 1, hash: "a".repeat(64) };
    append_with(db, first, true).await.unwrap();
    assert_eq!(crate::key_log::rebuild(&app).await.unwrap(), 2);
    let size = crate::key_log::log().signed_size(db).await.unwrap().unwrap();
    // Each one it logs has its marker just before it (sc-11949).
    assert_eq!(size, before + 5);
    let tags: Vec<String> =
        leaves_on(crate::key_log::log(), db, before, size).await.unwrap().leaves.into_iter().map(|w| w.tag).collect();
    let t = |k: Kind, s: &str, n: u64| fleetlayer_tlog::key_leaf::tag(&root, k, s, n).unwrap();
    let want = vec![
        t(Kind::ChainLink, "fc_y", 1),
        t(Kind::Marker, "rebuild:policy:default", 1),
        t(Kind::Policy, "default", 1),
        t(Kind::Marker, "rebuild:chain-link:fc_y", 2),
        t(Kind::ChainLink, "fc_y", 2),
    ];
    assert_eq!(tags, want);
    let audited: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'key_log.rebuild'")
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(audited, 2);
    // Never again.
    assert_eq!(crate::key_log::rebuild(&app).await.unwrap(), 0);
    assert_eq!(crate::key_log::log().signed_size(db).await.unwrap().unwrap(), size);
}

/// sc-11064, audit round 3 (M-E): until version 1's rows are all logged again the log takes no new record, so a run
/// cut short goes on where it stopped and leaves no gap. An audit entry a cut-short run wrote isn't written again.
/// After, a subject's records go in one after another.
#[tokio::test]
async fn nothing_is_logged_until_version_1_is_and_a_cut_short_rebuild_leaves_no_gap() {
    let (app, root) = planted().await;
    let db = &app.db;
    version_1(
        db,
        &[
            (1, "policy", "default", 1, 'a'),
            (2, "policy", "default", 2, 'b'),
            (3, "policy", "default", 3, 'c'),
            (4, "chain-link", "fc_z", 1, 'd'),
        ],
    )
    .await;
    let leaf = |subject: &str, kind: Kind, seq: u64, c: char| KeyLeaf {
        root: root.clone(),
        kind,
        subject: subject.into(),
        seq,
        hash: c.to_string().repeat(64),
    };
    // Cut short after policy 1; policy 4 offered before the rebuild went on: refused.
    append_with(db, leaf("default", Kind::Policy, 1, 'a'), true).await.unwrap();
    let e = append_with(db, leaf("default", Kind::Policy, 4, 'e'), false).await.unwrap_err().to_string();
    assert!(e.contains("version 1"), "{e}");
    // The rebuild never goes back either.
    assert!(append_with(db, leaf("default", Kind::Policy, 1, 'a'), true).await.is_err());
    // The cut-short run had written fc_z 1's audit entry, not its leaf.
    app.audit
        .record(
            db,
            crate::db::DEFAULT_TENANT,
            crate::audit::Entry {
                decision: "changed".into(),
                subject: "control-plane".into(),
                verb: "key_log.rebuild".into(),
                target: "chain-link:fc_z:1".into(),
                reason: "cut short".into(),
            },
        )
        .await
        .unwrap();
    // Policy 2 and 3 and fc_z 1 are logged; it's done.
    assert_eq!(crate::key_log::rebuild(&app).await.unwrap(), 3);
    let audited: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_log WHERE verb = 'key_log.rebuild' AND target = 'chain-link:fc_z:1'",
    )
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(audited, 1);
    let done: Option<i64> = sqlx::query_scalar("SELECT rows FROM key_log_rebuilt").fetch_optional(db).await.unwrap();
    assert_eq!(done, Some(4));
    // Rebuilt: one after another.
    let e = append_with(db, leaf("default", Kind::Policy, 5, '9'), false).await.unwrap_err().to_string();
    assert!(e.contains("takes 4 next"), "{e}");
    append_with(db, leaf("default", Kind::Policy, 4, '9'), false).await.unwrap();
}

/// sc-11949: a log from before markers names what it logged late in one transition block, once, at its next start:
/// a transition leaf committing to the late markers straight after it. Until then it takes no new record.
#[tokio::test]
async fn a_log_from_before_markers_names_its_late_leaves_once_in_one_block() {
    use fleetlayer_tlog::key_leaf::{Marked, marker, transition_hash};
    let (app, root) = planted().await;
    let db = &app.db;
    before_markers(db).await;
    // Backfilled the old way: the leaf and its audit entry, no marker. And an entry whose leaf a crash kept out.
    let late =
        KeyLeaf { root: root.clone(), kind: Kind::Policy, subject: "default".into(), seq: 3, hash: "b".repeat(64) };
    append_with(db, late.clone(), true).await.unwrap();
    for target in ["policy:default:3", "policy:ghost:1"] {
        let entry = crate::audit::Entry {
            decision: "changed".into(),
            subject: "control-plane".into(),
            verb: "key_log.backfill".into(),
            target: target.into(),
            reason: "logged at start".into(),
        };
        app.audit.record(db, crate::db::DEFAULT_TENANT, entry).await.unwrap();
    }
    let next = KeyLeaf { seq: 4, hash: "c".repeat(64), ..late.clone() };
    let e = append_with(db, next.clone(), false).await.unwrap_err().to_string();
    assert!(e.contains("logs late"), "{e}");
    let before = crate::key_log::log().signed_size(db).await.unwrap().unwrap();
    assert_eq!(crate::key_log::transition(&app).await.unwrap(), 1);
    let size = crate::key_log::log().signed_size(db).await.unwrap().unwrap();
    assert_eq!(size, before + 2);
    let page = leaves_on(crate::key_log::log(), db, before, size).await.unwrap().leaves;
    let m = marker(Marked::Backfill, &late).unwrap().opaque().unwrap();
    let t = fleetlayer_tlog::key_leaf::tag(&root, Kind::Marker, "transition", 1).unwrap();
    assert_eq!(page[0].tag, t);
    assert_eq!(page[0].hash, transition_hash(std::slice::from_ref(&m)));
    assert_eq!((page[1].tag.as_str(), page[1].hash.as_str()), (m.tag.as_str(), m.hash.as_str()));
    // Once: never again, and the table won't go back to pending.
    assert_eq!(crate::key_log::transition(&app).await.unwrap(), 0);
    assert_eq!(crate::key_log::log().signed_size(db).await.unwrap().unwrap(), size);
    sqlx::query(
        "CREATE TRIGGER key_log_markers_once BEFORE UPDATE ON key_log_markers WHEN OLD.transition != 'pending' AND \
         NEW.transition != OLD.transition BEGIN SELECT RAISE(ABORT, 'once'); END",
    )
    .execute(db)
    .await
    .unwrap();
    assert!(sqlx::query("UPDATE key_log_markers SET transition = 'pending'").execute(db).await.is_err());
    // And now it takes records again.
    append_with(db, next, false).await.unwrap();
}

/// A new plane's log needs no transition: its first start writes none and says so.
#[tokio::test]
async fn a_new_log_writes_no_transition() {
    let (app, _) = planted().await;
    let before = crate::key_log::log().signed_size(&app.db).await.unwrap();
    assert_eq!(crate::key_log::transition(&app).await.unwrap(), 0);
    assert_eq!(crate::key_log::log().signed_size(&app.db).await.unwrap(), before);
    let state: String = sqlx::query_scalar("SELECT transition FROM key_log_markers").fetch_one(&app.db).await.unwrap();
    assert_eq!(state, "none");
}

/// How many audit entries there are for a verb.
async fn audited(db: &sqlx::SqlitePool, verb: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = ?").bind(verb).fetch_one(db).await.unwrap()
}

/// A POST's parts from a test address of its own, so the per-address limit doesn't meet another test's.
fn from(ip: u8) -> axum::http::request::Parts {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    let (mut p, ()) = axum::http::Request::builder().body(()).unwrap().into_parts();
    p.extensions.insert(axum::extract::ConnectInfo(SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 77, ip, 1)), 1)));
    p
}

#[tokio::test]
async fn a_key_log_binding_sent_again_is_answered_but_audited_once() {
    let (app, root) = planted().await;
    let admin = EdSigner::new(ed(1).0);
    // One time for both sends: a second call to now() can land in the next second on a slow machine.
    let at = now() - 10;
    let b = Binding::make(&root, &log_key(), &admin, at).unwrap();
    let body = || axum::body::Bytes::from(serde_json::to_vec(&b).unwrap());
    assert_eq!(post(State(app.clone()), from(1), body()).await.unwrap().0["ok"], true);
    assert_eq!(audited(&app.db, "key_log.bind").await, 1);
    // The same bytes again (an admin vouching twice in a second, or anyone replaying the public binding): answered,
    // nothing stored, nothing audited.
    let again = Binding::make(&root, &log_key(), &admin, at).unwrap();
    assert_eq!(serde_json::to_vec(&again).unwrap(), serde_json::to_vec(&b).unwrap(), "Ed25519 is deterministic");
    assert_eq!(post(State(app.clone()), from(1), body()).await.unwrap().0["ok"], true);
    assert_eq!(audited(&app.db, "key_log.bind").await, 1);
    assert_eq!(bindings(&app.db).await.unwrap(), vec![serde_json::to_value(&b).unwrap()]);
    // An older one is refused.
    let older = Binding::make(&root, &log_key(), &admin, at - 10).unwrap();
    let err = post(State(app.clone()), from(1), serde_json::to_vec(&older).unwrap().into()).await.unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);
    // So is a different body from the same second: the kept one's bytes with its signature changed.
    let mut forged = serde_json::to_value(&b).unwrap();
    let sig = forged["sig"].as_str().expect("a signature field").to_string();
    let flipped = if sig.starts_with('A') { sig.replacen('A', "B", 1) } else { format!("A{}", &sig[1..]) };
    forged["sig"] = flipped.into();
    let err = post(State(app.clone()), from(1), serde_json::to_vec(&forged).unwrap().into()).await.unwrap_err();
    assert_ne!(err.0, StatusCode::OK);
    assert_eq!(audited(&app.db, "key_log.bind").await, 1);
}

#[tokio::test]
async fn a_sealing_key_binding_sent_again_is_answered_but_audited_once() {
    use crate::plane_root::{post_seal_key, seal_keys};
    let (app, root) = planted().await;
    let admin = EdSigner::new(ed(1).0);
    let recipient = age::pq::Identity::generate().to_public().to_string();
    let make = |at: i64| fleetlayer_plane::envelope::Binding::make(&root, &admin, &recipient, at).unwrap();
    // One time for both sends: a second call to now() can land in the next second on a slow machine.
    let at = now() - 10;
    let b = make(at);
    let body = |b: &fleetlayer_plane::envelope::Binding| axum::body::Bytes::from(serde_json::to_vec(b).unwrap());
    assert_eq!(post_seal_key(State(app.clone()), body(&b)).await.unwrap().0["ok"], true);
    assert_eq!(audited(&app.db, "seal.key").await, 1);
    // The same binding again, as from `root init` then `seal-key` in one second: answered, nothing audited.
    assert_eq!(post_seal_key(State(app.clone()), body(&make(at))).await.unwrap().0["ok"], true);
    assert_eq!(audited(&app.db, "seal.key").await, 1);
    assert_eq!(seal_keys(&app.db).await.unwrap().len(), 1);
    // An older one is refused, and a different one from the same second too.
    assert_eq!(post_seal_key(State(app.clone()), body(&make(at - 10))).await.unwrap_err().0, StatusCode::CONFLICT);
    let other = fleetlayer_plane::envelope::Binding::make(
        &root,
        &admin,
        &age::pq::Identity::generate().to_public().to_string(),
        at,
    )
    .unwrap();
    assert_eq!(post_seal_key(State(app.clone()), body(&other)).await.unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(audited(&app.db, "seal.key").await, 1);
}

fn subjects_at(
    app: &Arc<App>,
    uri: &str,
    h: axum::http::HeaderMap,
) -> impl std::future::Future<Output = Result<axum::Json<serde_json::Value>, (axum::http::StatusCode, String)>> {
    crate::key_subjects::get(
        axum::extract::State(app.clone()),
        axum::http::Method::GET,
        axum::extract::OriginalUri(uri.parse().unwrap()),
        h,
    )
}

fn with_proof(p: &fleetlayer_plane::key_log_read::ReadProof) -> axum::http::HeaderMap {
    let mut h = axum::http::HeaderMap::new();
    h.insert(fleetlayer_plane::policy_read::HTTP_HEADER, p.to_header().parse().unwrap());
    h
}

#[tokio::test]
async fn a_fleet_key_admin_device_reads_the_subjects_once_per_proof() {
    use axum::http::StatusCode;
    use fleetlayer_plane::key_log_read::{METHOD, ReadProof, SUBJECTS};
    let (app, root) = planted().await;
    let plane = crate::plane_root::state(&app.db).await.unwrap().unwrap().plane;
    let plane = crate::plane::own_id().unwrap_or(plane);
    let admin = EdSigner::new(ed(1).0);
    let proof = || ReadProof::make(&root, &plane, (METHOD, SUBJECTS), &admin, now()).unwrap();
    let want = crate::key_subjects::subjects(&app.db).await.unwrap();
    // A proof reads, once.
    let p = proof();
    assert_eq!(subjects_at(&app, SUBJECTS, with_proof(&p)).await.unwrap().0, want);
    let e = subjects_at(&app, SUBJECTS, with_proof(&p)).await.unwrap_err();
    assert_eq!(e.0, StatusCode::CONFLICT, "{}", e.1);
    // A fresh one reads again.
    assert!(subjects_at(&app, SUBJECTS, with_proof(&proof())).await.is_ok());
    // Not an admin of the root: refused, naming the key.
    let stranger = EdSigner::new(ed(2).0);
    let p = ReadProof::make(&root, &plane, (METHOD, SUBJECTS), &stranger, now()).unwrap();
    let e = subjects_at(&app, SUBJECTS, with_proof(&p)).await.unwrap_err();
    assert_eq!(e.0, StatusCode::FORBIDDEN);
    assert!(e.1.contains(&ed(2).1.kid) && e.1.contains("admins now"), "{}", e.1);
    // The request's own path and query, exactly: a query, a trailing slash or another plane is refused.
    for uri in ["/v1/key-log/subjects?x=1", "/v1/key-log/subjects/", "/v1/key-log/%73ubjects"] {
        let e = subjects_at(&app, uri, with_proof(&proof())).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "{uri}: {}", e.1);
    }
    let p = ReadProof::make(&root, "fp_elsewhere", (METHOD, SUBJECTS), &admin, now()).unwrap();
    assert!(subjects_at(&app, SUBJECTS, with_proof(&p)).await.unwrap_err().1.contains("fp_elsewhere"));
    // Old, or a policy read proof: refused as such.
    let p = ReadProof::make(&root, &plane, (METHOD, SUBJECTS), &admin, now() - 120).unwrap();
    assert!(subjects_at(&app, SUBJECTS, with_proof(&p)).await.unwrap_err().1.contains("clock"));
    let policy = fleetlayer_plane::policy_read::ReadProof::make(&root, "default", &admin, now()).unwrap();
    let mut h = axum::http::HeaderMap::new();
    h.insert(fleetlayer_plane::policy_read::HTTP_HEADER, policy.to_header().parse().unwrap());
    let e = subjects_at(&app, SUBJECTS, h).await.unwrap_err();
    assert_eq!(e.0, StatusCode::UNAUTHORIZED);
    assert!(e.1.starts_with("wrong kind of proof"), "{}", e.1);
    // And the policy history refuses this kind as such.
    let mut h = axum::http::HeaderMap::new();
    h.insert(fleetlayer_plane::policy_read::HTTP_HEADER, proof().to_header().parse().unwrap());
    let q = axum::extract::Query::try_from_uri(&"/v1/policy/versions?tenant=default".parse().unwrap()).unwrap();
    let e = crate::signed_policy::get_versions(axum::extract::State(app.clone()), h, q).await.unwrap_err();
    assert!(e.1.starts_with("wrong kind of proof"), "{}", e.1);
}

#[test]
fn a_proof_is_taken_once_and_a_full_store_forgets_none() {
    use axum::http::StatusCode;
    let mut seen = crate::key_subjects::Seen::new(2);
    assert!(seen.take(b"a", 1_000, 1_000).is_ok());
    assert_eq!(seen.take(b"a", 1_000, 1_001).unwrap_err().0, StatusCode::CONFLICT);
    assert!(seen.take(b"b", 1_000, 1_001).is_ok());
    // Full of proofs still in their window: a new one waits, rather than an old one being forgotten.
    assert_eq!(seen.take(b"c", 1_000, 1_002).unwrap_err().0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(seen.take(b"a", 1_000, 1_002).unwrap_err().0, StatusCode::CONFLICT);
    // Once their window has passed, they're no use to a replay and make room.
    let past = 1_000 + fleetlayer_plane::key_log_read::SKEW_S + fleetlayer_plane::key_log_read::AHEAD_S + 1;
    assert!(seen.take(b"c", past, past).is_ok());
}

/// An ES256 signature re-encoded (`(r, s)` as `(r, n - s)` verifies too) is the same proof: the store keys on the
/// signed bytes, so the replay is refused whatever its signature's encoding.
#[test]
fn a_re_encoded_signature_is_the_same_proof() {
    use fleetlayer_plane::key_log_read::{METHOD, ReadProof, SUBJECTS, bytes};
    let admin = EdSigner::new(ed(1).0);
    let p = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &admin, 1_000).unwrap();
    let mut again = p.clone();
    again.sig = "another encoding of the same signature".into();
    let mut seen = crate::key_subjects::Seen::new(8);
    assert!(seen.take(&bytes(&p), p.at, 1_000).is_ok());
    assert_eq!(seen.take(&bytes(&again), again.at, 1_001).unwrap_err().0, axum::http::StatusCode::CONFLICT);
}
