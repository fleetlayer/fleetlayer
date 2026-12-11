//! plane_root's tests: a fake plane (and account service) answering the CLI's root commands.

use super::*;

#[test]
fn a_pin_catches_another_root_a_rollback_and_a_fork() {
    let (k1, k2) = (Key::from_seed(&[1; 32]), Key::from_seed(&[2; 32]));
    let (a1, a2) = (Admin::new(Alg::EdDSA, &k1.public()).unwrap(), Admin::new(Alg::EdDSA, &k2.public()).unwrap());
    let plane = "fp_abcdefghijklmnopqrstuvwxyz";
    let v1 = root::first(plane, &a1, &Key::from_seed(&[9; 32]).public(), 100).sign(&k1);
    let s1 = root::check(None, &v1, 100).unwrap();
    let v2 = root::next_by_admin(&s1, &a1.kid, vec![a1.clone(), a2.clone()], 101).sign(&k1);
    let s2 = root::check(Some(&s1), &v2, 101).unwrap();
    let chain = vec![v1.clone(), v2];
    let pin = pin_for(&s2, "https://x", None);
    assert!(check_pin(Some(&pin), &chain, &s2).is_ok());
    assert!(check_pin(None, &chain, &s2).is_ok());
    // Rolled back to version 1.
    let err = check_pin(Some(&pin), &chain[..1], &s1).unwrap_err().to_string();
    assert!(err.contains("rolled-back"), "{err}");
    // Another root altogether.
    let other = Pin { root: "fr_other".into(), ..pin.clone() };
    assert!(check_pin(Some(&other), &chain, &s2).unwrap_err().to_string().contains("taken over"));
    // A fork from version 1, as long or longer, signed by a key that was an admin there.
    let f2 = root::next_by_admin(&s1, &a1.kid, vec![a1.clone()], 102).sign(&k1);
    let fs2 = root::check(Some(&s1), &f2, 102).unwrap();
    let f3 = root::next_by_admin(&fs2, &a1.kid, vec![a1.clone()], 103).sign(&k1);
    let fs3 = root::check(Some(&fs2), &f3, 103).unwrap();
    let fork = vec![v1, f2, f3];
    let err = check_pin(Some(&pin), &fork, &fs3).unwrap_err().to_string();
    assert!(err.contains("forked"), "{err}");
}

#[test]
fn pins_are_kept_per_plane() {
    let dir = tempfile::tempdir().unwrap();
    assert!(read_pins(dir.path()).unwrap().is_empty());
    let pin = Pin {
        root: "fr_a".into(),
        version: 1,
        hash: "h".into(),
        url: "https://x".into(),
        device: Some("k".into()),
        served_key_log: false,
    };
    write_pin(dir.path(), "fp_one", pin.clone()).unwrap();
    write_pin(dir.path(), "fp_two", Pin { root: "fr_b".into(), ..pin.clone() }).unwrap();
    let pins = read_pins(dir.path()).unwrap();
    assert_eq!(pins["fp_one"], pin);
    assert_eq!(pins["fp_two"].root, "fr_b");
}

/// The scrypt work factor in a sealed key's age header (`-> scrypt <salt> <log_n>`).
pub(crate) fn sealed_log_n(sealed: &[u8]) -> u8 {
    let text = String::from_utf8_lossy(sealed);
    let line = text.lines().find(|l| l.starts_with("-> scrypt ")).expect("an scrypt stanza");
    // (The header is text; the payload after it isn't, hence the lossy read.)
    line.rsplit(' ').next().unwrap().parse().unwrap()
}

#[test]
fn a_device_key_opens_only_with_its_passphrase() {
    let k = DeviceKeys::generate().unwrap();
    let sealed = seal_device_key(&k, "correct horse battery").unwrap();
    // Every machine seals at the same work factor, whatever its speed (sc-12326).
    assert_eq!(sealed_log_n(&sealed), SEAL_LOG_N);
    let (back, upgraded) = open_device_key(&sealed, "correct horse battery").unwrap();
    assert!(!upgraded);
    assert_eq!(back.sign.public(), k.sign.public());
    assert_eq!(back.seal.to_public().to_string(), k.seal.to_public().to_string());
    let err = open_device_key(&sealed, "wrong passphrase").err().unwrap().to_string();
    assert_eq!(err, "that passphrase doesn't open this device's key");
}

#[test]
fn a_key_sealed_with_more_work_than_allowed_says_so() {
    let k = DeviceKeys::generate().unwrap();
    // The same plain key file, sealed at another work factor.
    let i = age::scrypt::Identity::new(age::secrecy::SecretString::from(PASS.to_string()));
    let plain = age::decrypt(&i, &seal_device_key(&k, PASS).unwrap()).unwrap();
    let seal_at = |log_n: u8| {
        let mut r = age::scrypt::Recipient::new(age::secrecy::SecretString::from(PASS.to_string()));
        r.set_work_factor(log_n);
        age::encrypt(&r, &plain).unwrap()
    };
    // A key a fast machine sealed by timing, above what a slow machine measures for itself, still opens.
    let (back, _) = open_device_key(&seal_at(SEAL_LOG_N + 1), PASS).unwrap();
    assert_eq!(back.sign.public(), k.sign.public());
    // Past every ceiling: refused as too much work, never as a wrong passphrase, and before any work is done.
    // (The header says 2^40; age refuses on the number, before its MAC or any scrypt work.)
    let mut heavy = seal_device_key(&k, PASS).unwrap();
    let from = format!(" {SEAL_LOG_N}\n");
    let at = heavy.windows(from.len()).position(|w| w == from.as_bytes()).expect("the scrypt stanza's work factor");
    heavy[at + 1..at + 3].copy_from_slice(b"40");
    let err = open_device_key(&heavy, PASS).err().unwrap().to_string();
    assert!(err.contains("sealed with more work (2^40) than this machine will spend"), "{err}");
    assert!(!err.contains("passphrase"), "{err}");
}

#[test]
fn private_files_are_never_overwritten() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("kit.txt");
    create_private(&p, b"one").unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(create_private(&p, b"two").is_err());
    assert_eq!(std::fs::read(&p).unwrap(), b"one");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path().join("elsewhere"), &link).unwrap();
    assert!(create_private(&link, b"x").is_err());
    assert!(!dir.path().join("elsewhere").exists());
}

#[test]
fn addresses_are_https_except_on_this_machine() {
    assert_eq!(base_url("https://plane.example/").unwrap(), "https://plane.example");
    assert!(base_url("http://127.0.0.1:7600").is_ok());
    assert!(base_url("http://localhost").is_ok());
    assert!(base_url("http://plane.example").is_err());
    assert!(base_url("http://localhost.evil.example").is_err());
    assert!(base_url("http://[::1]:7600").is_ok());
    // Another host dressed as this machine, and the parts a pin's address can't compare.
    for bad in [
        "http://localhost:@evil.example",
        "http://127.0.0.1:1@evil.example",
        "https://user@plane.example",
        "https://plane.example?a=1",
        "https://plane.example#x",
        "https://plane.example.",
        "plane.example",
    ] {
        assert!(base_url(bad).is_err(), "{bad}");
    }
}

#[test]
fn short_passphrases_are_refused() {
    assert!(check_passphrase(Secret::new("short".into())).is_err());
    assert!(check_passphrase(Secret::new("long enough now".into())).is_ok());
}

#[test]
fn a_kit_holds_a_code_that_parses_back() {
    let k = Key::generate().unwrap();
    let text = root::kit_text("fp_abcdefghijklmnopqrstuvwxyz", "fr_x", "https://p", &k, "2026-12-05");
    let code = text.lines().find_map(|l| l.trim().strip_prefix("Recovery code:")).unwrap().trim();
    assert_eq!(root::parse_recovery_code(code).map(|k| k.public()).unwrap(), k.public());
}

/// A stand-in control plane: the card, the fleet key's chain and the one setup code, with the same paths, shapes and
/// rules as `fleetlayer-control`'s `plane_root.rs` (whose own tests cover its storage).
fn id_root(fake: &std::sync::Arc<std::sync::Mutex<Fake>>) -> String {
    root::replay(&fake.lock().unwrap().versions, None, i64::MAX / 2).unwrap().root
}

struct Fake {
    card: Value,
    versions: Vec<Version>,
    code: Option<String>,
    /// Store the next version, then answer 500 as if the reply were lost.
    fail_after_store: bool,
    bindings: Vec<Binding>,
    /// The kit proof sent with version 1.
    proof: Option<String>,
    /// A control plane waiting for its owner: its genesis key, until `/v1/plane/init` sets it up (then `card` is made).
    waiting: Option<Key>,
    /// The signer's recovery key's hash once set up by init: version 1 then needs a kit proof that checks out.
    init_recovery: Option<Vec<u8>>,
    /// Answer the next init with a 503 after setting the control plane up, as if the answer were lost.
    lose_init_answer: bool,
    /// Set the control plane up with a hand-mode card (fp_, no `recovery`) around the owner's recovery key: a host that
    /// wants the kit proof skipped (sc-10929).
    hand_card_on_init: bool,
    /// One device chain's links (`plane_chain`), taken with the chain's own checks.
    chain: Vec<fleetlayer_plane::chain::Link>,
    /// Nodes' cards under chain invites, by the invite's ID; the node proves with the seed-5 key.
    cards: std::collections::BTreeMap<String, Value>,
    /// Admins' bindings of the key log's key ([`FAKE_KEY_LOG`]).
    key_log: Vec<fleetlayer_plane::key_log::Binding>,
    /// The account service's answer about a setup code (`plane_account.rs`): its status and body.
    account: (u16, Value),
    /// The setup code hashes the account service was asked about.
    account_asked: Vec<String>,
    /// The default tenant's signed policy versions, oldest first.
    policies: Vec<fleetlayer_plane::policy::SignedPolicy>,
    /// The admin proof the request being answered carried, and how many reads of the versions it took.
    read_proof: Option<String>,
    versions_read: usize,
    /// The key log's key, and its signer and leaves when it serves the log itself (none: `/v1/key-log/*` is a 404).
    key_log_key: String,
    key_signer: Option<fleetlayer_tlog::NoteSigner>,
    key_leaves: Vec<fleetlayer_tlog::Opaque>,
}

