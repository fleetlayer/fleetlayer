//! Key log proofs for nodes, and admins' bindings of the log's key.

use fleetlayer_plane::envelope::EdSigner;
use fleetlayer_tlog::key_leaf::Kind;
use fleetlayer_tlog::{Checkpoint, CosignerKey, KeyLeaf, Note, tree};

use super::*;
use crate::browser_keys::tests::{ed, now, planted};
use crate::tlog::Witness;

fn leaf(kind: Kind, subject: &str, seq: u64, c: char) -> KeyLeaf {
    KeyLeaf { kind, subject: subject.into(), seq, hash: c.to_string().repeat(64) }
}

fn record(l: &KeyLeaf) -> l::KeyRecord {
    l::KeyRecord { kind: l.kind.name().into(), subject: l.subject.clone(), seq: l.seq, hash: l.hash.clone() }
}

fn hashes(proof: &[String]) -> Vec<tree::Hash> {
    proof.iter().map(|h| b64().decode(h).unwrap().try_into().unwrap()).collect()
}

/// Check `inc` proves `l` is in the tree `note` describes.
fn holds(note: &str, l: &KeyLeaf, inc: &l::KeyInclusion) -> bool {
    let cp = Checkpoint::parse_text(&Note::parse(note).unwrap().text).unwrap();
    let Some(i) = inc.index else { return false };
    tree::verify_inclusion(i, cp.size, &l.leaf_hash().unwrap(), &hashes(&inc.proof), &cp.root).is_ok()
}

#[tokio::test]
async fn a_node_gets_a_proof_for_each_record_in_the_checkpoint_it_asked_for() {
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
    sqlx::query("INSERT INTO key_cosignatures (size, cosigner, key_id, sig, at) VALUES (2, ?, ?, ?, 0)")
        .bind(&c.name)
        .bind(c.id as i64)
        .bind(&c.sig)
        .execute(&db)
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    crate::key_log::append_to(&log, &mut tx, &leaves[2]).await.unwrap();
    tx.commit().await.unwrap();

    let all: Vec<l::KeyRecord> = leaves.iter().map(record).collect();
    // Against the witnessed tree: the third is pending, and the checkpoint carries the cosignature.
    let r = prove_on(&log, &db, l::KeyProof { records: all.clone(), since: Some(1), cosigned: Some(1) }).await.unwrap();
    let note = r.checkpoint.clone().unwrap();
    assert_eq!(wkey.cosigner().cosigned(&Note::parse(&note).unwrap()), Some(1_765_000_000));
    assert!(holds(&note, &leaves[0], &r.records[0]) && holds(&note, &leaves[1], &r.records[1]));
    assert_eq!(r.records[2], l::KeyInclusion { index: None, proof: vec![] });
    assert_eq!(r.log_key, log.verifier().to_string());
    // The consistency proof from the tree of 1 the node saw.
    let one =
        Checkpoint::parse_text(&Note::parse(&log.checkpoint(&db, 1).await.unwrap().unwrap()).unwrap().text).unwrap();
    let cp = Checkpoint::parse_text(&Note::parse(&note).unwrap().text).unwrap();
    tree::verify_consistency(1, 2, &one.root, &cp.root, &hashes(&r.consistency)).unwrap();

    // Against the latest the log signed: all three.
    let r = prove_on(&log, &db, l::KeyProof { records: all.clone(), since: None, cosigned: None }).await.unwrap();
    let note = r.checkpoint.unwrap();
    assert!(leaves.iter().zip(&r.records).all(|(l, inc)| holds(&note, l, inc)));

    // Two cosignatures needed: none has them yet.
    let r = prove_on(&log, &db, l::KeyProof { records: all.clone(), since: None, cosigned: Some(2) }).await.unwrap();
    assert!(r.checkpoint.is_none() && r.records.iter().all(|i| i.index.is_none()));

    // A record the log doesn't have, or has with another hash: no proof.
    let other = [leaf(Kind::Policy, "default", 1, 'z'), leaf(Kind::ChainLink, "fc_y", 1, 'a')];
    let r =
        prove_on(&log, &db, l::KeyProof { records: other.iter().map(record).collect(), since: None, cosigned: None })
            .await
            .unwrap();
    assert!(r.records.iter().all(|i| i.index.is_none()));

    // A tree past the one served, and too many records at once: refused.
    let e = prove_on(&log, &db, l::KeyProof { records: vec![], since: Some(3), cosigned: Some(1) }).await.unwrap_err();
    assert!(e.message.contains("fewer than the 3"), "{}", e.message);
    let many = vec![record(&leaves[0]); l::MAX_KEY_RECORDS + 1];
    assert!(prove_on(&log, &db, l::KeyProof { records: many, since: None, cosigned: None }).await.is_err());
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

    let b = Binding::make(&root, &key, &admin, now() - 10).unwrap();
    accept(db, &b, now()).await.unwrap();
    assert_eq!(bindings(db).await.unwrap(), vec![serde_json::to_value(&b).unwrap()]);
    let older = Binding::make(&root, &key, &admin, now() - 20).unwrap();
    assert_eq!(accept(db, &older, now()).await.unwrap_err().0, StatusCode::CONFLICT);
    // It comes with every proof.
    let r = prove(db, l::KeyProof::default()).await.unwrap();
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
fn root_proofs_are_limited_per_address_on_their_own() {
    let t = 1_765_000_000_000;
    let limits = (ROOT_PROOFS_PER_SOURCE, ROOT_PROOFS_PER_MINUTE);
    for _ in 0..ROOT_PROOFS_PER_SOURCE {
        assert!(may(&ROOT_PROOFS, limits, "198.51.100.9", t));
    }
    assert!(!may(&ROOT_PROOFS, limits, "198.51.100.9", t), "one address, past its limit");
    assert!(may_post("198.51.100.9", t), "binding posts are counted apart");
}
