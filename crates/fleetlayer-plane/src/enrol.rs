//! Adding a device to a person's chain with a typed code (`docs/device-chains.md`, "Add a device"; sc-9493).
//!
//! A new device N joins person P's chain, and a device E already on that chain signs the link that adds it. The plane
//! between them only relays these messages, and it can't swap N's key without the person noticing:
//!
//! 1. N sends [`Start`]: exactly [`METHOD`] and one choice in each list, nothing else (so a plane can't relay a
//!    downgrade), a fresh transaction ID, and the device N is: its keys, kind and label.
//! 2. E answers [`Accept`]: the same choices, its signing key, and a commitment to its SAS key over the canonical JSON
//!    of the start it received. Before the person goes on, E shows "Add <label> (<kind>) to <P>?" from that start.
//! 3. N sends its SAS key, then E its own. N checks E's commitment against the start N sent, so a plane that changed
//!    the start on the way (the label, the kind, a key) is caught before any number is shown.
//! 4. N shows three numbers. The person types them on E, which compares them with its own and never shows its own: a
//!    mismatch ends it ([`MISMATCH`]).
//! 5. N MACs its device's keys, and E its signing key (`hkdf-hmac-sha256.v2`). E checks N's MACs only once the numbers
//!    matched, and builds the link that adds exactly the device N's MACs cover. N checks E's MACs, then that link: its
//!    own device, P's chain, signed by the key E's MACs cover. N signs its proof over it.
//! 6. E signs the link and gives it to the plane like any other. N fetches P's chain, checks it from its first link
//!    against the root N pinned, and finds the very link it proved, signed by the key E's MACs covered
//!    ([`New::joined`]).
//!
//! P's ID reaches N from the plane and goes only into the info strings: what binds N to P's chain is step 6.
//! Each attempt has fresh SAS keys and a fresh transaction ID, and any failure ends it: the person starts again.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::chain::{self, By, Device, Draft, Link, Op, Owner, Roots, State};
use crate::root::{Admin, Alg};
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
    /// or `fleetlayer.bad_device` / `fleetlayer.bad_link`.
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
fn device_ok(d: &Device) -> Result<(), Ended> {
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

// ---------------------------------------------------------------------------------------------------------------
// N: the new device.

/// The new device's side.
pub struct New {
    person: String,
    start: Start,
    sas: Sas,
    accept: Option<Accept>,
    est: Option<Established>,
    their_sas_key: Option<String>,
    macs_ok: bool,
    proved: Option<Draft>,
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
    /// Start enrolling `device` onto `person`'s chain (`p_…`, as the plane says: it goes only into the info strings),
    /// with a fresh SAS key and transaction.
    pub fn start(person: &str, device: Device) -> Result<(New, Message), Ended> {
        let sas = Sas::new().map_err(|e| end("fleetlayer.bad_device", e))?;
        let txn = transaction_id().map_err(|e| end("fleetlayer.bad_device", e))?;
        New::start_with(person, device, sas, txn)
    }

    /// As [`New::start`], with a fixed SAS key and transaction: for the vectors.
    pub fn start_with(person: &str, device: Device, sas: Sas, txn: String) -> Result<(New, Message), Ended> {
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
            person: person.into(),
            start,
            sas,
            accept: None,
            est: None,
            their_sas_key: None,
            macs_ok: false,
            proved: None,
        };
        Ok((n, msg))
    }

    pub fn transaction_id(&self) -> &str {
        &self.start.transaction_id
    }

    fn their_kid(&self) -> &str {
        self.accept.as_ref().map_or("", |a| a.from_device.as_str())
    }

    /// E's accept: only exactly our choices. Answers with N's SAS key.
    pub fn accepted(&mut self, a: &Accept) -> Result<Message, Ended> {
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

    /// E's SAS key: checked against E's commitment over the start N sent. Then the numbers to show, and N's MACs,
    /// sent at once (E checks them only after the person typed matching numbers).
    pub fn their_key(&mut self, k: &SasKey) -> Result<([u16; 3], Message), Ended> {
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
        let me = Party { user: &self.person, device: &self.start.from_device, key: &mine };
        let them = Party { user: &self.person, device: self.their_kid(), key: &k.key };
        let numbers = est.decimals(&sas::sas_info(&me, &them, &self.start.transaction_id));
        let m = macs(&est, &device_keys(&self.start.device), &me, &them, &self.start.transaction_id);
        self.est = Some(est);
        self.their_sas_key = Some(k.key.clone());
        Ok((numbers, Message::Mac(m)))
    }

    /// E's MACs over the signing key it sent in its accept.
    pub fn their_macs(&mut self, m: &Macs) -> Result<(), Ended> {
        let (Some(est), Some(a), Some(theirs)) = (&self.est, &self.accept, &self.their_sas_key) else {
            return Err(unexpected("MACs before the keys"));
        };
        if self.macs_ok || m.transaction_id != self.start.transaction_id {
            return Err(unexpected("MACs out of turn"));
        }
        let mine = self.sas.public_b64();
        let them = Party { user: &self.person, device: &a.from_device, key: theirs };
        let me = Party { user: &self.person, device: &self.start.from_device, key: &mine };
        if !macs_check(est, m, &[&a.key], &them, &me, &self.start.transaction_id) {
            return Err(end("m.key_mismatch", "the other device's MACs don't check: nothing was added. Start again"));
        }
        self.macs_ok = true;
        Ok(())
    }

    /// E's link: N's own device, onto P's chain after its first link, signed by the key E's MACs covered. N signs its
    /// proof over its bytes (and its login proof, if it names a login key).
    pub fn to_prove(&mut self, t: &ToProve, sign: Signer, sign_login: Option<Signer>) -> Result<Message, Ended> {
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
        if d.owner != (Owner::Person { id: self.person.clone() }) {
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

    /// After E posts the link: P's chain as the plane serves it, checked from its first link against the root states
    /// from N's pinned root. N is on it only if the very link it proved is there, signed by the key E's MACs covered.
    pub fn joined(&self, links: &[Link], roots: Roots, now: i64) -> Result<Joined, Ended> {
        let (Some(d), Some(a)) = (&self.proved, &self.accept) else {
            return Err(unexpected("nothing proved yet"));
        };
        let owner = Owner::Person { id: self.person.clone() };
        let state = chain::replay_for(links, roots, &owner, None, now)
            .map_err(|e| end("fleetlayer.bad_link", format!("that chain doesn't check: {}", e.message)))?;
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
    numbers: Option<[u16; 3]>,
    typed_ok: bool,
    their_macs: Option<Macs>,
    macs_ok: bool,
    sent: Option<Draft>,
}

impl Existing {
    /// N's start, for `person`'s chain, on which `own` is this device's signing key. Only exactly our choices, and a
    /// device a chain can take. Answers with E's accept; the caller shows [`Existing::asks`] before going on.
    pub fn started(person: &str, own: Admin, s: &Start) -> Result<(Existing, Message), Ended> {
        let sas = Sas::new().map_err(|e| end("fleetlayer.bad_device", e))?;
        Existing::started_with(person, own, s, sas)
    }

    /// As [`Existing::started`], with a fixed SAS key: for the vectors.
    pub fn started_with(person: &str, own: Admin, s: &Start, sas: Sas) -> Result<(Existing, Message), Ended> {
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
            their_macs: None,
            macs_ok: false,
            sent: None,
        };
        Ok((e, Message::Accept(accept)))
    }

    pub fn transaction_id(&self) -> &str {
        &self.start.transaction_id
    }

    /// What to ask the person before they type the numbers: the device the start would add.
    pub fn asks(&self) -> &Device {
        &self.start.device
    }

    /// N's SAS key: answers with E's. E works out the numbers and keeps them to itself.
    pub fn their_key(&mut self, k: &SasKey) -> Result<Message, Ended> {
        if self.est.is_some() || k.transaction_id != self.start.transaction_id {
            return Err(unexpected("a key out of turn"));
        }
        let est = self.sas.agree(&k.key).map_err(|e| end("m.key_mismatch", e))?;
        let mine = self.sas.public_b64();
        let n = Party { user: &self.person, device: &self.start.from_device, key: &k.key };
        let me = Party { user: &self.person, device: &self.own.kid, key: &mine };
        self.numbers = Some(est.decimals(&sas::sas_info(&n, &me, &self.start.transaction_id)));
        self.est = Some(est);
        self.their_sas_key = Some(k.key.clone());
        Ok(Message::Key(SasKey { transaction_id: self.start.transaction_id.clone(), key: mine }))
    }

    /// The numbers the person typed. A mismatch ends the enrolment ([`MISMATCH`]); a match answers with E's MACs, and
    /// checks N's if they've come.
    pub fn typed(&mut self, typed: [u16; 3]) -> Result<Message, Ended> {
        let Some(want) = self.numbers else { return Err(unexpected("numbers before the keys")) };
        if self.typed_ok {
            return Err(unexpected("numbers typed twice"));
        }
        let same = want.iter().zip(typed).fold(0u16, |acc, (a, b)| acc | (a ^ b)) == 0;
        if !same {
            self.numbers = None;
            return Err(end("m.mismatched_sas", MISMATCH));
        }
        self.typed_ok = true;
        if let Some(m) = self.their_macs.take() {
            self.check_their_macs(&m)?;
        }
        let (Some(est), Some(theirs)) = (&self.est, &self.their_sas_key) else { return Err(unexpected("no keys")) };
        let mine = self.sas.public_b64();
        let me = Party { user: &self.person, device: &self.own.kid, key: &mine };
        let n = Party { user: &self.person, device: &self.start.from_device, key: theirs };
        Ok(Message::Mac(macs(est, &[&self.own], &me, &n, &self.start.transaction_id)))
    }

    fn check_their_macs(&mut self, m: &Macs) -> Result<(), Ended> {
        let (Some(est), Some(theirs)) = (&self.est, &self.their_sas_key) else { return Err(unexpected("no keys")) };
        let mine = self.sas.public_b64();
        let me = Party { user: &self.person, device: &self.own.kid, key: &mine };
        let n = Party { user: &self.person, device: &self.start.from_device, key: theirs };
        if !macs_check(est, m, &device_keys(&self.start.device), &n, &me, &self.start.transaction_id) {
            return Err(end("m.key_mismatch", "the new device's MACs don't check: nothing was added. Start again"));
        }
        self.macs_ok = true;
        Ok(())
    }

    /// N's MACs over its device's keys: kept until the person has typed matching numbers, then checked.
    pub fn their_macs(&mut self, m: &Macs) -> Result<(), Ended> {
        if self.est.is_none() || self.macs_ok || self.their_macs.is_some() || m.transaction_id != self.start.transaction_id
        {
            return Err(unexpected("MACs out of turn"));
        }
        if self.typed_ok { self.check_their_macs(m) } else {
            self.their_macs = Some(m.clone());
            Ok(())
        }
    }

    /// Whether both halves are done: the numbers matched and N's MACs checked.
    pub fn verified(&self) -> bool {
        self.typed_ok && self.macs_ok
    }

    /// The link adding exactly the device N's MACs covered, after `head` (P's chain as this device checked it), for N
    /// to prove.
    pub fn link(&mut self, head: &State, at: i64) -> Result<Message, Ended> {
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
        let Some(d) = self.sent.take() else { return Err(unexpected("a proof before the link")) };
        if p.transaction_id != self.start.transaction_id {
            return Err(unexpected("a proof for another enrolment"));
        }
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