const FAKE_KEY_LOG: &str = "fleetlayer-keys/0123456789abcdef+01234567+AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";
/// Another key log key, as after the control plane changed its key.
const OTHER_KEY_LOG: &str = "fleetlayer-keys/0123456789abcdef+89abcdef+AQICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC";

async fn serve(fake: std::sync::Arc<std::sync::Mutex<Fake>>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let fake = fake.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head, body) = loop {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..at]).to_string();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().to_string())
                            })
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(0);
                        while buf.len() < at + 4 + len {
                            let n = sock.read(&mut chunk).await.unwrap();
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        break (head, buf[at + 4..at + 4 + len].to_vec());
                    }
                };
                let first = head.lines().next().unwrap_or("").to_string();
                let bearer = head.lines().find_map(|l| {
                    l.strip_prefix("authorization: Bearer ").or_else(|| l.strip_prefix("Authorization: Bearer "))
                });
                let proof = head.lines().find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    name.eq_ignore_ascii_case(fleetlayer_plane::kit::HTTP_HEADER).then(|| value.trim().to_string())
                });
                let read_proof = head.lines().find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    name.eq_ignore_ascii_case(fleetlayer_plane::policy_read::HTTP_HEADER)
                        .then(|| value.trim().to_string())
                });
                let (status, answer) = {
                    let mut f = fake.lock().unwrap();
                    f.read_proof = read_proof;
                    if first.starts_with("POST /v1/plane/root ") && f.versions.is_empty() {
                        f.proof = proof;
                    }
                    handle(&mut f, &first, bearer, &body)
                };
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            });
        }
    });
    url
}

fn handle(f: &mut Fake, first: &str, bearer: Option<&str>, body: &[u8]) -> (u16, String) {
    let at = jiff::Timestamp::now().as_second();
    match first.split(' ').take(2).collect::<Vec<_>>()[..] {
        ["GET", "/.well-known/fleetlayer-plane"] if f.waiting.is_some() => {
            (503, json!({"state": "waiting", "message": "no keys yet"}).to_string())
        }
        ["GET", "/.well-known/fleetlayer-plane"] => (200, json!({"card": f.card}).to_string()),
        ["GET", path] if path.starts_with("/api/v1/planes/by-setup-code/") => {
            f.account_asked.push(path.rsplit('/').next().unwrap_or_default().to_string());
            (f.account.0, f.account.1.to_string())
        }
        ["POST", "/v1/plane/init"] => {
            let ask: Value = serde_json::from_slice(body).unwrap();
            if ask["setup_code"].as_str() != f.code.as_deref() {
                return (401, json!({"error": "that setup code is wrong, used or expired"}).to_string());
            }
            let public = fleetlayer_plane::public_from_b64(ask["recovery_public"].as_str().unwrap()).unwrap();
            use sha2::Digest;
            let hash = sha2::Sha256::digest(public).to_vec();
            if let Some(g) = f.waiting.take() {
                let (_, card) = card_for(&g, &public, !f.hand_card_on_init);
                f.card = card;
                f.init_recovery = Some(hash.clone());
            } else if f.init_recovery.as_deref() != Some(hash.as_slice()) {
                return (409, json!({"error": "another recovery key made the control plane"}).to_string());
            }
            if std::mem::take(&mut f.lose_init_answer) {
                return (503, json!({"error": "the control plane signer didn't answer in time"}).to_string());
            }
            let id = f.card["payload"]["id"].as_str().unwrap().to_string();
            (200, json!({"plane_id": id}).to_string())
        }
        ["GET", "/.well-known/fleetlayer-plane-root"] if f.versions.is_empty() => (404, "\"no fleet key\"".into()),
        ["GET", "/.well-known/fleetlayer-plane-root"] => {
            let s = root::replay(&f.versions, None, at).unwrap();
            let mut out = json!({"root": s.root, "version": s.version, "versions": f.versions});
            // As the control plane does: the kit proof version 1 came with, on a plane set up by init.
            if f.init_recovery.is_some()
                && let Some(p) = &f.proof
            {
                out["kit_proof"] = serde_json::to_value(fleetlayer_plane::kit::from_header(p).unwrap()).unwrap();
            }
            (200, out.to_string())
        }
        ["POST", "/v1/plane/root"] => {
            let v: Version = serde_json::from_slice(body).unwrap();
            let before = if f.versions.is_empty() {
                if bearer.is_none() || bearer != f.code.as_deref() {
                    return (403, "\"wrong setup code\"".into());
                }
                // As the control plane does: a plane set up by init takes only a root from the same kit.
                if let Some(hash) = &f.init_recovery {
                    let proof = f.proof.as_deref().map(fleetlayer_plane::kit::from_header);
                    match proof {
                        Some(Ok(p)) if fleetlayer_plane::kit::check(&p, &v, hash).is_ok() => {}
                        _ => return (403, json!("a recovery kit this device doesn't hold").to_string()),
                    }
                }
                None
            } else {
                Some(root::replay(&f.versions, None, at).unwrap())
            };
            match root::check(before.as_ref(), &v, at) {
                Ok(_) => {
                    f.code = None;
                    f.versions.push(v);
                    if std::mem::take(&mut f.fail_after_store) {
                        return (500, "\"lost\"".into());
                    }
                    (200, "{}".into())
                }
                Err(e) => (400, json!(e).to_string()),
            }
        }
        ["POST", "/v1/seal-keys"] => {
            let b: Binding = serde_json::from_slice(body).unwrap();
            let s = root::replay(&f.versions, None, at).unwrap();
            if !s.admins.contains(&b.signer) || b.check(&s.root, &b.signer).is_err() {
                return (403, "\"no\"".into());
            }
            f.bindings.push(b);
            (200, "{}".into())
        }
        ["GET", "/.well-known/fleetlayer-key-log"] => {
            (200, json!({"key": f.key_log_key, "bindings": f.key_log}).to_string())
        }
        ["POST", "/v1/key-log/bindings"] => {
            let b: fleetlayer_plane::key_log::Binding = serde_json::from_slice(body).unwrap();
            let s = root::replay(&f.versions, None, at).unwrap();
            if b.key != f.key_log_key || b.check(&s).is_err() {
                return (403, "\"no\"".into());
            }
            f.key_log.push(b);
            (200, "{}".into())
        }
        ["GET", path] if path.starts_with("/v1/key-log/") => key_log_route(f, path),
        [method, path] if path.starts_with("/v1/chains") => chain_route(f, method, path, bearer, body, at),
        [method, path] if path.starts_with("/v1/policy") => policy_route(f, method, path, body, at),
        _ => (404, "\"no\"".into()),
    }
}

/// The key log's checkpoint (signed over every leaf, no witnesses) and leaves, as `fleetlayer-control` serves them,
/// when the fake has a log of its own.
fn key_log_route(f: &mut Fake, path: &str) -> (u16, String) {
    let Some(signer) = &f.key_signer else { return (404, "\"no\"".into()) };
    if path.starts_with("/v1/key-log/checkpoint") {
        let mut tree = fleetlayer_tlog::Frontier::new();
        for l in &f.key_leaves {
            tree.push(l.leaf_hash().unwrap());
        }
        let cp = fleetlayer_tlog::Checkpoint {
            origin: signer.verifier().name.clone(),
            size: f.key_leaves.len() as u64,
            root: tree.root(),
            extensions: vec![],
        };
        let note = cp.sign(signer).unwrap().to_string();
        return (200, json!({"checkpoint": note, "logKey": f.key_log_key, "bindings": f.key_log}).to_string());
    }
    let q = |k: &str| {
        path.split(['?', '&']).find_map(|p| p.strip_prefix(&format!("{k}="))?.parse::<usize>().ok()).unwrap_or(0)
    };
    let leaves: Vec<Value> =
        f.key_leaves[q("from")..q("to")].iter().map(|l| json!({"tag": l.tag, "hash": l.hash})).collect();
    (200, json!({"leaves": leaves}).to_string())
}

