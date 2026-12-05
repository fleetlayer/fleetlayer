//! Statements nodes sign into the audit log (sc-9496): what a node did, signed with its own sign key, kept in the log
//! as the entry's actor, with a receipt back that proves the entry is in the tree. A plane that later drops or rewrites
//! the entry can't produce a tree consistent with the receipt the node kept, and can't forge a statement in the node's
//! name. `docs/access-control.md` ("Statements nodes sign") describes it.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use base64::Engine;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use fleetlayer_secrets::workload::{self as wl, Statement};
use fleetlayer_tlog::Actor;
use serde_json::json;
use sqlx::Row;

use crate::audit::{Audit, Entry};
use crate::db::Db;

/// The decision an entry from a node's statement carries.
pub const DECISION: &str = "statement";
/// Statements (and repeats) one node may send a minute: enough for any real work, not enough to flood the log.
const PER_MINUTE: u32 = 120;
/// The same for a node that hosts an agent talking to other fleets (`peer_msgs::contained`), whose agents are trusted
/// less.
const PER_MINUTE_CONTAINED: u32 = 10;
const MAX_VERB: usize = 64;
const MAX_TARGET: usize = 512;
const MAX_DETAIL: usize = 4096;

/// The JSON-RPC error code of a statement whose `seq` isn't above the node's last one; its data is `{lastSeq}`.
pub const STALE_SEQ: i64 = -32020;

static ORDER: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));
/// Per (tenant, node): when its minute began, and its statements in it.
type Rates = HashMap<(String, String), (i64, u32)>;
static RATE: LazyLock<Mutex<Rates>> = LazyLock::new(Default::default);

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// The key ID an entry's actor carries for a node's sign key (base64url): `fleetlayer_plane::kid`.
pub fn kid(key: &str) -> Result<String, String> {
    Ok(fleetlayer_plane::kid(&wl::public_key(key)?))
}

fn rate_ok(tenant: &str, node: &str, now_ms: i64, limit: u32) -> bool {
    let mut rate = RATE.lock().unwrap_or_else(|e| e.into_inner());
    let slot = rate.entry((tenant.into(), node.into())).or_insert((now_ms, 0));
    if now_ms - slot.0 >= 60_000 {
        *slot = (now_ms, 0);
    }
    slot.1 += 1;
    slot.1 <= limit
}

