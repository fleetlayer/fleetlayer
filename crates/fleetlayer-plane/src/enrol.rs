//! Adding a device to a person's chain with a typed code (`docs/device-chains.md`, "Add a device"; sc-9493).
//!
//! A new device N joins person P's chain, and a device E already on that chain signs the link that adds it. The plane
//! between them only relays these messages, and it can't swap N's key, or stand in for E, without the person noticing:
//!
//! 1. N sends [`Start`]: exactly [`METHOD`] and one choice in each list, nothing else (so a plane can't relay a
//!    downgrade), a fresh transaction ID, and the device N is: its keys, kind and label.
//! 2. E answers [`Accept`]: the same choices, its signing key, and a commitment to its SAS key over the canonical JSON
//!    of the start it received. Before the person goes on, E shows "Add <label> (<kind>) to <P>?" from that start.
//! 3. N sends its SAS key, then E its own. N checks E's commitment against the start N sent, so a plane that changed
//!    the start on the way (the label, the kind, a key) is caught before any number is shown.
//! 4. N shows three numbers. The person types them on E, which compares them with its own and never shows its own: a
//!    mismatch ends it ([`MISMATCH`]).
//! 5. Only after a match, E shows a six-digit confirmation, from the same shared secret under its own info string
//!    ([`confirmation_info`]), and the person types it on N. So N goes on only once the person has seen E accept the
//!    numbers: a plane that ran the SAS with N itself (as a device of its own) holds no screen to show the code on.
//!    A wrong code ends it ([`CONFIRMATION_MISMATCH`]).
//! 6. N MACs its device's keys; E checks them and MACs its signing key (`hkdf-hmac-sha256.v2`); N checks E's. E builds
//!    the link that adds exactly the device N's MACs cover. N checks that link: its own device, on the plane and root
//!    N pinned, P's chain, signed by the key E's MACs cover. N signs its proof over it.
//! 7. E signs the link and gives it to the plane like any other. N fetches P's chain, checks it from its first link
//!    against the root N pinned, and finds the very link it proved, signed by the key E's MACs covered
//!    ([`New::joined`]).
//!
//! P's ID reaches N from the plane: it goes into the info strings and the link N checks, and N shows the person whose
//! chain it is before it starts. Each attempt has fresh SAS keys and a fresh transaction ID, and any failure ends it
//! for good on that side (each method refuses once one has failed): the person starts again.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::chain::{self, By, Device, Draft, Link, Op, Owner, Roots, State};
use crate::root::{Admin, Alg};
use zeroize::Zeroizing;

use crate::sas::{self, Established, Party, Sas};
use crate::{b64, canonical, unb64};

pub const METHOD: &str = "m.sas.v1";
pub const KEY_AGREEMENT: &str = "curve25519-hkdf-sha256";
pub const HASH: &str = "sha256";
pub const MAC: &str = "hkdf-hmac-sha256.v2";
pub const SAS_METHOD: &str = "decimal";

/// The first message: N's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub transaction_id: String,
    /// N's signing key's ID.
    pub from_device: String,
    pub method: String,
    pub key_agreement_protocols: Vec<String>,
    pub hashes: Vec<String>,
    pub message_authentication_codes: Vec<String>,
    pub short_authentication_string: Vec<String>,
    /// The device N is: what E's link adds.
    pub device: Device,
}

/// E's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accept {
    pub transaction_id: String,
    /// E's signing key's ID.
    pub from_device: String,
    pub method: String,
    pub key_agreement_protocol: String,
    pub hash: String,
    pub message_authentication_code: String,
    pub short_authentication_string: Vec<String>,
    pub commitment: String,
    /// E's signing key, which signs the link and which E's MACs cover.
    pub key: Admin,
}

/// A side's SAS public key (unpadded base64).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SasKey {
    pub transaction_id: String,
    pub key: String,
}

/// A side's MACs: one per key ID, and one over the sorted, comma-joined key IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macs {
    pub transaction_id: String,
    pub mac: BTreeMap<String, String>,
    pub keys: String,
}

/// E's link for N to prove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToProve {
    pub transaction_id: String,
    pub link: Draft,
}