/// The device-chain routes, as `fleetlayer-control`'s `chains.rs` answers them, for one chain.
fn chain_route(f: &mut Fake, method: &str, path: &str, bearer: Option<&str>, body: &[u8], at: i64) -> (u16, String) {
    use fleetlayer_plane::chain;
    const CHALLENGE: &str = "Y2hhbGxlbmdlLWNoYWxsZW5nZS1jaGFsbGVuZ2UtMzI";
    let roots = chain::root_states(&f.versions, None, at).unwrap();
    let state = |links: &[chain::Link]| (!links.is_empty()).then(|| chain::replay(links, &roots, None, at).unwrap());
    match (method, path) {
        ("POST", "/v1/chains") => {
            let v: Value = serde_json::from_slice(body).unwrap();
            let l: chain::Link = serde_json::from_value(v["link"].clone()).unwrap();
            match chain::check(state(&f.chain).as_ref(), &l, &roots, at) {
                Ok(s) => {
                    f.chain.push(l);
                    (200, json!({"chain": s.chain, "seq": s.seq}).to_string())
                }
                Err(e) => (403, json!(e.message).to_string()),
            }
        }
        ("POST", "/v1/chains/challenge") => (200, json!({"challenge": CHALLENGE}).to_string()),
        ("POST", "/v1/chains/verify") => {
            let v: Value = serde_json::from_slice(body).unwrap();
            let Some(s) = state(&f.chain) else { return (403, "\"no chain\"".into()) };
            let sig = {
                use base64::Engine;
                base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(v["sig"].as_str().unwrap()).unwrap()
            };
            let (kid, label) = (v["kid"].as_str().unwrap(), v["label"].as_str().unwrap());
            if v["challenge"] != CHALLENGE || chain::check_login(&s, kid, CHALLENGE, label, &sig).is_err() {
                return (403, "\"doesn't verify\"".into());
            }
            let chain::Owner::Person { id } = &s.owner else { return (403, "\"no\"".into()) };
            (200, json!({"token": "chain-token", "person": id}).to_string())
        }
        ("GET", p) if p.starts_with("/v1/chains/cards/") => match f.cards.get(&p["/v1/chains/cards/".len()..]) {
            Some(c) => (200, c.to_string()),
            None => (404, "\"no card\"".into()),
        },
        ("POST", "/v1/chains/pending") => {
            // The node's part, here: prove the link with its key (the node checks it first: its own tests).
            let v: Value = serde_json::from_slice(body).unwrap();
            if !f.cards.contains_key(v["invite"].as_str().unwrap_or_default()) {
                return (404, "\"no card under that invite\"".into());
            }
            let mut l: chain::Link = serde_json::from_value(v["link"].clone()).unwrap();
            let proof = Key::from_seed(&[5; 32]).sign_raw(&l.link.bytes());
            l.proof = Some({
                use base64::Engine;
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(proof)
            });
            match chain::check(state(&f.chain).as_ref(), &l, &roots, at) {
                Ok(s) => {
                    f.chain.push(l);
                    f.cards.clear();
                    (200, json!({"chain": s.chain, "seq": s.seq}).to_string())
                }
                Err(e) => (403, json!(e.message).to_string()),
            }
        }
        ("GET", _) if bearer != Some("chain-token") => (401, "\"a token\"".into()),
        ("GET", _) => (200, json!({"links": f.chain}).to_string()),
        _ => (404, "\"no\"".into()),
    }
}

/// The signed policy routes, as `fleetlayer-control`'s `signed_policy.rs` answers them, for the default tenant, one
/// version to a page so that paging is used.
fn policy_route(f: &mut Fake, method: &str, path: &str, body: &[u8], at: i64) -> (u16, String) {
    let s = root::replay(&f.versions, None, at).unwrap();
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let arg = |name: &str| {
        query.split('&').find_map(|kv| kv.strip_prefix(&format!("{name}=")).map(str::to_string)).unwrap_or_default()
    };
    match (method, path) {
        ("GET", "/v1/policy/head") => match f.policies.last() {
            None => (200, json!({"tenant": "default", "version": 0}).to_string()),
            Some(p) => {
                (200, json!({"tenant": "default", "version": p.version, "hash": p.hash(), "at": p.at}).to_string())
            }
        },
        ("GET", "/v1/policy/versions") => {
            let proof = f.read_proof.as_deref().map(fleetlayer_plane::policy_read::ReadProof::from_header);
            match proof {
                Some(Ok(p)) if p.check(&arg("tenant"), &s, at).is_ok() => {}
                _ => return (403, "\"an admin's proof\"".into()),
            }
            f.versions_read += 1;
            let after: u64 = arg("after").parse().unwrap();
            let left: Vec<_> = f.policies.iter().filter(|p| p.version > after).cloned().collect();
            let more = left.len() > 1;
            (200, json!({"tenant": "default", "versions": &left[..left.len().min(1)], "more": more}).to_string())
        }
        ("POST", "/v1/policy") => {
            let p: fleetlayer_plane::policy::SignedPolicy = serde_json::from_slice(body).unwrap();
            let head = f.policies.last();
            let follows = p.version == head.map_or(1, |h| h.version + 1) && p.prev == head.map(|h| h.hash());
            match p.check("default", &s, at) {
                Ok(()) if follows => {
                    f.policies.push(p);
                    (200, "{}".into())
                }
                Ok(()) => (409, "\"not on top of the newest version\"".into()),
                Err(e) => (403, json!(e).to_string()),
            }
        }
        _ => (404, "\"no\"".into()),
    }
}

fn fake_plane() -> (String, std::sync::Arc<std::sync::Mutex<Fake>>) {
    let (id, card) = fake_card(1, 2);
    let fake = Fake {
        card,
        versions: vec![],
        code: Some("frs_good".into()),
        fail_after_store: false,
        bindings: vec![],
        proof: None,
        waiting: None,
        init_recovery: None,
        lose_init_answer: false,
        hand_card_on_init: false,
        chain: vec![],
        cards: Default::default(),
        key_log: vec![],
        account: (404, json!({})),
        account_asked: vec![],
        policies: vec![],
        read_proof: None,
        versions_read: 0,
        key_log_key: FAKE_KEY_LOG.into(),
        key_signer: None,
        key_leaves: vec![],
    };
    (id, std::sync::Arc::new(std::sync::Mutex::new(fake)))
}

/// A control plane's signed card, from its genesis and recovery keys' seeds.
fn fake_card(genesis: u8, recovery: u8) -> (String, Value) {
    card_for(&Key::from_seed(&[genesis; 32]), &Key::from_seed(&[recovery; 32]).public(), false)
}

/// A control plane's signed card, from its genesis key and its recovery key's public half; `kit` as a signer that
/// awaited its owner makes it.
fn card_for(g: &Key, recovery: &[u8; 32], kit: bool) -> (String, Value) {
    let id = if kit { fleetlayer_plane::plane_id_kit } else { fleetlayer_plane::plane_id }(&g.public(), recovery);
    let now = jiff::Timestamp::now().as_second();
    let card = fleetlayer_plane::Card {
        v: 1,
        id: id.clone(),
        genesis: fleetlayer_plane::public_b64(&g.public()),
        recovery_hash: fleetlayer_plane::recovery_hash_b64(recovery),
        recovery: kit.then(|| fleetlayer_plane::RECOVERY_KIT.to_string()),
        history: vec![],
        keys: vec![fleetlayer_plane::KeyState {
            kid: g.kid(),
            ed25519: fleetlayer_plane::public_b64(&g.public()),
            since: 0,
            until: None,
        }],
        issued: now,
        expires: now + 3600,
    };
    let signed = g.sign(fleetlayer_plane::DOMAIN_CARD, &serde_json::to_value(card).unwrap());
    (id, serde_json::to_value(signed).unwrap())
}

const PASS: &str = "a passphrase long enough";

/// An account service nobody answers at, for runs that never ask one (`--plane` given).
const NO_ACCOUNT: &str = "http://127.0.0.1:9";

/// sc-10763: a control plane that waits for its owner is set up from the CLI as the phone does, around the kit the
/// fleet key is then made with; a lost answer is asked again with the same key; and a control plane someone else set up
/// refuses a fleet key from another kit. sc-10929: a control plane that answers the owner's kit-based init with a
/// hand-mode card (fp_, no `recovery`) around the owner's own recovery key is refused, so other devices can't be led to
/// skip the kit proof; nothing is pinned.
#[tokio::test]
async fn init_refuses_a_plane_that_sets_itself_up_by_hand_around_the_kit() {
    let (_, fake) = fake_plane();
    {
        let mut f = fake.lock().unwrap();
        f.waiting = Some(Key::from_seed(&[1; 32]));
        f.hand_card_on_init = true;
    }
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
    let inputs = Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some("frs_good".into()),
        repin: None,
        key_log_id: None,
        account_wait: Some(std::time::Duration::ZERO),
        state: None,
    };
    let init = RootCommand::Init {
        url: url.clone(),
        plane: None,
        kit_out: kit.clone(),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    let e = run_in(&cfg, init, false, inputs).await.unwrap_err().to_string();
    assert!(e.contains("didn't set itself up from your recovery kit"), "{e}");
    assert!(fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().starts_with("fp_"));
    assert!(fake.lock().unwrap().versions.is_empty() && !kit.exists() && read_pins(&cfg).unwrap().is_empty());
}

