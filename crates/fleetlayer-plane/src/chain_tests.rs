use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

use super::*;
use crate::Key;
use crate::root::{By as RootBy, first, next_by_admin};

pub(crate) const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
const PERSON: &str = "p_lee";
pub(crate) const NOW: i64 = 1_765_000_000;
/// 32 bytes in base64url, as a plane's challenge is.
const CHALLENGE: &str = "Y2hhbGxlbmdlLWNoYWxsZW5nZS1jaGFsbGVuZ2UtMzI";

/// A key that signs links: an Ed25519 key (the command line, a node) or a P-256 one (an app's Secure Enclave key).
pub(crate) enum Signer {
    Ed(Key),
    P256(EcdsaKeyPair),
}

impl Signer {
    pub(crate) fn ed(seed: u8) -> Signer {
        Signer::Ed(Key::from_seed(&[seed; 32]))
    }

    pub(crate) fn p256() -> Signer {
        let rng = ring::rand::SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        Signer::P256(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap())
    }

    /// A P-256 key from its PKCS#8 document, as rcgen makes one for a test certificate.
    pub(crate) fn p256_from(pkcs8: &[u8]) -> Signer {
        let rng = ring::rand::SystemRandom::new();
        Signer::P256(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8, &rng).unwrap())
    }

    pub(crate) fn admin(&self) -> Admin {
        match self {
            Signer::Ed(k) => Admin::new(Alg::EdDSA, &k.public()).unwrap(),
            Signer::P256(p) => Admin::new(Alg::ES256, p.public_key().as_ref()).unwrap(),
        }
    }

    pub(crate) fn kid(&self) -> String {
        self.admin().kid
    }

    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        match self {
            Signer::Ed(k) => k.sign_raw(msg).to_vec(),
            Signer::P256(p) => p.sign(&ring::rand::SystemRandom::new(), msg).unwrap().as_ref().to_vec(),
        }
    }
}

/// A plane root of one admin (the CLI key of seed 1), then a second version adding a phone admin.
pub(crate) struct Plane {
    pub(crate) cli: Signer,
    pub(crate) phone: Signer,
    pub(crate) versions: Vec<root::Version>,
    pub(crate) roots: Vec<root::State>,
}

pub(crate) fn plane() -> Plane {
    let cli = Signer::ed(1);
    let phone = Signer::p256();
    let Signer::Ed(k) = &cli else { unreachable!() };
    let v1 = first(PLANE, &cli.admin(), &Key::from_seed(&[9; 32]).public(), NOW).sign(k);
    let s1 = root::check(None, &v1, NOW).unwrap();
    let v2 = next_by_admin(&s1, &cli.kid(), vec![cli.admin(), phone.admin()], NOW).sign(k);
    let versions = vec![v1, v2];
    let roots = root_states(&versions, Some(&s1.root), NOW).unwrap();
    assert!(matches!(versions[1].draft.by, RootBy::Admin { .. }));
    Plane { cli, phone, versions, roots }
}

pub(crate) fn device(s: &Signer, kind: Kind, label: &str) -> Device {
    Device { key: s.admin(), kind, label: label.into(), login: None }
}

#[allow(deprecated, reason = "a node still has a classic age key beside its post-quantum one")]
fn node_keys(seed: u8, name: &str) -> (Signer, Node) {
    let s = Signer::ed(seed);
    let node = Node {
        name: name.into(),
        sign: s.admin(),
        x25519: age::x25519::Identity::generate().to_public().to_string(),
        pq: age::pq::Identity::generate().to_public().to_string(),
        rented: false,
    };
    (s, node)
}

/// A draft following `before` (or the first link), on this plane's root.
pub(crate) fn draft(p: &Plane, owner: Owner, before: Option<&State>, op: Op, by: By) -> Draft {
    Draft {
        plane: PLANE.into(),
        root: p.roots[0].root.clone(),
        owner,
        chain: before.map(|s| s.chain.clone()),
        seq: before.map_or(1, |s| s.seq + 1),
        prev: before.map(|s| s.hash.clone()),
        at: NOW,
        op,
        by,
    }
}

pub(crate) fn sign(d: Draft, signer: &Signer, proof: Option<&Signer>) -> Link {
    let bytes = d.bytes();
    let sig = signer.sign(&bytes);
    let proof = proof.map(|s| s.sign(&bytes));
    d.signed(&sig, proof.as_deref())
}

pub(crate) fn person() -> Owner {
    Owner::Person { id: PERSON.into() }
}

pub(crate) fn admin_by(s: &Signer, version: u64) -> By {
    By::Admin { kid: s.kid(), root_version: version }
}

/// Lee's chain: the phone admin puts its own key on it (no separate proof), then adds Lee's Mac with the Mac's proof.
pub(crate) fn lee(p: &Plane) -> (Vec<Link>, State, Signer) {
    let l1 = sign(
        draft(
            p,
            person(),
            None,
            Op::Add { device: device(&p.phone, Kind::Phone, "Lee’s iPhone") },
            admin_by(&p.phone, 2),
        ),
        &p.phone,
        None,
    );
    let s1 = check(None, &l1, &p.roots, NOW).unwrap();
    let mac = Signer::p256();
    let l2 = sign(
        draft(
            p,
            person(),
            Some(&s1),
            Op::Add { device: device(&mac, Kind::Mac, "Mac mini") },
            By::Device { kid: p.phone.kid() },
        ),
        &p.phone,
        Some(&mac),
    );
    let s2 = check(Some(&s1), &l2, &p.roots, NOW).unwrap();
    (vec![l1, l2], s2, mac)
}

#[test]
fn a_chain_starts_with_a_root_admin_and_grows_by_its_own_devices() {
    let p = plane();
    let (links, s, mac) = lee(&p);
    assert!(s.chain.starts_with("fc_") && s.chain.len() == 29);
    assert_eq!(s.chain, chain_id(&links[0].link.bytes()));
    assert_eq!(s.seq, 2);
    assert_eq!(s.hash, links[1].hash());
    // The first device is vouched for by an admin, as every first device is: not marked. Nor what it adds.
    assert!(!s.device(&p.phone.kid()).unwrap().by_admin);
    assert_eq!(s.device(&p.phone.kid()).unwrap().added_by, p.phone.kid());
    assert!(!s.device(&mac.kid()).unwrap().by_admin);
    assert_eq!(s.device(&mac.kid()).unwrap().added_by, p.phone.kid());
    assert_eq!(s.admin_root_version, 2);
    assert_eq!(replay(&links, &p.roots, Some(&s.chain), NOW).unwrap(), s);
    let other = "fc_aaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert_eq!(replay(&links, &p.roots, Some(other), NOW).unwrap_err().kind, ErrorKind::Pin);
}