/// N's proof (and login proof, for a device that names a login key) over the link's bytes, base64url.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub transaction_id: String,
    pub proof: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_proof: Option<String>,
}

/// Either side ending it, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cancel {
    pub transaction_id: String,
    pub code: String,
    pub reason: String,
}

/// One relayed message, as `{"type": "start", …}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Start(Start),
    Accept(Accept),
    Key(SasKey),
    Mac(Macs),
    Link(ToProve),
    Proof(Proof),
    Cancel(Cancel),
}

impl Message {
    /// The transaction it's for.
    pub fn transaction_id(&self) -> &str {
        match self {
            Message::Start(m) => &m.transaction_id,
            Message::Accept(m) => &m.transaction_id,
            Message::Key(m) => &m.transaction_id,
            Message::Mac(m) => &m.transaction_id,
            Message::Link(m) => &m.transaction_id,
            Message::Proof(m) => &m.transaction_id,
            Message::Cancel(m) => &m.transaction_id,
        }
    }
}

/// Why an enrolment ended. `reason` is what the person reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    /// `m.mismatched_sas`, `m.unknown_method`, `m.key_mismatch`, `m.mismatched_commitment`, `m.unexpected_message`,
    /// or `fleetlayer.mismatched_confirmation`, `fleetlayer.bad_device` / `fleetlayer.bad_link`.
    pub code: &'static str,
    pub reason: String,
}

impl Ended {
    /// The message that tells the other side.
    pub fn cancel(&self, transaction_id: &str) -> Message {
        Message::Cancel(Cancel {
            transaction_id: transaction_id.into(),
            code: self.code.into(),
            reason: self.reason.clone(),
        })
    }
}

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

fn end(code: &'static str, reason: impl Into<String>) -> Ended {
    Ended { code, reason: reason.into() }
}

/// What N says when the typed confirmation isn't the one it worked out.
pub const CONFIRMATION_MISMATCH: &str = "that isn't the confirmation the other device would show: if it said the \
                                         numbers didn't match, someone may have been in between. Nothing was added. \
                                         Start again from add-device on the device that's already on the chain";

/// What E says when the typed numbers aren't its own.
pub const MISMATCH: &str = "the numbers didn't match: someone may have been in between the two devices. Nothing was \
                            added. Start again from add-device on the device that's already on the chain";

fn unexpected(what: &str) -> Ended {
    end("m.unexpected_message", format!("{what}: this enrolment has ended"))
}

fn unknown_method() -> Ended {
    end("m.unknown_method", "the other device offered a method this one doesn't use: this enrolment has ended")
}

/// A key's ID in the MACs: `ed25519:<kid>` or `p256:<kid>`.
pub fn mac_key_id(a: &Admin) -> String {
    match a.alg {
        Alg::EdDSA => format!("ed25519:{}", a.kid),
        Alg::ES256 => format!("p256:{}", a.kid),
    }
}

/// The keys a device's MACs cover: its signing key, and its login key if it names one.
fn device_keys(d: &Device) -> Vec<&Admin> {
    std::iter::once(&d.key).chain(d.login.as_ref()).collect()
}

fn one(v: &[String], want: &str) -> bool {
    v.len() == 1 && v[0] == want
}

/// A start's canonical JSON, which E's commitment covers.
pub fn start_canonical(s: &Start) -> String {
    canonical(&serde_json::to_value(s).expect("a start serializes"))
}

fn macs(est: &Established, keys: &[&Admin], sender: &Party, receiver: &Party, txn: &str) -> Macs {
    let mut mac = BTreeMap::new();
    for k in keys {
        let id = mac_key_id(k);
        mac.insert(id.clone(), est.mac(&k.key, &sas::mac_info(sender, receiver, txn, &id)));
    }
    let ids = mac.keys().cloned().collect::<Vec<_>>().join(",");
    let keys = est.mac(&ids, &sas::mac_info(sender, receiver, txn, "KEY_IDS"));
    Macs { transaction_id: txn.into(), mac, keys }
}

