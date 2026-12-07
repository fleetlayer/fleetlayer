use fleetlayer_plane::Key;
use fleetlayer_plane::envelope::{EdSigner, Signer as _};
use fleetlayer_plane::root::{Admin, Alg};

use serde_json::json;

use super::*;

fn admin_key(n: u8) -> (Key, EdSigner) {
    (Key::from_seed(&[n; 32]), EdSigner::new(Key::from_seed(&[n; 32])))
}

fn root_of(admin: &Admin, key: &Key) -> (Vec<Version>, State) {
    let v1 = root::first("fp_abcdefghijklmnopqrstuvwxyz", admin, &Key::from_seed(&[9; 32]).public(), 100).sign(key);
    let s = root::check(None, &v1, 100).unwrap();
    (vec![v1], s)
}

fn recipient() -> String {
    age::pq::Identity::generate().to_public().to_string()
}

#[test]
fn only_an_admins_newest_binding_adds_a_reader() {
    let (k1, s1) = admin_key(1);
    let (_, s2) = admin_key(2);
    let a1: Admin = Admin::new(Alg::EdDSA, &k1.public()).unwrap();
    let (_, s) = root_of(&a1, &k1);
    let (phone, mac) = (recipient(), recipient());
    let old = Binding::make(&s.root, &s1, &phone, 200).unwrap();
    let new = Binding::make(&s.root, &s1, &mac, 300).unwrap();
    // Signed by a key that isn't the root's admin, or made for another root: never a reader.
    let stranger = Binding::make(&s.root, &s2, &recipient(), 400).unwrap();
    let elsewhere = Binding::make("fr_other", &s1, &recipient(), 500).unwrap();
    // In one reply, in either order: only the newest of an admin's keys.
    for served in [vec![old.clone(), new.clone(), stranger.clone(), elsewhere.clone()], vec![new.clone(), old.clone()]]
    {
        let mut newest = BTreeMap::new();
        let got = admit(&s, &served, &mut newest);
        assert_eq!(got, vec![Reader::trusted(&mac).unwrap()]);
        assert_eq!(newest.get(&s1.admin().kid), Some(&300));
    }
    // The plane serving the older key again once the newer was seen: refused.
    let mut newest = BTreeMap::from([(s1.admin().kid.clone(), 300)]);
    assert!(admit(&s, &[old], &mut newest).is_empty());
    assert_eq!(newest.get(&s1.admin().kid), Some(&300));
    // Two at the same moment: one, the same whichever comes first.
    let (a, b) = (
        Binding::make(&s.root, &s1, &recipient(), 600).unwrap(),
        Binding::make(&s.root, &s1, &recipient(), 600).unwrap(),
    );
    let one = admit(&s, &[a.clone(), b.clone()], &mut BTreeMap::new());
    assert_eq!(one.len(), 1);
    assert_eq!(one, admit(&s, &[b, a], &mut BTreeMap::new()));
}

#[test]
fn an_admin_removed_from_the_root_no_longer_adds_a_reader() {
    let (k1, _) = admin_key(1);
    let (k2, s2) = admin_key(2);
    let a1: Admin = Admin::new(Alg::EdDSA, &k1.public()).unwrap();
    let a2: Admin = Admin::new(Alg::EdDSA, &k2.public()).unwrap();
    let (mut chain, st1) = root_of(&a1, &k1);
    let v2 = root::next_by_admin(&st1, &a1.kid, vec![a1.clone(), a2.clone()], 110).sign(&k1);
    let st2 = root::check(Some(&st1), &v2, 120).unwrap();
    chain.push(v2);
    let v3 = root::next_by_admin(&st2, &a1.kid, vec![a1.clone()], 130).sign(&k1);
    let st3 = root::check(Some(&st2), &v3, 140).unwrap();
    chain.push(v3);
    let phone = Binding::make(&st3.root, &s2, &recipient(), 200).unwrap();
    assert_eq!(admit(&st2, std::slice::from_ref(&phone), &mut BTreeMap::new()).len(), 1);
    assert!(admit(&st3, &[phone], &mut BTreeMap::new()).is_empty());
    // Once this node has seen version 3, a plane serving only versions 1 and 2 (before the removal) is refused.
    let served = &chain[..2];
    let s = root::replay(served, Some(&st3.root), 150).unwrap();
    assert!(root::check_pin((&st3.root, st3.version, &st3.hash), served, &s).is_err());
}

#[test]
fn the_address_keeps_a_path_the_plane_is_served_under() {
    assert_eq!(base_of("wss://h.example/v1/link").as_deref(), Some("https://h.example"));
    assert_eq!(base_of("wss://h.example/fleet/v1/link").as_deref(), Some("https://h.example/fleet"));
    assert_eq!(base_of("ws://127.0.0.1:7000/v1/link?x=1").as_deref(), Some("http://127.0.0.1:7000"));
    assert_eq!(base_of("ftp://h/v1/link"), None);
}

#[test]
fn an_unreadable_record_is_an_error_never_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("seal-key-newest.json");
    assert_eq!(read_json::<BTreeMap<String, i64>>(&path).unwrap(), None);
    std::fs::write(&path, "{").unwrap();
    assert!(read_json::<BTreeMap<String, i64>>(&path).is_err());
    write_json(&path, &BTreeMap::from([("k".to_string(), 3_i64)])).unwrap();
    assert_eq!(read_json::<BTreeMap<String, i64>>(&path).unwrap(), Some(BTreeMap::from([("k".to_string(), 3)])));
}

