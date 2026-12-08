use super::*;
use crate::Key;
use crate::chain::{By, Device, Draft, Kind, State};
use crate::root::{Admin, Alg};

pub(crate) const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
pub(crate) const NOW: i64 = 1_765_000_000;
const K: [u8; 32] = [42; 32];

pub(crate) fn ed(seed: u8) -> (Key, Admin) {
    let k = Key::from_seed(&[seed; 32]);
    let a = Admin::new(Alg::EdDSA, &k.public()).unwrap();
    (k, a)
}

#[allow(deprecated, reason = "a node still has a classic age key beside its post-quantum one")]
fn node(seed: u8) -> (Key, Node) {
    let (k, a) = ed(seed);
    let n = Node {
        name: "laptop".into(),
        sign: a,
        x25519: age::x25519::Identity::generate().to_public().to_string(),
        pq: age::pq::Identity::generate().to_public().to_string(),
        rented: false,
    };
    (k, n)
}

/// A root whose admin is `ed(1)`, and Lee's chain, started by that admin with its own key: the versions, the links
/// and where they leave the chain.
pub(crate) fn lee() -> (Vec<root::Version>, Vec<Link>, State) {
    let (k, a) = ed(1);
    let v = root::first(PLANE, &a, &Key::from_seed(&[9; 32]).public(), NOW).sign(&k);
    let roots = chain::root_states(std::slice::from_ref(&v), None, NOW).unwrap();
    let d = Draft {
        plane: PLANE.into(),
        root: roots[0].root.clone(),
        owner: Owner::Person { id: "p_lee".into() },
        chain: None,
        seq: 1,
        prev: None,
        at: NOW,
        op: Op::Add { device: Device { key: a.clone(), kind: Kind::Cli, label: "laptop".into(), login: None } },
        by: By::Admin { kid: a.kid.clone(), root_version: 1 },
    };
    let l = d.clone().signed(&k.sign_raw(&d.bytes()), None);
    let s = chain::check(None, &l, &roots, NOW).unwrap();
    (vec![v], vec![l], s)
}

fn invite(s: &State) -> Invite {
    Invite { join: "flj_secret".into(), chain: s.chain.clone(), root: s.root.clone(), expires: NOW + 3600, key: K }
}

/// The node link Lee's laptop key signs at `s`'s head, for `n`.
fn node_link(s: &State, n: &Node, signer: u8) -> Link {
    let d = Draft {
        plane: PLANE.into(),
        root: s.root.clone(),
        owner: s.owner.clone(),
        chain: Some(s.chain.clone()),
        seq: s.seq + 1,
        prev: Some(s.hash.clone()),
        at: NOW,
        op: Op::Node { node: n.clone() },
        by: By::Device { kid: ed(signer).1.kid },
    };
    let sig = ed(signer).0.sign_raw(&d.bytes());
    d.signed(&sig, None)
}

#[test]
fn an_invite_round_trips_and_a_plain_token_has_none() {
    let (_, _, s) = lee();
    let i = invite(&s);
    assert_eq!(Invite::parse(&i.encode()).unwrap(), Some(i.clone()));
    assert_eq!(Invite::parse("flj_plain").unwrap(), None);
    for bad in ["flj_a.fc_b", "flj_a.fc_b.fr_c.soon.AAAA", "fln_a.fc_b.fr_c.1.AAAA", "flj_a.fc_b.fr_c.1.AAAA"] {
        assert!(Invite::parse(bad).is_err(), "{bad}");
    }
    // Neither the join token nor the key shows in Debug.
    let shown = format!("{i:?}");
    assert!(!shown.contains("flj_secret") && !shown.contains(&b64(&K)), "{shown}");
}

#[test]
fn only_the_invited_node_tags_its_card() {
    let (_, n) = node(5);
    let tag = card_tag(&K, &n);
    assert!(check_tag(&K, &n, &tag).is_ok());
    assert!(check_tag(&[7; 32], &n, &tag).is_err(), "another invite's key");
    let mut swapped = n.clone();
    swapped.pq = node(6).1.pq;
    assert!(check_tag(&K, &swapped, &tag).is_err(), "a card the plane changed");
    // The invite's ID is derived under its own domain, not a bare hash of K.
    let bare: String = Sha256::digest(K)[..16].iter().map(|b| format!("{b:02x}")).collect();
    assert_ne!(invite_id(&K), bare);
    assert_eq!(invite_id(&K).len(), 32);
}