/// Whether `m` covers exactly `keys`, every MAC checking.
fn macs_check(est: &Established, m: &Macs, keys: &[&Admin], sender: &Party, receiver: &Party, txn: &str) -> bool {
    let mut want: Vec<String> = keys.iter().map(|k| mac_key_id(k)).collect();
    want.sort();
    let got: Vec<String> = m.mac.keys().cloned().collect();
    if got != want || !est.check_mac(&want.join(","), &sas::mac_info(sender, receiver, txn, "KEY_IDS"), &m.keys) {
        return false;
    }
    keys.iter().all(|k| {
        let id = mac_key_id(k);
        m.mac.get(&id).is_some_and(|mac| est.check_mac(&k.key, &sas::mac_info(sender, receiver, txn, &id), mac))
    })
}

/// A fresh transaction ID: 128 random bits, hex.
pub fn transaction_id() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("no randomness for a transaction ID: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn transaction_ok(t: &str) -> bool {
    t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A device ID in the info strings: a key ID, 16 base32 characters (never a name, never a '|').
fn device_id_ok(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

/// The device a start may add: one that signs links, with valid keys for its kind and a label a chain takes.
pub fn device_ok(d: &Device) -> Result<(), Ended> {
    let bad = |m: &str| Err(end("fleetlayer.bad_device", m.to_string()));
    if !d.kind.signs_links() {
        return bad(&format!("a {} can't be added this way", d.kind.name()));
    }
    let login_ok = match &d.login {
        None => true,
        Some(l) => matches!(d.kind, chain::Kind::Phone | chain::Kind::Mac) && l.alg == Alg::ES256 && l.public().is_ok(),
    };
    if d.key.alg != d.kind.alg() || d.key.public().is_err() || !login_ok {
        return bad("that device's keys aren't valid for its kind");
    }
    if d.label.is_empty() || d.label.len() > 64 || !chain::shown_safely(&d.label) || d.label.trim() != d.label {
        return bad("that device's label can't go on a chain");
    }
    Ok(())
}

/// Signs bytes with one of the device's keys: base64url of the signature, or None if it can't.
pub type Signer<'a> = &'a dyn Fn(&[u8]) -> Option<Vec<u8>>;

/// The confirmation's info string: the code's, after `FLEETLAYER_ENROL_CONFIRMATION|`.
pub fn confirmation_info(code_info: &str) -> String {
    format!("FLEETLAYER_ENROL_CONFIRMATION|{code_info}")
}

/// The confirmation, a number below a million: the first four bytes HKDF gives for [`confirmation_info`], big-endian,
/// modulo 1,000,000.
fn confirmation(est: &Established, code_info: &str) -> Zeroizing<u32> {
    let b = est.bytes(&confirmation_info(code_info));
    Zeroizing::new(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) % 1_000_000)
}

/// A confirmation as shown: `123 456`.
pub fn show_confirmation(c: u32) -> String {
    format!("{:03} {:03}", c / 1000, c % 1000)
}

/// A typed confirmation: six digits, spaces and dashes ignored.
pub fn read_confirmation(typed: &str) -> Option<u32> {
    let d: String = typed.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    (d.len() == 6 && d.bytes().all(|b| b.is_ascii_digit())).then(|| d.parse().ok()).flatten()
}

/// Run a step unless this side has ended, and end it for good if the step fails.
macro_rules! latched {
    ($side:ident, $step:expr) => {{
        if $side.ended {
            return Err(unexpected("a message after this enrolment ended"));
        }
        let r = $step;
        $side.ended |= r.is_err();
        r
    }};
}

// ---------------------------------------------------------------------------------------------------------------
// N: the new device.

/// The chain N means to join: the plane and root it pinned, and the person whose chain it is (as the plane names
/// them: N shows the person before it starts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// `fp_…`
    pub plane: String,
    /// `fr_…`
    pub root: String,
    /// `p_…`
    pub person: String,
}

/// The new device's side.
pub struct New {
    target: Target,
    start: Start,
    sas: Sas,
    accept: Option<Accept>,
    est: Option<Established>,
    their_sas_key: Option<String>,
    confirmation: Option<Zeroizing<u32>>,
    confirmed: bool,
    macs_ok: bool,
    proved: Option<Draft>,
    ended: bool,
}

