use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use serde_json::{Value, json};

use super::*;
use crate::chain::Kind;
// Lee and the root are the chain invite tests' fixtures.
use crate::chain_invite::tests::{NOW, PLANE, ed, lee};

const TXN: &str = "00112233445566778899aabbccddeeff";
const OTHER_TXN: &str = "ffeeddccbbaa99887766554433221100";
const VECTORS: &str = include_str!("../tests/fixtures/enrol-vectors.json");

/// One way to tamper with a message.
type Change<T> = Box<dyn Fn(&mut T)>;

fn sign_with(seed: u8) -> impl Fn(&[u8]) -> Option<Vec<u8>> {
    move |b: &[u8]| Some(ed(seed).0.sign_raw(b).to_vec())
}

/// A P-256 key from a fixed scalar (`seed` repeated), as a phone's Secure Enclave key would be: its signatures are
/// RFC 6979's, so the vectors stay the same from run to run and the apps reproduce them (sc-11210).
fn p256_key(seed: u8) -> p256::ecdsa::SigningKey {
    p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap()
}

fn p256_admin(seed: u8) -> Admin {
    let point = p256_key(seed).verifying_key().to_sec1_point(false);
    Admin::new(crate::root::Alg::ES256, point.as_bytes()).unwrap()
}

/// ES256 as the chain takes it: ASN.1 DER over SHA-256.
fn p256_sign(seed: u8) -> impl Fn(&[u8]) -> Option<Vec<u8>> {
    move |b: &[u8]| {
        let sig: p256::ecdsa::Signature = p256::ecdsa::signature::Signer::sign(&p256_key(seed), b);
        Some(sig.to_der().as_bytes().to_vec())
    }
}

/// The new device: a second command line, `ed(2)`, with a label that isn't ASCII and needs escaping in JSON.
fn new_device() -> Device {
    Device { key: ed(2).1, kind: Kind::Cli, label: "Lee\u{2019}s \"B\u{fc}ro\"".into(), login: None }
}

/// The phone the apps enrol as: an ES256 key (`p256_key(0x22)`) and a login key (`p256_key(0x33)`).
fn new_phone() -> Device {
    Device {
        key: p256_admin(0x22),
        kind: Kind::Phone,
        label: "Lee\u{2019}s iPhone".into(),
        login: Some(p256_admin(0x33)),
    }
}

fn device_for(phone: bool) -> Device {
    if phone { new_phone() } else { new_device() }
}

fn target() -> Target {
    let (_, _, head) = lee();
    Target { plane: PLANE.into(), root: head.root, person: "p_lee".into() }
}

/// One side, driven by script steps as the vectors give them, each answered as the vectors record it.
///
/// Steps: `{"begin": {}}` (N starts), `{"receive": <message>}`, `{"type": [n, n, n]}` (the numbers, on E),
/// `{"confirm": n}` (E's confirmation, on N), `{"build_link": {}}` (E, at Lee's chain head as it is before). Answers:
/// `{"send": <message>}` (with `"asks"` for E's accept), `{"show": {"numbers": …}}` or `{"show": {"confirmation":
/// n}}`, `{"ok": true}`, `{"link": <signed link>}`, or `{"cancel": <message>}` when the step ended it.
struct Player {
    side: &'static str,
    /// N is the phone ([`new_phone`]) rather than the command line ([`new_device`]).
    phone: bool,
    n: Option<New>,
    e: Option<Existing>,
}

impl Player {
    fn new(side: &'static str) -> Player {
        Player { side, phone: false, n: None, e: None }
    }

    fn phone(side: &'static str) -> Player {
        Player { side, phone: true, n: None, e: None }
    }

    fn step(&mut self, input: &Value) -> Value {
        match self.try_step(input) {
            Ok(v) => v,
            Err(e) => json!({"cancel": e.cancel(TXN)}),
        }
    }

    fn n(&mut self) -> Result<&mut New, Ended> {
        self.n.as_mut().ok_or_else(|| unexpected("nothing started"))
    }

    fn e(&mut self) -> Result<&mut Existing, Ended> {
        self.e.as_mut().ok_or_else(|| unexpected("nothing started"))
    }