#[tokio::test]
async fn init_sets_up_a_waiting_plane_with_one_kit() {
    let (_, fake) = fake_plane();
    fake.lock().unwrap().waiting = Some(Key::from_seed(&[1; 32]));
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
    let inputs = |code: &str| Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some(code.into()),
        repin: None,
        key_log_id: None,
        account_wait: None,
        state: None,
    };
    let init = || RootCommand::Init {
        url: url.clone(),
        plane: None,
        kit_out: kit.clone(),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };

    let wrong = run_in(&cfg, init(), false, inputs("frs_bad")).await.unwrap_err().to_string();
    assert!(wrong.contains("wrong, used or expired"), "{wrong}");
    assert!(fake.lock().unwrap().waiting.is_some(), "not set up");
    // Set up, but the answer is lost: asking again is safe, and sends the same key.
    fake.lock().unwrap().lose_init_answer = true;
    let lost = run_in(&cfg, init(), false, inputs("frs_good")).await.unwrap_err().to_string();
    assert!(lost.contains("run the same command again"), "{lost}");
    let base = base_url(&url).unwrap();
    let seed = crate::plane_init::kept_seed(&cfg, &base).unwrap().expect("the seed is kept until the fleet key");
    let id = fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
    // The plane ID it asks to confirm is the set-up plane's: `plane: Some(id)` stands in for the person's "yes".
    let init = || RootCommand::Init {
        url: url.clone(),
        plane: Some(id.clone()),
        kit_out: kit.clone(),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    run_in(&cfg, init(), false, inputs("frs_good")).await.unwrap();
    assert_eq!(read_pins(&cfg).unwrap()[&id].version, 1);
    assert!(crate::plane_init::kept_seed(&cfg, &base).unwrap().is_none(), "the kit file holds it now");
    // One kit: the root's recovery key is the kept seed, and the signer's was derived from it.
    let text = std::fs::read_to_string(&kit).unwrap();
    let code = text.lines().find_map(|l| l.trim().strip_prefix("Recovery code:")).unwrap().trim();
    assert_eq!(root::parse_recovery_code(code).unwrap().seed(), seed);
    let card = fake.lock().unwrap().card.clone();
    let signer = root::signer_recovery_key(&seed);
    assert_eq!(card["payload"]["recovery_hash"], json!(fleetlayer_plane::recovery_hash_b64(&signer.public())));

    // sc-10810: another device pins the root only with the kit proof the card asks for.
    let root_id = id_root(&fake);
    let show = async |name: &str| {
        let show = RootCommand::Show { url: url.clone(), root: Some(root_id.clone()), repin: false };
        run_in(
            &dir.path().join(name),
            show,
            false,
            Inputs {
                passphrase: None,
                setup_code: None,
                repin: None,
                key_log_id: None,
                account_wait: None,
                state: None,
            },
        )
        .await
    };
    show("cfg3").await.unwrap();
    let kept = fake.lock().unwrap().proof.take();
    let none = show("cfg4").await.unwrap_err().to_string();
    assert!(none.contains("serves no kit proof"), "{none}");
    // A proof from another kit, for this version 1: it doesn't check against the card.
    let other_kit = Key::from_seed(&[9; 32]);
    let v1 = fake.lock().unwrap().versions[0].clone();
    fake.lock().unwrap().proof = Some(fleetlayer_plane::kit::to_header(&fleetlayer_plane::kit::prove(&v1, &other_kit)));
    let bad = show("cfg5").await.unwrap_err().to_string();
    assert!(bad.contains("kit proof doesn't check out"), "{bad}");
    assert!(read_pins(&dir.path().join("cfg4")).unwrap().is_empty(), "nothing pinned");
    fake.lock().unwrap().proof = kept;

    // A plane another device set up (its kit isn't here): this device's fresh kit is refused, nothing is kept.
    let (_, other) = fake_plane();
    {
        let mut f = other.lock().unwrap();
        let theirs = root::signer_recovery_key(&[9; 32]).public();
        let (_, card) = card_for(&Key::from_seed(&[1; 32]), &theirs, true);
        use sha2::Digest;
        f.init_recovery = Some(sha2::Sha256::digest(theirs).to_vec());
        f.card = card;
    }
    let url2 = serve(other.clone()).await;
    let other_id = other.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
    let (cfg2, kit2) = (dir.path().join("cfg2"), dir.path().join("kit2.txt"));
    let init2 = RootCommand::Init {
        url: url2.clone(),
        plane: Some(other_id),
        kit_out: kit2.clone(),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    assert!(run_in(&cfg2, init2, false, inputs("frs_good")).await.is_err());
    assert!(other.lock().unwrap().versions.is_empty() && !kit2.exists());
}

/// sc-10896: a control plane this device sets up is confirmed by the account that gave the setup code, by the code's
/// hash, before anything is made or pinned: another control plane's ID, a code it never gave and no answer in time each
/// stop the run, and a rerun (the control plane set up, its seed kept) is checked the same way; `--self-hosted` checks
/// nothing.
#[tokio::test]
async fn the_account_confirms_a_plane_just_set_up_before_its_root() {
    let (_, fake) = fake_plane();
    fake.lock().unwrap().waiting = Some(Key::from_seed(&[1; 32]));
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
    let inputs = || Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some("frs_good".into()),
        repin: None,
        key_log_id: None,
        account_wait: Some(std::time::Duration::ZERO),
        state: None,
    };
    // The fake plane answers as the account service too
    let init = || RootCommand::Init {
        url: url.clone(),
        plane: None,
        kit_out: kit.clone(),
        repin: false,
        account_url: url.clone(),
        self_hosted: false,
    };
    let nothing_made = |cfg: &Path| {
        assert!(fake.lock().unwrap().versions.is_empty() && !kit.exists());
        assert!(read_pins(cfg).unwrap().is_empty());
    };

    // Another plane's ID: stopped loudly, after the set-up (kept) and before the root
    fake.lock().unwrap().account = (200, json!({"plane_id": "fp_bbbbbbbbbbbbbbbbbbbbbbbbbb"}));
    let err = run_in(&cfg, init(), false, inputs()).await.unwrap_err().to_string();
    assert!(err.contains("STOPPED") && err.contains("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb"), "{err}");
    nothing_made(&cfg);
    let base = base_url(&url).unwrap();
    assert!(crate::plane_init::kept_seed(&cfg, &base).unwrap().is_some(), "the set-up is kept for a rerun");
    use sha2::Digest;
    let hash: String = sha2::Sha256::digest(b"frs_good").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(fake.lock().unwrap().account_asked, vec![hash], "asked by the code's hash, never the code");

    // A code the account never gave, and no answer in time: stopped, nothing made
    fake.lock().unwrap().account = (404, json!({}));
    let err = run_in(&cfg, init(), false, inputs()).await.unwrap_err().to_string();
    assert!(err.contains("didn't give this setup code"), "{err}");
    fake.lock().unwrap().account = (200, json!({"plane_id": null}));
    let err = run_in(&cfg, init(), false, inputs()).await.unwrap_err().to_string();
    assert!(err.contains("hasn't confirmed") && err.contains("--plane"), "{err}");
    nothing_made(&cfg);

    // The account confirms it: the rerun makes the root with the kit the plane was set up with
    let id = fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
    fake.lock().unwrap().account = (200, json!({"plane_id": id}));
    run_in(&cfg, init(), false, inputs()).await.unwrap();
    assert_eq!(read_pins(&cfg).unwrap()[&id].version, 1);

    // A self-hosted waiting plane with no account: set up and rooted without asking one
    let (_, own) = fake_plane();
    own.lock().unwrap().waiting = Some(Key::from_seed(&[3; 32]));
    let own_url = serve(own.clone()).await;
    let (cfg2, kit2) = (dir.path().join("cfg2"), dir.path().join("kit2.txt"));
    let init2 = RootCommand::Init {
        url: own_url.clone(),
        plane: None,
        kit_out: kit2,
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: true,
    };
    run_in(&cfg2, init2, false, inputs()).await.unwrap();
    assert!(own.lock().unwrap().account_asked.is_empty() && own.lock().unwrap().versions.len() == 1);
}