/// What N joined: the chain, its owner, and the device that added it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub state: State,
    /// The link that added N, as it's on the chain.
    pub link: Link,
    /// The label of the device that signed it.
    pub added_by: String,
}

impl New {
    /// Start enrolling `device` onto the target's chain, with a fresh SAS key and transaction.
    pub fn start(target: Target, device: Device) -> Result<(New, Message), Ended> {
        let sas = Sas::new().map_err(|e| end("fleetlayer.bad_device", e))?;
        let txn = transaction_id().map_err(|e| end("fleetlayer.bad_device", e))?;
        New::start_with(target, device, sas, txn)
    }

    /// As [`New::start`], with a fixed SAS key and transaction: for the vectors.
    fn start_with(target: Target, device: Device, sas: Sas, txn: String) -> Result<(New, Message), Ended> {
        // Either kind of plane ID: one set up by hand (fp_) or from its owner's recovery kit (fk_), as every hosted one is.
        if !crate::is_plane_id(&target.plane) || !chain::is_id(&target.root, "fr_") || !chain::is_person(&target.person)
        {
            return Err(end(
                "fleetlayer.bad_link",
                "that isn't a control plane, a fleet key and a person a chain can name",
            ));
        }
        device_ok(&device)?;
        let start = Start {
            transaction_id: txn,
            from_device: device.key.kid.clone(),
            method: METHOD.into(),
            key_agreement_protocols: vec![KEY_AGREEMENT.into()],
            hashes: vec![HASH.into()],
            message_authentication_codes: vec![MAC.into()],
            short_authentication_string: vec![SAS_METHOD.into()],
            device,
        };
        let msg = Message::Start(start.clone());
        let n = New {
            target,
            start,
            sas,
            accept: None,
            est: None,
            their_sas_key: None,
            confirmation: None,
            confirmed: false,
            macs_ok: false,
            proved: None,
            ended: false,
        };
        Ok((n, msg))
    }

    pub fn transaction_id(&self) -> &str {
        &self.start.transaction_id
    }

    /// Whether this side has ended: every step refuses from then on.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// A message of a kind this side never takes (or a cancel from the other side): this side ends, and the answer
    /// says why.
    pub fn wrong_message(&mut self) -> Ended {
        self.ended = true;
        unexpected("a message this device doesn't take")
    }

    fn me<'a>(&'a self, mine: &'a str) -> Party<'a> {
        Party { user: &self.target.person, device: &self.start.from_device, key: mine }
    }

    /// E's accept: only exactly our choices. Answers with N's SAS key.
    pub fn accepted(&mut self, a: &Accept) -> Result<Message, Ended> {
        latched!(self, self.accepted_(a))
    }

    fn accepted_(&mut self, a: &Accept) -> Result<Message, Ended> {
        if self.accept.is_some() || a.transaction_id != self.start.transaction_id {
            return Err(unexpected("an accept out of turn"));
        }
        if a.method != METHOD
            || a.key_agreement_protocol != KEY_AGREEMENT
            || a.hash != HASH
            || a.message_authentication_code != MAC
            || !one(&a.short_authentication_string, SAS_METHOD)
        {
            return Err(unknown_method());
        }
        let key_ok = a.key.kid == a.from_device && a.key.public().is_ok() && device_id_ok(&a.from_device);
        if !key_ok || a.from_device == self.start.from_device {
            return Err(unexpected("an accept from a device that isn't one"));
        }
        self.accept = Some(a.clone());
        Ok(Message::Key(SasKey { transaction_id: self.start.transaction_id.clone(), key: self.sas.public_b64() }))
    }

    /// E's SAS key: checked against E's commitment over the start N sent. Then the numbers to show. N sends nothing
    /// until the person types the confirmation E shows once they match ([`New::confirmed`]).
    pub fn their_key(&mut self, k: &SasKey) -> Result<[u16; 3], Ended> {
        latched!(self, self.their_key_(k))
    }

