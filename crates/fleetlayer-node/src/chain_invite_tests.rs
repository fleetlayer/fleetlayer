use std::os::unix::fs::PermissionsExt;

use fleetlayer_plane::Key;
use fleetlayer_plane::chain::{By, Device, Draft, Kind, Op, Owner};
use fleetlayer_secrets::workload::NodeKey;

use super::*;

const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
const K: [u8; 32] = [42; 32];

fn node_with_key(home: &Path) -> Arc<Node> {
    let mut node = Node::for_test(home);
    Arc::get_mut(&mut node).unwrap().audit =
        crate::audit::NodeAudit::new(Some(NodeKey::from_seed([5; 32])), crate::audit::dir(home), None);
    node
}

/// A root whose admin is the seed-1 key, and the person's chain that admin started: versions, links, head.
fn chain_of_lee(at: i64) -> (Vec<root::Version>, Vec<Link>, chain::State) {
    let k = Key::from_seed(&[1; 32]);
    let a = Admin::new(Alg::EdDSA, &k.public()).unwrap();
    let v = root::first(PLANE, &a, &Key::from_seed(&[9; 32]).public(), at).sign(&k);
    let roots = chain::root_states(std::slice::from_ref(&v), None, at).unwrap();
    let d = Draft {
        plane: PLANE.into(),
        root: roots[0].root.clone(),
        owner: Owner::Person { id: "p_lee".into() },
        chain: None,
        seq: 1,
        prev: None,
        at,
        op: Op::Add { device: Device { key: a.clone(), kind: Kind::Cli, label: "laptop".into(), login: None } },
        by: By::Admin { kid: a.kid.clone(), root_version: 1 },
    };
    let l = d.clone().signed(&k.sign_raw(&d.bytes()), None);
    let s = chain::check(None, &l, &roots, at).unwrap();
    (vec![v], vec![l], s)
}

fn node_link(s: &chain::State, card: &chain::Node, at: i64) -> Link {
    let k = Key::from_seed(&[1; 32]);
    let d = Draft {
        plane: PLANE.into(),
        root: s.root.clone(),
        owner: s.owner.clone(),
        chain: Some(s.chain.clone()),
        seq: s.seq + 1,
        prev: Some(s.hash.clone()),
        at,
        op: Op::Node { node: card.clone() },
        by: By::Device { kid: Admin::new(Alg::EdDSA, &k.public()).unwrap().kid },
    };
    let sig = k.sign_raw(&d.bytes());
    d.signed(&sig, None)
}

fn ask(versions: &[root::Version], links: &[Link], link: &Link) -> l::ChainNodeProof {
    l::ChainNodeProof {
        versions: serde_json::to_value(versions).unwrap(),
        links: serde_json::to_value(links).unwrap(),
        link: serde_json::to_value(link).unwrap(),
    }
}

#[test]
fn an_invite_in_the_token_file_is_kept_aside_and_only_its_join_token_traded() {
    let home = tempfile::tempdir().unwrap();
    let token = home.path().join("token");
    let invite =
        Invite { join: "flj_secret".into(), chain: "fc_c".into(), root: "fr_r".into(), expires: now() + 3600, key: K };
    std::fs::write(&token, format!("{}\n", invite.encode())).unwrap();
    split_token_file(home.path(), &token).unwrap();
    assert_eq!(std::fs::read_to_string(&token).unwrap().trim(), "flj_secret");
    let kept = std::fs::read_to_string(path(home.path())).unwrap();
    assert!(!kept.contains("flj_secret"), "{kept}");
    assert_eq!(std::fs::metadata(path(home.path())).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(read(home.path()).unwrap().invite().unwrap().key, K);
    // A plain join token, or a node token, is left alone.
    split_token_file(home.path(), &token).unwrap();
    assert_eq!(std::fs::read_to_string(&token).unwrap().trim(), "flj_secret");
    // An expired invite, or one longer than a day, is refused.
    for expires in [now() - 1, now() + 3 * 86_400] {
        std::fs::write(&token, Invite { expires, ..invite.clone() }.encode()).unwrap();
        assert!(split_token_file(home.path(), &token).is_err(), "{expires}");
    }
}

#[tokio::test]
async fn a_node_proves_its_own_link_once_and_nothing_else() {
    crate::test_watchdog::watch();
    let home = tempfile::tempdir().unwrap();
    let node = node_with_key(home.path());
    let at = now();
    let (versions, links, s) = chain_of_lee(at);
    let held = Held {
        chain: s.chain.clone(),
        root: s.root.clone(),
        expires: at + 3600,
        key: URL_SAFE_NO_PAD.encode(K),
    };
    write(home.path(), &held).unwrap();
    let card = own_card(&node).unwrap();

    // Its card, tagged under K, which the person's device checks.
    let sent = card_for(&node, &held).unwrap();
    let got: chain::Node = serde_json::from_value(sent.card.clone()).unwrap();
    assert_eq!(got, card);
    assert!(ci::check_tag(&K, &got, &sent.tag).is_ok());
    assert_eq!(sent.invite, ci::invite_id(&K));

    // A link that adds another card: refused, and the invite stays.
    let mut other = card.clone();
    other.name = "someone-else".into();
    let e = prove(&node, ask(&versions, &links, &node_link(&s, &other, at))).await.unwrap_err();
    assert!(e.message.contains("doesn't add this node"), "{}", e.message);
    assert!(read(home.path()).is_some());

    // Its own link: proved, and the proof checks on the chain.
    let link = node_link(&s, &card, at);
    let v = prove(&node, ask(&versions, &links, &link)).await.unwrap();
    let proof = v["proof"].as_str().unwrap();
    let mut full = link.clone();
    full.proof = Some(proof.to_string());
    let roots = chain::root_states(&versions, None, at).unwrap();
    assert_eq!(chain::check(Some(&s), &full, &roots, at).unwrap().nodes[0].node, card);

    // Once: the invite is gone.
    assert!(read(home.path()).is_none());
    let e = prove(&node, ask(&versions, &links, &link)).await.unwrap_err();
    assert!(e.message.contains("holds no chain invite"), "{}", e.message);
}

#[test]
fn the_chain_key_signs_only_device_chain_bytes() {
    let home = tempfile::tempdir().unwrap();
    let node = node_with_key(home.path());
    assert!(node.audit.sign_chain_link(b"fleetlayer envelope v1\nanything").is_none());
    assert!(node.audit.sign_chain_link(b"fleetlayer device chain v1\nplane fp_x\n").is_some());
}
