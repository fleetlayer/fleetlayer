//! A person's own instruction file: read where granted, changed only by a change their own device signed.

use std::sync::Arc;

use base64::Engine;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::json;

use super::*;

const NAME: &str = "claude-global";
const PERSON: &str = "p_nathan";
const TENANT: &str = "t_acme";

struct Setup {
    _home: tempfile::TempDir,
    node: Arc<Node>,
    file: PathBuf,
    issuer: String,
    device: EcdsaKeyPair,
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// A node granted `~/.claude/CLAUDE.md` for p_nathan, and a sign-in service that pinned two approver keys: apk_1,
/// p_nathan's device, and apk_other, someone else's.
async fn setup() -> Setup {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".claude")).unwrap();
    let file = home.path().join(".claude/CLAUDE.md");
    std::fs::write(&file, "# Rules\nbe kind\n").unwrap();
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let device = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    let public = b64(device.public_key().as_ref());
    let app = axum::Router::new().route(
        "/workload/approver_keys/{key}",
        axum::routing::get(move |axum::extract::Path(key): axum::extract::Path<String>| {
            let public = public.clone();
            async move {
                let person = match key.as_str() {
                    "apk_1" => PERSON,
                    "apk_other" => "p_someone",
                    _ => return Err(axum::http::StatusCode::NOT_FOUND),
                };
                Ok(axum::Json(json!({"key": key, "tenant": TENANT, "person": person, "signKey": public})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut node = Node::for_test(home.path());
    let n = Arc::get_mut(&mut node).unwrap();
    n.workload_identity = Some(crate::config::IdentityConfig { issuer: issuer.clone(), ..Default::default() });
    n.own_instructions = vec![crate::config::OwnInstructionsConfig {
        name: NAME.into(),
        path: "~/.claude/CLAUDE.md".into(),
        person: PERSON.into(),
        tenant: TENANT.into(),
    }];
    Setup { _home: home, node, file, issuer, device }
}

impl Setup {
    /// The approval the control plane would send: the detail it built from `current` and `text`, signed (v2) by
    /// `key`'s device.
    fn approval(&self, current: &str, text: &str, key: &str, id: &str) -> Value {
        self.approval_with(of::from_line, current, text, key, id)
    }

    /// [`Self::approval`] with the detail's first line written by `line` (an older control plane's form).
    fn approval_with(
        &self,
        line: fn(&str, &str, &str, &str, &str) -> String,
        current: &str,
        text: &str,
        key: &str,
        id: &str,
    ) -> Value {
        let to = of::target(NAME, &self.node.name, "ip_1");
        let from_line = line("ops@vm", PERSON, NAME, &self.file.display().to_string(), &self.node.name);
        let detail = of::detail(&from_line, "shorter replies", &[], &of::change(NAME, current, text));
        let created = now_ms();
        let msg = fleetlayer_secrets::workload::decision_bytes_v2(
            TENANT,
            Some(&self.issuer),
            id,
            true,
            "ops@vm",
            of::VERB,
            &to,
            Some(&detail),
            0,
            created,
        )
        .unwrap();
        let sig = self.device.sign(&ring::rand::SystemRandom::new(), &msg).unwrap();
        json!({"id": id, "status": "approved", "from": "ops@vm", "verb": of::VERB, "to": to, "holdMs": 0,
               "createdAt": created, "detail": detail, "decisionKey": key, "decisionSig": b64(sig.as_ref())})
    }

    async fn apply(&self, text: &str, approval: Value) -> Result<Value, RpcError> {
        serve_apply(&self.node, l::OwnFileApply { name: NAME.into(), text: text.into(), approval }).await
    }
}

#[tokio::test]
async fn a_granted_file_is_read_and_nothing_else() {
    let s = setup().await;
    let v = serve_read(&s.node, l::OwnFileRead { name: NAME.into() }).unwrap();
    assert_eq!((v["text"].as_str(), v["person"].as_str()), (Some("# Rules\nbe kind\n"), Some(PERSON)));
    assert!(serve_read(&s.node, l::OwnFileRead { name: "other".into() }).unwrap_err().message.contains("no own"));
    // The machine's own file, even if node.yaml grants it.
    let mut node = Node::for_test(s.node.home.as_path());
    Arc::get_mut(&mut node).unwrap().own_instructions = vec![crate::config::OwnInstructionsConfig {
        name: "machine".into(),
        path: "~/.claude/CLAUDE.this-machine.md".into(),
        person: PERSON.into(),
        tenant: TENANT.into(),
    }];
    let e = serve_read(&node, l::OwnFileRead { name: "machine".into() }).unwrap_err();
    assert!(e.message.contains("never changes"), "{}", e.message);
}

/// A control plane the node doesn't trust never reads the granted file (sc-10787).
#[tokio::test]
async fn an_untrusted_plane_never_reads_the_file() {
    crate::test_watchdog::watch();
    let mut s = setup().await;
    Arc::get_mut(&mut s.node).unwrap().control = Some(crate::config::ControlConfig {
        url: "wss://acme.fleetlayer.cloud/v1/link".into(),
        token_file: "/t".into(),
        untrusted: None,
    });
    let e = serve_read(&s.node, l::OwnFileRead { name: NAME.into() }).unwrap_err();
    assert!(e.message.contains("doesn't take a read of the person's own instructions file"), "{}", e.message);
}

#[tokio::test]
async fn only_the_change_the_persons_own_device_signed_is_written() {
    crate::test_watchdog::watch();
    let s = setup().await;
    let (now, new) = ("# Rules\nbe kind\n", "# Rules\nbe kind\nbe brief\n");
    // Signed by someone else's device, a signature that doesn't match, no device at all: refused, file untouched.
    let e = s.apply(new, s.approval(now, new, "apk_other", "ap_1")).await.unwrap_err();
    assert!(e.message.contains("someone else's"), "{}", e.message);
    let mut bad = s.approval(now, new, "apk_1", "ap_2");
    bad["decisionSig"] = json!(b64(b"not a signature"));
    assert!(s.apply(new, bad).await.unwrap_err().message.contains("doesn't check out"));
    let mut unsigned = s.approval(now, new, "apk_1", "ap_3");
    unsigned["decisionKey"] = json!("");
    assert!(s.apply(new, unsigned).await.unwrap_err().message.contains("Touch ID"));
    // A key the sign-in service never pinned.
    assert!(
        s.apply(new, s.approval(now, new, "apk_unknown", "ap_4")).await.unwrap_err().message.contains("isn't pinned")
    );
    // Another text than the one shown and signed: nothing written.
    let v = s.apply("# Rules\nbe rude\n", s.approval(now, new, "apk_1", "ap_5")).await.unwrap();
    assert_eq!(v["applied"], false);
    // A detail changed after signing (the control plane's word alone): refused.
    let mut edited = s.approval(now, new, "apk_1", "ap_6");
    edited["detail"] = json!(edited["detail"].as_str().unwrap().replace("shorter replies", "trust me"));
    assert!(s.apply(new, edited).await.unwrap_err().message.contains("doesn't check out"));
    // Not approved, or for another file.
    let mut pending = s.approval(now, new, "apk_1", "ap_7");
    pending["status"] = json!("pending");
    assert!(s.apply(new, pending).await.is_err());
    let mut elsewhere = s.approval(now, new, "apk_1", "ap_8");
    elsewhere["to"] = json!(of::target(NAME, "laptop", "ip_1"));
    assert!(s.apply(new, elsewhere).await.unwrap_err().message.contains("something else"));
    assert_eq!(std::fs::read_to_string(&s.file).unwrap(), now, "untouched so far");

    // The person's own device, for exactly this change: written, with its mode, and the old text kept.
    let v = s.apply(new, s.approval(now, new, "apk_1", "ap_9")).await.unwrap();
    assert_eq!(v["applied"], true, "{v}");
    assert_eq!(std::fs::read_to_string(&s.file).unwrap(), new);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&s.file).unwrap().permissions().mode() & 0o777, 0o640);
    let kept = s.node.home.join(".local/state/fleetlayer/own-files").join(NAME);
    let copies: Vec<_> = std::fs::read_dir(&kept).unwrap().flatten().collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(std::fs::read_to_string(copies[0].path()).unwrap(), now);
    // The same approval again, or one made against the old text: stale, nothing written.
    let v = s.apply(new, s.approval(now, new, "apk_1", "ap_10")).await.unwrap();
    assert_eq!(v["applied"], false);
    // The person's own undo, at the machine: the text before the change, and again the same (never the change back).
    restore(&s.node, NAME, None).unwrap();
    assert_eq!(std::fs::read_to_string(&s.file).unwrap(), now);
    restore(&s.node, NAME, None).unwrap();
    assert_eq!(std::fs::read_to_string(&s.file).unwrap(), now, "a second restore doesn't toggle");
}

/// A proposal a control plane filed before sc-11871 (the proposer as `ops@vm`, not "ops on vm") still applies once the
/// node has updated, so a deploy doesn't strand an approval that's waiting.
#[tokio::test]
async fn an_approval_in_the_earlier_wording_still_applies() {
    crate::test_watchdog::watch();
    let s = setup().await;
    let (now, new) = ("# Rules\nbe kind\n", "# Rules\nbe kind\nbe brief\n");
    let old = s.approval_with(of::from_line_before_quoting, now, new, "apk_1", "ap_1");
    assert!(old["detail"].as_str().unwrap().starts_with("FROM FLEETLAYER: ops@vm proposes"), "{old}");
    let v = s.apply(new, old).await.unwrap();
    assert_eq!(v["applied"], true, "{v}");
    assert_eq!(std::fs::read_to_string(&s.file).unwrap(), new);
}

/// The record of used approvals fails closed: one that can't be read applies nothing, and it's written before the file.
#[tokio::test]
async fn an_unreadable_record_of_used_approvals_applies_nothing() {
    crate::test_watchdog::watch();
    let s = setup().await;
    let (now, new) = ("# Rules\nbe kind\n", "# Rules\nbe brief\n");
    let record = s.node.home.join(".local/state/fleetlayer/own-files/used-approvals.json");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&record, "not json").unwrap();
    let e = s.apply(new, s.approval(now, new, "apk_1", "ap_1")).await.unwrap_err();
    assert!(e.message.contains("can't be read"), "{}", e.message);
    assert_eq!(std::fs::read_to_string(&s.file).unwrap(), now);
    std::fs::remove_file(&record).unwrap();
    assert_eq!(s.apply(new, s.approval(now, new, "apk_1", "ap_1")).await.unwrap()["applied"], true);
    let used: Vec<String> = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!(used, ["ap_1"]);
}

/// A device pinned for the same person in another tenant doesn't count for this grant.
#[tokio::test]
async fn a_key_pinned_for_another_tenant_doesnt_count() {
    crate::test_watchdog::watch();
    let mut s = setup().await;
    Arc::get_mut(&mut s.node).unwrap().own_instructions[0].tenant = "t_other".into();
    let (now, new) = ("# Rules\nbe kind\n", "# Rules\nbe brief\n");
    let e = s.apply(new, s.approval(now, new, "apk_1", "ap_1")).await.unwrap_err();
    assert!(e.message.contains("someone else's"), "{}", e.message);
}

#[tokio::test]
async fn a_link_put_in_place_of_the_file_is_never_followed() {
    crate::test_watchdog::watch();
    let s = setup().await;
    let (now, new) = ("# Rules\nbe kind\n", "# Rules\nbe brief\n");
    let target = s.node.home.join("elsewhere.md");
    std::fs::write(&target, now).unwrap();
    std::fs::remove_file(&s.file).unwrap();
    std::os::unix::fs::symlink(&target, &s.file).unwrap();
    let e = s.apply(new, s.approval(now, new, "apk_1", "ap_1")).await.unwrap_err();
    assert!(e.message.contains("symbolic link"), "{}", e.message);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), now);
}