    fn their_key_(&mut self, k: &SasKey) -> Result<[u16; 3], Ended> {
        let Some(a) = &self.accept else { return Err(unexpected("a key before the accept")) };
        if self.est.is_some() || k.transaction_id != self.start.transaction_id {
            return Err(unexpected("a key out of turn"));
        }
        if !sas::check_commitment(&a.commitment, &k.key, &start_canonical(&self.start)) {
            return Err(end(
                "m.mismatched_commitment",
                "the other device's key isn't the one it committed to: someone may be in between. Nothing was added: \
                 start again",
            ));
        }
        let est = self.sas.agree(&k.key).map_err(|e| end("m.key_mismatch", e))?;
        let mine = self.sas.public_b64();
        let them = Party { user: &self.target.person, device: &a.from_device, key: &k.key };
        let info = sas::sas_info(&self.me(&mine), &them, &self.start.transaction_id);
        let numbers = est.decimals(&info);
        self.confirmation = Some(confirmation(&est, &info));
        self.est = Some(est);
        self.their_sas_key = Some(k.key.clone());
        Ok(numbers)
    }

    /// The confirmation the person typed, from E's screen. One try: a wrong one ends it ([`CONFIRMATION_MISMATCH`]).
    /// The right one answers with N's MACs.
    pub fn confirmed(&mut self, typed: u32) -> Result<Message, Ended> {
        latched!(self, self.confirmed_(typed))
    }

    fn confirmed_(&mut self, typed: u32) -> Result<Message, Ended> {
        let Some(want) = self.confirmation.take() else { return Err(unexpected("a confirmation out of turn")) };
        if (*want ^ typed) != 0 {
            return Err(end("fleetlayer.mismatched_confirmation", CONFIRMATION_MISMATCH));
        }
        self.confirmed = true;
        let (Some(est), Some(a), Some(theirs)) = (&self.est, &self.accept, &self.their_sas_key) else {
            return Err(unexpected("no keys"));
        };
        let mine = self.sas.public_b64();
        let them = Party { user: &self.target.person, device: &a.from_device, key: theirs };
        Ok(Message::Mac(macs(
            est,
            &device_keys(&self.start.device),
            &self.me(&mine),
            &them,
            &self.start.transaction_id,
        )))
    }

    /// E's MACs over the signing key it sent in its accept.
    pub fn their_macs(&mut self, m: &Macs) -> Result<(), Ended> {
        latched!(self, self.their_macs_(m))
    }

    fn their_macs_(&mut self, m: &Macs) -> Result<(), Ended> {
        let (Some(est), Some(a), Some(theirs)) = (&self.est, &self.accept, &self.their_sas_key) else {
            return Err(unexpected("MACs before the keys"));
        };
        if !self.confirmed || self.macs_ok || m.transaction_id != self.start.transaction_id {
            return Err(unexpected("MACs out of turn"));
        }
        let mine = self.sas.public_b64();
        let them = Party { user: &self.target.person, device: &a.from_device, key: theirs };
        if !macs_check(est, m, &[&a.key], &them, &self.me(&mine), &self.start.transaction_id) {
            return Err(end("m.key_mismatch", "the other device's MACs don't check: nothing was added. Start again"));
        }
        self.macs_ok = true;
        Ok(())
    }

    /// E's link: N's own device, onto the target's chain after its first link, signed by the key E's MACs covered. N
    /// signs its proof over its bytes (and its login proof, if it names a login key).
    pub fn to_prove(&mut self, t: &ToProve, sign: Signer, sign_login: Option<Signer>) -> Result<Message, Ended> {
        latched!(self, self.prove_step(t, sign, sign_login))
    }