    fn ended(&self) -> bool {
        self.n.as_ref().map(New::ended).or(self.e.as_ref().map(Existing::ended)).unwrap_or(true)
    }

    fn try_step(&mut self, input: &Value) -> Result<Value, Ended> {
        let send = |m: Message| json!({"send": m});
        if input.get("begin").is_some() {
            let (n, m) = New::start_with(target(), device_for(self.phone), Sas::from_secret([3; 32]), TXN.into())?;
            self.n = Some(n);
            return Ok(send(m));
        }
        if let Some(t) = input.get("type") {
            let typed: [u16; 3] = serde_json::from_value(t.clone()).unwrap();
            return Ok(json!({"show": {"confirmation": self.e()?.typed(typed)?}}));
        }
        if let Some(c) = input.get("confirm") {
            let c = u32::try_from(c.as_u64().unwrap()).unwrap();
            return Ok(send(self.n()?.confirmed(c)?));
        }
        if input.get("build_link").is_some() {
            let (_, _, head) = lee();
            return Ok(send(self.e()?.link(&head, NOW)?));
        }
        let m: Message = serde_json::from_value(input["receive"].clone()).unwrap();
        match (self.side, m) {
            ("existing", Message::Start(s)) if self.e.is_none() => {
                let (e, a) = Existing::started_with("p_lee", ed(1).1, &s, Sas::from_secret([4; 32]))?;
                let asks = e.asks().clone();
                self.e = Some(e);
                Ok(json!({"send": a, "asks": asks}))
            }
            ("existing", Message::Key(k)) => Ok(send(self.e()?.their_key(&k)?)),
            ("existing", Message::Mac(m)) => Ok(send(self.e()?.their_macs(&m)?)),
            ("existing", Message::Proof(p)) => Ok(json!({"link": self.e()?.proved(&p, &sign_with(1))?})),
            ("new", Message::Accept(a)) => Ok(send(self.n()?.accepted(&a)?)),
            ("new", Message::Key(k)) => Ok(json!({"show": {"numbers": self.n()?.their_key(&k)?}})),
            ("new", Message::Mac(m)) => self.n()?.their_macs(&m).map(|()| json!({"ok": true})),
            ("new", Message::Link(t)) if self.phone => {
                let (sign, login) = (p256_sign(0x22), p256_sign(0x33));
                Ok(send(self.n()?.to_prove(&t, &sign, Some(&login))?))
            }
            ("new", Message::Link(t)) => Ok(send(self.n()?.to_prove(&t, &sign_with(2), None)?)),
            ("new", _) => Err(self.n()?.wrong_message()),
            _ => Err(self.e()?.wrong_message()),
        }
    }
}

/// A script: each step with the answer it got.
fn play(side: &'static str, steps: &[Value]) -> (Player, Value) {
    play_as(Player::new(side), steps)
}

fn play_as(mut p: Player, steps: &[Value]) -> (Player, Value) {
    let out: Vec<Value> = steps.iter().map(|s| json!({"input": s, "output": p.step(s)})).collect();
    (p, Value::Array(out))
}

fn begin() -> Value {
    json!({"begin": {}})
}

fn receive(m: Message) -> Value {
    json!({"receive": m})
}

fn sent(v: &Value) -> Message {
    serde_json::from_value(v["send"].clone()).unwrap_or_else(|e| panic!("{v}: {e}"))
}

/// The whole enrolment, both sides at once: every message in order, the numbers, the confirmation, each side's
/// steps, the signed link, and N's side.
struct Run {
    msgs: Vec<Message>,
    numbers: [u16; 3],
    confirmation: u32,
    new_steps: Vec<Value>,
    existing_steps: Vec<Value>,
    link: Link,
    n: New,
}

/// Both sides, each step kept for its script.
struct Both {
    n: Player,
    e: Player,
    ns: Vec<Value>,
    es: Vec<Value>,
}

impl Both {
    fn n(&mut self, s: Value) -> Value {
        let o = self.n.step(&s);
        self.ns.push(s);
        o
    }

    fn e(&mut self, s: Value) -> Value {
        let o = self.e.step(&s);
        self.es.push(s);
        o
    }
}

