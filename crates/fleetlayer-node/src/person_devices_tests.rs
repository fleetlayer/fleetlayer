use super::*;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn recipient() -> String {
    age::pq::Identity::generate().to_public().to_string()
}

fn set(rs: &[&String]) -> BTreeSet<String> {
    rs.iter().map(|r| r.to_string()).collect()
}

/// An answer is taken only for the person asked about, with a version and at most ten post-quantum age recipients.
#[test]
fn an_answer_is_for_the_person_asked_about_with_real_keys() {
    let r = recipient();
    let ok = json!({"owner": "p_a", "version": 3, "devices": [{"recipient": r, "name": "Phone", "at": 1}]});
    assert_eq!(read_answer(&ok, "p_a").unwrap(), Answer::Devices(3, set(&[&r])));
    assert!(read_answer(&ok, "p_b").unwrap_err().contains("someone else"));
    let no_version = json!({"owner": "p_a", "devices": []});
    assert!(read_answer(&no_version, "p_a").is_err());
    for bad in ["age1notpq", "age1pq1short", &format!("age1pq1{}", "q".repeat(5000))] {
        let v = json!({"owner": "p_a", "version": 1, "devices": [{"recipient": bad}]});
        assert!(read_answer(&v, "p_a").unwrap_err().contains("isn't a post-quantum"), "{bad:.20}");
    }
    let many: Vec<Value> = (0..11).map(|_| json!({"recipient": recipient()})).collect();
    let v = json!({"owner": "p_a", "version": 1, "devices": many});
    assert!(read_answer(&v, "p_a").unwrap_err().contains("more than 10"));
}

/// A lower version than the one kept (across a restart, so from disk) is refused, and so is the same version with
/// another set; a failed ask keeps the last answer for an hour after it was fetched, never after; a 404 is no devices.
#[test]
fn a_set_is_never_rolled_back_or_taken_stale() {
    let (a, b) = (recipient(), recipient());
    let floor = (5, set(&[&a, &b]));
    let got = |v: u64, s: BTreeSet<String>| Ok(Answer::Devices(v, s));
    // A removal: a newer version without b.
    let next = settle(None, Some(&floor), got(6, set(&[&a])), 100).unwrap().unwrap();
    assert_eq!((next.version, next.recipients.len()), (6, 1));
    // An older answer that still lists b, after a restart (no answer in memory, the floor from disk).
    assert!(settle(None, Some(&floor), got(4, set(&[&a, &b])), 100).unwrap_err().contains("older set"));
    assert!(settle(None, Some(&floor), got(5, set(&[&a])), 100).unwrap_err().contains("same version"));
    assert!(settle(None, Some(&floor), got(5, set(&[&a, &b])), 100).is_ok());
    let held = Held { version: 6, recipients: set(&[&a]), fetched: 1_000 };
    assert_eq!(settle(Some(&held), Some(&floor), Err("down".into()), 1_000 + MAX_AGE).unwrap(), Some(held.clone()));
    assert!(settle(Some(&held), Some(&floor), Err("down".into()), 1_001 + MAX_AGE).is_err());
    assert!(settle(None, None, Err("down".into()), 0).is_err());
    assert_eq!(settle(Some(&held), Some(&floor), Ok(Answer::Unknown), 1_000).unwrap(), None);
    // A refusal (not her machine any more) ends the last answer at once.
    assert!(settle(Some(&held), Some(&floor), Ok(Answer::Refused("403".into())), 1_000).is_err());
}

/// A stand-in sign-in service: `/workload/owner` names `owner` for any node, `/workload/devices` answers `devices`
/// (or 404 with `None`), counting the device asks.
async fn sign_in(owner: Option<&'static str>, devices: Option<Value>) -> (String, Arc<AtomicUsize>) {
    use axum::extract::Form;
    use axum::routing::post;
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    let mut router = axum::Router::new().route(
        "/workload/owner",
        post(move |Form(f): Form<HashMap<String, String>>| async move {
            use base64::Engine;
            let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&f["request"]).unwrap();
            let req: Value = serde_json::from_slice(&raw).unwrap();
            // Asked about itself, a node gets its own key's pin, which the answer names.
            let kid = if req["aud"] == req["node"] { req["kid"].clone() } else { Value::Null };
            axum::Json(json!({"node": req["aud"], "kid": kid, "pinned": true, "owner": owner, "ownerAt": 1}))
        }),
    );
    if let Some(d) = devices {
        router = router.route(
            "/workload/devices",
            post(move |Form(f): Form<HashMap<String, String>>| {
                counted.fetch_add(1, Ordering::SeqCst);
                let d = d.clone();
                async move {
                    // Asked for the node's owner, with a devices request.
                    use base64::Engine;
                    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&f["request"]).unwrap();
                    let req: Value = serde_json::from_slice(&raw).unwrap();
                    assert_eq!(req["purpose"], "devices");
                    assert_eq!(req["aud"], owner.unwrap_or_default());
                    axum::Json(d)
                }
            }),
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (addr, asked)
}