    fn prove_step(&mut self, t: &ToProve, sign: Signer, sign_login: Option<Signer>) -> Result<Message, Ended> {
        let Some(a) = &self.accept else { return Err(unexpected("a link before the accept")) };
        if !self.macs_ok || self.proved.is_some() || t.transaction_id != self.start.transaction_id {
            return Err(unexpected("a link out of turn"));
        }
        let d = &t.link;
        let bad = |m: &str| Err(end("fleetlayer.bad_link", format!("{m}: nothing was signed. Start again")));
        match &d.op {
            Op::Add { device } if *device == self.start.device => {}
            _ => return bad("the link the other device sent doesn't add this device as it is"),
        }
        if d.plane != self.target.plane || d.root != self.target.root {
            return bad("that link is for another plane or root than this device trusts");
        }
        if d.owner != (Owner::Person { id: self.target.person.clone() }) {
            return bad("that link is for someone else's chain");
        }
        if d.by != (By::Device { kid: a.key.kid.clone() }) {
            return bad("that link isn't signed by the device this one checked");
        }
        if d.chain.is_none() || d.prev.is_none() || d.seq < 2 {
            return bad("that link doesn't add to a chain that exists");
        }
        let bytes = d.bytes();
        let proof = sign(&bytes).ok_or_else(|| end("fleetlayer.bad_device", "this device's key can't sign that"))?;
        let login_proof = match (&self.start.device.login, sign_login) {
            (None, _) => None,
            (Some(_), Some(s)) => {
                Some(b64(&s(&bytes).ok_or_else(|| end("fleetlayer.bad_device", "this device's login key can't sign"))?))
            }
            (Some(_), None) => return Err(end("fleetlayer.bad_device", "this device names a login key it can't use")),
        };
        self.proved = Some(d.clone());
        Ok(Message::Proof(Proof { transaction_id: self.start.transaction_id.clone(), proof: b64(&proof), login_proof }))
    }

