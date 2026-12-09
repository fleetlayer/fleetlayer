//! Approving from a device on your chain (sc-10981): a chain-signed decision counts while its device is live and its
//! person decides the request; with `chain_approvals` on, nothing else approves, nobody approves for someone else, and
//! the setting stays on.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use fleetlayer_plane::Key;
use fleetlayer_plane::chain::{self, By, Device, Draft, Kind, Link, Op, Owner};

use super::*;
use crate::api::{ApprovalBody, post_approval};
use crate::browser_keys::tests::{PLANE, ed};
use crate::chains::tests::started;
use crate::chains::{NewPerson, PostLink, take};
use crate::db::DEFAULT_TENANT;

const OWNER: &str = "p_owner0000000000000000";
const LEE: &str = "p_lee00000000000000000000";

fn at() -> i64 {
    now_ms() / 1000
}

fn cli(n: u8, label: &str) -> Device {
    Device { key: ed(n).1, kind: Kind::Cli, label: label.into(), login: None }
}

/// A link on `owner`'s chain after `before`, signed by `ed(signer)` (a root admin's key under the root's version
/// `admin`, if given) with `ed(proof)`'s proof.
fn link(root: &str, owner: &str, before: Option<&chain::State>, op: Op, signer: u8, admin: Option<u64>, proof: Option<u8>) -> Link {
    link_at(root, owner, before, op, signer, admin, proof, at())
}

fn link_at(
    root: &str,
    owner: &str,
    before: Option<&chain::State>,
    op: Op,
    signer: u8,
    admin: Option<u64>,
    proof: Option<u8>,
    when: i64,
) -> Link {
    let by = match admin {
        Some(root_version) => By::Admin { kid: ed(signer).1.kid, root_version },
        None => By::Device { kid: ed(signer).1.kid },
    };
    let d = Draft {
        plane: PLANE.into(),
        root: root.into(),
        owner: Owner::Person { id: owner.into() },
        chain: before.map(|s| s.chain.clone()),
        seq: before.map_or(1, |s| s.seq + 1),
        prev: before.map(|s| s.hash.clone()),
        at: when,
        op,
        by,
    };
    let bytes = d.bytes();
    let sig = ed(signer).0.sign_raw(&bytes);
    let p = proof.map(|n| ed(n).0.sign_raw(&bytes));
    d.signed(&sig, p.as_ref().map(|p| p.as_slice()))
}

async fn put(app: &App, l: Link, new_person: Option<&str>) -> chain::State {
    let p = PostLink { link: l, new_person: new_person.map(|h| NewPerson { handle: h.into(), name: None }) };
    take(app, &p, at()).await.unwrap()
}

/// The owner's plane, with chain approvals on, and Lee (a member) with a chain of their own whose device is `ed(3)`.
async fn plane() -> (Arc<App>, String, chain::State, chain::State) {
    let (app, root, owner) = started().await;
    turn_on(&app.db).await.unwrap();
    let lee = put(&app, link(&root, LEE, None, Op::Add { device: cli(3, "lee's laptop") }, 1, Some(1), Some(3)), Some("lee"))
        .await;
    (app, root, owner, lee)
}

/// A pending request, going to `goes_to` (None: the tenant's admins), from a tool owned by `owner`.
async fn pending(app: &App, id: &str, verb: &str, to: &str, goes_to: Option<&str>, owner: Option<&str>) {
    sqlx::query(
        "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at, detail, goes_to, owner)
         VALUES ('default', ?, 'deploy@laptop', ?, ?, 'pending', 3600000, ?, 'Deploy “main” now?', ?, ?)",
    )
    .bind(id)
    .bind(verb)
    .bind(to)
    .bind(now_ms())
    .bind(goes_to)
    .bind(owner)
    .execute(&app.db)
    .await
    .unwrap();
}