fn run() -> Run {
    run_as(false)
}

/// The whole enrolment with N as the phone ([`new_phone`]) or the command line ([`new_device`]).
fn run_as(phone: bool) -> Run {
    let (n, e) = if phone {
        (Player::phone("new"), Player::phone("existing"))
    } else {
        (Player::new("new"), Player::new("existing"))
    };
    let mut b = Both { n, e, ns: Vec::new(), es: Vec::new() };
    let start = sent(&b.n(begin()));
    let accept_out = b.e(receive(start.clone()));
    assert_eq!(accept_out["asks"], json!(device_for(phone)), "E asks about the device the start names");
    let accept = sent(&accept_out);
    let n_key = sent(&b.n(receive(accept.clone())));
    let e_key = sent(&b.e(receive(n_key.clone())));
    let numbers: [u16; 3] = serde_json::from_value(b.n(receive(e_key.clone()))["show"]["numbers"].clone()).unwrap();
    let c = b.e(json!({"type": numbers}))["show"]["confirmation"].as_u64().unwrap();
    let confirmation = u32::try_from(c).unwrap();
    let n_macs = sent(&b.n(json!({"confirm": confirmation})));
    let e_macs = sent(&b.e(receive(n_macs.clone())));
    assert_eq!(b.n(receive(e_macs.clone())), json!({"ok": true}));
    assert!(b.e.e.as_ref().unwrap().verified());
    let to_prove = sent(&b.e(json!({"build_link": {}})));
    let proof = sent(&b.n(receive(to_prove.clone())));
    let link: Link = serde_json::from_value(b.e(receive(proof.clone()))["link"].clone()).unwrap();
    let (versions, mut links, head) = lee();
    let roots = chain::root_states(&versions, None, NOW).unwrap();
    chain::check(Some(&head), &link, &roots, NOW).unwrap();
    links.push(link.clone());
    let n = b.n.n.take().unwrap();
    let joined = n.joined(&links, &roots, NOW).unwrap();
    assert_eq!(joined.added_by, "laptop");
    assert!(joined.state.device(&device_for(phone).key.kid).is_some());
    Run {
        msgs: vec![start, accept, n_key, e_key, n_macs, e_macs, to_prove, proof],
        numbers,
        confirmation,
        new_steps: b.ns,
        existing_steps: b.es,
        link,
        n,
    }
}

/// Each message of a run by type, for building the refusals.
struct Msgs {
    start: Start,
    accept: Accept,
    n_key: SasKey,
    e_key: SasKey,
    n_macs: Macs,
    e_macs: Macs,
    to_prove: ToProve,
    proof: Proof,
}

fn msgs(r: &Run) -> Msgs {
    let m = r.msgs.clone();
    let [
        Message::Start(start),
        Message::Accept(accept),
        Message::Key(n_key),
        Message::Key(e_key),
        Message::Mac(n_macs),
        Message::Mac(e_macs),
        Message::Link(to_prove),
        Message::Proof(proof),
    ] = <[Message; 8]>::try_from(m).unwrap()
    else {
        panic!()
    };
    Msgs { start, accept, n_key, e_key, n_macs, e_macs, to_prove, proof }
}

fn then(mut v: Vec<Value>, more: impl IntoIterator<Item = Value>) -> Vec<Value> {
    v.extend(more);
    v
}

/// A MAC that doesn't check: the first key's MAC swapped for the key list's.
fn bad_mac(mut x: Macs) -> Macs {
    let first = x.mac.keys().next().unwrap().clone();
    x.mac.insert(first, x.keys.clone());
    x
}

/// MACs covering a key too many.
fn extra_mac(mut x: Macs) -> Macs {
    let v = x.mac.values().next().unwrap().clone();
    x.mac.insert(format!("ed25519:{}", ed(6).1.kid), v);
    x
}

type Script = (&'static str, &'static str, Vec<Value>);