#[test]
fn a_pin_is_found_by_the_control_planes_address() {
    let pin = |url: &str| Pin { root: "fr_a".into(), version: 1, hash: "h".into(), url: url.into() };
    let pins =
        BTreeMap::from([("pl_a".to_string(), pin("https://Fleet.Example.com:443/")), ("pl_b".to_string(), pin(""))]);
    assert_eq!(pin_at(&pins, "https://fleet.example.com").map(|p| p.root.as_str()), Some("fr_a"));
    assert!(pin_at(&pins, "https://other.example.com").is_none());
}

/// A stand-in control plane serving a root chain and sealing keys, which the test changes as it goes.
async fn plane(served: std::sync::Arc<std::sync::Mutex<(Value, Value)>>) -> String {
    let (a, b) = (served.clone(), served);
    let app = axum::Router::new()
        .route(
            "/.well-known/fleetlayer-plane-root",
            axum::routing::get(move || {
                let v = a.lock().unwrap().0.clone();
                async move { axum::Json(v) }
            }),
        )
        .route(
            "/v1/seal-keys",
            axum::routing::get(move || {
                let v = b.lock().unwrap().1.clone();
                async move { axum::Json(v) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn pins_file(home: &Path, pins: &[(&str, Pin)]) -> Vec<PathBuf> {
    let path = home.join(".config/fleetlayer/plane-roots.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let map: BTreeMap<&str, &Pin> = pins.iter().map(|(k, p)| (*k, p)).collect();
    std::fs::write(&path, serde_json::to_string(&map).unwrap()).unwrap();
    vec![path]
}

#[tokio::test]
async fn a_node_learns_its_planes_devices_and_keeps_how_far_it_checked() {
    crate::test_watchdog::watch();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let (k1, s1) = admin_key(1);
    let (k2, s2) = admin_key(2);
    let a1: Admin = Admin::new(Alg::EdDSA, &k1.public()).unwrap();
    let a2: Admin = Admin::new(Alg::EdDSA, &k2.public()).unwrap();
    let (mut chain, st1) = root_of(&a1, &k1);
    let now = jiff::Timestamp::now().as_second();
    let v2 = root::next_by_admin(&st1, &a1.kid, vec![a1.clone(), a2.clone()], now).sign(&k1);
    let st2 = root::check(Some(&st1), &v2, now).unwrap();
    chain.push(v2);
    let (mac, phone) = (recipient(), recipient());
    let keys = json!({"bindings": [Binding::make(&st2.root, &s1, &mac, 300).unwrap(), Binding::make(&st2.root, &s2, &phone, 300).unwrap()]});
    let served = std::sync::Arc::new(std::sync::Mutex::new((json!({"versions": chain}), keys)));
    let base = plane(served.clone()).await;
    let mut node = crate::Node::for_test(home);
    std::sync::Arc::get_mut(&mut node).unwrap().control = Some(crate::config::ControlConfig {
        url: format!("{}/v1/link", base.replace("http", "ws")),
        token_file: home.join("t"),
        untrusted: None,
    });
    let v1_pin = Pin { root: st1.root.clone(), version: 1, hash: st1.hash.clone(), url: base.clone() };
    let places = pins_file(home, &[("fp_abcdefghijklmnopqrstuvwxyz", v1_pin)]);

    let got = learn(&node, &places).await.map_err(|f| f.why).unwrap();
    assert_eq!(got.len(), 2, "both admins' devices");
    let seen: Pin = read_json(&crate::sync::state_dir(&node).join("plane-root-seen.json")).unwrap().unwrap();
    assert_eq!((seen.root.as_str(), seen.version), (st2.root.as_str(), 2));

    // The plane hides version 2 (say it removed an admin): the pin alone allows it, what the node saw doesn't.
    served.lock().unwrap().0 = json!({"versions": [chain[0].clone()]});
    let f = learn(&node, &places).await.unwrap_err();
    assert!(f.chain, "{}", f.why);

    // Moved to another address: the pin is still found by its root.
    served.lock().unwrap().0 = json!({"versions": chain});
    let moved =
        Pin { root: st1.root.clone(), version: 1, hash: st1.hash.clone(), url: "https://elsewhere.example".into() };
    let places = pins_file(home, &[("fp_abcdefghijklmnopqrstuvwxyz", moved)]);
    assert_eq!(learn(&node, &places).await.map_err(|f| f.why).unwrap().len(), 2);

    // The plane replaced (a new root) and the person re-pinned node.yaml's address to it: followed.
    let (k3, s3) = admin_key(3);
    let a3: Admin = Admin::new(Alg::EdDSA, &k3.public()).unwrap();
    let v1b = root::first("fp_abcdefghijklmnopqrstuvwxyz", &a3, &Key::from_seed(&[8; 32]).public(), now).sign(&k3);
    let stb = root::check(None, &v1b, now).unwrap();
    *served.lock().unwrap() =
        (json!({"versions": [v1b]}), json!({"bindings": [Binding::make(&stb.root, &s3, &recipient(), 400).unwrap()]}));
    let old = Pin { root: st1.root.clone(), version: 1, hash: st1.hash.clone(), url: String::new() };
    let new = Pin { root: stb.root.clone(), version: 1, hash: stb.hash.clone(), url: base.clone() };
    let places = pins_file(home, &[("fp_abcdefghijklmnopqrstuvwxyz", new), ("fp_old", old)]);
    assert_eq!(learn(&node, &places).await.map_err(|f| f.why).unwrap().len(), 1);
    let seen: Pin = read_json(&crate::sync::state_dir(&node).join("plane-root-seen.json")).unwrap().unwrap();
    assert_eq!(seen.root, stb.root);
}