#[tokio::test]
async fn init_then_recover_against_a_plane() {
    let (id, fake) = fake_plane();
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, kit, kit2) = (dir.path().join("cfg"), dir.path().join("kit.txt"), dir.path().join("kit2.txt"));
    let inputs = |code: &str| Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some(code.into()),
        repin: None,
        key_log_id: None,
        account_wait: None,
        state: None,
    };

    // A wrong setup code: refused, and nothing is left behind.
    let init = || RootCommand::Init {
        url: url.clone(),
        plane: Some(id.clone()),
        kit_out: kit.clone(),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    assert!(run_in(&cfg, init(), false, inputs("frs_bad")).await.is_err());
    assert!(!kit.exists() && !device_path(&cfg, &id).exists());
    // Another plane's ID: refused before anything is made.
    let wrong = RootCommand::Init {
        url: url.clone(),
        plane: Some("fp_bbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
        kit_out: kit.clone(),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    assert!(run_in(&cfg, wrong, false, inputs("frs_good")).await.unwrap_err().to_string().contains("not fp_b"));

    run_in(&cfg, init(), false, inputs("frs_good")).await.unwrap();
    let pin = read_pins(&cfg).unwrap()[&id].clone();
    assert_eq!(pin.version, 1);
    // Version 1 went with a kit proof that ties it to the plane signer's recovery key from the same kit.
    let text = std::fs::read_to_string(&kit).unwrap();
    let code = text.lines().find_map(|l| l.trim().strip_prefix("Recovery code:")).unwrap().trim();
    let recovery = root::parse_recovery_code(code).unwrap();
    let signer = root::signer_recovery_key(&recovery.seed());
    let proof = fleetlayer_plane::kit::from_header(&fake.lock().unwrap().proof.clone().unwrap()).unwrap();
    let v1 = fake.lock().unwrap().versions[0].clone();
    use sha2::Digest;
    fleetlayer_plane::kit::check(&proof, &v1, &sha2::Sha256::digest(signer.public())).unwrap();
    let sealed = std::fs::read(device_path(&cfg, &id)).unwrap();
    assert_eq!(sealed_log_n(&sealed), SEAL_LOG_N);
    let (device, _) = open_device_key(&sealed, PASS).unwrap();
    assert_eq!(pin.device.as_deref(), Some(device.sign.kid().as_str()));
    // Its sealing key was published, bound to its admin key.
    let bound = fake.lock().unwrap().bindings.clone();
    assert_eq!(bound.len(), 1);
    let admin = Admin::new(Alg::EdDSA, &device.sign.public()).unwrap();
    assert_eq!(bound[0].check(&id_root(&fake), &admin).unwrap().recipient(), device.seal.to_public().to_string());
    // And it vouched for the plane's key log key, as its admin; `key-log` does it again.
    let vouched = fake.lock().unwrap().key_log.clone();
    assert_eq!(vouched.len(), 1);
    assert_eq!(vouched[0].signer, admin);
    assert_eq!(vouched[0].key, FAKE_KEY_LOG);
    // The key an earlier binding named: `key-log` vouches again without asking.
    let key_log = |yes: bool| RootCommand::KeyLog { url: Some(url.clone()), yes, action: None };
    run_in(&cfg, key_log(false), false, inputs("")).await.unwrap();
    assert_eq!(fake.lock().unwrap().key_log.len(), 2);
    // `seal-key` publishes it again with the passphrase.
    run_in(&cfg, RootCommand::SealKey { url: url.clone() }, false, inputs("")).await.unwrap();
    assert_eq!(fake.lock().unwrap().bindings.len(), 2);
    // A key file from before sealing keys (the seed alone) gets one, kept in the file, and publishes it.
    let old = age::encrypt(
        &age::scrypt::Recipient::new(age::secrecy::SecretString::from(PASS.to_string())),
        &device.sign.seed(),
    )
    .unwrap();
    std::fs::write(device_path(&cfg, &id), old).unwrap();
    run_in(&cfg, RootCommand::SealKey { url: url.clone() }, false, inputs("")).await.unwrap();
    let resealed = std::fs::read(device_path(&cfg, &id)).unwrap();
    assert_eq!(sealed_log_n(&resealed), SEAL_LOG_N);
    let (again, upgraded) = open_device_key(&resealed, PASS).unwrap();
    assert!(!upgraded);
    assert_eq!(again.sign.public(), device.sign.public());
    let last = fake.lock().unwrap().bindings.last().unwrap().clone();
    assert_eq!(last.recipient, again.seal.to_public().to_string());
    // A second init finds the root already made.
    assert!(run_in(&cfg, init(), false, inputs("frs_good")).await.is_err());

    // Recover with the kit: a new device key, a new kit, version 2, the same root.
    let recover = |from: &Path, to: &Path| RootCommand::Recover {
        url: url.clone(),
        kit: Some(from.to_path_buf()),
        kit_out: to.to_path_buf(),
    };
    let (sealed_before, vouched_before) = {
        let f = fake.lock().unwrap();
        (f.bindings.len(), f.key_log.len())
    };
    run_in(&cfg, recover(&kit, &kit2), false, inputs("")).await.unwrap();
    // It publishes its new sealing key, but leaves vouching for the key log's key to the person (`key-log`): the fleet
    // existed before, so the control plane could have hidden the bindings that would show its key changed.
    assert_eq!(fake.lock().unwrap().bindings.len(), sealed_before + 1);
    assert_eq!(fake.lock().unwrap().key_log.len(), vouched_before);
    // A key no binding names: `key-log` asks for its ID, refuses another answer, and vouches when it's typed (or with
    // `--yes`, which a script passes).
    fake.lock().unwrap().key_log_key = OTHER_KEY_LOG.into();
    let typed = |id: &str| Inputs { key_log_id: Some(id.into()), ..inputs("") };
    let refused = run_in(&cfg, key_log(false), false, typed("01234567")).await.unwrap_err();
    assert!(refused.to_string().contains("nothing was vouched for"), "{refused:#}");
    assert_eq!(fake.lock().unwrap().key_log.len(), vouched_before);
    run_in(&cfg, key_log(false), false, typed("89abcdef")).await.unwrap();
    let newest = fake.lock().unwrap().key_log.last().unwrap().clone();
    assert_eq!((newest.key.as_str(), fake.lock().unwrap().key_log.len()), (OTHER_KEY_LOG, vouched_before + 1));
    run_in(&cfg, key_log(true), false, inputs("")).await.unwrap();
    assert_eq!(fake.lock().unwrap().key_log.len(), vouched_before + 2);
    assert_eq!(key_log_id(OTHER_KEY_LOG), "89abcdef");
    let pin2 = read_pins(&cfg).unwrap()[&id].clone();
    assert_eq!((pin2.root.as_str(), pin2.version), (pin.root.as_str(), 2));
    assert_ne!(pin2.device, pin.device);
    assert!(device_path(&cfg, &id).with_extension("age.before-v2").exists());
    assert_eq!(sealed_log_n(&std::fs::read(device_path(&cfg, &id)).unwrap()), SEAL_LOG_N);
    // The used kit is spent.
    let kit3 = dir.path().join("kit3.txt");
    let err = run_in(&cfg, recover(&kit, &kit3), false, inputs("")).await.unwrap_err().to_string();
    assert!(err.contains("isn't this control plane's current one"), "{err}");
    assert!(!kit3.exists());

    // `show` checks the chain against the pin, and catches a rollback.
    let show =
        |root: Option<&str>| RootCommand::Show { url: url.clone(), root: root.map(str::to_string), repin: false };
    run_in(&cfg, show(None), true, Inputs::default()).await.unwrap();
    run_in(&cfg, show(Some(&pin.root)), true, Inputs::default()).await.unwrap();
    let err = run_in(&cfg, show(Some("fr_other")), true, Inputs::default()).await.unwrap_err().to_string();
    assert!(err.contains("not the fr_other"), "{err}");
    let popped = fake.lock().unwrap().versions.pop().unwrap();
    let err = run_in(&cfg, show(None), true, Inputs::default()).await.unwrap_err().to_string();
    assert!(err.contains("rolled-back"), "{err}");
    fake.lock().unwrap().versions.push(popped);

    // The plane stores a version and its answer is lost: the files stay, and the next look finds it was taken.
    fake.lock().unwrap().fail_after_store = true;
    let kit4 = dir.path().join("kit4.txt");
    run_in(&cfg, recover(&kit2, &kit4), false, inputs("")).await.unwrap();
    assert!(kit4.exists());
    assert_eq!(read_pins(&cfg).unwrap()[&id].version, 3);
}

#[test]
fn addresses_compare_without_case_default_port_or_slash() {
    assert_eq!(address_key("https://Fleet.Example:443/"), address_key("https://fleet.example"));
    assert_ne!(address_key("https://fleet.example:8443"), address_key("https://fleet.example"));
    assert_ne!(address_key("https://fleet.example/a"), address_key("https://fleet.example/b"));
}

/// A taken-over control plane puts another control plane at the pinned address, with a root of its own: every command
/// refuses it, until the person re-pins by typing the new control plane's ID and giving its fleet key's.
#[tokio::test]
async fn a_root_admin_starts_shows_and_revokes_on_its_own_chain() {
    use crate::plane_chain::{ChainCommand, run_in as chain};
    let (id, fake) = fake_plane();
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
    let inputs = Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some("frs_good".into()),
        repin: None,
        key_log_id: None,
        account_wait: None,
        state: None,
    };
    let init = RootCommand::Init {
        url: url.clone(),
        plane: Some(id.clone()),
        kit_out: kit,
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    run_in(&cfg, init, false, inputs).await.unwrap();

    let show = || ChainCommand::Show { url: url.clone(), person: None, plane: false };
    // No chain yet.
    assert!(chain(&cfg, show(), false, Some(PASS)).await.unwrap_err().to_string().contains("no chain"));
    let start = ChainCommand::Start {
        url: url.clone(),
        person: None,
        handle: Some("lee".into()),
        name: None,
        label: "laptop".into(),
    };
    chain(&cfg, start, false, Some(PASS)).await.unwrap();
    chain(&cfg, show(), false, Some(PASS)).await.unwrap();
    let link = fake.lock().unwrap().chain[0].clone();
    let mine = read_pins(&cfg).unwrap()[&id].device.clone().unwrap();
    // Revoking a device that isn't there is refused here; revoking this device ends its sign-ins.
    let revoke = |kid: &str, own: bool| ChainCommand::Revoke { url: url.clone(), kid: kid.into(), own };
    assert!(chain(&cfg, revoke("nobody0000000000", false), false, Some(PASS)).await.is_err());
    // This device's own key only with --self.
    assert!(chain(&cfg, revoke(&mine, false), false, Some(PASS)).await.unwrap_err().to_string().contains("--self"));
    assert_eq!(fake.lock().unwrap().chain.len(), 1);
    chain(&cfg, revoke(&mine, true), false, Some(PASS)).await.unwrap();
    assert_eq!(fake.lock().unwrap().chain.len(), 2);
    assert!(chain(&cfg, show(), false, Some(PASS)).await.is_err());
    // A plane that drops the revoke is caught by the pin.
    fake.lock().unwrap().chain = vec![link];
    let err = chain(&cfg, show(), false, Some(PASS)).await.unwrap_err().to_string();
    assert!(err.contains("changed a chain") || err.contains("verify"), "{err}");
}

#[tokio::test]
async fn a_root_admin_invites_a_node_and_adds_it_to_its_own_chain() {
    use crate::plane_chain::{ChainCommand, run_in as chain};
    use fleetlayer_plane::chain_invite as ci;
    let (id, fake) = fake_plane();
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
    let inputs = Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some("frs_good".into()),
        repin: None,
        key_log_id: None,
        account_wait: None,
        state: None,
    };
    run_in(
        &cfg,
        RootCommand::Init {
            url: url.clone(),
            plane: Some(id.clone()),
            kit_out: kit,
            repin: false,
            account_url: NO_ACCOUNT.into(),
            self_hosted: false,
        },
        false,
        inputs,
    )
    .await
    .unwrap();
    let start = ChainCommand::Start {
        url: url.clone(),
        person: None,
        handle: Some("lee".into()),
        name: None,
        label: "laptop".into(),
    };
    chain(&cfg, start, false, Some(PASS)).await.unwrap();
    let token = dir.path().join("join");
    std::fs::write(&token, "not-a-join-token\n").unwrap();
    let invite = || ChainCommand::InviteNode { url: url.clone(), token_file: Some(token.clone()) };
    assert!(chain(&cfg, invite(), false, None).await.is_err());
    std::fs::write(&token, "flj_secret\n").unwrap();
    chain(&cfg, invite(), true, None).await.unwrap();
    let pins: Value = serde_json::from_str(&std::fs::read_to_string(cfg.join("device-chains.json")).unwrap()).unwrap();
    let (invite_id, held) =
        pins[&id]["invites"].as_object().unwrap().iter().next().map(|(k, v)| (k.clone(), v.clone())).unwrap();
    let key: [u8; 32] = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(held["key"].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap()
    };
    assert_eq!(ci::invite_id(&key), invite_id);

    // The node's card, tagged by the node: a plane that swaps keys in can't tag it.
    #[allow(deprecated, reason = "a node still has a classic age key beside its post-quantum one")]
    let card = fleetlayer_plane::chain::Node {
        name: "home".into(),
        sign: Admin::new(Alg::EdDSA, &Key::from_seed(&[5; 32]).public()).unwrap(),
        x25519: age::x25519::Identity::generate().to_public().to_string(),
        pq: age::pq::Identity::generate().to_public().to_string(),
        rented: false,
    };
    let add = || ChainCommand::AddNode { url: url.clone(), invite: Some(invite_id.clone()), yes: true };
    let mut swapped = card.clone();
    swapped.pq = age::pq::Identity::generate().to_public().to_string();
    fake.lock().unwrap().cards.insert(invite_id.clone(), json!({"card": swapped, "tag": ci::card_tag(&key, &card)}));
    let err = chain(&cfg, add(), false, Some(PASS)).await.unwrap_err().to_string();
    assert!(err.contains("wasn't tagged by the node you invited"), "{err}");
    assert_eq!(fake.lock().unwrap().chain.len(), 1);
    fake.lock().unwrap().cards.insert(invite_id.clone(), json!({"card": card, "tag": ci::card_tag(&key, &card)}));
    chain(&cfg, add(), false, Some(PASS)).await.unwrap();
    let f = fake.lock().unwrap();
    assert_eq!(f.chain.len(), 2);
    assert!(matches!(&f.chain[1].link.op, fleetlayer_plane::chain::Op::Node { node } if *node == card));
    drop(f);
    // The invite is used.
    let pins: Value = serde_json::from_str(&std::fs::read_to_string(cfg.join("device-chains.json")).unwrap()).unwrap();
    assert!(pins[&id].get("invites").is_none(), "{pins}");
}

#[tokio::test]
async fn another_plane_at_a_pinned_address_is_refused_until_re_pinned() {
    let (id, fake) = fake_plane();
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, kit) = (dir.path().join("cfg"), dir.path().join("kit.txt"));
    let inputs = |code: &str, repin: Option<&str>| Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some(code.into()),
        repin: repin.map(str::to_string),
        key_log_id: None,
        account_wait: None,
        state: None,
    };
    let init = RootCommand::Init {
        url: url.clone(),
        plane: Some(id.clone()),
        kit_out: kit.clone(),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    run_in(&cfg, init, false, inputs("frs_good", None)).await.unwrap();
    let first = read_pins(&cfg).unwrap()[&id].clone();

    // The same plane shown at another address (a copy of its public card and chain) is checked against its pin,
    // and doesn't take the pinned address off it.
    let copy = serve(fake.clone()).await;
    let show_at = |at: &str, root: Option<&str>, repin: bool| RootCommand::Show {
        url: at.to_string(),
        root: root.map(str::to_string),
        repin,
    };
    run_in(&cfg, show_at(&copy, None, false), true, Inputs::default()).await.unwrap();
    assert_eq!(read_pins(&cfg).unwrap()[&id].url, url);

    // A plane this device has pinned, served as having no root (and taking any setup code): `init` won't make
    // another root for it, even from a device with no key of its own for it.
    let hidden = std::mem::take(&mut fake.lock().unwrap().versions);
    fake.lock().unwrap().code = Some("frs_again".into());
    std::fs::remove_file(device_path(&cfg, &id)).unwrap();
    let kit_again = dir.path().join("kit-again.txt");
    let again = RootCommand::Init {
        url: url.clone(),
        plane: Some(id.clone()),
        kit_out: kit_again.clone(),
        repin: true,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    let err = run_in(&cfg, again, false, inputs("frs_again", Some(&id))).await.unwrap_err().to_string();
    assert!(err.contains("don't make another"), "{err}");
    assert!(!kit_again.exists());
    assert_eq!(read_pins(&cfg).unwrap()[&id], first);
    fake.lock().unwrap().versions = hidden;

    // The attacker's plane at the pinned address: another card, and a root its own key made.
    let (evil, card) = fake_card(3, 4);
    let attacker = Key::from_seed(&[5; 32]);
    let admin = Admin::new(Alg::EdDSA, &attacker.public()).unwrap();
    let evil_v1 = root::first(&evil, &admin, &Key::from_seed(&[6; 32]).public(), jiff::Timestamp::now().as_second())
        .sign(&attacker);
    let evil_root = root::root_id(&evil_v1.draft.bytes());
    let original = fake.lock().unwrap().versions.clone();
    {
        let mut f = fake.lock().unwrap();
        f.card = card;
        f.versions = vec![evil_v1.clone()];
    }
    // The same address written another way is still the pinned one.
    let alias = format!("{url}/");
    let refused = |e: anyhow::Error| {
        let e = e.to_string();
        assert!(e.contains(&format!("a control plane other than the {id}")) && !e.contains(&evil), "{e}");
    };
    refused(run_in(&cfg, show_at(&alias, None, false), true, Inputs::default()).await.unwrap_err());
    refused(run_in(&cfg, RootCommand::SealKey { url: url.clone() }, false, inputs("", None)).await.unwrap_err());
    let kit2 = dir.path().join("kit2.txt");
    let recover = RootCommand::Recover { url: url.clone(), kit: Some(kit.clone()), kit_out: kit2.clone() };
    refused(run_in(&cfg, recover, false, inputs("", None)).await.unwrap_err());
    assert!(!kit2.exists());
    let untouched = read_pins(&cfg).unwrap();

    // A re-pin needs the root's ID, the plane's ID typed, and both right; otherwise nothing changes.
    let err = run_in(&cfg, show_at(&url, None, true), true, inputs("", Some(&evil))).await.unwrap_err().to_string();
    assert!(err.contains("needs --root"), "{err}");
    let err =
        run_in(&cfg, show_at(&url, Some(&evil_root), true), true, inputs("", Some(&id))).await.unwrap_err().to_string();
    assert!(err.contains("nothing was re-pinned"), "{err}");
    let err = run_in(&cfg, show_at(&url, Some("fr_other"), true), true, inputs("", Some(&evil)))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not the fr_other"), "{err}");
    assert_eq!(read_pins(&cfg).unwrap(), untouched);

    run_in(&cfg, show_at(&alias, Some(&evil_root), true), true, inputs("", Some(&evil))).await.unwrap();
    let pins = read_pins(&cfg).unwrap();
    assert_eq!(address_key(&pins[&evil].url), address_key(&url));
    // The old plane keeps its root's pin, without the address.
    assert_eq!(pins[&id], Pin { url: String::new(), ..first.clone() });
    run_in(&cfg, show_at(&url, None, false), true, Inputs::default()).await.unwrap();

    // The old plane put back at the address is now the stranger there.
    fake.lock().unwrap().card = fake_card(1, 2).1;
    fake.lock().unwrap().versions = original;
    let err = run_in(&cfg, show_at(&url, None, false), true, Inputs::default()).await.unwrap_err().to_string();
    assert!(err.contains(&format!("a control plane other than the {evil}")), "{err}");

    // A new plane at the address, with no root yet: `init` refuses it, and `init --repin` makes its root and pins
    // it there once its ID is typed.
    let (third, card) = fake_card(7, 8);
    {
        let mut f = fake.lock().unwrap();
        f.card = card;
        f.versions = vec![];
        f.code = Some("frs_third".into());
    }
    let kit3 = dir.path().join("kit3.txt");
    let init3 = |repin: bool| RootCommand::Init {
        url: url.clone(),
        plane: Some(third.clone()),
        kit_out: kit3.clone(),
        repin,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    let err = run_in(&cfg, init3(false), false, inputs("frs_third", None)).await.unwrap_err().to_string();
    assert!(err.contains(&format!("a control plane other than the {evil}")), "{err}");
    let err = run_in(&cfg, init3(true), false, inputs("frs_third", Some(&evil))).await.unwrap_err().to_string();
    assert!(err.contains("nothing was re-pinned"), "{err}");
    assert!(!kit3.exists() && !device_path(&cfg, &third).exists());
    run_in(&cfg, init3(true), false, inputs("frs_third", Some(&third))).await.unwrap();
    let pins = read_pins(&cfg).unwrap();
    assert_eq!(pins[&third].url, url);
    assert!(pins[&evil].url.is_empty() && pins[&id].url.is_empty());

    // The plane moves to another address: shown there it keeps its pinned address, until it's re-pinned there.
    let third_root = pins[&third].root.clone();
    run_in(&cfg, show_at(&copy, None, false), true, Inputs::default()).await.unwrap();
    assert_eq!(read_pins(&cfg).unwrap()[&third].url, url);
    let err = run_in(&cfg, show_at(&copy, Some(&third_root), true), true, inputs("", Some(&evil)))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("nothing was re-pinned"), "{err}");
    run_in(&cfg, show_at(&copy, Some(&third_root), true), true, inputs("", Some(&third))).await.unwrap();
    assert_eq!(read_pins(&cfg).unwrap()[&third].url, copy);
}

/// A control plane with a fleet key, made by `plane root init` in `<dir>/owner`: a hosted one (`kit`: set up around the
/// owner's kit, `fk_`) or one set up by hand (`fp_`). Its address, the fake and the folder.
async fn rooted(kit: bool) -> (String, std::sync::Arc<std::sync::Mutex<Fake>>, tempfile::TempDir) {
    let (hand_id, fake) = fake_plane();
    if kit {
        fake.lock().unwrap().waiting = Some(Key::from_seed(&[1; 32]));
    }
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let inputs = || Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some("frs_good".into()),
        repin: None,
        key_log_id: None,
        account_wait: None,
        state: None,
    };
    let init = |plane: Option<String>| RootCommand::Init {
        url: url.clone(),
        plane,
        kit_out: dir.path().join("kit.txt"),
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    let owner = dir.path().join("owner");
    let id = if kit {
        // Set up with its answer lost, which shows the plane's ID before the root (as the init test does)
        fake.lock().unwrap().lose_init_answer = true;
        assert!(run_in(&owner, init(None), false, inputs()).await.is_err());
        fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string()
    } else {
        hand_id
    };
    run_in(&owner, init(Some(id)), false, inputs()).await.unwrap();
    (url, fake, dir)
}

/// The link a node joins `url`'s control plane with.
fn link_of(url: &str) -> String {
    format!("{}/v1/link", url.replacen("http://", "ws://", 1))
}

/// sc-11112, sc-11392: a hosted control plane's root is pinned on its kit proof once the person names the control plane
/// (`--plane`), without asking, and a fresh kit control plane at the same address, whose card and proof agree only with
/// each other, isn't.
#[tokio::test]
async fn joining_a_hosted_plane_pins_its_root_only_for_the_plane_named() {
    use crate::join_pin::{Given, Joined, pin_on_join};
    let (url, fake, dir) = rooted(true).await;
    let link = link_of(&url);
    let id = fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
    let at = |name: &str| dir.path().join(name);
    let named = Given { plane: Some(&id), root: None };
    // "" stands in for a prompt that must not be needed
    let joined = pin_on_join(&at("laptop"), &link, named, Some("")).await.unwrap();
    let Joined::Pinned { plane, root, version } = joined else { panic!("{joined:?}") };
    assert_eq!((plane.as_str(), root.as_str(), version), (id.as_str(), id_root(&fake).as_str(), 1));
    assert_eq!(read_pins(&at("laptop")).unwrap()[&plane].url, base_url(&url).unwrap());

    // Nothing named, no terminal: nothing pinned. Typing the plane's ID vouches as --plane does.
    let none = pin_on_join(&at("a"), &link, Given::default(), None).await.unwrap();
    assert_eq!(none, Joined::NotConfirmed { plane: id.clone() });
    assert!(matches!(pin_on_join(&at("a"), &link, Given::default(), Some(&id)).await.unwrap(), Joined::Pinned { .. }));

    // A fresh kit plane minted at the same address (a host taken over): another ID, refused, even when typed at the prompt
    let (other, other_fake, _d) = rooted(true).await;
    let minted = other_fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string();
    let e = pin_on_join(&at("b"), &link_of(&other), named, None).await.unwrap_err().to_string();
    assert!(e.contains(&format!("not the {id} you gave")), "{e}");
    let typed = pin_on_join(&at("b"), &link_of(&other), Given::default(), Some(&id)).await.unwrap_err();
    assert!(typed.to_string().contains("than the one you typed"), "{typed}");
    assert!(read_pins(&at("b")).unwrap().is_empty() && minted != id, "nothing pinned");

    // Without its kit proof, the root isn't taken
    fake.lock().unwrap().proof = None;
    let e = pin_on_join(&at("c"), &link, named, None).await.unwrap_err().to_string();
    assert!(e.contains("serves no kit proof"), "{e}");
    assert!(read_pins(&at("c")).unwrap().is_empty());
}

/// sc-11112: a control plane set up by hand is pinned only on its fleet key ID as the person has it: `--root`, or typed
/// at the prompt (`--plane` alone isn't enough: nothing ties its fleet key to its card). Once pinned, joining again
/// checks the chain against the pin without asking.
#[tokio::test]
async fn joining_a_hand_set_up_plane_pins_its_root_only_on_the_root_id() {
    use crate::join_pin::{Given, Joined, pin_on_join};
    let (url, fake, dir) = rooted(false).await;
    let link = link_of(&url);
    let (root, id) = (id_root(&fake), fake.lock().unwrap().card["payload"]["id"].as_str().unwrap().to_string());
    let at = |name: &str| dir.path().join(name);

    let plane_only = Given { plane: Some(&id), root: None };
    assert_eq!(
        pin_on_join(&at("a"), &link, plane_only, None).await.unwrap(),
        Joined::NotConfirmed { plane: id.clone() }
    );
    let typed_id = pin_on_join(&at("a"), &link, plane_only, Some(&id)).await.unwrap_err().to_string();
    assert!(typed_id.contains("not joined") && typed_id.contains("--root fr_"), "{typed_id}");
    let wrong = Given { plane: None, root: Some("fr_aaaaaaaaaaaaaaaaaaaaaaaaaa") };
    let wrong = pin_on_join(&at("a"), &link, wrong, None).await.unwrap_err();
    assert!(wrong.to_string().contains("not the fr_aaaaaaaaaaaaaaaaaaaaaaaaaa you gave"), "{wrong}");
    assert!(read_pins(&at("a")).unwrap().is_empty(), "nothing pinned");

    let typed = pin_on_join(&at("a"), &link, Given::default(), Some(&format!(" {root}\n"))).await.unwrap();
    assert!(matches!(typed, Joined::Pinned { .. }), "{typed:?}");
    let given = Given { plane: Some(&id), root: Some(&root) };
    assert!(matches!(pin_on_join(&at("b"), &link, given, None).await.unwrap(), Joined::Pinned { .. }));
    // Pinned already: no question
    let again = pin_on_join(&at("a"), &link, Given::default(), None).await.unwrap();
    assert!(matches!(again, Joined::Pinned { version: 1, .. }), "{again:?}");

    // The pinned plane then stops serving its root, or answering: not joined
    fake.lock().unwrap().versions.clear();
    let gone = pin_on_join(&at("a"), &link, Given::default(), None).await.unwrap_err().to_string();
    assert!(gone.contains(&format!("is pinned as control plane {id}, and it serves no fleet key")), "{gone}");
}

/// A server that answers every request with a 503.
async fn always_503() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await;
        }
    });
    url
}