    /// After E posts the link: the target's chain as the plane serves it, checked from its first link against the root
    /// states from N's pinned root. N is on it only if the very link it proved is there, signed by the key E's MACs
    /// covered.
    pub fn joined(&self, links: &[Link], roots: Roots, now: i64) -> Result<Joined, Ended> {
        let (Some(d), Some(a)) = (&self.proved, &self.accept) else {
            return Err(unexpected("nothing proved yet"));
        };
        let owner = Owner::Person { id: self.target.person.clone() };
        let state = chain::replay_for(links, roots, &owner, None, now)
            .map_err(|e| end("fleetlayer.bad_link", format!("that chain doesn't check: {}", e.message)))?;
        if state.plane != self.target.plane || state.root != self.target.root {
            return Err(end(
                "fleetlayer.bad_link",
                "that chain is on another control plane or fleet key than this device trusts",
            ));
        }
        let i = links.iter().position(|l| l.link == *d).ok_or_else(|| {
            end("fleetlayer.bad_link", "the chain doesn't hold the link this device proved: it hasn't joined")
        })?;
        // The signer as of just before that link: the key E's MACs covered.
        let before = chain::replay(&links[..i], roots, None, now)
            .map_err(|e| end("fleetlayer.bad_link", format!("that chain doesn't check: {}", e.message)))?;
        let signer = before.device(&a.key.kid).filter(|l| l.device.key == a.key).ok_or_else(|| {
            end("fleetlayer.bad_link", "the link that added this device wasn't signed by the device it checked")
        })?;
        if state.device(&self.start.device.key.kid).is_none() {
            return Err(end("fleetlayer.bad_link", "this device isn't on that chain any more"));
        }
        Ok(Joined { state, link: links[i].clone(), added_by: signer.device.label.clone() })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// E: the device already on the chain.

/// The existing device's side.
pub struct Existing {
    person: String,
    own: Admin,
    start: Start,
    sas: Sas,
    est: Option<Established>,
    their_sas_key: Option<String>,
    numbers: Option<Zeroizing<[u16; 3]>>,
    typed_ok: bool,
    macs_ok: bool,
    sent: Option<Draft>,
    ended: bool,
}

impl Existing {
    /// N's start, for `person`'s chain, on which `own` is this device's signing key. Only exactly our choices, and a
    /// device a chain can take. Answers with E's accept; the caller shows [`Existing::asks`] before going on.
    pub fn started(person: &str, own: Admin, s: &Start) -> Result<(Existing, Message), Ended> {
        let sas = Sas::new().map_err(|e| end("fleetlayer.bad_device", e))?;
        Existing::started_with(person, own, s, sas)
    }

    /// As [`Existing::started`], with a fixed SAS key: for the vectors.
    fn started_with(person: &str, own: Admin, s: &Start, sas: Sas) -> Result<(Existing, Message), Ended> {
        if s.method != METHOD
            || !one(&s.key_agreement_protocols, KEY_AGREEMENT)
            || !one(&s.hashes, HASH)
            || !one(&s.message_authentication_codes, MAC)
            || !one(&s.short_authentication_string, SAS_METHOD)
        {
            return Err(unknown_method());
        }
        if !transaction_ok(&s.transaction_id) || s.from_device != s.device.key.kid || !device_id_ok(&s.from_device) {
            return Err(unexpected("a start that isn't well formed"));
        }
        if !chain::is_person(person) {
            return Err(end("fleetlayer.bad_link", "that isn't a person a chain can name"));
        }
        device_ok(&s.device)?;
        if s.device.key == own {
            return Err(unexpected("a start from this very device"));
        }
        let accept = Accept {
            transaction_id: s.transaction_id.clone(),
            from_device: own.kid.clone(),
            method: METHOD.into(),
            key_agreement_protocol: KEY_AGREEMENT.into(),
            hash: HASH.into(),
            message_authentication_code: MAC.into(),
            short_authentication_string: vec![SAS_METHOD.into()],
            commitment: sas::commitment(&sas.public_b64(), &start_canonical(s)),
            key: own.clone(),
        };
        let e = Existing {
            person: person.into(),
            own,
            start: s.clone(),
            sas,
            est: None,
            their_sas_key: None,
            numbers: None,
            typed_ok: false,
            macs_ok: false,
            sent: None,
            ended: false,
        };
        Ok((e, Message::Accept(accept)))
    }

    pub fn transaction_id(&self) -> &str {
        &self.start.transaction_id
    }

    /// Whether this side has ended: every step refuses from then on.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// What to ask the person before they type the numbers: the device the start would add.
    pub fn asks(&self) -> &Device {
        &self.start.device
    }

    /// A message of a kind this side never takes (or a cancel from the other side): this side ends, and the answer
    /// says why.
    pub fn wrong_message(&mut self) -> Ended {
        self.ended = true;
        unexpected("a message this device doesn't take")
    }

    fn parties<'a>(&'a self, mine: &'a str, theirs: &'a str) -> (Party<'a>, Party<'a>) {
        let n = Party { user: &self.person, device: &self.start.from_device, key: theirs };
        let me = Party { user: &self.person, device: &self.own.kid, key: mine };
        (n, me)
    }

    /// N's SAS key: answers with E's. E works out the numbers and keeps them to itself.
    pub fn their_key(&mut self, k: &SasKey) -> Result<Message, Ended> {
        latched!(self, self.their_key_(k))
    }

    fn their_key_(&mut self, k: &SasKey) -> Result<Message, Ended> {
        if self.est.is_some() || k.transaction_id != self.start.transaction_id {
            return Err(unexpected("a key out of turn"));
        }
        let est = self.sas.agree(&k.key).map_err(|e| end("m.key_mismatch", e))?;
        let mine = self.sas.public_b64();
        let (n, me) = self.parties(&mine, &k.key);
        self.numbers = Some(Zeroizing::new(est.decimals(&sas::sas_info(&n, &me, &self.start.transaction_id))));
        self.est = Some(est);
        self.their_sas_key = Some(k.key.clone());
        Ok(Message::Key(SasKey { transaction_id: self.start.transaction_id.clone(), key: mine }))
    }

    /// The numbers the person typed. One try: a mismatch ends the enrolment ([`MISMATCH`]). A match gives the
    /// confirmation to show ([`show_confirmation`]), which the person types on the new device.
    pub fn typed(&mut self, typed: [u16; 3]) -> Result<u32, Ended> {
        latched!(self, self.typed_(typed))
    }

    fn typed_(&mut self, typed: [u16; 3]) -> Result<u32, Ended> {
        let Some(want) = self.numbers.take() else { return Err(unexpected("numbers out of turn")) };
        let same = want.iter().zip(typed).fold(0u16, |acc, (a, b)| acc | (a ^ b)) == 0;
        if !same {
            return Err(end("m.mismatched_sas", MISMATCH));
        }
        self.typed_ok = true;
        let (Some(est), Some(theirs)) = (&self.est, &self.their_sas_key) else { return Err(unexpected("no keys")) };
        let mine = self.sas.public_b64();
        let (n, me) = self.parties(&mine, theirs);
        Ok(*confirmation(est, &sas::sas_info(&n, &me, &self.start.transaction_id)))
    }

    /// N's MACs over its device's keys, sent once the person typed the confirmation there: checked, and answered with
    /// E's.
    pub fn their_macs(&mut self, m: &Macs) -> Result<Message, Ended> {
        latched!(self, self.their_macs_(m))
    }

    fn their_macs_(&mut self, m: &Macs) -> Result<Message, Ended> {
        if !self.typed_ok || self.macs_ok || m.transaction_id != self.start.transaction_id {
            return Err(unexpected("MACs out of turn"));
        }
        let (Some(est), Some(theirs)) = (&self.est, &self.their_sas_key) else { return Err(unexpected("no keys")) };
        let mine = self.sas.public_b64();
        let (n, me) = self.parties(&mine, theirs);
        if !macs_check(est, m, &device_keys(&self.start.device), &n, &me, &self.start.transaction_id) {
            return Err(end("m.key_mismatch", "the new device's MACs don't check: nothing was added. Start again"));
        }
        let reply = Message::Mac(macs(est, &[&self.own], &me, &n, &self.start.transaction_id));
        self.macs_ok = true;
        Ok(reply)
    }

    /// Whether both halves are done: the numbers matched and N's MACs checked.
    pub fn verified(&self) -> bool {
        self.typed_ok && self.macs_ok && !self.ended
    }

    /// The link adding exactly the device N's MACs covered, after `head` (P's chain as this device checked it), for N
    /// to prove.
    pub fn link(&mut self, head: &State, at: i64) -> Result<Message, Ended> {
        latched!(self, self.link_(head, at))
    }

    fn link_(&mut self, head: &State, at: i64) -> Result<Message, Ended> {
        if !self.verified() || self.sent.is_some() {
            return Err(unexpected("a link before both devices checked"));
        }
        if head.owner != (Owner::Person { id: self.person.clone() }) || head.device(&self.own.kid).is_none() {
            return Err(end("fleetlayer.bad_link", "this device isn't on that person's chain"));
        }
        let d = Draft {
            plane: head.plane.clone(),
            root: head.root.clone(),
            owner: head.owner.clone(),
            chain: Some(head.chain.clone()),
            seq: head.seq + 1,
            prev: Some(head.hash.clone()),
            at,
            op: Op::Add { device: self.start.device.clone() },
            by: By::Device { kid: self.own.kid.clone() },
        };
        self.sent = Some(d.clone());
        Ok(Message::Link(ToProve { transaction_id: self.start.transaction_id.clone(), link: d }))
    }

    /// N's proof over the link: checked with N's own keys, then E signs it. The link to give to the plane.
    pub fn proved(&mut self, p: &Proof, sign: Signer) -> Result<Link, Ended> {
        latched!(self, self.proved_(p, sign))
    }

    fn proved_(&mut self, p: &Proof, sign: Signer) -> Result<Link, Ended> {
        if p.transaction_id != self.start.transaction_id {
            return Err(unexpected("a proof for another enrolment"));
        }
        let Some(d) = self.sent.take() else { return Err(unexpected("a proof before the link")) };
        let bytes = d.bytes();
        let bad = || end("fleetlayer.bad_link", "the new device's proof doesn't check: nothing was added. Start again");
        let proof = unb64(&p.proof).map_err(|_| bad())?;
        self.start.device.key.verifies(&bytes, &proof).map_err(|_| bad())?;
        let login_proof = match (&self.start.device.login, &p.login_proof) {
            (None, None) => None,
            (Some(l), Some(lp)) => {
                let lp = unb64(lp).map_err(|_| bad())?;
                l.verifies(&bytes, &lp).map_err(|_| bad())?;
                Some(lp)
            }
            _ => return Err(bad()),
        };
        let sig = sign(&bytes).ok_or_else(|| end("fleetlayer.bad_device", "this device's key can't sign that"))?;
        Ok(match login_proof {
            Some(lp) => d.signed_with_login(&sig, Some(&proof), &lp),
            None => d.signed(&sig, Some(&proof)),
        })
    }
}

#[cfg(test)]
#[path = "enrol_tests.rs"]
mod tests;