/// The headers of a decision on `id` signed by `ed(n)` on chain `s`, as the request stands.
async fn signed(app: &App, s: &chain::State, n: u8, id: &str, approve: bool) -> HeaderMap {
    let r = crate::approvers::request(&app.db, DEFAULT_TENANT, id).await.unwrap().unwrap();
    let kid = ed(n).1.kid;
    let d = fleetlayer_plane::approval::Decision {
        plane: &s.plane,
        root: &s.root,
        chain: &s.chain,
        kid: &kid,
        tenant: DEFAULT_TENANT,
        id: &r.id,
        from: &r.from,
        verb: &r.verb,
        to: &r.to,
        detail: r.detail.as_deref(),
        hold_ms: r.hold_ms,
        created_at: r.created_at,
        approve,
    };
    let sig = ed(n).0.sign_raw(&fleetlayer_plane::approval::bytes(&d).unwrap());
    let mut h = HeaderMap::new();
    h.insert(KEY_HEADER, HeaderValue::from_str(&kid).unwrap());
    h.insert(SIGNATURE_HEADER, HeaderValue::from_str(&crate::browser_keys::b64(&sig)).unwrap());
    h
}

fn admin() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("authorization", HeaderValue::from_static("Bearer admin-token"));
    h
}

async fn decide(app: &Arc<App>, h: HeaderMap, id: &str, approve: bool) -> Result<serde_json::Value, (StatusCode, String)> {
    post_approval(State(app.clone()), h, Path(id.to_string()), ApprovalBody::new(approve)).await.map(|j| j.0)
}

async fn status(app: &App, id: &str) -> String {
    sqlx::query_scalar("SELECT status FROM approvals WHERE id = ?").bind(id).fetch_one(&app.db).await.unwrap()
}

#[tokio::test]
async fn a_device_on_the_owners_chain_approves_and_tokens_only_refuse() {
    let (app, _, owner, _) = plane().await;
    pending(&app, "ap_1", "call", "tool:deploy@laptop", None, None).await;
    let (code, why) = decide(&app, admin(), "ap_1", true).await.unwrap_err();
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(why.contains("only from a device on the deciding person's own chain"), "{why}");
    assert!(why.contains("allow:") && why.contains("ask:"), "the refusal names the policy rule to use instead: {why}");
    assert_eq!(status(&app, "ap_1").await, "pending");
    let v = decide(&app, signed(&app, &owner, 1, "ap_1", true).await, "ap_1", true).await.unwrap();
    assert_eq!(v["approved"], true);
    assert_eq!(status(&app, "ap_1").await, "approved");
    // Kept with the request and in the audit log: enough for the owner's devices to check it later.
    let (key, sig): (String, String) =
        sqlx::query_as("SELECT decision_key, decision_sig FROM approvals WHERE id = 'ap_1'").fetch_one(&app.db).await.unwrap();
    assert_eq!(key, format!("chain:{}/{}", owner.chain, ed(1).1.kid));
    assert!(!sig.is_empty());
    let reasons: Vec<String> = sqlx::query_scalar("SELECT reason FROM audit_log WHERE target = 'ap_1' AND decision = 'approved'")
        .fetch_all(&app.db)
        .await
        .unwrap();
    let r = reasons.join("\n");
    assert!(r.contains(&owner.chain) && r.contains(&owner.hash) && r.contains(&sig) && r.contains("added at link 1"), "{r}");
    // Refusing narrows, so a token still refuses.
    pending(&app, "ap_2", "call", "tool:deploy@laptop", None, None).await;
    assert_eq!(decide(&app, admin(), "ap_2", false).await.unwrap()["approved"], false);
    assert_eq!(status(&app, "ap_2").await, "denied");
}