/// sc-11112: a control plane with no fleet key yet, or one that doesn't answer, is joined without a pin, and `up` says
/// how to pin it later, with the fleet key ID; one that answers with an error stops `up`. The control plane's address
/// is the link's, path kept.
#[tokio::test]
async fn joining_a_plane_with_no_root_or_no_answer_pins_nothing() {
    use crate::join_pin::{Given, Joined, note, pin_on_join, plane_base};
    let (_, fake) = fake_plane();
    let link = link_of(&serve(fake).await);
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(pin_on_join(dir.path(), &link, Given::default(), None).await.unwrap(), Joined::NoRoot);
    assert!(note(&link, &Joined::NoRoot).contains(&format!("show --url {} --root fr_", plane_base(&link).unwrap())));
    let gone = pin_on_join(dir.path(), "ws://127.0.0.1:9/v1/link", Given::default(), None).await.unwrap();
    assert!(matches!(gone, Joined::Unreachable(_)), "{gone:?}");
    let e = pin_on_join(dir.path(), &link_of(&always_503().await), Given::default(), None).await.unwrap_err();
    assert!(e.to_string().contains("503"), "{e}");
    let lan = pin_on_join(dir.path(), "ws://10.0.0.5:7600/v1/link", Given::default(), None).await.unwrap();
    assert!(matches!(lan, Joined::Unchecked(_)), "{lan:?}");
    assert!(read_pins(dir.path()).unwrap().is_empty());

    assert_eq!(plane_base("wss://Acme.fleetlayer.cloud/v1/link").unwrap(), "https://acme.fleetlayer.cloud");
    assert_eq!(plane_base("wss://plane.example/fleet/v1/link/").unwrap(), "https://plane.example/fleet");
    assert_eq!(plane_base("ws://127.0.0.1:7600/v1/link").unwrap(), "http://127.0.0.1:7600");
    assert!(plane_base("ws://plane.example/v1/link").is_err(), "plain ws only on this machine");
    assert!(plane_base("ftp://plane.example").is_err());
}