/// Scripts that end in a refusal, from the run's own messages, changed: each one's last answer is a cancel.
fn refusal_scripts(r: &Run) -> Vec<Script> {
    let m = msgs(r);
    let off = if r.numbers[2] == 9191 { 1000 } else { r.numbers[2] + 1 };
    let wrong_numbers = json!({"type": [r.numbers[0], r.numbers[1], off]});
    let right_numbers = json!({"type": r.numbers});
    let confirm = json!({"confirm": r.confirmation});
    let e_to_typing = || vec![receive(Message::Start(m.start.clone())), receive(Message::Key(m.n_key.clone()))];
    let e_typed = || then(e_to_typing(), [right_numbers.clone()]);
    let n_accepted = || vec![begin(), receive(Message::Accept(m.accept.clone()))];
    let n_to_numbers = || then(n_accepted(), [receive(Message::Key(m.e_key.clone()))]);
    let n_confirmed = || then(n_to_numbers(), [confirm.clone()]);
    let mut out: Vec<Script> = vec![
        ("mismatched numbers", "existing", then(e_to_typing(), [wrong_numbers.clone()])),
        ("the right numbers after a mismatch", "existing", then(e_to_typing(), [wrong_numbers, right_numbers.clone()])),
        ("a wrong confirmation", "new", then(n_to_numbers(), [json!({"confirm": (r.confirmation + 1) % 1_000_000})])),
        (
            "MACs before the numbers were typed",
            "existing",
            then(e_to_typing(), [receive(Message::Mac(m.n_macs.clone()))]),
        ),
        (
            "MACs before the confirmation was typed",
            "new",
            then(n_to_numbers(), [receive(Message::Mac(m.e_macs.clone()))]),
        ),
        ("a link before the confirmation", "new", then(n_to_numbers(), [receive(Message::Link(m.to_prove.clone()))])),
        ("a key before the accept", "new", vec![begin(), receive(Message::Key(m.e_key.clone()))]),
        ("an accept twice", "new", then(n_accepted(), [receive(Message::Accept(m.accept.clone()))])),
        ("a start to the new device", "new", vec![begin(), receive(Message::Start(m.start.clone()))]),
    ];
    let mut k = m.e_key.clone();
    k.key = Sas::from_secret([5; 32]).public_b64();
    out.push(("a key other than the one committed to", "new", then(n_accepted(), [receive(Message::Key(k))])));
    let mut k = m.n_key.clone();
    k.key = STANDARD_NO_PAD.encode([0u8; 32]);
    out.push((
        "a key of small order",
        "existing",
        vec![receive(Message::Start(m.start.clone())), receive(Message::Key(k))],
    ));
    let mut k = m.n_key.clone();
    k.transaction_id = OTHER_TXN.into();
    out.push((
        "another transaction's key",
        "existing",
        vec![receive(Message::Start(m.start.clone())), receive(Message::Key(k))],
    ));
    out.push((
        "a MAC that doesn't check, to E",
        "existing",
        then(e_typed(), [receive(Message::Mac(bad_mac(m.n_macs.clone())))]),
    ));
    out.push((
        "a MAC too many, to E",
        "existing",
        then(e_typed(), [receive(Message::Mac(extra_mac(m.n_macs.clone())))]),
    ));
    out.push((
        "a MAC that doesn't check, to N",
        "new",
        then(n_confirmed(), [receive(Message::Mac(bad_mac(m.e_macs.clone())))]),
    ));
    out.push((
        "a MAC too many, to N",
        "new",
        then(n_confirmed(), [receive(Message::Mac(extra_mac(m.e_macs.clone())))]),
    ));
    let mut p = m.proof.clone();
    p.proof = b64(&ed(5).0.sign_raw(&m.to_prove.link.bytes()));
    let e_linked = then(e_typed(), [receive(Message::Mac(m.n_macs.clone())), json!({"build_link": {}})]);
    out.push(("a proof by another key", "existing", then(e_linked, [receive(Message::Proof(p))])));
    let tamper: Vec<(&'static str, Change<Draft>)> = vec![
        (
            "a link adding another device",
            Box::new(|d| d.op = Op::Add { device: Device { label: "other".into(), ..new_device() } }),
        ),
        ("a link onto someone else's chain", Box::new(|d| d.owner = Owner::Person { id: "p_someone".into() })),
        ("a link on another plane", Box::new(|d| d.plane = format!("fp_{}", "b".repeat(26)))),
        ("a link under another root", Box::new(|d| d.root = format!("fr_{}", "b".repeat(26)))),
        ("a link signed by another device", Box::new(|d| d.by = By::Device { kid: ed(5).1.kid })),
        ("a link that starts a chain", Box::new(|d| d.chain = None)),
    ];
    for (name, f) in tamper {
        let mut t = m.to_prove.clone();
        f(&mut t.link);
        out.push((
            name,
            "new",
            then(n_confirmed(), [receive(Message::Mac(m.e_macs.clone())), receive(Message::Link(t))]),
        ));
    }
    let starts: Vec<(&'static str, Change<Start>)> = vec![
        (
            "a start offering emoji too",
            Box::new(|s| s.short_authentication_string = vec!["decimal".into(), "emoji".into()]),
        ),
        (
            "a start offering the old MAC",
            Box::new(|s| s.message_authentication_codes = vec!["hkdf-hmac-sha256".into()]),
        ),
        ("a start offering the old key agreement", Box::new(|s| s.key_agreement_protocols = vec!["curve25519".into()])),
    ];
    for (name, f) in starts {
        let mut s = m.start.clone();
        f(&mut s);
        out.push((name, "existing", vec![receive(Message::Start(s))]));
    }
    let mut a = m.accept.clone();
    a.message_authentication_code = "hkdf-hmac-sha256".into();
    out.push(("an accept picking the old MAC", "new", vec![begin(), receive(Message::Accept(a.clone()))]));
    let after = vec![begin(), receive(Message::Accept(a)), receive(Message::Accept(m.accept.clone()))];
    out.push(("the right accept after a wrong one", "new", after));
    out
}