#[test]
fn a_node_proves_the_link_its_invite_names() {
    let (versions, links, s) = lee();
    let (nk, n) = node(5);
    let l = node_link(&s, &n, 1);
    let proof = proof_for(&invite(&s), &n, &|b: &[u8]| Some(nk.sign_raw(b)), &versions, &links, &l, NOW).unwrap();
    // The proof signs the device chain's own bytes, under its header, and the full link checks.
    assert!(l.link.bytes().starts_with(chain::HEADER.as_bytes()));
    assert!(n.sign.verifies(&l.link.bytes(), &proof).is_ok());
    let mut full = l.clone();
    full.proof = Some(b64(&proof));
    let roots = chain::root_states(&versions, None, NOW).unwrap();
    let s2 = chain::check(Some(&s), &full, &roots, NOW).unwrap();
    assert_eq!(s2.nodes[0].node, n);
}

#[test]
fn a_node_proves_nothing_its_invite_doesnt_name() {
    let (versions, links, s) = lee();
    let (nk, n) = node(5);
    let i = invite(&s);
    let prove = |i: &Invite, n: &Node, l: &Link, now: i64| {
        proof_for(i, n, &|b: &[u8]| Some(nk.sign_raw(b)), &versions, &links, l, now)
            .map(|_| ())
            .map_err(|e| e.kind)
    };
    let l = node_link(&s, &n, 1);
    // Expired.
    assert_eq!(prove(&i, &n, &l, i.expires + 1), Err(ErrorKind::Pin));
    // Another chain, or another root.
    let mut other = i.clone();
    other.chain = "fc_bbbbbbbbbbbbbbbbbbbbbbbbbb".into();
    assert_eq!(prove(&other, &n, &l, NOW), Err(ErrorKind::Pin));
    let mut other = i.clone();
    other.root = "fr_bbbbbbbbbbbbbbbbbbbbbbbbbb".into();
    assert_eq!(prove(&other, &n, &l, NOW), Err(ErrorKind::Pin));
    // Another node's card, or this card changed.
    let (_, someone) = node(6);
    assert_eq!(prove(&i, &n, &node_link(&s, &someone, 1), NOW), Err(ErrorKind::Kind));
    // Not at the head.
    let mut behind = node_link(&s, &n, 1);
    behind.link.seq = 1;
    assert_eq!(prove(&i, &n, &behind, NOW), Err(ErrorKind::NotNext));
    // Dated too far from this node's clock.
    assert_eq!(prove(&i, &n, &l, NOW + CLOCK_SKEW + 1), Err(ErrorKind::Future));
    // Signed by a key that isn't a live device of the chain (the root admin's key on its own device would be: here,
    // a stranger).
    assert_eq!(prove(&i, &n, &node_link(&s, &n, 3), NOW), Err(ErrorKind::Signer));
}

#[test]
fn a_revoked_device_gets_no_proof() {
    let (versions, mut links, s) = lee();
    let roots = chain::root_states(&versions, None, NOW).unwrap();
    // Lee adds a second command line, then the first revokes it.
    let (k2, a2) = ed(2);
    let d = Draft {
        plane: PLANE.into(),
        root: s.root.clone(),
        owner: s.owner.clone(),
        chain: Some(s.chain.clone()),
        seq: 2,
        prev: Some(s.hash.clone()),
        at: NOW,
        op: Op::Add { device: Device { key: a2.clone(), kind: Kind::Cli, label: "desktop".into(), login: None } },
        by: By::Device { kid: ed(1).1.kid },
    };
    let bytes = d.bytes();
    let l2 = d.signed(&ed(1).0.sign_raw(&bytes), Some(&k2.sign_raw(&bytes)));
    let s2 = chain::check(Some(&s), &l2, &roots, NOW).unwrap();
    let d = Draft {
        plane: PLANE.into(),
        root: s.root.clone(),
        owner: s.owner.clone(),
        chain: Some(s.chain.clone()),
        seq: 3,
        prev: Some(s2.hash.clone()),
        at: NOW,
        op: Op::Revoke { kid: a2.kid.clone() },
        by: By::Device { kid: ed(1).1.kid },
    };
    let l3 = d.clone().signed(&ed(1).0.sign_raw(&d.bytes()), None);
    let s3 = chain::check(Some(&s2), &l3, &roots, NOW).unwrap();
    links.extend([l2, l3]);
    let (nk, n) = node(5);
    let by_revoked = node_link(&s3, &n, 2);
    let got = proof_for(&invite(&s3), &n, &|b: &[u8]| Some(nk.sign_raw(b)), &versions, &links, &by_revoked, NOW)
        .unwrap_err();
    assert_eq!(got.kind, ErrorKind::Signer);
}