/// `link/audit_append` from `node`.
pub async fn append(
    db: &Db,
    audit: &Audit,
    tenant: &str,
    node: &str,
    req: l::AuditAppend,
) -> Result<l::AuditReceipt, RpcError> {
    let signed = b64().decode(req.statement.trim()).map_err(|_| RpcError::invalid_params("statement isn't base64"))?;
    let key = crate::db::node_sign_key(db, tenant, node).await.map_err(RpcError::internal)?.ok_or_else(|| {
        RpcError::refused(format!("node {node} hasn't sent a sign key in its hello: update it, then link it again"))
    })?;
    let public = wl::public_key(&key).map_err(RpcError::internal)?;
    let s: Statement = wl::verify_statement(&signed, &public).map_err(RpcError::refused)?;
    if s.node != node {
        return Err(RpcError::refused(format!("a statement from node {node} names node {}", s.node)));
    }
    let log = audit.verifier().name;
    if s.log != log {
        return Err(RpcError::refused(format!("the statement is for the audit log {:?}; this one is {log}", s.log)));
    }
    let limit = if crate::peer_msgs::contained(db, tenant, node).await { PER_MINUTE_CONTAINED } else { PER_MINUTE };
    if !rate_ok(tenant, node, crate::db::now_ms(), limit) {
        return Err(RpcError::refused(format!("node {node} sent more than {limit} statements this minute")));
    }
    if s.verb.is_empty() || s.verb.len() > MAX_VERB || s.target.len() > MAX_TARGET || s.detail.len() > MAX_DETAIL {
        return Err(RpcError::invalid_params(format!(
            "a statement's verb is 1 to {MAX_VERB} bytes, its target at most {MAX_TARGET} and its detail at most \
             {MAX_DETAIL}"
        )));
    }
    if s.seq == 0 || s.seq > i64::MAX as u64 {
        return Err(RpcError::invalid_params("a statement's seq starts at 1"));
    }
    let index = {
        let _order = ORDER.lock().await;
        let last = sqlx::query(
            "SELECT seq, idx, signed FROM node_statements WHERE tenant = ? AND node = ? ORDER BY seq DESC LIMIT 1",
        )
        .bind(tenant)
        .bind(node)
        .fetch_optional(db)
        .await
        .map_err(RpcError::internal)?;
        let last_seq = last.as_ref().map_or(0, |r| r.get::<i64, _>(0) as u64);
        let same: Option<i64> = sqlx::query_scalar(
            "SELECT idx FROM node_statements WHERE tenant = ? AND node = ? AND seq = ? AND signed = ?",
        )
        .bind(tenant)
        .bind(node)
        .bind(s.seq as i64)
        .bind(&signed)
        .fetch_optional(db)
        .await
        .map_err(RpcError::internal)?;
        match same {
            // The same statement again (its answer was lost): the receipt it already has.
            Some(idx) => idx as u64,
            None if s.seq <= last_seq => {
                return Err(RpcError {
                    code: STALE_SEQ,
                    message: format!(
                        "node {node}'s statements are at {last_seq}: this one's seq {} isn't above it",
                        s.seq
                    ),
                    data: Some(json!({ "lastSeq": last_seq })),
                });
            }
            None => {
                let e = Entry {
                    decision: DECISION.into(),
                    subject: node.into(),
                    verb: s.verb.clone(),
                    target: s.target.clone(),
                    reason: s.detail.clone(),
                };
                let actor = Actor { alg: "EdDSA".into(), kid: fleetlayer_plane::kid(&public), signed: signed.clone() };
                audit
                    .append(db, tenant, &e, 1, Some(actor), Some((node, s.seq)))
                    .await
                    .map_err(|e| RpcError::internal(format!("the audit log can't be written: {e}")))?
            }
        }
    };
    receipt(db, audit, index, req.since).await
}

/// The receipt for leaf `index`: its entry, the checkpoint the row signed, the inclusion proof, and a consistency
/// proof from `since` when it's within that tree.
async fn receipt(db: &Db, audit: &Audit, index: u64, since: Option<u64>) -> Result<l::AuditReceipt, RpcError> {
    let size = index + 1;
    let internal = |e: anyhow::Error| RpcError::internal(format!("the audit log: {e}"));
    let entry =
        audit.entry(db, index).await.map_err(internal)?.ok_or_else(|| RpcError::internal("no such audit row"))?;
    let checkpoint = audit
        .checkpoint(db, size)
        .await
        .map_err(internal)?
        .ok_or_else(|| RpcError::internal("an unsigned audit row"))?;
    let proof = audit.inclusion_proof(db, index, size).await.map_err(internal)?;
    let consistency = match since {
        Some(old) if old > 0 && old < size => audit.consistency_proof(db, old, size).await.map_err(internal)?,
        Some(old) if old > size => {
            return Err(RpcError::invalid_params(format!("since {old} is past this entry's tree of {size}")));
        }
        _ => vec![],
    };
    Ok(l::AuditReceipt {
        entry: b64().encode(entry),
        index,
        checkpoint,
        proof: proof.iter().map(|h| b64().encode(h)).collect(),
        consistency: consistency.iter().map(|h| b64().encode(h)).collect(),
        log_key: audit.verifier().to_string(),
    })
}