#[test]
fn a_link_round_trips_as_json_and_refuses_unknown_fields() {
    let p = plane();
    let (links, ..) = lee(&p);
    for l in &links {
        let v = serde_json::to_value(l).unwrap();
        assert_eq!(serde_json::from_value::<Link>(v.clone()).unwrap(), *l);
        let paths: [&[&str]; 6] = [
            &["extra"],
            &["link", "extra"],
            &["link", "op", "extra"],
            &["link", "op", "device", "extra"],
            &["link", "by", "extra"],
            &["link", "owner", "extra"],
        ];
        for path in paths {
            let mut bad = v.clone();
            let (last, parents) = path.split_last().unwrap();
            let mut at = &mut bad;
            for k in parents {
                at = &mut at[*k];
            }
            at.as_object_mut().unwrap().insert((*last).to_string(), json!(1));
            assert!(serde_json::from_value::<Link>(bad).is_err(), "{path:?}");
        }
    }
}

#[test]
fn the_first_link_must_be_a_root_admins_and_add_a_device_that_signs() {
    let p = plane();
    let cli2 = Signer::ed(2);
    // Signed by a device, not an admin.
    let d = draft(
        &p,
        person(),
        None,
        Op::Add { device: device(&cli2, Kind::Cli, "laptop") },
        By::Device { kid: cli2.kid() },
    );
    assert_eq!(check(None, &sign(d, &cli2, None), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    // A browser can't start a chain.
    let b = Signer::p256();
    let d = draft(&p, person(), None, Op::Add { device: device(&b, Kind::Browser, "Chrome") }, admin_by(&p.cli, 2));
    assert_eq!(check(None, &sign(d, &p.cli, Some(&b)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Kind);
    // An admin of version 1 who wasn't one: the phone joined in version 2.
    let d = draft(&p, person(), None, Op::Add { device: device(&cli2, Kind::Cli, "laptop") }, admin_by(&p.phone, 1));
    assert_eq!(check(None, &sign(d, &p.phone, Some(&cli2)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    // A root version there isn't.
    let d = draft(&p, person(), None, Op::Add { device: device(&cli2, Kind::Cli, "laptop") }, admin_by(&p.cli, 3));
    assert_eq!(check(None, &sign(d, &p.cli, Some(&cli2)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    // Without the new key's proof.
    let d = draft(&p, person(), None, Op::Add { device: device(&cli2, Kind::Cli, "laptop") }, admin_by(&p.cli, 2));
    assert_eq!(check(None, &sign(d, &p.cli, None), &p.roots, NOW).unwrap_err().kind, ErrorKind::Proof);
    // A proof by another key.
    let d = draft(&p, person(), None, Op::Add { device: device(&cli2, Kind::Cli, "laptop") }, admin_by(&p.cli, 2));
    let wrong = Signer::ed(3);
    assert_eq!(check(None, &sign(d, &p.cli, Some(&wrong)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Proof);
    // With it, fine.
    let d = draft(&p, person(), None, Op::Add { device: device(&cli2, Kind::Cli, "laptop") }, admin_by(&p.cli, 2));
    assert!(check(None, &sign(d, &p.cli, Some(&cli2)), &p.roots, NOW).is_ok());
}

#[test]
fn a_device_signs_with_its_kinds_algorithm() {
    let p = plane();
    let ed = Signer::ed(2);
    let d = draft(&p, person(), None, Op::Add { device: device(&ed, Kind::Phone, "phone") }, admin_by(&p.cli, 2));
    assert_eq!(check(None, &sign(d, &p.cli, Some(&ed)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Kind);
    let es = Signer::p256();
    let d = draft(&p, person(), None, Op::Add { device: device(&es, Kind::Cli, "cli") }, admin_by(&p.cli, 2));
    assert_eq!(check(None, &sign(d, &p.cli, Some(&es)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Kind);
}

#[test]
fn labels_are_bytes_with_nothing_hidden() {
    let p = plane();
    let ok = |label: &str| {
        let c = Signer::ed(2);
        let d = draft(&p, person(), None, Op::Add { device: device(&c, Kind::Cli, label) }, admin_by(&p.cli, 2));
        check(None, &sign(d, &p.cli, Some(&c)), &p.roots, NOW).map(|_| ()).map_err(|e| e.kind)
    };
    assert_eq!(ok("Lee’s iPhone"), Ok(()));
    assert_eq!(ok(&"é".repeat(32)), Ok(()));
    assert_eq!(ok(&"é".repeat(33)), Err(ErrorKind::Malformed));
    for bad in ["", " lee", "lee\n", "a\u{202e}b", "a\u{200b}b"] {
        assert_eq!(ok(bad), Err(ErrorKind::Malformed), "{bad:?}");
    }
}

#[test]
fn links_follow_in_order_and_never_fork() {
    let p = plane();
    let (links, s, mac) = lee(&p);
    let c = Signer::ed(4);
    let next = |f: &dyn Fn(&mut Draft)| {
        let mut d = draft(
            &p,
            person(),
            Some(&s),
            Op::Add { device: device(&c, Kind::Cli, "cli") },
            By::Device { kid: mac.kid() },
        );
        f(&mut d);
        check(Some(&s), &sign(d, &mac, Some(&c)), &p.roots, NOW).map(|_| ()).map_err(|e| e.kind)
    };
    assert_eq!(next(&|_| {}), Ok(()));
    assert_eq!(next(&|d| d.seq += 1), Err(ErrorKind::NotNext));
    assert_eq!(next(&|d| d.prev = Some("0".repeat(64))), Err(ErrorKind::NotNext));
    assert_eq!(next(&|d| d.chain = Some("fc_aaaaaaaaaaaaaaaaaaaaaaaaaa".into())), Err(ErrorKind::NotNext));
    assert_eq!(next(&|d| d.owner = Owner::Person { id: "p_kim".into() }), Err(ErrorKind::NotNext));
    assert_eq!(next(&|d| d.at = NOW - 1), Err(ErrorKind::NotNext));
    assert_eq!(next(&|d| d.at = NOW + SKEW_SECS + 1), Err(ErrorKind::Future));

    // A verifier that saw link 2 refuses a shorter chain, and another link 2.
    let pin = (s.chain.as_str(), 2, s.hash.as_str());
    check_pin(pin, &links, &s).unwrap();
    let s1 = replay(&links[..1], &p.roots, None, NOW).unwrap();
    assert_eq!(check_pin(pin, &links[..1], &s1).unwrap_err().kind, ErrorKind::Pin);
    let other = Signer::p256();
    let fork = sign(
        draft(
            &p,
            person(),
            Some(&s1),
            Op::Add { device: device(&other, Kind::Mac, "Mac mini") },
            By::Device { kid: p.phone.kid() },
        ),
        &p.phone,
        Some(&other),
    );
    let forked = vec![links[0].clone(), fork];
    let sf = replay(&forked, &p.roots, None, NOW).unwrap();
    assert_eq!(check_pin(pin, &forked, &sf).unwrap_err().kind, ErrorKind::Pin);
}

#[test]
fn a_revoked_device_signs_nothing_and_never_comes_back() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    // The Mac revokes the phone (a stolen phone, say).
    let l = sign(
        draft(&p, person(), Some(&s), Op::Revoke { kid: p.phone.kid() }, By::Device { kid: mac.kid() }),
        &mac,
        None,
    );
    let s3 = check(Some(&s), &l, &p.roots, NOW).unwrap();
    assert!(s3.device(&p.phone.kid()).is_none());
    // The phone can't sign after it.
    let c = Signer::ed(5);
    let d = draft(
        &p,
        person(),
        Some(&s3),
        Op::Add { device: device(&c, Kind::Cli, "cli") },
        By::Device { kid: p.phone.kid() },
    );
    assert_eq!(check(Some(&s3), &sign(d, &p.phone, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    // Nor be added again, even by an admin.
    let d =
        draft(&p, person(), Some(&s3), Op::Add { device: device(&p.phone, Kind::Phone, "back") }, admin_by(&p.cli, 2));
    assert_eq!(
        check(Some(&s3), &sign(d, &p.cli, Some(&p.phone)), &p.roots, NOW).unwrap_err().kind,
        ErrorKind::Duplicate
    );
    // A revoke carries no proof.
    let d = draft(&p, person(), Some(&s), Op::Revoke { kid: p.phone.kid() }, By::Device { kid: mac.kid() });
    assert_eq!(check(Some(&s), &sign(d, &mac, Some(&mac)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Proof);
}

#[test]
fn admin_links_never_name_an_older_root_version() {
    let p = plane();
    let (_, s, _) = lee(&p);
    assert_eq!(s.admin_root_version, 2);
    let c = Signer::ed(6);
    let d = draft(&p, person(), Some(&s), Op::Add { device: device(&c, Kind::Cli, "cli") }, admin_by(&p.cli, 1));
    assert_eq!(check(Some(&s), &sign(d, &p.cli, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    let d = draft(&p, person(), Some(&s), Op::Add { device: device(&c, Kind::Cli, "cli") }, admin_by(&p.cli, 2));
    let s3 = check(Some(&s), &sign(d, &p.cli, Some(&c)), &p.roots, NOW).unwrap();
    assert!(s3.device(&c.kid()).unwrap().by_admin);
}

#[test]
fn browsers_and_nodes_never_sign_links() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    let b = Signer::p256();
    let l = sign(
        draft(
            &p,
            person(),
            Some(&s),
            Op::Add { device: device(&b, Kind::Browser, "Chrome") },
            By::Device { kid: mac.kid() },
        ),
        &mac,
        Some(&b),
    );
    let s3 = check(Some(&s), &l, &p.roots, NOW).unwrap();
    let c = Signer::ed(7);
    let d =
        draft(&p, person(), Some(&s3), Op::Add { device: device(&c, Kind::Cli, "cli") }, By::Device { kid: b.kid() });
    assert_eq!(check(Some(&s3), &sign(d, &b, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    assert!(s3.login_key(&b.kid()).is_none());

    let (ns, node) = node_keys(8, "build");
    let l = sign(draft(&p, person(), Some(&s3), Op::Node { node }, By::Device { kid: mac.kid() }), &mac, Some(&ns));
    let s4 = check(Some(&s3), &l, &p.roots, NOW).unwrap();
    assert!(s4.node(&ns.kid()).is_some());
    let d =
        draft(&p, person(), Some(&s4), Op::Add { device: device(&c, Kind::Cli, "cli") }, By::Device { kid: ns.kid() });
    assert_eq!(check(Some(&s4), &sign(d, &ns, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    assert!(s4.login_key(&ns.kid()).is_none());
}

#[test]
fn nodes_need_their_own_proof_and_unique_names() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    let (ns, node) = node_keys(8, "build");
    let d = draft(&p, person(), Some(&s), Op::Node { node: node.clone() }, By::Device { kid: mac.kid() });
    assert_eq!(check(Some(&s), &sign(d, &mac, None), &p.roots, NOW).unwrap_err().kind, ErrorKind::Proof);
    let l = sign(draft(&p, person(), Some(&s), Op::Node { node }, By::Device { kid: mac.kid() }), &mac, Some(&ns));
    let s3 = check(Some(&s), &l, &p.roots, NOW).unwrap();
    let (ns2, node2) = node_keys(10, "build");
    let d = draft(&p, person(), Some(&s3), Op::Node { node: node2 }, By::Device { kid: mac.kid() });
    assert_eq!(check(Some(&s3), &sign(d, &mac, Some(&ns2)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Duplicate);
    // Dropped, its name is free again and its key gone for good.
    let l =
        sign(draft(&p, person(), Some(&s3), Op::DropNode { kid: ns.kid() }, By::Device { kid: mac.kid() }), &mac, None);
    let s4 = check(Some(&s3), &l, &p.roots, NOW).unwrap();
    let (ns2, node2) = node_keys(10, "build");
    let l =
        sign(draft(&p, person(), Some(&s4), Op::Node { node: node2 }, By::Device { kid: mac.kid() }), &mac, Some(&ns2));
    let s5 = check(Some(&s4), &l, &p.roots, NOW).unwrap();
    let (_, mut again) = node_keys(8, "other");
    again.sign = ns.admin();
    let d = draft(&p, person(), Some(&s5), Op::Node { node: again }, By::Device { kid: mac.kid() });
    assert_eq!(check(Some(&s5), &sign(d, &mac, Some(&ns)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Duplicate);
}

#[test]
fn the_plane_chain_holds_nodes_signed_by_root_admins_only() {
    let p = plane();
    let (ns, node) = node_keys(8, "ci");
    let l1 = sign(draft(&p, Owner::Plane {}, None, Op::Node { node }, admin_by(&p.cli, 2)), &p.cli, Some(&ns));
    let s1 = check(None, &l1, &p.roots, NOW).unwrap();
    let c = Signer::ed(11);
    let d =
        draft(&p, Owner::Plane {}, Some(&s1), Op::Add { device: device(&c, Kind::Cli, "cli") }, admin_by(&p.cli, 2));
    assert_eq!(check(Some(&s1), &sign(d, &p.cli, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Kind);
    let d = draft(&p, Owner::Plane {}, Some(&s1), Op::DropNode { kid: ns.kid() }, By::Device { kid: ns.kid() });
    assert_eq!(check(Some(&s1), &sign(d, &ns, None), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    // And a person's chain can't start with a node.
    let (ns2, node2) = node_keys(12, "ci2");
    let d = draft(&p, person(), None, Op::Node { node: node2 }, admin_by(&p.cli, 2));
    assert_eq!(check(None, &sign(d, &p.cli, Some(&ns2)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Kind);
}

#[test]
fn a_device_rotates_only_its_own_key() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    let new = Signer::p256();
    // The phone can't rotate the Mac's key.
    let d = draft(
        &p,
        person(),
        Some(&s),
        Op::Rotate { old: mac.kid(), device: device(&new, Kind::Mac, "Mac mini") },
        By::Device { kid: p.phone.kid() },
    );
    assert_eq!(check(Some(&s), &sign(d, &p.phone, Some(&new)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    // Nor change its kind.
    let d = draft(
        &p,
        person(),
        Some(&s),
        Op::Rotate { old: mac.kid(), device: device(&new, Kind::Phone, "Mac mini") },
        By::Device { kid: mac.kid() },
    );
    assert_eq!(check(Some(&s), &sign(d, &mac, Some(&new)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Kind);
    let d = draft(
        &p,
        person(),
        Some(&s),
        Op::Rotate { old: mac.kid(), device: device(&new, Kind::Mac, "Mac mini") },
        By::Device { kid: mac.kid() },
    );
    let s3 = check(Some(&s), &sign(d, &mac, Some(&new)), &p.roots, NOW).unwrap();
    assert!(s3.device(&mac.kid()).is_none() && s3.device(&new.kid()).is_some());
    assert!(s3.gone.contains(&mac.kid()));
    assert_eq!(s3.devices.len(), 2);
}

#[test]
fn a_device_signs_in_with_its_signing_or_login_key() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    let login = Signer::p256();
    let phone2 = Signer::p256();
    let mut dev = device(&phone2, Kind::Phone, "Pixel");
    dev.login = Some(login.admin());
    let d = draft(&p, person(), Some(&s), Op::Add { device: dev.clone() }, By::Device { kid: mac.kid() });
    // Without the login key's own proof, refused: nobody names someone else's key as their login key.
    assert_eq!(
        check(Some(&s), &sign(d.clone(), &mac, Some(&phone2)), &p.roots, NOW).unwrap_err().kind,
        ErrorKind::Proof
    );
    let bytes = d.bytes();
    let l = d.signed_with_login(&mac.sign(&bytes), Some(&phone2.sign(&bytes)), &login.sign(&bytes));
    let s3 = check(Some(&s), &l, &p.roots, NOW).unwrap();
    let ch = CHALLENGE;
    let other = "b3RoZXItY2hhbGxlbmdlLW90aGVyLWNoYWxsZW5nZSE";
    for k in [&login, &phone2, &mac] {
        let sig = k.sign(&login_bytes(PLANE, &s3.root, &s3.chain, &k.kid(), ch, "Pixel"));
        assert!(check_login(&s3, &k.kid(), ch, "Pixel", &sig).is_ok());
        // Another challenge, label or key's ID doesn't verify.
        assert_eq!(check_login(&s3, &k.kid(), other, "Pixel", &sig).unwrap_err().kind, ErrorKind::Signature);
        assert_eq!(check_login(&s3, &k.kid(), ch, "Pixel 9", &sig).unwrap_err().kind, ErrorKind::Signature);
        assert_eq!(check_login(&s3, &k.kid(), "short", "Pixel", &sig).unwrap_err().kind, ErrorKind::Malformed);
    }
    // A login key can't sign links.
    let c = Signer::ed(13);
    let d = draft(
        &p,
        person(),
        Some(&s3),
        Op::Add { device: device(&c, Kind::Cli, "cli") },
        By::Device { kid: login.kid() },
    );
    assert_eq!(check(Some(&s3), &sign(d, &login, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
    // Revoking the device ends its login key too, for good.
    let l = sign(
        draft(&p, person(), Some(&s3), Op::Revoke { kid: phone2.kid() }, By::Device { kid: mac.kid() }),
        &mac,
        None,
    );
    let s4 = check(Some(&s3), &l, &p.roots, NOW).unwrap();
    assert!(s4.login_key(&login.kid()).is_none());
    assert!(s4.gone.contains(&login.kid()));
    // A command line has no separate login key.
    let mut dev = device(&c, Kind::Cli, "cli");
    dev.login = Some(Signer::p256().admin());
    let d = draft(&p, person(), Some(&s4), Op::Add { device: dev }, By::Device { kid: mac.kid() });
    assert_eq!(check(Some(&s4), &sign(d, &mac, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Kind);
}

#[test]
fn limits_hold() {
    let p = plane();
    let (_, mut s, mac) = lee(&p);
    while s.devices.len() < MAX_DEVICES {
        let c = Signer::ed(u8::try_from(100 + s.devices.len()).unwrap());
        let l = sign(
            draft(
                &p,
                person(),
                Some(&s),
                Op::Add { device: device(&c, Kind::Cli, "cli") },
                By::Device { kid: mac.kid() },
            ),
            &mac,
            Some(&c),
        );
        s = check(Some(&s), &l, &p.roots, NOW).unwrap();
    }
    let c = Signer::ed(200);
    let d =
        draft(&p, person(), Some(&s), Op::Add { device: device(&c, Kind::Cli, "cli") }, By::Device { kid: mac.kid() });
    assert_eq!(check(Some(&s), &sign(d, &mac, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Limit);
}

#[test]
fn the_signed_bytes_are_the_documented_lines() {
    let d = Draft {
        plane: PLANE.into(),
        root: "fr_abcdefghijklmnopqrstuvwxyz".into(),
        owner: person(),
        chain: Some("fc_abcdefghijklmnopqrstuvwxyz".into()),
        seq: 2,
        prev: Some("ab".repeat(32)),
        at: NOW,
        op: Op::Revoke { kid: "aaaabbbbccccdddd".into() },
        by: By::Device { kid: "eeeeffffgggghhhh".into() },
    };
    let want = format!(
        "fleetlayer device chain v1\nplane 29:{PLANE}\nroot 29:fr_abcdefghijklmnopqrstuvwxyz\nowner 12:person p_lee\n\
         chain 29:fc_abcdefghijklmnopqrstuvwxyz\nseq 1:2\nprev 64:{}\nat 10:{NOW}\nop 6:revoke\n\
         kid 16:aaaabbbbccccdddd\nby 23:device eeeeffffgggghhhh\n",
        "ab".repeat(32)
    );
    assert_eq!(String::from_utf8(d.bytes()).unwrap(), want);
}

/// Prints the vectors the phone app checks (`device-chain-vectors.json`): chains that hold, each with where it leaves
/// the chain, and cases refused, each with its error kind. `scripts/on-dev test -p fleetlayer-plane -- fixture_for_the_phone
/// --ignored --nocapture`. P-256 and age keys are random, so each run prints different vectors that check the same;
/// `the_vectors_for_the_phone_still_check` checks the copy kept in the repository.
#[test]
#[ignore = "writes a fixture for the phone app's tests"]
fn fixture_for_the_phone() {
    let p = plane();
    let (links, s, mac) = lee(&p);

    let mut refused: Vec<Value> = vec![];
    let mut refuse = |name: &str, chain: Vec<Link>, kind: ErrorKind| {
        let got = replay(&chain, &p.roots, None, NOW).unwrap_err().kind;
        assert_eq!(got, kind, "{name}");
        refused.push(json!({"name": name, "links": chain, "error": kind}));
    };
    let c = Signer::ed(20);
    let add_cli = |s: &State, by: &Signer| {
        draft(&p, person(), Some(s), Op::Add { device: device(&c, Kind::Cli, "cli") }, By::Device { kid: by.kid() })
    };
    let mut bad_seq = add_cli(&s, &mac);
    bad_seq.seq += 1;
    refuse("bad seq", [links.clone(), vec![sign(bad_seq, &mac, Some(&c))]].concat(), ErrorKind::NotNext);
    let b = Signer::p256();
    let with_browser = sign(
        draft(
            &p,
            person(),
            Some(&s),
            Op::Add { device: device(&b, Kind::Browser, "Chrome") },
            By::Device { kid: mac.kid() },
        ),
        &mac,
        Some(&b),
    );
    let sb = check(Some(&s), &with_browser, &p.roots, NOW).unwrap();
    refuse(
        "wrong-kind signer",
        [links.clone(), vec![with_browser.clone(), sign(add_cli(&sb, &b), &b, Some(&c))]].concat(),
        ErrorKind::Signer,
    );
    let revoke = sign(
        draft(&p, person(), Some(&s), Op::Revoke { kid: mac.kid() }, By::Device { kid: p.phone.kid() }),
        &p.phone,
        None,
    );
    let sr = check(Some(&s), &revoke, &p.roots, NOW).unwrap();
    refuse(
        "revoked signer",
        [links.clone(), vec![revoke.clone(), sign(add_cli(&sr, &mac), &mac, Some(&c))]].concat(),
        ErrorKind::Signer,
    );
    let mut tampered = links.clone();
    if let Op::Add { device } = &mut tampered[1].link.op {
        device.label = "Mac Pro".into();
    }
    refuse("bad signature", tampered, ErrorKind::Signature);
    refuse("missing proof", [links.clone(), vec![sign(add_cli(&s, &mac), &mac, None)]].concat(), ErrorKind::Proof);
    let mut long = links.clone();
    let mut sl = s.clone();
    while sl.devices.len() < MAX_DEVICES {
        let k = Signer::ed(u8::try_from(100 + sl.devices.len()).unwrap());
        let l = sign(
            draft(
                &p,
                person(),
                Some(&sl),
                Op::Add { device: device(&k, Kind::Cli, "cli") },
                By::Device { kid: mac.kid() },
            ),
            &mac,
            Some(&k),
        );
        sl = check(Some(&sl), &l, &p.roots, NOW).unwrap();
        long.push(l);
    }
    long.push(sign(add_cli(&sl, &mac), &mac, Some(&c)));
    refuse("over the device limit", long, ErrorKind::Limit);

    // Pins: rolled back and forked, against the chain above.
    let s1 = replay(&links[..1], &p.roots, None, NOW).unwrap();
    let other = Signer::p256();
    let fork = sign(
        draft(
            &p,
            person(),
            Some(&s1),
            Op::Add { device: device(&other, Kind::Mac, "Mac mini") },
            By::Device { kid: p.phone.kid() },
        ),
        &p.phone,
        Some(&other),
    );
    let pin = json!({"chain": s.chain, "seq": 2, "hash": s.hash});
    let pins = json!([
        {"name": "rollback", "pin": pin, "links": &links[..1], "error": ErrorKind::Pin},
        {"name": "fork", "pin": pin, "links": [links[0].clone(), fork], "error": ErrorKind::Pin},
    ]);

    let (ns, node) = node_keys(21, "build");
    let with_node =
        sign(draft(&p, person(), Some(&sr), Op::Node { node }, By::Device { kid: p.phone.kid() }), &p.phone, Some(&ns));
    let full = [links.clone(), vec![revoke, with_node]].concat();
    let sf = replay(&full, &p.roots, None, NOW).unwrap();
    let ch = CHALLENGE;
    let login_sig = p.phone.sign(&login_bytes(PLANE, &sf.root, &sf.chain, &p.phone.kid(), ch, "Lee’s iPhone"));
    check_login(&sf, &p.phone.kid(), ch, "Lee’s iPhone", &login_sig).unwrap();

    // Labels: a refused one inside each end of every hidden range, and an accepted one just outside it.
    let around = |c: u32| char::from_u32(c).map(|c| format!("a{c}b"));
    let mut bad_labels = vec![];
    let mut good_labels = vec![];
    for &(lo, hi) in HIDDEN {
        bad_labels.extend([around(lo), around(hi)].into_iter().flatten());
        for c in [lo.checked_sub(1), hi.checked_add(1)].into_iter().flatten() {
            if let Some(l) = around(c).filter(|l| shown_safely(l)) {
                good_labels.push(l);
            }
        }
    }
    assert!(bad_labels.iter().all(|l| !shown_safely(l)));

    let out = json!({
        "about": "Device chain vectors (fleetlayer_plane::chain, docs/device-chains.md). Written by chain_tests.rs fixture_for_the_phone.",
        "now": NOW,
        "rootVersions": p.versions,
        "valid": [
            {"name": "phone admin starts, adds a Mac", "links": links, "state": s},
            {"name": "then revokes the Mac and adds a node", "links": full, "state": sf, "bytes": full.iter().map(|l| String::from_utf8(l.link.bytes()).unwrap()).collect::<Vec<_>>()},
        ],
        "refused": refused,
        "pins": pins,
        "labels": {"unicode": "15.1.0", "hidden": HIDDEN, "refused": bad_labels, "accepted": good_labels},
        "login": {"chain": sf.chain, "kid": p.phone.kid(), "challenge": ch, "label": "Lee’s iPhone", "bytes": String::from_utf8(login_bytes(PLANE, &sf.root, &sf.chain, &p.phone.kid(), ch, "Lee’s iPhone")).unwrap(), "sig": b64(&login_sig)},
    });
    // Printed rather than written, since the tests run on a build server: copy what's between the markers into
    // crates/fleetlayer-plane/tests/fixtures/device-chain-vectors.json and the app's test resources.
    println!(
        "BEGIN device-chain-vectors.json\n{}\nEND device-chain-vectors.json",
        serde_json::to_string_pretty(&out).unwrap()
    );
}

/// The vectors kept for the phone app still check here, so the two sides can't drift.
#[test]
fn the_vectors_for_the_phone_still_check() {
    let v: Value = serde_json::from_str(include_str!("../tests/fixtures/device-chain-vectors.json"))
        .expect("the vectors are JSON");
    let now = v["now"].as_i64().unwrap();
    let versions: Vec<root::Version> = serde_json::from_value(v["rootVersions"].clone()).unwrap();
    let roots = root_states(&versions, None, now).unwrap();
    let links = |c: &Value| serde_json::from_value::<Vec<Link>>(c["links"].clone()).unwrap();
    for c in v["valid"].as_array().unwrap() {
        let ls = links(c);
        let s = replay(&ls, &roots, None, now).unwrap();
        assert_eq!(serde_json::to_value(&s).unwrap(), c["state"], "{}", c["name"]);
        if let Some(bytes) = c["bytes"].as_array() {
            for (l, b) in ls.iter().zip(bytes) {
                assert_eq!(String::from_utf8(l.link.bytes()).unwrap(), b.as_str().unwrap());
            }
        }
    }
    for c in v["refused"].as_array().unwrap() {
        let kind: ErrorKind = serde_json::from_value(c["error"].clone()).unwrap();
        assert_eq!(replay(&links(c), &roots, None, now).unwrap_err().kind, kind, "{}", c["name"]);
    }
    for c in v["pins"].as_array().unwrap() {
        let ls = links(c);
        let s = replay(&ls, &roots, None, now).unwrap();
        let pin = &c["pin"];
        let got = check_pin(
            (pin["chain"].as_str().unwrap(), pin["seq"].as_u64().unwrap(), pin["hash"].as_str().unwrap()),
            &ls,
            &s,
        );
        assert_eq!(got.unwrap_err().kind, ErrorKind::Pin, "{}", c["name"]);
    }
    let labels = &v["labels"];
    assert_eq!(
        serde_json::to_value(HIDDEN).unwrap(),
        labels["hidden"],
        "the hidden ranges are frozen: a change is a new format"
    );
    for l in labels["refused"].as_array().unwrap() {
        assert!(!shown_safely(l.as_str().unwrap()), "{l}");
    }
    for l in labels["accepted"].as_array().unwrap() {
        assert!(shown_safely(l.as_str().unwrap()), "{l}");
    }
    let login = &v["login"];
    let full = links(&v["valid"][1]);
    let s = replay(&full, &roots, None, now).unwrap();
    let (kid, ch, label) =
        (login["kid"].as_str().unwrap(), login["challenge"].as_str().unwrap(), login["label"].as_str().unwrap());
    assert_eq!(String::from_utf8(login_bytes(&s.plane, &s.root, &s.chain, kid, ch, label)).unwrap(), login["bytes"]);
    check_login(&s, kid, ch, label, &unb64(login["sig"].as_str().unwrap()).unwrap()).unwrap();
}

#[test]
fn an_admins_later_device_stays_marked_through_what_it_adds() {
    let p = plane();
    let (_, s, _) = lee(&p);
    // A root admin adds X after the first link: marked.
    let x = Signer::ed(30);
    let l = sign(
        draft(&p, person(), Some(&s), Op::Add { device: device(&x, Kind::Cli, "x") }, admin_by(&p.cli, 2)),
        &p.cli,
        Some(&x),
    );
    let s3 = check(Some(&s), &l, &p.roots, NOW).unwrap();
    assert!(s3.device(&x.kid()).unwrap().by_admin);
    // X adds Y, then revokes itself: Y keeps the mark.
    let y = Signer::ed(31);
    let l = sign(
        draft(&p, person(), Some(&s3), Op::Add { device: device(&y, Kind::Cli, "y") }, By::Device { kid: x.kid() }),
        &x,
        Some(&y),
    );
    let s4 = check(Some(&s3), &l, &p.roots, NOW).unwrap();
    let l = sign(draft(&p, person(), Some(&s4), Op::Revoke { kid: x.kid() }, By::Device { kid: x.kid() }), &x, None);
    let s5 = check(Some(&s4), &l, &p.roots, NOW).unwrap();
    let y_live = s5.device(&y.kid()).unwrap();
    assert!(y_live.by_admin);
    assert_eq!(y_live.added_by, x.kid());
    // Rotating keeps it too.
    let y2 = Signer::ed(32);
    let l = sign(
        draft(
            &p,
            person(),
            Some(&s5),
            Op::Rotate { old: y.kid(), device: device(&y2, Kind::Cli, "y") },
            By::Device { kid: y.kid() },
        ),
        &y,
        Some(&y2),
    );
    assert!(check(Some(&s5), &l, &p.roots, NOW).unwrap().device(&y2.kid()).unwrap().by_admin);
}

#[test]
fn an_admin_removed_from_the_root_signs_nothing_dated_after() {
    // v1 (CLI) and v2 (CLI and phone) at NOW, v3 (the phone alone) at NOW + 100.
    let p = plane();
    let Signer::P256(_) = &p.phone else { unreachable!() };
    let d3 = next_by_admin(&p.roots[1], &p.phone.kid(), vec![p.phone.admin()], NOW + 100);
    let v3 = d3.clone().with_signature(&p.phone.sign(&d3.bytes()));
    let mut versions = p.versions.clone();
    versions.push(v3);
    let roots = root_states(&versions, None, NOW + 300).unwrap();
    let c = Signer::ed(33);
    let at = |t: i64| {
        let mut d = draft(&p, person(), None, Op::Add { device: device(&c, Kind::Cli, "cli") }, admin_by(&p.cli, 2));
        d.at = t;
        check(None, &sign(d, &p.cli, Some(&c)), &roots, NOW + 300).map(|_| ()).map_err(|e| e.kind)
    };
    assert_eq!(at(NOW + 50), Ok(()));
    assert_eq!(at(NOW + 100), Err(ErrorKind::Signer));
    assert_eq!(at(NOW + 200), Err(ErrorKind::Signer));
}

#[test]
fn a_rotate_never_brings_an_old_key_back() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    // To the same key.
    let d = draft(
        &p,
        person(),
        Some(&s),
        Op::Rotate { old: mac.kid(), device: device(&mac, Kind::Mac, "Mac mini") },
        By::Device { kid: mac.kid() },
    );
    assert_eq!(check(Some(&s), &sign(d, &mac, Some(&mac)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Duplicate);
    // With the old key as the new login key.
    let new = Signer::p256();
    let mut dev = device(&new, Kind::Mac, "Mac mini");
    dev.login = Some(mac.admin());
    let d = draft(&p, person(), Some(&s), Op::Rotate { old: mac.kid(), device: dev }, By::Device { kid: mac.kid() });
    let bytes = d.bytes();
    let l = d.signed_with_login(&mac.sign(&bytes), Some(&new.sign(&bytes)), &mac.sign(&bytes));
    assert_eq!(check(Some(&s), &l, &p.roots, NOW).unwrap_err().kind, ErrorKind::Duplicate);
    // An admin can't rotate a device's key: only the device itself.
    let d = draft(
        &p,
        person(),
        Some(&s),
        Op::Rotate { old: mac.kid(), device: device(&new, Kind::Mac, "Mac mini") },
        admin_by(&p.cli, 2),
    );
    assert_eq!(check(Some(&s), &sign(d, &p.cli, Some(&new)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Signer);
}

#[test]
fn a_key_signing_its_own_link_carries_no_proof_and_links_stay_on_their_plane() {
    let p = plane();
    let d =
        draft(&p, person(), None, Op::Add { device: device(&p.phone, Kind::Phone, "phone") }, admin_by(&p.phone, 2));
    assert_eq!(check(None, &sign(d, &p.phone, Some(&p.phone)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Proof);
    let c = Signer::ed(34);
    let mut d = draft(&p, person(), None, Op::Add { device: device(&c, Kind::Cli, "cli") }, admin_by(&p.cli, 2));
    d.plane = "fp_bbbbbbbbbbbbbbbbbbbbbbbbbb".into();
    assert_eq!(check(None, &sign(d, &p.cli, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::NotNext);
    let mut d = draft(&p, person(), None, Op::Add { device: device(&c, Kind::Cli, "cli") }, admin_by(&p.cli, 2));
    d.root = "fr_bbbbbbbbbbbbbbbbbbbbbbbbbb".into();
    assert_eq!(check(None, &sign(d, &p.cli, Some(&c)), &p.roots, NOW).unwrap_err().kind, ErrorKind::NotNext);
}

#[test]
fn a_verifier_gets_the_chain_it_asked_for() {
    let p = plane();
    let (links, s, _) = lee(&p);
    assert!(replay_for(&links, &p.roots, &person(), None, NOW).is_ok());
    let kim = Owner::Person { id: "p_kim".into() };
    assert_eq!(replay_for(&links, &p.roots, &kim, None, NOW).unwrap_err().kind, ErrorKind::Pin);
    // A pin checked against links that aren't the state's.
    let s1 = replay(&links[..1], &p.roots, None, NOW).unwrap();
    assert_eq!(check_pin((&s.chain, 1, &s1.hash), &links, &s1).unwrap_err().kind, ErrorKind::Pin);
}

#[test]
fn a_nodes_fields_are_refused_unknown_or_spelt_another_way() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    let (ns, node) = node_keys(35, "build");
    let l = sign(
        draft(&p, person(), Some(&s), Op::Node { node: node.clone() }, By::Device { kid: mac.kid() }),
        &mac,
        Some(&ns),
    );
    let mut v = serde_json::to_value(&l).unwrap();
    v["link"]["op"]["node"]["extra"] = json!(1);
    assert!(serde_json::from_value::<Link>(v).is_err());
    let mut upper = node;
    upper.pq = upper.pq.to_uppercase();
    let d = draft(&p, person(), Some(&s), Op::Node { node: upper }, By::Device { kid: mac.kid() });
    assert_eq!(check(Some(&s), &sign(d, &mac, Some(&ns)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Malformed);
}

#[test]
fn the_hidden_ranges_are_sorted_and_apart() {
    assert!(HIDDEN.iter().all(|&(lo, hi)| lo <= hi));
    assert!(HIDDEN.windows(2).all(|w| w[0].1 + 1 < w[1].0));
}

#[test]
fn labels_hide_no_line_breaks_or_blanks() {
    // Line separators, Hangul and Braille blanks, variation selectors, tags, the grapheme joiner, and format
    // characters (Cf) the old list missed: Khmer's invisible vowels, Mongolian selectors, shorthand and musical
    // format controls, bidi isolates, the zero-width joiner.
    for bad in [
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{3164}b",
        "a\u{fe0f}b",
        "a\u{e0041}b",
        "a\u{034f}b",
        "\u{2800}",
        "a\u{17b4}b",
        "a\u{17b5}b",
        "a\u{180b}b",
        "a\u{180f}b",
        "a\u{1bca0}b",
        "a\u{1d173}b",
        "a\u{2066}b",
        "a\u{200d}b",
    ] {
        assert!(!shown_safely(bad), "{bad:?}");
    }
    assert!(shown_safely("Lee’s iPhone ✓"));
}

#[test]
fn a_chain_holds_at_most_its_nodes() {
    let p = plane();
    let (ns, node) = node_keys(36, "n0");
    let mut s = check(
        None,
        &sign(draft(&p, Owner::Plane {}, None, Op::Node { node }, admin_by(&p.cli, 2)), &p.cli, Some(&ns)),
        &p.roots,
        NOW,
    )
    .unwrap();
    let mut i: u32 = 1;
    while s.nodes.len() < MAX_NODES {
        let k = Signer::Ed(Key::from_seed(&{
            let mut seed = [7u8; 32];
            seed[..4].copy_from_slice(&i.to_be_bytes());
            seed
        }));
        let node = Node { name: format!("n{i}"), sign: k.admin(), ..node_keys(36, "x").1 };
        let l = sign(draft(&p, Owner::Plane {}, Some(&s), Op::Node { node }, admin_by(&p.cli, 2)), &p.cli, Some(&k));
        s = check(Some(&s), &l, &p.roots, NOW).unwrap();
        i += 1;
    }
    let k = Signer::ed(37);
    let node = Node { name: "last".into(), sign: k.admin(), ..node_keys(36, "x").1 };
    let d = draft(&p, Owner::Plane {}, Some(&s), Op::Node { node }, admin_by(&p.cli, 2));
    assert_eq!(check(Some(&s), &sign(d, &p.cli, Some(&k)), &p.roots, NOW).unwrap_err().kind, ErrorKind::Limit);
}

#[test]
fn nodes_carry_the_admin_mark_as_devices_do() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    // Added by Lee's own Mac: unmarked.
    let (n1, node1) = node_keys(40, "home");
    let l =
        sign(draft(&p, person(), Some(&s), Op::Node { node: node1 }, By::Device { kid: mac.kid() }), &mac, Some(&n1));
    let s3 = check(Some(&s), &l, &p.roots, NOW).unwrap();
    let live = s3.node(&n1.kid()).unwrap();
    assert!(!live.by_admin);
    assert_eq!((live.seq, live.added_by.as_str()), (3, mac.kid().as_str()));
    // Added by a root admin after the first link: marked.
    let (n2, node2) = node_keys(41, "admins");
    let l = sign(draft(&p, person(), Some(&s3), Op::Node { node: node2 }, admin_by(&p.cli, 2)), &p.cli, Some(&n2));
    let s4 = check(Some(&s3), &l, &p.roots, NOW).unwrap();
    assert!(s4.node(&n2.kid()).unwrap().by_admin);
    // Added by a marked device, which then revokes itself: still marked.
    let x = Signer::ed(42);
    let l = sign(
        draft(&p, person(), Some(&s4), Op::Add { device: device(&x, Kind::Cli, "x") }, admin_by(&p.cli, 2)),
        &p.cli,
        Some(&x),
    );
    let s5 = check(Some(&s4), &l, &p.roots, NOW).unwrap();
    let (n3, node3) = node_keys(43, "through-x");
    let l = sign(draft(&p, person(), Some(&s5), Op::Node { node: node3 }, By::Device { kid: x.kid() }), &x, Some(&n3));
    let s6 = check(Some(&s5), &l, &p.roots, NOW).unwrap();
    let l = sign(draft(&p, person(), Some(&s6), Op::Revoke { kid: x.kid() }, By::Device { kid: x.kid() }), &x, None);
    let s7 = check(Some(&s6), &l, &p.roots, NOW).unwrap();
    assert!(s7.node(&n3.kid()).unwrap().by_admin);
    // The plane's chain, which only admins sign, marks none of its nodes.
    let (a, na) = node_keys(44, "ci");
    let p1 = check(
        None,
        &sign(draft(&p, Owner::Plane {}, None, Op::Node { node: na }, admin_by(&p.cli, 2)), &p.cli, Some(&a)),
        &p.roots,
        NOW,
    )
    .unwrap();
    let (b, nb) = node_keys(45, "ci2");
    let l = sign(draft(&p, Owner::Plane {}, Some(&p1), Op::Node { node: nb }, admin_by(&p.cli, 2)), &p.cli, Some(&b));
    let p2 = check(Some(&p1), &l, &p.roots, NOW).unwrap();
    assert!(p2.nodes.iter().all(|n| !n.by_admin));
}

#[test]
fn a_rotate_that_keeps_its_login_key_needs_no_login_proof() {
    let p = plane();
    let (_, s, mac) = lee(&p);
    let login = Signer::p256();
    let phone2 = Signer::p256();
    let mut dev = device(&phone2, Kind::Phone, "Pixel");
    dev.login = Some(login.admin());
    let d = draft(&p, person(), Some(&s), Op::Add { device: dev.clone() }, By::Device { kid: mac.kid() });
    let bytes = d.bytes();
    let s3 = check(
        Some(&s),
        &d.signed_with_login(&mac.sign(&bytes), Some(&phone2.sign(&bytes)), &login.sign(&bytes)),
        &p.roots,
        NOW,
    )
    .unwrap();
    // The phone's signing key changes, its login key stays: no login proof, and none allowed.
    let phone3 = Signer::p256();
    let mut dev3 = device(&phone3, Kind::Phone, "Pixel");
    dev3.login = Some(login.admin());
    let d = draft(
        &p,
        person(),
        Some(&s3),
        Op::Rotate { old: phone2.kid(), device: dev3 },
        By::Device { kid: phone2.kid() },
    );
    let s4 = check(Some(&s3), &sign(d.clone(), &phone2, Some(&phone3)), &p.roots, NOW).unwrap();
    assert_eq!(s4.login_key(&login.kid()).map(|(_, d)| d.device.key.kid.clone()), Some(phone3.kid()));
    let bytes = d.bytes();
    let l = d.signed_with_login(&phone2.sign(&bytes), Some(&phone3.sign(&bytes)), &login.sign(&bytes));
    assert_eq!(check(Some(&s3), &l, &p.roots, NOW).unwrap_err().kind, ErrorKind::Proof);
}