/// What a device that signs policies answers: its passphrase, and the setup code for `init`.
fn signing() -> Inputs {
    Inputs {
        passphrase: Some(PASS.into()),
        setup_code: Some("frs_good".into()),
        repin: None,
        key_log_id: None,
        account_wait: None,
        state: None,
    }
}

/// A device in `dir` that made control plane `id`'s fleet key at `url`, and an empty policy for it to sign: its config
/// folder and the policy file.
async fn signer_at(id: &str, url: &str, dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (cfg, kit, file) = (dir.join("cfg"), dir.join("kit.txt"), dir.join("policy.yaml"));
    let init = RootCommand::Init {
        url: url.to_string(),
        plane: Some(id.to_string()),
        kit_out: kit,
        repin: false,
        account_url: NO_ACCOUNT.into(),
        self_hosted: false,
    };
    run_in(&cfg, init, false, signing()).await.unwrap();
    std::fs::write(&file, "{}\n").unwrap();
    (cfg, file)
}

/// sc-10978: sign-policy end to end. On top of its own version it signs at once, reading nothing; on top of another
/// admin's it fetches and replays every version since the one it checked before it asks for `--on`; a signer removed
/// from the root since needs the person's yes (or `--accept-removed-signers`); the pin moves on with the root, so a
/// plane can't then show an older root; and a version that doesn't check out stops it.
#[tokio::test]
async fn sign_policy_replays_what_this_device_didnt_sign() {
    let (id, fake) = fake_plane();
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, file) = signer_at(&id, &url, dir.path()).await;
    let inputs = signing;
    let sign = |on: Option<String>, accept: bool| RootCommand::SignPolicy {
        url: url.clone(),
        policy: file.clone(),
        tenant: "default".into(),
        on,
        out: None,
        accept_removed_signers: accept,
        // This fake serves no key log: a control plane from before it.
        unlogged_root: true,
    };
    let count = || {
        let f = fake.lock().unwrap();
        (f.policies.len(), f.versions_read)
    };

    // Versions 1 and 2, each on top of this device's own: nothing to replay.
    run_in(&cfg, sign(None, false), false, inputs()).await.unwrap();
    run_in(&cfg, sign(None, false), false, inputs()).await.unwrap();
    assert_eq!(count(), (2, 0));

    // Another admin, B, joins the root and signs version 3.
    let sealed = std::fs::read(device_path(&cfg, &id)).unwrap();
    let (keys, _) = open_device_key(&sealed, PASS).unwrap();
    let a = Admin::new(Alg::EdDSA, &keys.sign.public()).unwrap();
    let b_key = Key::from_seed(&[7; 32]);
    let b = Admin::new(Alg::EdDSA, &b_key.public()).unwrap();
    let now = jiff::Timestamp::now().as_second();
    let add_root = |admins: Vec<Admin>| {
        let mut f = fake.lock().unwrap();
        let s = root::replay(&f.versions, None, now).unwrap();
        let v = root::next_by_admin(&s, &a.kid, admins, now).sign(&keys.sign);
        f.versions.push(v);
    };
    let next = |policy: &str, signer: &Borrowed| {
        let f = fake.lock().unwrap();
        let s = root::replay(&f.versions, None, now).unwrap();
        let head = f.policies.last().unwrap();
        let prev = head.hash();
        let draft = fleetlayer_plane::policy::Draft {
            root: &s.root,
            tenant: "default",
            version: head.version + 1,
            prev: Some(&prev),
            at: now,
            root_version: s.version,
            policy,
        };
        fleetlayer_plane::policy::SignedPolicy::make(&draft, signer).unwrap()
    };
    add_root(vec![a.clone(), b.clone()]);
    let b3 = next("rules: [b]\n", &Borrowed { key: &b_key, admin: b.clone() });
    fake.lock().unwrap().policies.push(b3.clone());

    // Without --on it's refused, but only after the history was fetched (a page each for 2 and 3) and replayed.
    let err = run_in(&cfg, sign(None, false), false, inputs()).await.unwrap_err().to_string();
    assert!(err.contains("--on"), "{err}");
    assert_eq!(count(), (3, 2));
    // The pin moved on to the root's version 2.
    assert_eq!(read_pins(&cfg).unwrap()[&id].version, 2);

    // B is removed from the root: signing on top of B's version now needs a yes, which a script gives with the flag.
    add_root(vec![a.clone()]);
    if std::fs::File::open("/dev/tty").is_err() {
        let err = run_in(&cfg, sign(Some(b3.hash()), false), false, inputs()).await.unwrap_err().to_string();
        assert!(err.contains("terminal"), "{err}");
        assert_eq!(count().0, 3);
    }
    run_in(&cfg, sign(Some(b3.hash()), true), false, inputs()).await.unwrap();
    assert_eq!(count().0, 4);
    assert_eq!(read_pins(&cfg).unwrap()[&id].version, 3);

    // A plane that then serves the older root, in which B was still an admin, is caught by the pin.
    let dropped = fake.lock().unwrap().versions.pop().unwrap();
    let err = run_in(&cfg, sign(None, true), false, inputs()).await.unwrap_err().to_string();
    assert!(err.contains("rolled-back"), "{err}");
    fake.lock().unwrap().versions.push(dropped);

    // A version this device didn't sign whose text was changed after signing stops it, whatever the flags.
    let mut forged = next("rules: []\n", &Borrowed { key: &keys.sign, admin: a.clone() });
    forged.policy = "rules: [everyone]\n".into();
    let hash = forged.hash();
    fake.lock().unwrap().policies.push(forged);
    let err = run_in(&cfg, sign(Some(hash), true), false, inputs()).await.unwrap_err().to_string();
    assert!(err.contains("doesn't check out"), "{err}");
    assert_eq!(count().0, 5);
}