/// `link/audit_checkpoint`: the latest checkpoint, with a consistency proof from `since`.
pub async fn checkpoint(db: &Db, audit: &Audit, req: l::AuditCheckpoint) -> Result<l::AuditCheckpointReply, RpcError> {
    let internal = |e: anyhow::Error| RpcError::internal(format!("the audit log: {e}"));
    let size: Option<i64> = sqlx::query_scalar("SELECT MAX(seq) FROM audit_log WHERE sig IS NOT NULL")
        .fetch_one(db)
        .await
        .map_err(RpcError::internal)?;
    let size = size.map_or(0, |s| s as u64);
    let checkpoint = match size {
        0 => None,
        _ => Some(
            audit
                .checkpoint(db, size)
                .await
                .map_err(internal)?
                .ok_or_else(|| RpcError::internal("an unsigned audit row"))?,
        ),
    };
    let proof = match req.since {
        Some(old) if old > size => {
            return Err(RpcError::refused(format!(
                "the audit log's tree has {size} entries, fewer than the {old} you saw"
            )));
        }
        Some(old) if old > 0 && old < size => audit.consistency_proof(db, old, size).await.map_err(internal)?,
        _ => vec![],
    };
    let (witnessed, witnessed_proof) =
        match audit.latest_witnessed(db, req.cosigned.unwrap_or(1), size).await.map_err(internal)? {
            Some((w, note)) if w <= size => {
                let proof =
                    if w < size { audit.consistency_proof(db, w, size).await.map_err(internal)? } else { vec![] };
                (Some(note), proof)
            }
            _ => (None, vec![]),
        };
    Ok(l::AuditCheckpointReply {
        checkpoint,
        proof: proof.iter().map(|h| b64().encode(h)).collect(),
        log_key: audit.verifier().to_string(),
        witnessed,
        witnessed_proof: witnessed_proof.iter().map(|h| b64().encode(h)).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_tlog::{AuditEntry, Checkpoint, NoteVerifier, Receipt, tree};

    fn log() -> String {
        crate::audit::log_signer(Some(b"k")).verifier().name
    }

    fn statement(seq: u64, node: &str) -> Statement {
        Statement {
            log: log(),
            node: node.into(),
            seq,
            at: 1_765_000_000,
            verb: "run".into(),
            target: "command:deploy".into(),
            detail: "for agent@laptop".into(),
        }
    }

    async fn setup() -> (Db, Audit, wl::NodeKey) {
        let db = crate::db::open_memory().await.unwrap();
        crate::db::enrol(&db, crate::db::DEFAULT_TENANT, "build").await.unwrap();
        let key = wl::NodeKey::from_seed([7; 32]);
        assert_eq!(
            crate::db::check_sign_key(&db, crate::db::DEFAULT_TENANT, "build", &key.public()).await.unwrap(),
            Ok(())
        );
        (db, Audit::new(Some(b"k".to_vec())), key)
    }

    fn req(key: &wl::NodeKey, s: &Statement, since: Option<u64>) -> l::AuditAppend {
        l::AuditAppend { statement: b64().encode(key.sign_statement(s)), since }
    }

    fn hashes(v: &[String]) -> Vec<tree::Hash> {
        Receipt { index: 0, checkpoint: String::new(), proof: v.to_vec() }.proof_hashes().unwrap()
    }

    #[tokio::test]
    async fn a_statement_gets_a_receipt_that_proves_its_entry() {
        let (db, audit, key) = setup().await;
        let t = crate::db::DEFAULT_TENANT;
        audit
            .write(
                &db,
                t,
                &Entry {
                    decision: "allowed".into(),
                    subject: "a@b".into(),
                    verb: "v".into(),
                    target: "x".into(),
                    reason: String::new(),
                },
                1,
            )
            .await
            .unwrap();
        let s = statement(1, "build");
        let r = append(&db, &audit, t, "build", req(&key, &s, None)).await.unwrap();
        let log = NoteVerifier::parse(&r.log_key).unwrap();
        assert_eq!(log.to_string(), audit.verifier().to_string());
        let entry = b64().decode(&r.entry).unwrap();
        let cp = Receipt { index: r.index, checkpoint: r.checkpoint.clone(), proof: r.proof.clone() }
            .verify(&entry, &log)
            .unwrap();
        assert_eq!((r.index, cp.size), (1, 2));
        let e = AuditEntry::decode(&entry).unwrap();
        let actor = e.actor.unwrap();
        assert_eq!(actor.signed, key.sign_statement(&s));
        assert_eq!(wl::verify_statement(&actor.signed, &key.public_bytes()).unwrap(), s);
        assert_eq!((e.decision.as_str(), e.subject.as_str(), e.verb.as_str()), (DECISION, "build", "run"));

        // The same bytes again: the same entry, now with a consistency proof from the node's last checkpoint.
        let again = append(&db, &audit, t, "build", req(&key, &s, Some(1))).await.unwrap();
        assert_eq!(again.index, 1);
        let first = Checkpoint::open(&audit.checkpoint(&db, 1).await.unwrap().unwrap(), &log).unwrap().0;
        tree::verify_consistency(1, 2, &first.root, &cp.root, &hashes(&again.consistency)).unwrap();

        // A later statement, and the latest checkpoint consistent with the receipt's.
        let r2 = append(&db, &audit, t, "build", req(&key, &statement(2, "build"), Some(2))).await.unwrap();
        let cp2 = Checkpoint::open(&r2.checkpoint, &log).unwrap().0;
        tree::verify_consistency(2, 3, &cp.root, &cp2.root, &hashes(&r2.consistency)).unwrap();
        let latest = checkpoint(&db, &audit, l::AuditCheckpoint { since: Some(2), cosigned: None }).await.unwrap();
        let latest_cp = Checkpoint::open(latest.checkpoint.as_deref().unwrap(), &log).unwrap().0;
        assert_eq!(latest_cp.size, 3);
        tree::verify_consistency(2, 3, &cp.root, &latest_cp.root, &hashes(&latest.proof)).unwrap();
        assert!(checkpoint(&db, &audit, l::AuditCheckpoint { since: Some(9), cosigned: None }).await.is_err());

        // `audit verify` checks each statement's signature and that its row says what the node signed.
        let (report, ok) = crate::audit::verify(&audit, &db, None).await.unwrap();
        assert!(!report.iter().any(|l| l.starts_with("row ")), "{report:?}");
        let _ = ok;
    }

    #[tokio::test]
    async fn an_empty_log_answers_without_a_checkpoint() {
        let (db, audit, _) = setup().await;
        let r = checkpoint(&db, &audit, l::AuditCheckpoint::default()).await.unwrap();
        assert_eq!((r.checkpoint, r.log_key), (None, audit.verifier().to_string()));
    }

    #[tokio::test]
    async fn only_the_node_s_own_key_in_order_and_naming_itself() {
        let (db, audit, key) = setup().await;
        let t = crate::db::DEFAULT_TENANT;
        // Another key, another node's name, an edited statement.
        let other = wl::NodeKey::from_seed([8; 32]);
        assert!(append(&db, &audit, t, "build", req(&other, &statement(1, "build"), None)).await.is_err());
        assert!(append(&db, &audit, t, "build", req(&key, &statement(1, "laptop"), None)).await.is_err());
        let mut elsewhere = statement(1, "build");
        elsewhere.log = "fleetlayer-audit/0000000000000000".into();
        assert!(append(&db, &audit, t, "build", req(&key, &elsewhere, None)).await.is_err());
        let mut bytes = key.sign_statement(&statement(1, "build"));
        let n = bytes.len();
        bytes[n - 3] ^= 1;
        assert!(
            append(&db, &audit, t, "build", l::AuditAppend { statement: b64().encode(bytes), since: None })
                .await
                .is_err()
        );
        // A node with no sign key yet.
        crate::db::enrol(&db, t, "fresh").await.unwrap();
        assert!(append(&db, &audit, t, "fresh", req(&key, &statement(1, "fresh"), None)).await.is_err());
        // Order: an old seq is refused with the last one; different bytes under a used seq too.
        append(&db, &audit, t, "build", req(&key, &statement(5, "build"), None)).await.unwrap();
        let mut s = statement(5, "build");
        s.detail = "something else".into();
        let e = append(&db, &audit, t, "build", req(&key, &s, None)).await.unwrap_err();
        assert_eq!((e.code, e.data), (STALE_SEQ, Some(json!({"lastSeq": 5}))));
        assert_eq!(
            append(&db, &audit, t, "build", req(&key, &statement(3, "build"), None)).await.unwrap_err().code,
            STALE_SEQ
        );
        append(&db, &audit, t, "build", req(&key, &statement(6, "build"), None)).await.unwrap();
        // A different sign key is refused once one is kept, and enrolling again forgets it.
        assert!(crate::db::check_sign_key(&db, t, "build", &other.public()).await.unwrap().is_err());
        crate::db::enrol(&db, t, "build").await.unwrap();
        assert_eq!(crate::db::check_sign_key(&db, t, "build", &other.public()).await.unwrap(), Ok(()));
    }
}