fn worked_out() -> Value {
    let r = run();
    let (versions, links, _) = lee();
    let refusals: Vec<Value> = refusal_scripts(&r)
        .into_iter()
        .map(|(name, side, steps)| json!({"name": name, "side": side, "steps": play(side, &steps).1}))
        .collect();
    let t = target();
    json!({
        "plane": PLANE,
        "now": NOW,
        "person": "p_lee",
        "rootVersions": versions,
        "chainBefore": links,
        "newDevice": {
            "seed": "02".repeat(32),
            "device": new_device(),
            "target": {"plane": t.plane, "root": t.root, "person": t.person},
        },
        "existingDevice": {"seed": "01".repeat(32), "key": ed(1).1},
        "sasSecrets": {"new": "03".repeat(32), "existing": "04".repeat(32)},
        "transactionId": TXN,
        "messages": r.msgs,
        "numbers": r.numbers,
        "confirmation": r.confirmation,
        "scripts": {"new": play("new", &r.new_steps).1, "existing": play("existing", &r.existing_steps).1},
        "link": r.link,
        "linkHash": r.link.hash(),
        "refusals": refusals,
        "phone": phone_worked_out(),
    })
}

/// The same enrolment with N as the phone (sc-11210): an ES256 key and a login key, so the MACs cover `p256:` IDs
/// and two keys, N sends a login proof, and E checks DER proofs. The phone's signatures are RFC 6979's
/// (deterministic), which the apps' tests reproduce; a real Secure Enclave's are randomised, and E checks either.
fn phone_worked_out() -> Value {
    let r = run_as(true);
    json!({
        "keySeeds": {"key": "22".repeat(32), "login": "33".repeat(32)},
        "device": new_phone(),
        "messages": r.msgs,
        "numbers": r.numbers,
        "confirmation": r.confirmation,
        "scripts": {
            "new": play_as(Player::phone("new"), &r.new_steps).1,
            "existing": play_as(Player::phone("existing"), &r.existing_steps).1,
        },
        "link": r.link,
        "linkHash": r.link.hash(),
    })
}