#[test]
fn the_device_passphrase_variable_is_honoured_only_with_the_test_marker() {
    assert_eq!(passphrase_from(None, Some("1")), (None, None));
    let (p, w) = passphrase_from(Some("pw".into()), Some("1"));
    assert_eq!(p.as_deref(), Some("pw"));
    assert!(w.unwrap().contains("Never set it where agents run"));
    for marker in [None, Some("0"), Some("yes")] {
        let (p, w) = passphrase_from(Some("pw".into()), marker);
        assert_eq!(p, None, "{marker:?}");
        assert!(w.unwrap().contains("Ignoring FLEETLAYER_DEVICE_PASSPHRASE"));
    }
}

#[test]
fn signing_the_policy_never_takes_the_passphrase_from_the_environment() {
    let url = "https://plane.example".to_string();
    let sign = RootCommand::SignPolicy {
        url: url.clone(),
        policy: "policy.yaml".into(),
        tenant: "default".into(),
        on: None,
        out: None,
        accept_removed_signers: false,
        unlogged_root: false,
    };
    assert!(!env_passphrase_unlocks(&sign), "signing the policy widens what agents may do");
    assert!(env_passphrase_unlocks(&RootCommand::Show { url, root: None, repin: false }));
}

/// sc-11099: sign-policy signs only on the fleet key version the key log shows as its newest, checked against the log
/// this device's monitor pinned. Without that, it says which command to run; a plane that serves no log needs
/// `--unlogged-root`, which is refused on a plane that serves one, and on one that stopped.
#[tokio::test]
async fn sign_policy_signs_only_on_the_key_logs_newest_root() {
    use crate::key_log_check::State as Monitor;
    use fleetlayer_tlog::key_leaf::{KeyLeaf, Kind};
    let (id, fake) = fake_plane();
    let signer = fleetlayer_tlog::NoteSigner::generate("fleetlayer-keys-v2/0123456789abcdef").unwrap();
    let key = signer.verifier().to_string();
    {
        let mut f = fake.lock().unwrap();
        f.key_log_key = key.clone();
        f.key_signer = Some(signer);
    }
    let url = serve(fake.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (cfg, file) = signer_at(&id, &url, dir.path()).await;
    let inputs = signing;
    let sign = |unlogged_root: bool| RootCommand::SignPolicy {
        url: url.clone(),
        policy: file.clone(),
        tenant: "default".into(),
        on: None,
        out: None,
        accept_removed_signers: false,
        unlogged_root,
    };
    let root_id = id_root(&fake);
    let leaf = |seq: u64, hash: String| {
        KeyLeaf { root: root_id.clone(), kind: Kind::Root, subject: root_id.clone(), seq, hash }.opaque().unwrap()
    };
    let v1 = root::replay(&fake.lock().unwrap().versions, None, i64::MAX / 2).unwrap().hash;
    fake.lock().unwrap().key_leaves.push(leaf(1, v1));
    let policies = || fake.lock().unwrap().policies.len();

    // No monitor state yet: the command to run, this plane's address filled in. --unlogged-root isn't for a plane
    // that serves a log.
    let e = run_in(&cfg, sign(false), false, inputs()).await.unwrap_err().to_string();
    assert!(e.contains(&format!("key-log check --url {url} --witness")), "{e}");
    assert!(!e.contains("--unlogged-root"), "never suggested where a log is served: {e}");
    let e = run_in(&cfg, sign(true), false, inputs()).await.unwrap_err().to_string();
    assert!(e.contains("only for a control plane that serves no key log"), "{e}");
    assert_eq!(policies(), 0);

    // The monitor has checked the log (pinned with no witnesses): version 1 is the newest, so it signs.
    let mut m = Monitor { log_key: Some(key.clone()), ..Default::default() };
    m.health.plane = id.clone();
    m.health.no_witnesses = true;
    crate::key_log_check::write_state(&fleetlayer_plane::key_log_monitor::path(&cfg.join("state"), &id), &m).unwrap();
    run_in(&cfg, sign(false), false, inputs()).await.unwrap();
    assert_eq!(policies(), 1);

    // The log holds version 2, which the plane doesn't serve: it may be hiding an admin's removal.
    fake.lock().unwrap().key_leaves.push(leaf(2, "2".repeat(64)));
    let e = run_in(&cfg, sign(false), false, inputs()).await.unwrap_err().to_string();
    assert!(e.contains("doesn't show fleet key version 1 as the newest") && e.contains("record 2"), "{e}");
    assert_eq!(policies(), 1);

    // A plane that stops serving its log is refused, the flag or not; and still once the monitor's state is gone, since
    // the pin keeps that it served one (sc-12165).
    fake.lock().unwrap().key_signer = None;
    assert!(read_pins(&cfg).unwrap()[&id].served_key_log);
    // Another command that moves the pin keeps the mark.
    run_in(&cfg, RootCommand::Show { url: url.clone(), root: None, repin: false }, false, inputs()).await.unwrap();
    assert!(read_pins(&cfg).unwrap()[&id].served_key_log, "show kept the mark");
    for gone in [false, true] {
        if gone {
            std::fs::remove_file(fleetlayer_plane::key_log_monitor::path(&cfg.join("state"), &id)).unwrap();
        }
        for unlogged in [false, true] {
            let e = run_in(&cfg, sign(unlogged), false, inputs()).await.unwrap_err().to_string();
            assert!(e.contains("no longer serves its key log"), "{e}");
        }
    }
    assert_eq!(policies(), 1);
}
