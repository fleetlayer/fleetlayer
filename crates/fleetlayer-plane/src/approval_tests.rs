use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};

use super::*;
use crate::chain_invite::tests::{PLANE, ed};
use crate::root::{Admin, Alg};

const ROOT: &str = "fr_abcdefghijklmnopqrstuvwxyz";
const CHAIN: &str = "fc_lee";
const VECTORS: &str = include_str!("../tests/fixtures/approval-vectors.json");

fn decision(kid: &str) -> Decision<'_> {
    Decision {
        plane: PLANE,
        root: ROOT,
        chain: CHAIN,
        kid,
        tenant: "default",
        id: "ap_1",
        from: "deploy@laptop",
        verb: "activate",
        to: "window:support",
        detail: Some("Open a support window for 2h: “read-only”."),
        hold_ms: 7_200_000,
        created_at: 1_765_000_000_000,
        approve: true,
    }
}

fn cli(seed: u8) -> (crate::Key, Device) {
    let (k, a) = ed(seed);
    (k, Device { key: a, kind: Kind::Cli, label: "laptop".into(), login: None })
}

fn phone() -> (EcdsaKeyPair, Device) {
    let rng = ring::rand::SystemRandom::new();
    let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let p = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap();
    let a = Admin::new(Alg::ES256, p.public_key().as_ref()).unwrap();
    (p, Device { key: a, kind: Kind::Phone, label: "phone".into(), login: None })
}

#[test]
fn the_vectors_hold() {
    let v: Value = serde_json::from_str(VECTORS).unwrap();
    let (k, d) = cli(v["seed"].as_u64().unwrap() as u8);
    assert_eq!(v["kid"], d.key.kid);
    let dec = decision(&d.key.kid);
    let b = bytes(&dec).unwrap();
    assert_eq!(v["bytes"], String::from_utf8(b.clone()).unwrap());
    let sig = crate::b64(&k.sign_raw(&b));
    assert_eq!(v["signature"], sig, "Ed25519 is deterministic");
    let refused = bytes(&Decision { approve: false, ..dec.clone() }).unwrap();
    assert_eq!(v["refuseBytes"], String::from_utf8(refused).unwrap());
    let none = bytes(&Decision { detail: None, ..dec }).unwrap();
    assert_eq!(v["noDetailBytes"], String::from_utf8(none).unwrap());
}

#[test]
#[ignore = "prints the vectors: cargo test -p fleetlayer-plane print_approval_vectors -- --ignored --nocapture"]
fn print_approval_vectors() {
    let (k, d) = cli(7);
    let dec = decision(&d.key.kid);
    let b = bytes(&dec).unwrap();
    let v = json!({
        "seed": 7,
        "kid": d.key.kid,
        "decision": {"plane": PLANE, "root": ROOT, "chain": CHAIN, "tenant": dec.tenant, "id": dec.id, "from": dec.from,
            "verb": dec.verb, "to": dec.to, "detail": dec.detail, "holdMs": dec.hold_ms, "createdAt": dec.created_at},
        "bytes": String::from_utf8(b.clone()).unwrap(),
        "signature": crate::b64(&k.sign_raw(&b)),
        "refuseBytes": String::from_utf8(bytes(&Decision { approve: false, ..dec.clone() }).unwrap()).unwrap(),
        "noDetailBytes": String::from_utf8(bytes(&Decision { detail: None, ..dec }).unwrap()).unwrap(),
    });
    println!("{}", serde_json::to_string_pretty(&v).unwrap());
}

#[test]
fn every_field_is_signed() {
    let (k, d) = cli(7);
    let base = decision(&d.key.kid);
    let sig = k.sign_raw(&bytes(&base).unwrap());
    assert_eq!(check(&d, &base, &sig), Ok(()));
    type Change = fn(&mut Decision);
    let changes: [Change; 12] = [
        |d| d.plane = "fp_other",
        |d| d.root = "fr_other",
        |d| d.chain = "fc_other",
        |d| d.tenant = "acme",
        |d| d.id = "ap_2",
        |d| d.from = "other@laptop",
        |d| d.verb = "call",
        |d| d.to = "window:admin",
        |d| d.detail = Some("Open a support window for 20h."),
        |d| d.hold_ms = 72_000_000,
        |d| d.created_at += 1,
        |d| d.approve = false,
    ];
    for (i, change) in changes.iter().enumerate() {
        let mut other = base.clone();
        change(&mut other);
        assert_ne!(bytes(&other), bytes(&base), "change {i}");
        assert!(check(&d, &other, &sig).is_err(), "change {i} still verifies");
    }
    let mut none = base.clone();
    none.detail = None;
    assert!(check(&d, &none, &sig).is_err(), "no detail isn't the detail");
}

#[test]
fn a_phone_signs_in_der_and_nothing_longer_passes() {
    let (p, d) = phone();
    let dec = decision(&d.key.kid);
    let sig = p.sign(&ring::rand::SystemRandom::new(), &bytes(&dec).unwrap()).unwrap().as_ref().to_vec();
    assert!(sig.len() <= MAX_SIGNATURE);
    assert_eq!(check(&d, &dec, &sig), Ok(()));
    let mut padded = sig.clone();
    padded.resize(MAX_SIGNATURE + 1, 0);
    assert!(check(&d, &dec, &padded).unwrap_err().contains("at most 72 bytes"));
    assert!(check(&d, &dec, &[]).is_err());
    // Another phone's signature, or this one's for another device's key ID, doesn't count.
    let (_, other) = phone();
    assert!(check(&other, &decision(&other.key.kid), &sig).is_err());
    assert!(check(&other, &dec, &sig).unwrap_err().contains("isn't the device"));
}

#[test]
fn a_browser_never_decides_and_line_breaks_cant_be_signed() {
    let (p, mut d) = phone();
    d.kind = Kind::Browser;
    let dec = decision(&d.key.kid);
    let sig = p.sign(&ring::rand::SystemRandom::new(), &bytes(&dec).unwrap()).unwrap().as_ref().to_vec();
    assert!(check(&d, &dec, &sig).unwrap_err().contains("doesn't decide"));
    let kid = d.key.kid.clone();
    assert_eq!(bytes(&Decision { to: "a\nb", ..decision(&kid) }), None);
    assert_eq!(bytes(&Decision { from: "", ..decision(&kid) }), None);
    // A detail with line breaks is fine: only its hash is signed.
    assert!(bytes(&Decision { detail: Some("one\ntwo"), ..decision(&kid) }).is_some());
}

#[test]
fn no_other_signature_starts_like_a_decision() {
    let (_, d) = cli(7);
    let b = String::from_utf8(bytes(&decision(&d.key.kid)).unwrap()).unwrap();
    assert!(b.starts_with("fleetlayer chain approval decision v1\nplane 29:fp_"), "{b}");
    assert!(!b.starts_with("fleetlayer approval decision v2"));
}
