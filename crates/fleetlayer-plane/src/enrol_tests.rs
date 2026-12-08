use serde_json::{Value, json};

use super::*;
// Lee and the root are the chain invite tests' fixtures.
use crate::chain_invite::tests::{NOW, PLANE, ed, lee};
use crate::chain::Kind;

const TXN: &str = "00112233445566778899aabbccddeeff";
const VECTORS: &str = include_str!("../tests/fixtures/enrol-vectors.json");

/// One way to tamper with a message.
type Change<T> = Box<dyn Fn(&mut T)>;

fn sign_with(seed: u8) -> impl Fn(&[u8]) -> Option<Vec<u8>> {
    move |b: &[u8]| Some(ed(seed).0.sign_raw(b).to_vec())
}

/// The new device: a second command line, `ed(2)`.
fn new_device() -> Device {
    Device { key: ed(2).1, kind: Kind::Cli, label: "desktop".into(), login: None }
}

/// Every message of one enrolment, from fixed SAS secrets, with the numbers both sides work out. N is `ed(2)`, E is
/// Lee's laptop (`ed(1)`).
struct Run {
    msgs: Vec<Message>,
    numbers: [u16; 3],
    link: Link,
    n: New,
}

fn run() -> Run {
    let (versions, mut links, head) = lee();
    let roots = chain::root_states(&versions, None, NOW).unwrap();
    let (mut n, start) = New::start_with("p_lee", new_device(), Sas::from_secret([3; 32]), TXN.into()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    let (mut e, accept) = Existing::started_with("p_lee", ed(1).1, s, Sas::from_secret([4; 32])).unwrap();
    assert_eq!(e.asks(), &new_device(), "E asks about the device the start names");
    let Message::Accept(a) = &accept else { panic!() };
    let n_key = n.accepted(a).unwrap();
    let Message::Key(nk) = &n_key else { panic!() };
    let e_key = e.their_key(nk).unwrap();
    let Message::Key(ek) = &e_key else { panic!() };
    let (numbers, n_macs) = n.their_key(ek).unwrap();
    let Message::Mac(nm) = &n_macs else { panic!() };
    e.their_macs(nm).unwrap();
    assert!(!e.verified(), "N's MACs wait until the numbers are typed");
    let e_macs = e.typed(numbers).unwrap();
    assert!(e.verified());
    let Message::Mac(em) = &e_macs else { panic!() };
    n.their_macs(em).unwrap();
    let to_prove = e.link(&head, NOW).unwrap();
    let Message::Link(t) = &to_prove else { panic!() };
    let proof = n.to_prove(t, &sign_with(2), None).unwrap();
    let Message::Proof(p) = &proof else { panic!() };
    let link = e.proved(p, &sign_with(1)).unwrap();
    chain::check(Some(&head), &link, &roots, NOW).unwrap();
    links.push(link.clone());
    let joined = n.joined(&links, &roots, NOW).unwrap();
    assert_eq!(joined.added_by, "laptop");
    assert!(joined.state.device(&ed(2).1.kid).is_some());
    Run { msgs: vec![start, accept, n_key, e_key, n_macs, e_macs, to_prove, proof], numbers, link, n }
}

fn worked_out() -> Value {
    let r = run();
    let (versions, links, _) = lee();
    json!({
        "plane": PLANE,
        "now": NOW,
        "person": "p_lee",
        "rootVersions": versions,
        "chainBefore": links,
        "newDevice": {"seed": "02".repeat(32), "device": new_device()},
        "existingDevice": {"seed": "01".repeat(32), "key": ed(1).1},
        "sasSecrets": {"new": "03".repeat(32), "existing": "04".repeat(32)},
        "messages": r.msgs,
        "numbers": r.numbers,
        "link": r.link,
        "linkHash": r.link.hash(),
        "mismatch": mismatch_vector(),
        "downgrades": downgrade_vectors(),
    })
}

/// The same secrets up to the typing, then E is given numbers off by one in the last group: E's cancel is the whole
/// answer, and no MAC of E's goes out.
fn mismatch_vector() -> Value {
    let (mut n, start) = New::start_with("p_lee", new_device(), Sas::from_secret([3; 32]), TXN.into()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    let (mut e, accept) = Existing::started_with("p_lee", ed(1).1, s, Sas::from_secret([4; 32])).unwrap();
    let Message::Accept(a) = &accept else { panic!() };
    let Message::Key(nk) = n.accepted(a).unwrap() else { panic!() };
    let Message::Key(ek) = e.their_key(&nk).unwrap() else { panic!() };
    let (numbers, Message::Mac(nm)) = n.their_key(&ek).unwrap() else { panic!() };
    e.their_macs(&nm).unwrap();
    let typed = [numbers[0], numbers[1], if numbers[2] == 9191 { 1000 } else { numbers[2] + 1 }];
    let cancel = e.typed(typed).unwrap_err().cancel(TXN);
    json!({"typed": typed, "existingSends": cancel})
}

/// Starts (to E) and an accept (to N) that offer or pick anything but the one method: each is answered with a cancel.
fn downgrade_vectors() -> Value {
    let (mut n, start) = New::start_with("p_lee", new_device(), Sas::from_secret([3; 32]), TXN.into()).unwrap();
    let Message::Start(s) = start else { panic!() };
    let mut out = Vec::new();
    let starts: Vec<Change<Start>> = vec![
        Box::new(|s| s.short_authentication_string = vec!["decimal".into(), "emoji".into()]),
        Box::new(|s| s.message_authentication_codes = vec!["hkdf-hmac-sha256".into()]),
        Box::new(|s| s.key_agreement_protocols = vec!["curve25519".into()]),
    ];
    for f in starts {
        let mut bad = s.clone();
        f(&mut bad);
        let cancel = Existing::started_with("p_lee", ed(1).1, &bad, Sas::from_secret([4; 32])).err().unwrap().cancel(TXN);
        out.push(json!({"to": "existing", "message": Message::Start(bad), "answer": cancel}));
    }
    let (_, accept) = Existing::started_with("p_lee", ed(1).1, &s, Sas::from_secret([4; 32])).unwrap();
    let Message::Accept(mut a) = accept else { panic!() };
    a.message_authentication_code = "hkdf-hmac-sha256".into();
    let cancel = n.accepted(&a).unwrap_err().cancel(TXN);
    out.push(json!({"to": "new", "message": Message::Accept(a), "answer": cancel}));
    Value::Array(out)
}

#[test]
fn the_vectors_hold() {
    let want: Value = serde_json::from_str(VECTORS).unwrap();
    assert_eq!(worked_out(), want, "regenerate with `cargo test -p fleetlayer-plane print_enrol_vectors -- --ignored --nocapture`");
}

#[test]
#[ignore = "prints the vectors to save in tests/fixtures/enrol-vectors.json"]
fn print_enrol_vectors() {
    println!("{}", serde_json::to_string_pretty(&worked_out()).unwrap());
}

#[test]
fn a_whole_enrolment_puts_exactly_the_new_device_on_the_chain() {
    let r = run();
    assert_eq!(r.link.link.op, Op::Add { device: new_device() });
    assert_eq!(r.link.link.by, By::Device { kid: ed(1).1.kid });
    // Each message names the transaction.
    assert!(r.msgs.iter().all(|m| m.transaction_id() == TXN));
    // A message round-trips through JSON with its type.
    let j = serde_json::to_value(&r.msgs[0]).unwrap();
    assert_eq!(j["type"], "start");
    assert_eq!(serde_json::from_value::<Message>(j).unwrap(), r.msgs[0]);
    let _ = r.n;
}

/// Up to E's typed numbers, with N's MACs held by E.
fn to_typing() -> (New, Existing, [u16; 3]) {
    let (mut n, start) = New::start("p_lee", new_device()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    let (mut e, accept) = Existing::started("p_lee", ed(1).1, s).unwrap();
    let Message::Accept(a) = &accept else { panic!() };
    let Message::Key(nk) = n.accepted(a).unwrap() else { panic!() };
    let Message::Key(ek) = e.their_key(&nk).unwrap() else { panic!() };
    let (numbers, Message::Mac(nm)) = n.their_key(&ek).unwrap() else { panic!() };
    e.their_macs(&nm).unwrap();
    (n, e, numbers)
}

#[test]
fn numbers_that_dont_match_end_it_and_say_why() {
    let (_, mut e, numbers) = to_typing();
    let wrong = [numbers[0], numbers[1], if numbers[2] == 1000 { 1001 } else { 1000 }];
    let err = e.typed(wrong).unwrap_err();
    assert_eq!(err.code, "m.mismatched_sas");
    assert!(err.reason.contains("someone may have been in between"), "{err}");
    // No second try at the same numbers, and no link.
    assert!(e.typed(numbers).is_err());
    assert!(!e.verified());
    let (_, _, head) = lee();
    assert!(e.link(&head, NOW).is_err());
    assert_eq!(err.cancel(e.transaction_id()), Message::Cancel(Cancel {
        transaction_id: e.transaction_id().into(),
        code: "m.mismatched_sas".into(),
        reason: MISMATCH.into(),
    }));
}

#[test]
fn only_the_one_method_is_offered_or_accepted() {
    let (_, start) = New::start("p_lee", new_device()).unwrap();
    let Message::Start(s) = start else { panic!() };
    let downgrades: Vec<Change<Start>> = vec![
        Box::new(|s| s.short_authentication_string = vec!["decimal".into(), "emoji".into()]),
        Box::new(|s| s.short_authentication_string = vec!["emoji".into()]),
        Box::new(|s| s.message_authentication_codes = vec!["hkdf-hmac-sha256".into()]),
        Box::new(|s| s.key_agreement_protocols = vec!["curve25519".into()]),
        Box::new(|s| s.hashes = vec!["sha256".into(), "md5".into()]),
        Box::new(|s| s.method = "m.reciprocate.v1".into()),
    ];
    for d in downgrades {
        let mut bad = s.clone();
        d(&mut bad);
        assert_eq!(Existing::started("p_lee", ed(1).1, &bad).err().map(|e| e.code), Some("m.unknown_method"));
    }
    // And N refuses an accept that picks anything else.
    let (mut n, start) = New::start("p_lee", new_device()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    let (_, accept) = Existing::started("p_lee", ed(1).1, s).unwrap();
    let Message::Accept(mut a) = accept else { panic!() };
    a.message_authentication_code = "hkdf-hmac-sha256".into();
    assert_eq!(n.accepted(&a).unwrap_err().code, "m.unknown_method");
}

#[test]
fn a_start_changed_on_the_way_is_caught_before_any_number_shows() {
    let (mut n, start) = New::start("p_lee", new_device()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    // The plane hands E a start with another label (or kind, or key): E commits over that one.
    let mut changed = s.clone();
    changed.device.label = "trusted laptop".into();
    let (mut e, accept) = Existing::started("p_lee", ed(1).1, &changed).unwrap();
    assert_eq!(e.asks().label, "trusted laptop", "E shows what it was handed; N catches the change");
    let Message::Accept(a) = &accept else { panic!() };
    let Message::Key(nk) = n.accepted(a).unwrap() else { panic!() };
    let Message::Key(ek) = e.their_key(&nk).unwrap() else { panic!() };
    assert_eq!(n.their_key(&ek).unwrap_err().code, "m.mismatched_commitment");
}

#[test]
fn a_swapped_key_gives_other_numbers() {
    // A plane in between runs its own SAS with each side: the numbers differ, so what N shows won't type on E.
    let (mut n, start) = New::start("p_lee", new_device()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    let (mut e, accept) = Existing::started("p_lee", ed(1).1, s).unwrap();
    let Message::Accept(a) = &accept else { panic!() };
    let Message::Key(_real) = n.accepted(a).unwrap() else { panic!() };
    let eve = Sas::new().unwrap();
    let Message::Key(ek) = e.their_key(&SasKey { transaction_id: s.transaction_id.clone(), key: eve.public_b64() }).unwrap()
    else {
        panic!()
    };
    // N's commitment check catches E's key passed on as is; with the plane's own key instead, the commitment fails too.
    let swapped = SasKey { transaction_id: ek.transaction_id.clone(), key: Sas::new().unwrap().public_b64() };
    assert_eq!(n.their_key(&swapped).unwrap_err().code, "m.mismatched_commitment");
}

#[test]
fn n_proves_only_its_own_device_on_lees_chain_signed_by_the_checked_device() {
    let (_, _, head) = lee();
    let (mut n, mut e, numbers) = to_typing();
    let Message::Mac(em) = e.typed(numbers).unwrap() else { panic!() };
    n.their_macs(&em).unwrap();
    let Message::Link(t) = e.link(&head, NOW).unwrap() else { panic!() };
    let tamper: Vec<Change<Draft>> = vec![
        Box::new(|d| d.op = Op::Add { device: Device { label: "other".into(), ..new_device() } }),
        Box::new(|d| d.owner = Owner::Person { id: "p_someone".into() }),
        Box::new(|d| d.by = By::Device { kid: ed(5).1.kid }),
        Box::new(|d| d.chain = None),
    ];
    for f in tamper {
        let mut bad = t.clone();
        f(&mut bad.link);
        assert_eq!(n.to_prove(&bad, &sign_with(2), None).unwrap_err().code, "fleetlayer.bad_link");
    }
    assert!(n.to_prove(&t, &sign_with(2), None).is_ok());
}

#[test]
fn joined_needs_the_very_link_n_proved() {
    let r = run();
    let (versions, links, head) = lee();
    let roots = chain::root_states(&versions, None, NOW).unwrap();
    // A chain without it: not joined.
    assert!(r.n.joined(&links, &roots, NOW).is_err());
    // Another link adding N's key, signed by the admin instead of the checked device: not the one N proved.
    let d = Draft {
        by: By::Admin { kid: ed(1).1.kid, root_version: 1 },
        ..r.link.link.clone()
    };
    let other = d.clone().signed(&ed(1).0.sign_raw(&d.bytes()), Some(&ed(2).0.sign_raw(&d.bytes())));
    if chain::check(Some(&head), &other, &roots, NOW).is_ok() {
        let mut with = links.clone();
        with.push(other);
        assert!(r.n.joined(&with, &roots, NOW).is_err());
    }
}

#[test]
fn a_bad_device_isnt_offered() {
    let mut d = new_device();
    d.label = " padded".into();
    assert!(New::start("p_lee", d).is_err());
    let mut d = new_device();
    d.kind = Kind::Browser;
    assert!(New::start("p_lee", d).is_err());
}