/// A node named `name` (owners and sets are remembered per process by name and person, so each test has its own).
fn node_at(dir: &std::path::Path, name: &str, issuer: &str) -> Arc<Node> {
    let mut node = Node::for_test(dir);
    let n = Arc::get_mut(&mut node).unwrap();
    n.name = name.to_string();
    n.workload_identity = Some(crate::config::IdentityConfig { issuer: issuer.to_string(), ..Default::default() });
    node
}

/// A machine its person owns seals to her devices, as the sign-in service lists them.
#[tokio::test]
async fn a_persons_machine_seals_to_her_devices() {
    crate::test_watchdog::watch();
    let (a, b) = (recipient(), recipient());
    let answer = json!({"owner": "p_dev1", "version": 2, "devices": [{"recipient": a}, {"recipient": b}]});
    let (issuer, asked) = sign_in(Some("p_dev1"), Some(answer)).await;
    let dir = tempfile::tempdir().unwrap();
    let node = node_at(dir.path(), "devlaptop1", &issuer);
    let got: BTreeSet<String> = readers(&node).await.iter().map(|r| r.recipient().to_string()).collect();
    assert_eq!(got, set(&[&a, &b]));
    // Asked once: the next seal within 15 minutes uses what it learnt.
    readers(&node).await;
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// An answer for someone else (another person's devices) is never sealed to.
#[tokio::test]
async fn another_persons_devices_are_never_sealed_to() {
    crate::test_watchdog::watch();
    let answer = json!({"owner": "p_someone_else", "version": 1, "devices": [{"recipient": recipient()}]});
    let (issuer, _) = sign_in(Some("p_dev2"), Some(answer)).await;
    let dir = tempfile::tempdir().unwrap();
    assert!(readers(&node_at(dir.path(), "devlaptop2", &issuer)).await.is_empty());
}

/// A machine owned by a team, the organisation or nobody asks for no one's devices.
#[tokio::test]
async fn only_a_persons_machine_asks() {
    crate::test_watchdog::watch();
    for (i, owner) in [Some("team:ops"), Some("tenant"), None].into_iter().enumerate() {
        let answer = json!({"owner": owner, "version": 1, "devices": [{"recipient": recipient()}]});
        let (issuer, asked) = sign_in(owner, Some(answer)).await;
        let dir = tempfile::tempdir().unwrap();
        assert!(readers(&node_at(dir.path(), &format!("devshared{i}"), &issuer)).await.is_empty());
        assert_eq!(asked.load(Ordering::SeqCst), 0, "{owner:?}");
    }
    // And none without a sign-in service.
    let dir = tempfile::tempdir().unwrap();
    assert!(readers(&Node::for_test(dir.path())).await.is_empty());
}

/// A sign-in service that doesn't know the request (404) means no devices.
#[tokio::test]
async fn an_older_sign_in_service_means_no_devices() {
    crate::test_watchdog::watch();
    let (issuer, _) = sign_in(Some("p_dev3"), None).await;
    let dir = tempfile::tempdir().unwrap();
    let node = node_at(dir.path(), "devlaptop3", &issuer);
    assert!(readers(&node).await.is_empty());
    assert!(readers(&node).await.is_empty());
}

/// A set older than the one kept on disk (from before a restart) is refused, and the newest is kept there.
#[tokio::test]
async fn an_older_set_than_the_one_on_disk_is_refused() {
    crate::test_watchdog::watch();
    let answer = json!({"owner": "p_dev4", "version": 2, "devices": [{"recipient": recipient()}]});
    let (issuer, _) = sign_in(Some("p_dev4"), Some(answer)).await;
    let dir = tempfile::tempdir().unwrap();
    let node = node_at(dir.path(), "devlaptop4", &issuer);
    let path = crate::sync::state_dir(&node).join("person-devices-seen.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let kept = recipient();
    std::fs::write(&path, json!({"p_dev4": {"version": 9, "recipients": [kept]}}).to_string()).unwrap();
    assert!(readers(&node).await.is_empty());
    assert_eq!(crate::sync::read_map(&path)["p_dev4"]["version"], 9);

    // A newer one is taken and kept.
    let r = recipient();
    let answer = json!({"owner": "p_dev5", "version": 3, "devices": [{"recipient": r}]});
    let (issuer, _) = sign_in(Some("p_dev5"), Some(answer)).await;
    let dir = tempfile::tempdir().unwrap();
    let node = node_at(dir.path(), "devlaptop5", &issuer);
    assert_eq!(readers(&node).await.len(), 1);
    let path = crate::sync::state_dir(&node).join("person-devices-seen.json");
    assert_eq!(floor_of(&crate::sync::read_map(&path)["p_dev5"]), Some((3, set(&[&r]))));
}

/// A node like [`node_at`], with a sign key, so it can seal.
fn sealing_node(dir: &std::path::Path, name: &str, issuer: &str, seed: u8) -> Arc<Node> {
    let mut node = node_at(dir, name, issuer);
    let n = Arc::get_mut(&mut node).unwrap();
    n.audit = crate::audit::NodeAudit::new(Some(wl::NodeKey::from_seed([seed; 32])), crate::audit::dir(dir), None);
    node
}

/// One session's directory entry, as `node` seals it.
async fn entry(node: &Node, session: &str) -> fleetlayer_plane::envelope::Envelope {
    let mut s = [json!({"sessionId": session, "title": "Fix CI", "meta": {"tab": "review"}})];
    crate::sealed_directory::seal_entries(node, &mut s).await;
    serde_json::from_value(s[0]["directory"].clone()).expect("sealed")
}

/// Session names follow summaries (sc-10403): two people on one plane, each machine's entries open on its owner's own
/// devices and never on the other person's; a team's machine seals them to no one's devices.
#[tokio::test]
async fn session_names_reach_their_owners_devices_only() {
    crate::test_watchdog::watch();
    let (hers, his) = (age::pq::Identity::generate(), age::pq::Identity::generate());
    let devices = |owner: &str, phone: &age::pq::Identity| {
        json!({"owner": owner, "version": 1, "devices": [{"recipient": phone.to_public().to_string()}]})
    };
    let (her_issuer, _) = sign_in(Some("p_names_masha"), Some(devices("p_names_masha", &hers))).await;
    let (his_issuer, _) = sign_in(Some("p_names_nathan"), Some(devices("p_names_nathan", &his))).await;
    let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let her_laptop = sealing_node(d1.path(), "nameslaptop1", &her_issuer, 7);
    let his_laptop = sealing_node(d2.path(), "nameslaptop2", &his_issuer, 8);
    let opens = |env: &fleetlayer_plane::envelope::Envelope, who: &age::pq::Identity| {
        fleetlayer_plane::envelope::peek_subject(env, who).is_ok()
    };

    let e = entry(&her_laptop, "names-s1").await;
    assert!(opens(&e, &hers), "her phone reads her session's names");
    assert!(!opens(&e, &his), "his phone doesn't");
    assert!(opens(&e, &her_laptop.pq_identity), "her machine still does");
    let e = entry(&his_laptop, "names-s2").await;
    assert!(opens(&e, &his) && !opens(&e, &hers));
    assert_eq!(e.to.len(), 2, "his machine and his phone");

    // A team's machine: the names stay on the machine.
    let (team_issuer, asked) = sign_in(Some("team:ops"), Some(devices("team:ops", &hers))).await;
    let d3 = tempfile::tempdir().unwrap();
    let team = sealing_node(d3.path(), "namesteam1", &team_issuer, 9);
    let e = entry(&team, "names-s3").await;
    assert!(!opens(&e, &hers) && !opens(&e, &his));
    assert_eq!(e.to.len(), 1);
    assert_eq!(asked.load(Ordering::SeqCst), 0, "no one's devices asked for");
}