#[test]
fn a_phone_enrols_with_its_login_key_too() {
    let r = run_as(true);
    let m = msgs(&r);
    let ids: Vec<&String> = m.n_macs.mac.keys().collect();
    assert_eq!(ids.len(), 2, "N's MACs cover its key and its login key");
    assert!(ids.iter().all(|id| id.starts_with("p256:")));
    assert!(m.proof.login_proof.is_some(), "N proves with its login key too");
    assert_eq!(r.link.link.op, Op::Add { device: new_phone() });
    // The same transcript with no login proof is refused at E.
    let mut p = m.proof.clone();
    p.login_proof = None;
    let e_linked = vec![
        receive(Message::Start(m.start.clone())),
        receive(Message::Key(m.n_key.clone())),
        json!({"type": r.numbers}),
        receive(Message::Mac(m.n_macs.clone())),
        json!({"build_link": {}}),
        receive(Message::Proof(p)),
    ];
    let (e, out) = play_as(Player::phone("existing"), &e_linked);
    assert_eq!(out.as_array().unwrap().last().unwrap()["output"]["cancel"]["code"], "fleetlayer.bad_link");
    assert!(e.ended());
}

#[test]
fn the_vectors_hold() {
    let want: Value = serde_json::from_str(VECTORS).unwrap();
    assert_eq!(
        worked_out(),
        want,
        "regenerate with `cargo test -p fleetlayer-plane print_enrol_vectors -- --ignored --nocapture`"
    );
}

#[test]
#[ignore = "prints the vectors to save in tests/fixtures/enrol-vectors.json"]
fn print_enrol_vectors() {
    println!("{}", serde_json::to_string_pretty(&worked_out()).unwrap());
}

#[test]
fn every_refusal_ends_its_side_with_a_cancel() {
    let r = run();
    for (name, side, steps) in refusal_scripts(&r) {
        let (p, out) = play(side, &steps);
        let out = out.as_array().unwrap();
        assert!(out.last().unwrap()["output"]["cancel"].is_object(), "{name}: {out:?}");
        // Only the last step cancels, except where a step after the first refusal shows it stays ended.
        let cancels = out.iter().filter(|s| s["output"].get("cancel").is_some()).count();
        assert!(cancels == 1 || name.contains(" after "), "{name}: {out:?}");
        assert!(p.ended(), "{name}: the side ended");
    }
}

#[test]
fn a_whole_enrolment_puts_exactly_the_new_device_on_the_chain() {
    let r = run();
    assert_eq!(r.link.link.op, Op::Add { device: new_device() });
    assert_eq!(r.link.link.by, By::Device { kid: ed(1).1.kid });
    assert!(r.msgs.iter().all(|m| m.transaction_id() == TXN));
    let j = serde_json::to_value(&r.msgs[0]).unwrap();
    assert_eq!(j["type"], "start");
    assert_eq!(serde_json::from_value::<Message>(j).unwrap(), r.msgs[0]);
    assert!(r.confirmation < 1_000_000);
}

#[test]
fn confirmations_show_and_read_as_six_digits() {
    assert_eq!(show_confirmation(42), "000 042");
    assert_eq!(show_confirmation(123_456), "123 456");
    assert_eq!(read_confirmation("123 456"), Some(123_456));
    assert_eq!(read_confirmation("000-042"), Some(42));
    assert_eq!(read_confirmation("12345"), None);
    assert_eq!(read_confirmation("12345x"), None);
}