#[tokio::test]
async fn the_signature_covers_the_request_and_the_decision() {
    let (app, _, owner, _) = plane().await;
    pending(&app, "ap_1", "call", "tool:deploy@laptop", None, None).await;
    pending(&app, "ap_2", "call", "tool:deploy@laptop", None, None).await;
    // Signed for another request, or to refuse, it doesn't approve this one.
    assert!(decide(&app, signed(&app, &owner, 1, "ap_2", true).await, "ap_1", true).await.is_err());
    assert!(decide(&app, signed(&app, &owner, 1, "ap_1", false).await, "ap_1", true).await.is_err());
    // A key the chain doesn't have decides nothing.
    let mut h = signed(&app, &owner, 1, "ap_1", true).await;
    h.insert(KEY_HEADER, HeaderValue::from_str(&ed(8).1.kid).unwrap());
    assert!(decide(&app, h, "ap_1", true).await.unwrap_err().1.contains("isn't on anyone's chain"));
    // A signature too long to be one is refused before anything else.
    let mut h = signed(&app, &owner, 1, "ap_1", true).await;
    h.insert(SIGNATURE_HEADER, HeaderValue::from_str(&crate::browser_keys::b64(&[1; 73])).unwrap());
    assert!(decide(&app, h, "ap_1", true).await.unwrap_err().1.contains("at most 72 bytes"));
    assert_eq!(status(&app, "ap_1").await, "pending");
    // The edited request isn't what was signed.
    let h = signed(&app, &owner, 1, "ap_1", true).await;
    sqlx::query("UPDATE approvals SET detail = 'Deploy “main” and drop the database?' WHERE id = 'ap_1'")
        .execute(&app.db)
        .await
        .unwrap();
    assert!(decide(&app, h, "ap_1", true).await.is_err());
    // A decision counts once.
    let h = signed(&app, &owner, 1, "ap_2", true).await;
    decide(&app, h.clone(), "ap_2", true).await.unwrap();
    assert_eq!(decide(&app, h, "ap_2", true).await.unwrap_err().0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_revoked_device_decides_nothing() {
    let (app, root, owner, _) = plane().await;
    let two = put(&app, link(&root, OWNER, Some(&owner), Op::Add { device: cli(2, "desk") }, 1, None, Some(2)), None).await;
    pending(&app, "ap_1", "call", "tool:deploy@laptop", None, None).await;
    let h = signed(&app, &two, 2, "ap_1", true).await;
    put(&app, link(&root, OWNER, Some(&two), Op::Revoke { kid: ed(2).1.kid }, 1, None, None), None).await;
    let (_, why) = decide(&app, h, "ap_1", true).await.unwrap_err();
    assert!(why.contains("isn't on anyone's chain"), "{why}");
    assert_eq!(status(&app, "ap_1").await, "pending");
}

#[tokio::test]
async fn one_members_device_never_decides_for_another() {
    let (app, _, owner, lee) = plane().await;
    // Lee's request: Lee decides it, from Lee's own chain; the owner, though an admin, doesn't.
    pending(&app, "ap_lee", "call", "tool:deploy@laptop", Some("person:lee"), None).await;
    let (_, why) = decide(&app, signed(&app, &owner, 1, "ap_lee", true).await, "ap_lee", true).await.unwrap_err();
    assert!(why.contains("it's person:lee's to decide"), "{why}");
    // The admins' request: Lee, a member, doesn't decide it.
    pending(&app, "ap_admins", "call", "tool:deploy@laptop", None, None).await;
    assert!(decide(&app, signed(&app, &lee, 3, "ap_admins", true).await, "ap_admins", true).await.is_err());
    // A tool Lee owns: an admin may no longer decide it for them on such a plane.
    pending(&app, "ap_tool", "call", "tool:deploy@laptop", None, Some("person:lee")).await;
    let (_, why) = decide(&app, signed(&app, &owner, 1, "ap_tool", true).await, "ap_tool", true).await.unwrap_err();
    assert!(why.contains("for the tool's owner (person:lee)"), "{why}");
    decide(&app, signed(&app, &lee, 3, "ap_tool", true).await, "ap_tool", true).await.unwrap();
    decide(&app, signed(&app, &lee, 3, "ap_lee", true).await, "ap_lee", true).await.unwrap();
    decide(&app, signed(&app, &owner, 1, "ap_admins", true).await, "ap_admins", true).await.unwrap();
}

#[tokio::test]
async fn a_strong_request_takes_a_chain_signature_and_never_a_token() {
    let (app, _, owner, _) = plane().await;
    pending(&app, "ap_reveal", "call", "tool:1password/reveal@secrets", None, None).await;
    crate::approvals::mark_strong(&app.db, DEFAULT_TENANT, "ap_reveal").await.unwrap();
    assert_eq!(decide(&app, admin(), "ap_reveal", true).await.unwrap_err().0, StatusCode::FORBIDDEN);
    decide(&app, signed(&app, &owner, 1, "ap_reveal", true).await, "ap_reveal", true).await.unwrap();
    assert_eq!(status(&app, "ap_reveal").await, "approved");
}

/// Every kind of request, including one added later: on a chain plane the admin token approves none of them, and the
/// owner's chain device approves each.
#[tokio::test]
async fn every_kind_of_request_needs_a_chain_device() {
    let (app, _, owner, _) = plane().await;
    let later = ["activate", "set", "promote", "trust", "open", "a_kind_added_later"];
    for (i, verb) in crate::policy::VERBS.iter().chain(later.iter()).enumerate() {
        let id = format!("ap_walk{i}");
        pending(&app, &id, verb, "tool:anything@laptop", None, None).await;
        let (code, why) = decide(&app, admin(), &id, true).await.unwrap_err();
        assert_eq!(code, StatusCode::FORBIDDEN, "{verb}: {why}");
        decide(&app, signed(&app, &owner, 1, &id, true).await, &id, true).await.unwrap_or_else(|e| panic!("{verb}: {e:?}"));
    }
}

#[tokio::test]
async fn before_the_first_device_a_request_waits_and_says_so() {
    let (app, _, _, _) = plane().await;
    sqlx::query("DELETE FROM chain_keys").execute(&app.db).await.unwrap();
    pending(&app, "ap_1", "call", "tool:deploy@laptop", None, None).await;
    let w = crate::approvals::waiting(&app, DEFAULT_TENANT, "ap_1").await;
    assert!(w.contains("nobody who decides it has a device on their chain yet") && w.contains("waits"), "{w}");
    assert_eq!(status(&app, "ap_1").await, "pending", "it waits; it isn't refused");
}

#[tokio::test]
async fn sign_in_tokens_and_approver_keys_stop_on_a_chain_plane() {
    let (app, _, _, _) = plane().await;
    let token = crate::signin::token_add(&app.db, "signin").await.unwrap();
    let mut h = HeaderMap::new();
    h.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
    let (code, why) = crate::signin::guard(&app, &h).await.unwrap_err();
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(why.contains("takes no sign-in service"), "{why}");
    let key = |n: u8| {
        use base64::Engine;
        let mut k = vec![4u8];
        k.extend([n; 64]);
        base64::engine::general_purpose::STANDARD.encode(k)
    };
    let e = crate::approvers::enroll(&app, DEFAULT_TENANT, "phone@owner", "phone", "owner", "Phone", &key(1), &key(2), None)
        .await
        .err()
        .unwrap();
    assert!(e.contains("approvals come from people's device chains"), "{e}");
    // An approver key's headers approve nothing either.
    pending(&app, "ap_1", "call", "tool:deploy@laptop", None, None).await;
    let mut h = HeaderMap::new();
    h.insert(crate::approvers::KEY_HEADER, HeaderValue::from_static("apk_1"));
    h.insert(crate::approvers::SIGNATURE_HEADER, HeaderValue::from_static("AAAA"));
    assert!(decide(&app, h, "ap_1", true).await.unwrap_err().1.contains("only from a device"));
}

#[tokio::test]
async fn once_on_it_stays_on() {
    let db = crate::db::open_memory().await.unwrap();
    assert!(!on(&db).await.unwrap());
    settle(&db, false, false, true, true).await.unwrap();
    assert!(!on(&db).await.unwrap(), "off unless the file turns it on");
    let e = settle(&db, true, false, true, true).await.unwrap_err().to_string();
    assert!(e.contains("needs device_chains"), "{e}");
    settle(&db, true, true, true, true).await.unwrap();
    assert!(on(&db).await.unwrap());
    // The file says false: a serving plane won't start; any other command still treats it as on.
    let e = settle(&db, false, true, true, true).await.unwrap_err().to_string();
    assert!(e.contains("can't be turned off"), "{e}");
    settle(&db, false, true, true, false).await.unwrap();
    assert!(on(&db).await.unwrap());
}

/// Recovery needs no approval: the recovery kit replaces the root's admins, the new admin restarts the owner's chain
/// with a new device, and that device approves. Nothing on the way files a request a token would have to decide.
#[tokio::test]
async fn a_recovery_kit_and_a_chain_restart_need_no_approval() {
    let (app, root, owner, _) = plane().await;
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approvals").fetch_one(&app.db).await.unwrap();
    let s = crate::plane_root::state(&app.db).await.unwrap().unwrap();
    let kit = Key::from_seed(&[9; 32]);
    let v = fleetlayer_plane::root::next_by_recovery(&s, &kit, vec![ed(5).1], &Key::from_seed(&[10; 32]).public(), at() + 1)
        .sign(&kit);
    crate::plane_root::accept(&app.db, Some(PLANE), None, &v, at() + 1).await.unwrap();
    // The old devices are all lost: the new admin restarts the owner's chain with a new device.
    let restart =
        link_at(&root, OWNER, Some(&owner), Op::Add { device: cli(6, "new laptop") }, 5, Some(2), Some(6), at() + 2);
    let after = put(&app, restart, None).await;
    // The lost device is still on the chain until the new admin revokes it: until then it would still decide.
    assert!(after.device(&ed(1).1.kid).is_some());
    let revoke = link_at(&root, OWNER, Some(&after), Op::Revoke { kid: ed(1).1.kid }, 5, Some(2), None, at() + 3);
    let after = put(&app, revoke, None).await;
    let now: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approvals").fetch_one(&app.db).await.unwrap();
    assert_eq!(now, before, "recovery filed no request");
    pending(&app, "ap_1", "call", "tool:deploy@laptop", None, None).await;
    assert!(decide(&app, signed(&app, &owner, 1, "ap_1", true).await, "ap_1", true).await.is_err(), "the lost device");
    decide(&app, signed(&app, &after, 6, "ap_1", true).await, "ap_1", true).await.unwrap();
}

async fn expires(app: &App, id: &str) -> i64 {
    sqlx::query_scalar("SELECT expires_at FROM approvals WHERE id = ?").bind(id).fetch_one(&app.db).await.unwrap()
}

#[tokio::test]
async fn revoking_a_device_ends_what_it_approved() {
    let (app, root, owner, _) = plane().await;
    let two = put(&app, link(&root, OWNER, Some(&owner), Op::Add { device: cli(2, "desk") }, 1, None, Some(2)), None).await;
    pending(&app, "ap_2", "sync", "folder:notes@laptop", None, None).await;
    pending(&app, "ap_1", "sync", "folder:docs@laptop", None, None).await;
    decide(&app, signed(&app, &two, 2, "ap_2", true).await, "ap_2", true).await.unwrap();
    decide(&app, signed(&app, &two, 1, "ap_1", true).await, "ap_1", true).await.unwrap();
    let now = now_ms();
    assert!(expires(&app, "ap_2").await > now && expires(&app, "ap_1").await > now);
    put(&app, link(&root, OWNER, Some(&two), Op::Revoke { kid: ed(2).1.kid }, 1, None, None), None).await;
    assert!(expires(&app, "ap_2").await <= now_ms(), "the revoked device's approval ended with it");
    assert!(expires(&app, "ap_1").await > now_ms(), "another device's stands");
}

#[tokio::test]
async fn turning_it_on_ends_what_tokens_approved_and_removes_approver_keys() {
    let (app, _, owner) = started().await;
    let later = now_ms() + 86_400_000;
    sqlx::query(
        "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at, expires_at, decided_by)
         VALUES ('default', 'ap_token', 'ci@laptop', 'sync', 'folder:notes@laptop', 'approved', 2592000000, 0, ?, 'admin token'),
                ('default', 'ap_chain', 'ci@laptop', 'sync', 'folder:docs@laptop', 'approved', 2592000000, 0, ?, 'person:owner')",
    )
    .bind(later)
    .bind(later)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query("UPDATE approvals SET decision_key = ? WHERE id = 'ap_chain'")
        .bind(format!("chain:{}/{}", owner.chain, ed(1).1.kid))
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO approver_keys (tenant, id, handle, person, name, node, sign_key, read_key, status, request, created_at)
         VALUES ('default', 'apk_1', 'owner', ?, 'Mac', 'device Mac', 'a', 'b', 'active', 'ap_e', 0)",
    )
    .bind(OWNER)
    .execute(&app.db)
    .await
    .unwrap();
    turn_on(&app.db).await.unwrap();
    assert!(expires(&app, "ap_token").await <= now_ms(), "a token's approval ends");
    assert_eq!(expires(&app, "ap_chain").await, later, "a chain-signed one stands");
    let key: String = sqlx::query_scalar("SELECT status FROM approver_keys WHERE id = 'apk_1'").fetch_one(&app.db).await.unwrap();
    assert_eq!(key, "removed");
}

#[tokio::test]
async fn the_operator_can_neither_open_a_window_nor_change_the_policy() {
    let (app, _, _, _) = plane().await;
    let p = app.authz.policy(&app.db, DEFAULT_TENANT).await.unwrap();
    let e = crate::windows::open_now(&app.db, DEFAULT_TENANT, &p, "admin", "1h", "operator").await.unwrap_err();
    assert!(e.to_string().contains("never from this command line"), "{e}");
    let e = crate::authz::store(&app.db, DEFAULT_TENANT, "allow: []\n").await.unwrap_err();
    assert!(e.to_string().contains("signed"), "an unsigned policy is refused: {e}");
    assert!(crate::authz::remove(&app.db, DEFAULT_TENANT).await.is_err(), "and so is removing it");
    // One written behind the plane's back isn't used.
    sqlx::query("INSERT INTO policy_files (tenant, text, applied_at) VALUES ('default', 'allow: []', 0)")
        .execute(&app.db)
        .await
        .unwrap();
    assert_eq!(crate::authz::stored(&app.db, DEFAULT_TENANT).await.unwrap(), None);
    // A signed version the key log records but the database lost: no falling back to the default.
    sqlx::query(
        "INSERT INTO key_leaves (seq, root, kind, subject, record_seq, hash, at, sig)
         VALUES (999, 'fr_x', 'policy', 'default', 1, 'h', 0, x'00')",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let e = crate::authz::stored(&app.db, DEFAULT_TENANT).await.unwrap_err().to_string();
    assert!(e.contains("missing here"), "{e}");
}

/// Support access (sc-10773) on a chain plane: the owner's chain device approves a window or a CA, never the operator's
/// token, and the window page says an owner has a device that decides once one is on an admin's chain.
#[tokio::test]
async fn support_access_is_approved_from_the_owners_chain() {
    let (app, _, owner, _) = plane().await;
    for (id, verb, to) in [("ap_sw", "open", "support-window:sw_1"), ("ap_ca", "trust", "support-ca:acme")] {
        pending(&app, id, verb, to, None, None).await;
        assert_eq!(decide(&app, admin(), id, true).await.unwrap_err().0, StatusCode::FORBIDDEN, "{verb}");
        decide(&app, signed(&app, &owner, 1, id, true).await, id, true).await.unwrap_or_else(|e| panic!("{verb}: {e:?}"));
        assert_eq!(status(&app, id).await, "approved");
    }
    assert_eq!(crate::support::decides(&app.db, DEFAULT_TENANT).await, crate::support::DECIDES);
    sqlx::query("DELETE FROM chain_keys").execute(&app.db).await.unwrap();
    assert_eq!(crate::support::decides(&app.db, DEFAULT_TENANT).await, crate::support::NOBODY_DECIDES);
}