/// N started towards Xavier's chain (as the plane named it), with the plane playing Xavier's device `ed(7)`: up to
/// the numbers N shows, and both sides.
fn towards_xavier() -> (New, Existing, SasKey, [u16; 3]) {
    let t = Target { person: "p_xavier".into(), ..target() };
    let (mut n, start) = New::start(t, new_device()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    let (mut x, accept) = Existing::started("p_xavier", ed(7).1, s).unwrap();
    let Message::Accept(a) = &accept else { panic!() };
    let Message::Key(nk) = n.accepted(a).unwrap() else { panic!() };
    let Message::Key(xk) = x.their_key(&nk).unwrap() else { panic!() };
    let shown = n.their_key(&xk).unwrap();
    (n, x, nk, shown)
}

/// Audit's attack (sc-11039): the plane runs the SAS with N itself, as a device X of another person under the same
/// root, while a fake N of its own runs one with the real E. The numbers N shows don't match on E, so E shows no
/// confirmation, and N goes no further without one: X's MACs end it, and a guess ends it.
#[test]
fn a_plane_standing_in_for_e_gets_nothing_from_n() {
    let (mut n, mut x, nk, shown) = towards_xavier();
    // The person types N's numbers on the real E, which the plane connected to a fake N.
    let (_, fake_start) = New::start(target(), Device { key: ed(8).1, ..new_device() }).unwrap();
    let Message::Start(fs) = &fake_start else { panic!() };
    let (mut e, _) = Existing::started("p_lee", ed(1).1, fs).unwrap();
    let fake_key = SasKey { transaction_id: fs.transaction_id.clone(), key: Sas::new().unwrap().public_b64() };
    e.their_key(&fake_key).unwrap();
    assert_eq!(e.typed(shown).unwrap_err().code, "m.mismatched_sas", "E shows the mismatch, and no confirmation");
    // The plane, as X, MACs X's key for N with the secret it shares with N: refused before a confirmation.
    x.typed(shown).unwrap();
    let mine = x.sas.public_b64();
    let me = Party { user: "p_xavier", device: &x.own.kid, key: &mine };
    let them = Party { user: "p_xavier", device: &x.start.from_device, key: &nk.key };
    let m = macs(x.est.as_ref().unwrap(), &[&ed(7).1], &me, &them, x.transaction_id());
    assert_eq!(n.their_macs(&m).unwrap_err().code, "m.unexpected_message");
    assert!(n.ended(), "MACs out of turn end it");

    // A guess at the confirmation ends it too, with one try.
    let (mut n, mut x, _, shown) = towards_xavier();
    let right = x.typed(shown).unwrap();
    assert_eq!(n.confirmed((right + 1) % 1_000_000).unwrap_err().code, "fleetlayer.mismatched_confirmation");
    assert!(n.confirmed(right).is_err(), "one try");
}

#[test]
fn n_proves_its_own_link_once_confirmed() {
    let r = run();
    let m = msgs(&r);
    let steps = [
        begin(),
        receive(Message::Accept(m.accept)),
        receive(Message::Key(m.e_key)),
        json!({"confirm": r.confirmation}),
        receive(Message::Mac(m.e_macs)),
    ];
    let (mut p, out) = play("new", &steps);
    assert!(out.as_array().unwrap().iter().all(|s| s["output"].get("cancel").is_none()));
    assert_eq!(p.step(&receive(Message::Link(m.to_prove)))["send"]["type"], "proof");
}

#[test]
fn joined_needs_the_very_link_n_proved() {
    let r = run();
    let (versions, links, head) = lee();
    let roots = chain::root_states(&versions, None, NOW).unwrap();
    assert!(r.n.joined(&links, &roots, NOW).is_err());
    let d = Draft { by: By::Admin { kid: ed(1).1.kid, root_version: 1 }, ..r.link.link.clone() };
    let other = d.clone().signed(&ed(1).0.sign_raw(&d.bytes()), Some(&ed(2).0.sign_raw(&d.bytes())));
    if chain::check(Some(&head), &other, &roots, NOW).is_ok() {
        let mut with = links.clone();
        with.push(other);
        assert!(r.n.joined(&with, &roots, NOW).is_err());
    }
}

#[test]
fn a_bad_device_or_target_isnt_offered() {
    let mut d = new_device();
    d.label = " padded".into();
    assert!(New::start(target(), d).is_err());
    let mut d = new_device();
    d.kind = Kind::Browser;
    assert!(New::start(target(), d).is_err());
    for t in [
        Target { person: "lee".into(), ..target() },
        Target { plane: "fp_x".into(), ..target() },
        Target { plane: format!("fr_{}", &PLANE[3..]), ..target() },
        Target { root: "not a root".into(), ..target() },
    ] {
        assert!(New::start(t, new_device()).is_err());
    }
    // A plane set up from its owner's kit (fk_, every hosted one) is a plane a chain can name too (sc-12187).
    assert!(New::start(Target { plane: format!("fk_{}", &PLANE[3..]), ..target() }, new_device()).is_ok());
    let (_, start) = New::start(target(), new_device()).unwrap();
    let Message::Start(s) = &start else { panic!() };
    assert!(Existing::started("someone", ed(1).1, s).is_err());
}
