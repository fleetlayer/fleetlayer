//! The attestation checks, through vectors made here with test roots: one case per rule, so every rule is seen to
//! refuse. `fixture_for_the_apps` prints the vectors (`attestation-vectors.json`); `the_vectors_still_check` checks
//! the copy kept in the repository, which the apps replay too.

use rcgen::{
    BasicConstraints, CertificateParams, CustomExtension, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, SerialNumber,
};
use serde_json::{Value, json};

use super::*;

const NOW: i64 = 1_796_774_400; // 9 Dec 2026
const DAY: i64 = 86_400;
const PLANE: &str = "fp_testplane";
const ROOT: &str = "rt_testroot";
const OWNER: &str = "person:p_lee";
const IPHONE_APP: &str = "TEAMID1234.ai.example.phone";
const MAC_APP: &str = "TEAMID1234.ai.example.mac";
const ANDROID_PACKAGE: &str = "ai.example.phone";
const LINK: &str = "a test link's signed bytes: plane fp_testplane, root rt_testroot, person:p_lee, add phone";
const DIGEST: [u8; 32] = [7; 32];
const KEY_DESCRIPTION: &[u64] = &[1, 3, 6, 1, 4, 1, 11129, 2, 1, 17];
const NONCE: &[u64] = &[1, 2, 840, 113635, 100, 8, 2];
const REVOKED_LEAF: u64 = 0x2c8c_dddf_d5e0;
const REVOKED_CA: u64 = 0x5e_5e5e_5e5e;
const REVOKED_ROOT: u64 = 0x7a_7a7a_7a7a;
const FAR: i64 = 3650 * DAY;

fn b64(b: &[u8]) -> String {
    crate::b64(b)
}

fn time(t: i64) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp(t).unwrap()
}

// ---- DER, for KeyDescriptions and Apple's nonce ----

fn len(n: usize) -> Vec<u8> {
    if n < 0x80 {
        return vec![n as u8];
    }
    let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
    let mut out = vec![0x80 | bytes.len() as u8];
    out.extend(bytes);
    out
}

fn tlv(tag: &[u8], content: &[u8]) -> Vec<u8> {
    let mut out = tag.to_vec();
    out.extend(len(content.len()));
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(&[0x30], &parts.concat())
}

fn set(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(&[0x31], &parts.concat())
}

fn int(n: i64) -> Vec<u8> {
    let mut bytes = n.to_be_bytes().to_vec();
    while bytes.len() > 1 && ((bytes[0] == 0 && bytes[1] & 0x80 == 0) || (bytes[0] == 0xff && bytes[1] & 0x80 != 0)) {
        bytes.remove(0);
    }
    tlv(&[0x02], &bytes)
}

fn enumerated(n: i64) -> Vec<u8> {
    let mut v = int(n);
    v[0] = 0x0a;
    v
}

fn octets(b: &[u8]) -> Vec<u8> {
    tlv(&[0x04], b)
}

fn boolean(b: bool) -> Vec<u8> {
    tlv(&[0x01], &[if b { 0xff } else { 0 }])
}

/// `[tag] EXPLICIT`, constructed, in the long form past 30.
fn explicit(tag: u32, content: Vec<u8>) -> Vec<u8> {
    if tag < 31 {
        return tlv(&[0xa0 | tag as u8], &content);
    }
    let mut groups = vec![(tag & 0x7f) as u8];
    let mut t = tag >> 7;
    while t > 0 {
        groups.push(0x80 | (t & 0x7f) as u8);
        t >>= 7;
    }
    groups.reverse();
    let mut head = vec![0xbf];
    head.extend(groups);
    tlv(&head, &content)
}

#[derive(Clone, Copy, PartialEq)]
enum Where {
    Hardware,
    Software,
    Nowhere,
}

#[derive(Clone)]
struct AppId {
    packages: Vec<&'static str>,
    digests: Vec<[u8; 32]>,
}

impl AppId {
    fn ours() -> AppId {
        AppId { packages: vec![ANDROID_PACKAGE], digests: vec![DIGEST] }
    }

    fn der(&self) -> Vec<u8> {
        octets(&seq(&[
            set(&self.packages.iter().map(|p| seq(&[octets(p.as_bytes()), int(1)])).collect::<Vec<_>>()),
            set(&self.digests.iter().map(|d| octets(d)).collect::<Vec<_>>()),
        ]))
    }
}

/// What a test KeyDescription says; the default is a good StrongBox key.
#[derive(Clone)]
struct Kd {
    version: i64,
    attestation_security: i64,
    keymint_security: i64,
    challenge: Vec<u8>,
    purposes: Option<Vec<i64>>,
    algorithm: i64,
    curve: i64,
    no_auth_hardware: bool,
    no_auth_software: bool,
    user_auth_type: Option<i64>,
    auth_timeout: Option<i64>,
    origin: i64,
    root_of_trust: Where,
    locked: bool,
    boot_state: i64,
    app_software: Option<AppId>,
    app_hardware: Option<AppId>,
    /// Raw authorizations appended to the hardware list, after the rest.
    hardware_extra: Vec<Vec<u8>>,
    /// The version with a redundant leading zero byte, and the challenge's length in a long form it doesn't need.
    padded_integer: bool,
    long_length: bool,
}

impl Default for Kd {
    fn default() -> Kd {
        Kd {
            version: 300,
            attestation_security: 2,
            keymint_security: 2,
            challenge: android_challenge(PLANE, ROOT, OWNER).to_vec(),
            purposes: Some(vec![2]),
            algorithm: 3,
            curve: 1,
            no_auth_hardware: false,
            no_auth_software: false,
            user_auth_type: Some(2),
            auth_timeout: None,
            origin: 0,
            root_of_trust: Where::Hardware,
            locked: true,
            boot_state: 0,
            app_software: Some(AppId::ours()),
            app_hardware: None,
            hardware_extra: vec![],
            padded_integer: false,
            long_length: false,
        }
    }
}

impl Kd {
    fn der(&self) -> Vec<u8> {
        let rot = explicit(
            704,
            seq(&[octets(&[9; 32]), boolean(self.locked), enumerated(self.boot_state), octets(&[8; 32])]),
        );
        let mut sw = vec![];
        if self.no_auth_software {
            sw.push(explicit(503, tlv(&[0x05], &[])));
        }
        if self.root_of_trust == Where::Software {
            sw.push(rot.clone());
        }
        if let Some(a) = &self.app_software {
            sw.push(explicit(709, a.der()));
        }
        let mut hw = vec![];
        if let Some(p) = &self.purposes {
            hw.push(explicit(1, set(&p.iter().map(|&p| int(p)).collect::<Vec<_>>())));
        }
        hw.extend([explicit(2, int(self.algorithm)), explicit(3, int(256)), explicit(10, int(self.curve))]);
        if self.no_auth_hardware {
            hw.push(explicit(503, tlv(&[0x05], &[])));
        }
        if let Some(t) = self.user_auth_type {
            hw.push(explicit(504, int(t)));
        }
        if let Some(t) = self.auth_timeout {
            hw.push(explicit(505, int(t)));
        }
        hw.push(explicit(702, int(self.origin)));
        if self.root_of_trust == Where::Hardware {
            hw.push(rot);
        }
        hw.push(explicit(706, int(202_612)));
        if let Some(a) = &self.app_hardware {
            hw.push(explicit(709, a.der()));
        }
        hw.extend(self.hardware_extra.iter().cloned());
        let version = if self.padded_integer {
            let mut v = int(self.version);
            v.insert(2, 0);
            v[1] += 1;
            v
        } else {
            int(self.version)
        };
        let challenge = if self.long_length {
            let mut c = vec![0x04, 0x81, self.challenge.len() as u8];
            c.extend(&self.challenge);
            c
        } else {
            octets(&self.challenge)
        };
        seq(&[
            version,
            enumerated(self.attestation_security),
            int(self.version),
            enumerated(self.keymint_security),
            challenge,
            octets(&[]),
            seq(&sw),
            seq(&hw),
        ])
    }

    fn extension(&self) -> CustomExtension {
        CustomExtension::from_oid_content(KEY_DESCRIPTION, self.der())
    }
}

// ---- Certificates ----

struct Ca {
    der: Vec<u8>,
    key: Vec<u8>,
    params: CertificateParams,
    issuer: Issuer<'static, KeyPair>,
}

impl Ca {
    fn key(&self) -> KeyPair {
        KeyPair::try_from(self.key.as_slice()).unwrap()
    }
}

fn params(name: &str, from: i64, to: i64, ca: bool) -> CertificateParams {
    let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
    p.distinguished_name.push(DnType::CommonName, name);
    p.not_before = time(from);
    p.not_after = time(to);
    if ca {
        p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        p.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    }
    p
}

fn with_serial(mut p: CertificateParams, serial: u64) -> CertificateParams {
    p.serial_number = Some(SerialNumber::from(serial));
    p
}

fn ca(key: KeyPair, p: CertificateParams, parent: Option<&Ca>) -> Ca {
    let der = match parent {
        Some(parent) => p.signed_by(&key, &parent.issuer),
        None => p.self_signed(&key),
    };
    Ca { der: der.unwrap().der().to_vec(), key: key.serialize_der(), params: p.clone(), issuer: Issuer::new(p, key) }
}

fn p384() -> KeyPair {
    KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap()
}

fn device_key() -> KeyPair {
    KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap()
}

fn root(name: &str) -> Ca {
    ca(p384(), params(name, NOW - FAR, NOW + FAR, true), None)
}

fn intermediate(name: &str, parent: &Ca) -> Ca {
    ca(p384(), params(name, NOW - FAR, NOW + FAR, true), Some(parent))
}

fn leaf(
    key: &KeyPair,
    parent: &Ca,
    from: i64,
    to: i64,
    extensions: Vec<CustomExtension>,
    serial: Option<u64>,
) -> Vec<u8> {
    let mut p = params("leaf", from, to, false);
    p.custom_extensions = extensions;
    p.serial_number = serial.map(SerialNumber::from);
    p.signed_by(key, &parent.issuer).unwrap().der().to_vec()
}

/// Replaces every copy of `from` in `der` with `to`, of the same length (only the last copy with `only_last`).
fn swap(der: &[u8], from: &[u8], to: &[u8], only_last: bool) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut out = der.to_vec();
    let at: Vec<usize> = (0..=out.len() - from.len()).filter(|&i| out[i..i + from.len()] == *from).collect();
    assert!(!at.is_empty(), "nothing to swap");
    for &i in if only_last { &at[at.len() - 1..] } else { &at[..] } {
        out[i..i + from.len()].copy_from_slice(to);
    }
    out
}

// ---- Apple objects ----

#[derive(Clone, Copy)]
struct Ap<'a> {
    app_id: &'a str,
    link: &'a [u8],
    fmt: &'a str,
    aaguid: &'a [u8; 16],
    count: u32,
    cred_id: Option<[u8; 32]>,
    cred_id_len: u16,
    key_id: Option<[u8; 32]>,
    auth_len: Option<usize>,
    nonce_len: usize,
    nonce_twice: bool,
    statement_extra: Option<&'a str>,
    top_extra: Option<&'a str>,
    statement_twice: bool,
    trailing: bool,
    from: i64,
    to: i64,
}

impl Ap<'static> {
    /// A good iPhone attestation of the test link.
    fn ours() -> Ap<'static> {
        Ap {
            app_id: IPHONE_APP,
            link: LINK.as_bytes(),
            fmt: "apple-appattest",
            aaguid: b"appattest\0\0\0\0\0\0\0",
            count: 0,
            cred_id: None,
            cred_id_len: 32,
            key_id: None,
            auth_len: None,
            nonce_len: 32,
            nonce_twice: false,
            statement_extra: None,
            top_extra: None,
            statement_twice: false,
            trailing: false,
            from: NOW - DAY,
            to: NOW + 2 * DAY,
        }
    }
}

/// An App Attest object as `o` says, its credential certificate issued by `ca`.
fn apple(o: Ap, ca: &Ca) -> Attestation {
    use ciborium::Value as C;
    let key = device_key();
    let key_id = sha256(&[key.public_key_raw()]);
    let mut auth = sha256(&[o.app_id.as_bytes()]).to_vec();
    auth.push(0x40);
    auth.extend(o.count.to_be_bytes());
    auth.extend(o.aaguid);
    auth.extend(o.cred_id_len.to_be_bytes());
    auth.extend(o.cred_id.unwrap_or(key_id));
    auth.extend([0xa0]); // the COSE key, which the checks don't read
    if let Some(n) = o.auth_len {
        auth.truncate(n);
    }
    let nonce = sha256(&[&auth, &sha256(&[o.link])]);
    let ext = || CustomExtension::from_oid_content(NONCE, seq(&[explicit(1, octets(&nonce[..o.nonce_len]))]));
    let exts = if o.nonce_twice { vec![ext(), ext()] } else { vec![ext()] };
    let cred = leaf(&key, ca, o.from, o.to, exts, None);
    let x5c = || C::Array(vec![C::Bytes(cred.clone()), C::Bytes(ca.der.clone())]);
    let mut statement = vec![("x5c".into(), x5c()), ("receipt".into(), C::Bytes(vec![1, 2, 3]))];
    if o.statement_twice {
        statement.push(("x5c".into(), x5c()));
    }
    if let Some(k) = o.statement_extra {
        statement.push((k.into(), C::Bytes(vec![])));
    }
    let mut top =
        vec![("fmt".into(), o.fmt.into()), ("attStmt".into(), C::Map(statement)), ("authData".into(), C::Bytes(auth))];
    if let Some(k) = o.top_extra {
        top.push((k.into(), C::Bytes(vec![])));
    }
    let mut bytes = vec![];
    ciborium::into_writer(&C::Map(top), &mut bytes).unwrap();
    if o.trailing {
        bytes.push(0);
    }
    Attestation::AppleAppAttest { object: b64(&bytes), key_id: b64(&o.key_id.unwrap_or(key_id)) }
}

// ---- Cases ----

/// Which revocation list a case is checked with.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Debug)]
#[serde(rename_all = "kebab-case")]
enum List {
    /// The vectors' status list, fetched at their `fetchedAt`.
    Current,
    /// The same list fetched eight days before the clock.
    Stale,
    /// An empty list.
    Empty,
    /// No list at all.
    None,
}

struct Case {
    name: &'static str,
    kind: Kind,
    device_key: Vec<u8>,
    attestation: Option<Attestation>,
    at: i64,
    now: Option<i64>,
    development: bool,
    list: List,
    expect: Option<Reason>,
}

impl Case {
    fn new(
        name: &'static str,
        kind: Kind,
        device_key: &[u8],
        attestation: Attestation,
        expect: Option<Reason>,
    ) -> Case {
        Case {
            name,
            kind,
            device_key: device_key.to_vec(),
            attestation: Some(attestation),
            at: NOW,
            now: Some(NOW),
            development: false,
            list: List::Current,
            expect,
        }
    }

    fn json(&self) -> Value {
        json!({
            "name": self.name,
            "kind": self.kind,
            "deviceKey": b64(&self.device_key),
            "attestation": self.attestation,
            "at": self.at,
            "now": self.now,
            "clock": NOW,
            "appleDevelopment": self.development,
            "revocations": self.list,
            "confirmed": self.expect.is_none(),
            "reason": self.expect,
        })
    }
}

fn run(v: &Value, case: &Value) -> Result<(), Unconfirmed> {
    let mut pins: Pins = serde_json::from_value(v["pins"].clone()).unwrap();
    pins.apple_development = case["appleDevelopment"].as_bool().unwrap();
    let key = crate::unb64(case["deviceKey"].as_str().unwrap()).unwrap();
    let attestation: Option<Attestation> = serde_json::from_value(case["attestation"].clone()).unwrap();
    let clock = case["clock"].as_i64().unwrap();
    let subject = Subject {
        kind: serde_json::from_value(case["kind"].clone()).unwrap(),
        device_key: &key,
        link_bytes: v["linkBytes"].as_str().unwrap().as_bytes(),
        plane: v["plane"].as_str().unwrap(),
        root: v["root"].as_str().unwrap(),
        owner: v["owner"].as_str().unwrap(),
        at: case["at"].as_i64().unwrap(),
        now: case["now"].as_i64(),
        clock,
    };
    let list = v["statusList"].to_string();
    let fetched = v["fetchedAt"].as_i64().unwrap();
    let revocations = match serde_json::from_value(case["revocations"].clone()).unwrap() {
        List::Current => Some(Revocations::from_json(&list, fetched).unwrap()),
        List::Stale => Some(Revocations::from_json(&list, clock - 8 * DAY).unwrap()),
        List::Empty => Some(Revocations::from_json(r#"{"entries": {}}"#, fetched).unwrap()),
        List::None => None,
    };
    confirm(attestation.as_ref(), &subject, &pins, revocations.as_ref())
}

fn check_all(v: &Value) -> usize {
    let cases = v["cases"].as_array().unwrap();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let want: Option<Reason> = serde_json::from_value(case["reason"].clone()).unwrap();
        assert_eq!(case["confirmed"].as_bool().unwrap(), want.is_none(), "{name}");
        match (run(v, case), want) {
            (Ok(()), None) => {}
            (Err(e), Some(w)) => assert_eq!(e.reason, w, "{name}: {}", e.message),
            (got, want) => panic!("{name}: got {got:?}, want {want:?}"),
        }
    }
    cases.len()
}

/// Every case, built from fresh test roots and keys.
fn vectors() -> Value {
    let android_root = root("Test Android root");
    let android_ca = intermediate("Test Android CA", &android_root);
    let revoked_root =
        ca(p384(), with_serial(params("Test revoked root", NOW - FAR, NOW + FAR, true), REVOKED_ROOT), None);
    let revoked_root_ca = intermediate("Test CA under the revoked root", &revoked_root);
    let apple_root = root("Test Apple root");
    let apple_ca = intermediate("Test Apple CA", &apple_root);
    let stranger = root("Test Android root");

    let pins = Pins {
        apple_roots: vec![b64(&apple_root.der)],
        apple_apps: vec![
            AppleApp { kind: Kind::Phone, app_id: IPHONE_APP.into() },
            AppleApp { kind: Kind::Mac, app_id: MAC_APP.into() },
        ],
        apple_development: false,
        android_roots: vec![b64(&android_root.der), b64(&revoked_root.der)],
        android_apps: vec![AndroidApp {
            package: ANDROID_PACKAGE.into(),
            digests: vec![DIGEST.iter().map(|b| format!("{b:02x}")).collect()],
        }],
    };
    // Google's format, with an uppercase serial and a status that's neither REVOKED nor SUSPENDED: all count.
    let status_list = json!({"entries": {
        format!("{REVOKED_LEAF:X}"): {"status": "REVOKED", "reason": "KEY_COMPROMISE"},
        format!("{REVOKED_CA:x}"): {"status": "SUSPENDED"},
        format!("{REVOKED_ROOT:x}"): {"status": "SOME_LATER_STATUS"},
    }});

    let mut cases: Vec<Case> = vec![];
    let chain = |certs: &[&[u8]]| Attestation::AndroidKey { chain: certs.iter().map(|c| b64(c)).collect() };

    // ---- Android: the KeyDescription ----
    {
        let mut add = |name, kd: Kd, expect| {
            let key = device_key();
            let l = leaf(&key, &android_ca, NOW - DAY, NOW + FAR, vec![kd.extension()], None);
            cases.push(Case::new(
                name,
                Kind::Phone,
                key.public_key_raw(),
                chain(&[&l, &android_ca.der, &android_root.der]),
                expect,
            ));
        };
        let d = Kd::default;
        let bad = Some(Reason::Authorizations);
        add("android strongbox", d(), None);
        add(
            "android tee, device credential",
            Kd { attestation_security: 1, keymint_security: 1, user_auth_type: Some(1), ..d() },
            None,
        );
        add("android sign and verify", Kd { purposes: Some(vec![2, 3]), ..d() }, None);
        add(
            "android challenge for another person",
            Kd { challenge: android_challenge(PLANE, ROOT, "person:p_other").to_vec(), ..d() },
            Some(Reason::Challenge),
        );
        add("android challenge of 31 bytes", Kd { challenge: vec![1; 31], ..d() }, Some(Reason::Challenge));
        add(
            "android software key",
            Kd { attestation_security: 0, keymint_security: 0, ..d() },
            Some(Reason::SecurityLevel),
        );
        add(
            "android software attestation of a strongbox key",
            Kd { attestation_security: 0, ..d() },
            Some(Reason::SecurityLevel),
        );
        add(
            "android strongbox attestation of a software key",
            Kd { keymint_security: 0, ..d() },
            Some(Reason::SecurityLevel),
        );
        add("android keymaster 4.1", Kd { version: 41, ..d() }, Some(Reason::SecurityLevel));
        add("android encrypting key", Kd { purposes: Some(vec![0, 2]), ..d() }, bad);
        add("android verify only", Kd { purposes: Some(vec![3]), ..d() }, bad);
        add("android no purpose", Kd { purposes: None, ..d() }, bad);
        add("android RSA key", Kd { algorithm: 1, ..d() }, bad);
        add("android P-384 key", Kd { curve: 2, ..d() }, bad);
        add("android no auth required", Kd { no_auth_hardware: true, user_auth_type: None, ..d() }, bad);
        add("android no auth required beside a user auth type", Kd { no_auth_hardware: true, ..d() }, bad);
        add("android no auth required in the software list", Kd { no_auth_software: true, ..d() }, bad);
        add("android no user auth type", Kd { user_auth_type: None, ..d() }, bad);
        add("android user auth type 0", Kd { user_auth_type: Some(0), ..d() }, bad);
        add("android usable for 5 minutes", Kd { auth_timeout: Some(300), ..d() }, bad);
        add("android auth timeout 0", Kd { auth_timeout: Some(0), ..d() }, None);
        add("android imported key", Kd { origin: 2, ..d() }, bad);
        add("android unlocked bootloader", Kd { locked: false, ..d() }, Some(Reason::Boot));
        add("android self-signed boot", Kd { boot_state: 1, ..d() }, Some(Reason::Boot));
        add("android no root of trust", Kd { root_of_trust: Where::Nowhere, ..d() }, Some(Reason::Boot));
        add(
            "android root of trust only in the software list",
            Kd { root_of_trust: Where::Software, ..d() },
            Some(Reason::Boot),
        );
        add(
            "android another package",
            Kd { app_software: Some(AppId { packages: vec!["com.example.other"], ..AppId::ours() }), ..d() },
            Some(Reason::App),
        );
        add(
            "android shared user ID",
            Kd {
                app_software: Some(AppId { packages: vec![ANDROID_PACKAGE, "com.example.other"], ..AppId::ours() }),
                ..d()
            },
            Some(Reason::App),
        );
        add(
            "android another signing certificate",
            Kd { app_software: Some(AppId { digests: vec![[6; 32]], ..AppId::ours() }), ..d() },
            Some(Reason::App),
        );
        add(
            "android an extra signing certificate",
            Kd { app_software: Some(AppId { digests: vec![DIGEST, [6; 32]], ..AppId::ours() }), ..d() },
            Some(Reason::App),
        );
        add(
            "android no signing digests",
            Kd { app_software: Some(AppId { digests: vec![], ..AppId::ours() }), ..d() },
            Some(Reason::App),
        );
        add("android no application ID", Kd { app_software: None, ..d() }, Some(Reason::App));
        add(
            "android application ID in the hardware list",
            Kd { app_software: None, app_hardware: Some(AppId::ours()), ..d() },
            None,
        );
        add(
            "android a bad hardware application ID beside a good one",
            Kd { app_hardware: Some(AppId { packages: vec!["com.example.other"], ..AppId::ours() }), ..d() },
            Some(Reason::App),
        );
        add(
            "android authorizations out of order",
            Kd { hardware_extra: vec![explicit(2, int(3))], ..d() },
            Some(Reason::Malformed),
        );
        add(
            "android an authorization repeated",
            Kd { hardware_extra: vec![explicit(706, int(1))], ..d() },
            Some(Reason::Malformed),
        );
        add("android an integer with a redundant byte", Kd { padded_integer: true, ..d() }, Some(Reason::Malformed));
        add("android a length in a longer form than needed", Kd { long_length: true, ..d() }, Some(Reason::Malformed));
    }

    // ---- Android: the key, the kind, revocation and time ----
    let kd = Kd::default();
    {
        let key = device_key();
        let l = leaf(&key, &android_ca, NOW - DAY, NOW + FAR, vec![kd.extension()], None);
        let a = chain(&[&l, &android_ca.der, &android_root.der]);
        cases.push(Case::new(
            "android key isn't the link's",
            Kind::Phone,
            device_key().public_key_raw(),
            a.clone(),
            Some(Reason::Key),
        ));
        cases.push(Case::new("android for a mac", Kind::Mac, key.public_key_raw(), a.clone(), Some(Reason::Kind)));
        cases.push(Case::new(
            "android for a command line",
            Kind::Cli,
            key.public_key_raw(),
            a.clone(),
            Some(Reason::Kind),
        ));
        for (name, list) in [
            ("android without a revocation list", List::None),
            ("android with an empty revocation list", List::Empty),
            ("android with a revocation list 8 days old", List::Stale),
        ] {
            let mut c = Case::new(name, Kind::Phone, key.public_key_raw(), a.clone(), Some(Reason::Revoked));
            c.list = list;
            cases.push(c);
        }
        let l2 = leaf(&key, &android_ca, NOW - DAY, NOW + FAR, vec![kd.extension(), kd.extension()], None);
        cases.push(Case::new(
            "android extension twice on the leaf",
            Kind::Phone,
            key.public_key_raw(),
            chain(&[&l2, &android_ca.der, &android_root.der]),
            Some(Reason::Malformed),
        ));
        let bare = leaf(&key, &android_ca, NOW - DAY, NOW + FAR, vec![], None);
        cases.push(Case::new(
            "android leaf without the extension",
            Kind::Phone,
            key.public_key_raw(),
            chain(&[&bare, &android_ca.der, &android_root.der]),
            Some(Reason::Malformed),
        ));
    }
    {
        let key = device_key();
        let l = leaf(&key, &android_ca, NOW - DAY, NOW + FAR, vec![kd.extension()], Some(REVOKED_LEAF));
        cases.push(Case::new(
            "android revoked leaf (uppercase serial on the list)",
            Kind::Phone,
            key.public_key_raw(),
            chain(&[&l, &android_ca.der, &android_root.der]),
            Some(Reason::Revoked),
        ));
        let suspended = ca(
            p384(),
            with_serial(params("Test suspended CA", NOW - FAR, NOW + FAR, true), REVOKED_CA),
            Some(&android_root),
        );
        let l = leaf(&key, &suspended, NOW - DAY, NOW + FAR, vec![kd.extension()], None);
        cases.push(Case::new(
            "android suspended intermediate",
            Kind::Phone,
            key.public_key_raw(),
            chain(&[&l, &suspended.der, &android_root.der]),
            Some(Reason::Revoked),
        ));
        let l = leaf(&key, &revoked_root_ca, NOW - DAY, NOW + FAR, vec![kd.extension()], None);
        cases.push(Case::new(
            "android root with another status",
            Kind::Phone,
            key.public_key_raw(),
            chain(&[&l, &revoked_root_ca.der, &revoked_root.der]),
            Some(Reason::Revoked),
        ));
    }
    {
        let key = device_key();
        let l = leaf(&key, &android_ca, NOW - 30 * DAY, NOW - DAY, vec![kd.extension()], None);
        let a = chain(&[&l, &android_ca.der, &android_root.der]);
        cases.push(Case::new(
            "android expired at the link's time",
            Kind::Phone,
            key.public_key_raw(),
            a.clone(),
            Some(Reason::Expired),
        ));
        let mut c = Case::new(
            "android valid at the link's time, expired at the plane's",
            Kind::Phone,
            key.public_key_raw(),
            a.clone(),
            Some(Reason::Expired),
        );
        c.at = NOW - 10 * DAY;
        cases.push(c);
        let mut c = Case::new("android older link, replayed on a device", Kind::Phone, key.public_key_raw(), a, None);
        c.at = NOW - 10 * DAY;
        c.now = None;
        cases.push(c);
    }

    // ---- Android: the path ----
    {
        let key = device_key();
        let pk = key.public_key_raw().to_vec();
        let ext = || vec![kd.extension()];
        let mut add =
            |name, certs: &[&[u8]], expect| cases.push(Case::new(name, Kind::Phone, &pk, chain(certs), expect));

        let stranger_ca = intermediate("Test Android CA", &stranger);
        let l = leaf(&key, &stranger_ca, NOW - DAY, NOW + FAR, ext(), None);
        add("android unpinned root", &[&l, &stranger_ca.der, &stranger.der], Some(Reason::Root));

        // The CA certificate signed by another key, under the root's name.
        add("android CA not signed by the root", &[&l, &stranger_ca.der, &android_root.der], Some(Reason::Path));

        // Signed by the root's key, but naming another issuer.
        let renamed = Issuer::new(params("Not the root's name", NOW - FAR, NOW + FAR, true), android_root.key());
        let misnamed = params("Test Android CA", NOW - FAR, NOW + FAR, true)
            .signed_by(&android_ca.key(), &renamed)
            .unwrap()
            .der()
            .to_vec();
        let l = leaf(&key, &android_ca, NOW - DAY, NOW + FAR, ext(), None);
        add("android issuer name isn't the root's", &[&l, &misnamed, &android_root.der], Some(Reason::Path));

        // The root's key and name, signed by another key.
        let forged_issuer = Issuer::new(android_root.params.clone(), stranger.key());
        let forged_root = android_root.params.signed_by(&android_root.key(), &forged_issuer).unwrap().der().to_vec();
        add("android root not self-signed", &[&l, &android_ca.der, &forged_root], Some(Reason::Path));

        // A reissue of the pinned root, expired: the pinned copy's validity counts.
        let reissue = params("Test Android root", NOW - 2 * FAR, NOW - DAY, true)
            .self_signed(&android_root.key())
            .unwrap()
            .der()
            .to_vec();
        add("android chain ending in an expired reissue of the root", &[&l, &android_ca.der, &reissue], None);

        let not_ca = ca(p384(), params("Test Android CA", NOW - FAR, NOW + FAR, false), Some(&android_root));
        let l2 = leaf(&key, &not_ca, NOW - DAY, NOW + FAR, ext(), None);
        add("android signer isn't a CA", &[&l2, &not_ca.der, &android_root.der], Some(Reason::Path));

        let mut p = params("Test Android CA", NOW - FAR, NOW + FAR, true);
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        let no_sign = ca(p384(), p, Some(&android_root));
        let l2 = leaf(&key, &no_sign, NOW - DAY, NOW + FAR, ext(), None);
        add("android signer may not sign certificates", &[&l2, &no_sign.der, &android_root.der], Some(Reason::Path));

        let mut p = params("Test Android CA 1", NOW - FAR, NOW + FAR, true);
        p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        let ca1 = ca(p384(), p, Some(&android_root));
        let ca2 = intermediate("Test Android CA 2", &ca1);
        let l2 = leaf(&key, &ca2, NOW - DAY, NOW + FAR, ext(), None);
        add("android a CA below a path length of 0", &[&l2, &ca2.der, &ca1.der, &android_root.der], Some(Reason::Path));
        let ca1b = intermediate("Test Android CA 1b", &android_root);
        let ca2b = intermediate("Test Android CA 2b", &ca1b);
        let l2 = leaf(&key, &ca2b, NOW - DAY, NOW + FAR, ext(), None);
        add("android two CAs", &[&l2, &ca2b.der, &ca1b.der, &android_root.der], None);

        let mut critical = CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 99999, 1], vec![0x05, 0x00]);
        critical.set_criticality(true);
        let l2 = leaf(&key, &android_ca, NOW - DAY, NOW + FAR, vec![kd.extension(), critical], None);
        add("android unknown critical extension", &[&l2, &android_ca.der, &android_root.der], Some(Reason::Path));

        // The test CAs sign with ecdsa-with-SHA384, relabelled ecdsa-with-SHA224 (the same length): outside the
        // allowed algorithms.
        let sha384 = [0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
        let sha224 = [0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x01];
        add(
            "android a signature algorithm we don't allow",
            &[&swap(&l, &sha384, &sha224, false), &android_ca.der, &android_root.der],
            Some(Reason::Path),
        );
        // Relabelled ecdsa-with-SHA256 only outside the signed part.
        let sha256 = [0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
        add(
            "android signature algorithm named differently inside and out",
            &[&swap(&l, &sha384, &sha256, true), &android_ca.der, &android_root.der],
            Some(Reason::Path),
        );

        add("android out of order", &[&android_ca.der, &l, &android_root.der], Some(Reason::Path));
        let c = &android_ca.der;
        add("android seven certificates", &[&l, c, c, c, c, c, &android_root.der], Some(Reason::Path));
        add("android leaf only", &[&l], Some(Reason::Path));

        let mut p = params("Test Android CA", NOW - FAR, NOW + FAR, true);
        p.custom_extensions = vec![kd.extension()];
        let carrying = ca(p384(), p, Some(&android_root));
        let l2 = leaf(&key, &carrying, NOW - DAY, NOW + FAR, ext(), None);
        add("android extension above the leaf", &[&l2, &carrying.der, &android_root.der], Some(Reason::Path));
    }

    // ---- Apple ----
    let ap = Ap::ours();
    // The chain key the link brings in: App Attest doesn't certify it (the app's own check does).
    let se = device_key().public_key_raw().to_vec();
    let not_ca = ca(p384(), params("Test Apple CA", NOW - FAR, NOW + FAR, false), Some(&apple_root));
    let stranger_ca = intermediate("Test Apple CA", &stranger);
    {
        let mut add = |name, kind, o: Ap, ca: &Ca, expect| cases.push(Case::new(name, kind, &se, apple(o, ca), expect));
        let m = Some(Reason::Malformed);
        add("apple iphone", Kind::Phone, ap, &apple_ca, None);
        add("apple mac", Kind::Mac, Ap { app_id: MAC_APP, ..ap }, &apple_ca, None);
        add("apple iphone app for a mac", Kind::Mac, ap, &apple_ca, Some(Reason::App));
        add(
            "apple another app",
            Kind::Phone,
            Ap { app_id: "TEAMID9999.com.example.other", ..ap },
            &apple_ca,
            Some(Reason::App),
        );
        add(
            "apple another link's bytes",
            Kind::Phone,
            Ap { link: b"another link", ..ap },
            &apple_ca,
            Some(Reason::Challenge),
        );
        add(
            "apple key ID isn't the credential's",
            Kind::Phone,
            Ap { key_id: Some([4; 32]), ..ap },
            &apple_ca,
            Some(Reason::Key),
        );
        add(
            "apple credential ID isn't the key ID",
            Kind::Phone,
            Ap { cred_id: Some([3; 32]), ..ap },
            &apple_ca,
            Some(Reason::Key),
        );
        add("apple credential ID cut short", Kind::Phone, Ap { cred_id_len: 64, ..ap }, &apple_ca, m);
        add("apple authData under 55 bytes", Kind::Phone, Ap { auth_len: Some(50), ..ap }, &apple_ca, m);
        add("apple counter isn't 0", Kind::Phone, Ap { count: 1, ..ap }, &apple_ca, m);
        add(
            "apple development build",
            Kind::Phone,
            Ap { aaguid: b"appattestdevelop", ..ap },
            &apple_ca,
            Some(Reason::Development),
        );
        add("apple unknown environment", Kind::Phone, Ap { aaguid: b"appattestfuture\0", ..ap }, &apple_ca, m);
        add("apple another format", Kind::Phone, Ap { fmt: "packed", ..ap }, &apple_ca, m);
        add("apple nonce of 31 bytes", Kind::Phone, Ap { nonce_len: 31, ..ap }, &apple_ca, m);
        add("apple nonce twice", Kind::Phone, Ap { nonce_twice: true, ..ap }, &apple_ca, m);
        add("apple an unknown key in attStmt", Kind::Phone, Ap { statement_extra: Some("sig"), ..ap }, &apple_ca, m);
        add("apple x5c twice in attStmt", Kind::Phone, Ap { statement_twice: true, ..ap }, &apple_ca, m);
        add("apple an unknown key at the top", Kind::Phone, Ap { top_extra: Some("extra"), ..ap }, &apple_ca, m);
        add("apple bytes after the object", Kind::Phone, Ap { trailing: true, ..ap }, &apple_ca, m);
        add(
            "apple expired credential",
            Kind::Phone,
            Ap { from: NOW - 5 * DAY, to: NOW - 2 * DAY, ..ap },
            &apple_ca,
            Some(Reason::Expired),
        );
        add("apple unpinned root", Kind::Phone, ap, &stranger_ca, Some(Reason::Root));
        add("apple intermediate isn't a CA", Kind::Phone, ap, &not_ca, Some(Reason::Path));
        add("apple for a command line", Kind::Cli, ap, &apple_ca, Some(Reason::Kind));
    }
    let old = Ap { from: NOW - 5 * DAY, to: NOW - 2 * DAY, ..ap };
    let mut c = Case::new(
        "apple valid at the link's time, expired at the plane's",
        Kind::Phone,
        &se,
        apple(old, &apple_ca),
        Some(Reason::Expired),
    );
    c.at = NOW - 3 * DAY;
    cases.push(c);
    let mut c = Case::new("apple older link, replayed on a device", Kind::Phone, &se, apple(old, &apple_ca), None);
    c.at = NOW - 3 * DAY;
    c.now = None;
    cases.push(c);
    let mut c = Case::new(
        "apple development build, allowed by a test's pins",
        Kind::Phone,
        &se,
        apple(Ap { aaguid: b"appattestdevelop", ..ap }, &apple_ca),
        None,
    );
    c.development = true;
    cases.push(c);
    let mut c = Case::new("no attestation", Kind::Phone, &se, apple(ap, &apple_ca), Some(Reason::Missing));
    c.attestation = None;
    cases.push(c);

    json!({
        "about": "Device attestation vectors (sc-11235). Each case is checked against linkBytes, plane, root and owner, with these pins, and with the case's revocation list: current is statusList fetched at fetchedAt, stale is it fetched 8 days before the case's clock, empty is {\"entries\": {}}, none is no list. Made with test roots by fleetlayer-plane's fixture_for_the_apps.",
        "plane": PLANE,
        "root": ROOT,
        "owner": OWNER,
        "linkBytes": LINK,
        "androidChallenge": b64(&android_challenge(PLANE, ROOT, OWNER)),
        "pins": pins,
        "statusList": status_list,
        "fetchedAt": NOW - DAY,
        "cases": cases.iter().map(Case::json).collect::<Vec<_>>(),
    })
}

#[test]
fn every_rule_refuses_and_the_good_cases_confirm() {
    assert!(check_all(&vectors()) > 90);
}

/// Prints the vectors (`scripts/on-dev test -p fleetlayer-plane -- fixture_for_the_apps --ignored --nocapture`). Keys
/// are random, so each run prints different vectors that check the same.
#[test]
#[ignore = "writes a fixture for the apps' tests"]
fn fixture_for_the_apps() {
    let v = vectors();
    check_all(&v);
    // Copy what's between the markers into crates/fleetlayer-plane/tests/fixtures/attestation-vectors.json.
    println!(
        "BEGIN attestation-vectors.json\n{}\nEND attestation-vectors.json",
        serde_json::to_string_pretty(&v).unwrap()
    );
}

#[test]
fn the_vectors_still_check() {
    let v: Value = serde_json::from_str(include_str!("../tests/fixtures/attestation-vectors.json")).unwrap();
    assert!(check_all(&v) > 90);
    assert_eq!(v["androidChallenge"], b64(&android_challenge(PLANE, ROOT, OWNER)));
}

#[test]
fn the_challenge_is_length_prefixed() {
    let want = "fleetlayer device attestation v1\nplane 12:fp_testplane\nroot 11:rt_testroot\nowner 12:person:p_lee\n";
    assert_eq!(android_challenge(PLANE, ROOT, OWNER), sha256(&[want.as_bytes()]));
    assert_ne!(android_challenge("a\nroot 1:b", "c", "d"), android_challenge("a", "b\nroot 1:c", "d"));
}

#[test]
fn the_pinned_roots_are_apples_and_googles() {
    let pins = Pins::production();
    let hashes = |roots: &[String]| -> Vec<String> {
        roots
            .iter()
            .map(|r| {
                let der = crate::unb64(r).unwrap();
                let certs = path::parse(std::slice::from_ref(&der)).unwrap();
                path::spki_hash(&certs[0]).iter().map(|b| format!("{b:02x}")).collect()
            })
            .collect()
    };
    // Apple App Attestation Root CA, and Google's hardware attestation roots (RSA, and Key Attestation CA1), from
    // https://www.apple.com/certificateauthority/ and https://android.googleapis.com/attestation/root.
    assert_eq!(hashes(&pins.apple_roots), ["1ae751fd29896d0f1f13fe226c063f445d40d8938acc6245c251ecc0679330bd"]);
    assert_eq!(
        hashes(&pins.android_roots),
        [
            "feb2ea7551ee316ed4bb443c8293b884dbfdea40b603ee3e4f4a897e4580fbae",
            "3ee44512a1af2beb39c889490c60ea3f82e43f5d5a5532f5ab9419f676cd07ec",
        ]
    );
    assert!(!pins.apple_development && pins.apple_apps.is_empty() && pins.android_apps.is_empty());
}

#[test]
fn googles_status_list_reads() {
    let json = r#"{"entries": {"02C8cdddfd5e0": {"status": "REVOKED", "reason": "KEY_COMPROMISE"}, "8350192447815228107": {"status": "SUSPENDED"}}}"#;
    let list = Revocations::from_json(json, NOW).unwrap();
    assert!(list.revoked(&[0x2c, 0x8c, 0xdd, 0xdf, 0xd5, 0xe0]));
    assert!(list.revoked(&[0x00, 0x2c, 0x8c, 0xdd, 0xdf, 0xd5, 0xe0]), "a DER serial's leading zero");
    assert!(!list.revoked(&[0x2c]));
    assert!(list.current(NOW + MAX_REVOCATION_AGE).is_ok());
    assert!(list.current(NOW + MAX_REVOCATION_AGE + 1).is_err());
    assert!(list.current(NOW - CLOCK_SKEW - 1).is_err(), "fetched in the future");
    assert!(Revocations::from_json(r#"{"entries": {}}"#, NOW).unwrap().current(NOW).is_err());
    assert!(Revocations::from_json("[]", NOW).is_err());
}

#[test]
fn the_attestation_json_has_its_format() {
    let a: Attestation = serde_json::from_str(r#"{"format": "android-key", "chain": ["AA"]}"#).unwrap();
    assert_eq!(a, Attestation::AndroidKey { chain: vec!["AA".into()] });
    let a: Attestation =
        serde_json::from_str(r#"{"format": "apple-app-attest", "object": "AA", "keyId": "AQ"}"#).unwrap();
    assert!(matches!(a, Attestation::AppleAppAttest { .. }));
    assert!(serde_json::from_str::<Attestation>(r#"{"format": "tpm", "chain": []}"#).is_err());
}

#[test]
fn garbage_never_confirms_and_never_panics() {
    let key = device_key();
    let subject = Subject {
        kind: Kind::Phone,
        device_key: key.public_key_raw(),
        link_bytes: LINK.as_bytes(),
        plane: PLANE,
        root: ROOT,
        owner: OWNER,
        at: NOW,
        now: Some(NOW),
        clock: NOW,
    };
    let pins = Pins::production();
    let list = Revocations::from_json(r#"{"entries": {"1": {"status": "REVOKED"}}}"#, NOW).unwrap();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for n in 0..2000usize {
        let bytes: Vec<u8> = (0..n % 300)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        let s = b64(&bytes);
        let a = Attestation::AndroidKey { chain: vec![s.clone(), s.clone()] };
        assert!(confirm(Some(&a), &subject, &pins, Some(&list)).is_err());
        let a = Attestation::AppleAppAttest { object: s.clone(), key_id: s };
        assert!(confirm(Some(&a), &subject, &pins, Some(&list)).is_err());
    }
}

// ---- Chains: each live device is confirmed by the link that brought it in ----

mod chains {
    use super::*;
    use crate::chain::tests::{self as ct, Signer, admin_by, device, draft, person, sign};
    use crate::chain::{By, ErrorKind, Link, Op, State, check, replay};

    /// The chain tests' clock, which the test certificates are made around.
    const T: i64 = ct::NOW;

    struct Trust {
        android_root: Vec<u8>,
        android_ca: Ca,
        apple_ca: Ca,
        pins: Pins,
        list: Revocations,
    }

    fn trust() -> Trust {
        let android_root = root("Test Android root");
        let android_ca = intermediate("Test Android CA", &android_root);
        let apple_root = root("Test Apple root");
        let apple_ca = intermediate("Test Apple CA", &apple_root);
        let pins = Pins {
            apple_roots: vec![b64(&apple_root.der)],
            apple_apps: vec![
                AppleApp { kind: Kind::Phone, app_id: IPHONE_APP.into() },
                AppleApp { kind: Kind::Mac, app_id: MAC_APP.into() },
            ],
            apple_development: false,
            android_roots: vec![b64(&android_root.der)],
            android_apps: vec![AndroidApp {
                package: ANDROID_PACKAGE.into(),
                digests: vec![DIGEST.iter().map(|b| format!("{b:02x}")).collect()],
            }],
        };
        let list = Revocations::from_json(r#"{"entries": {"1": {"status": "REVOKED"}}}"#, T).unwrap();
        Trust { android_root: android_root.der, android_ca, apple_ca, pins, list }
    }

    /// An Android attestation of `key`, for Lee's chain on the chain tests' plane and root.
    fn android(t: &Trust, key: &KeyPair, root_id: &str) -> Attestation {
        let kd = Kd { challenge: android_challenge(ct::PLANE, root_id, "person:p_lee").to_vec(), ..Kd::default() };
        let l = leaf(key, &t.android_ca, T - DAY, T + FAR, vec![kd.extension()], None);
        Attestation::AndroidKey { chain: vec![b64(&l), b64(&t.android_ca.der), b64(&t.android_root)] }
    }

    /// An App Attest object over `bytes`, from the Mac app, valid around the chain tests' clock.
    fn mac_attests(t: &Trust, bytes: &[u8]) -> Attestation {
        apple(Ap { app_id: MAC_APP, link: bytes, from: T - DAY, to: T + 2 * DAY, ..Ap::ours() }, &t.apple_ca)
    }

    fn with(mut l: Link, a: Attestation) -> Link {
        l.attestation = Some(a);
        l
    }

    /// Lee's chain: a Pixel (Android attestation) that a root admin adds, a Mac it adds (App Attest over that link's
    /// bytes), and a command line. Returns the links, the Pixel's signer and its rcgen key.
    fn chain(p: &ct::Plane, t: &Trust) -> (Vec<Link>, State, Signer) {
        let kp = device_key();
        let pixel = Signer::p256_from(&kp.serialize_der());
        let root_id = p.roots[0].root.clone();
        let d1 =
            draft(p, person(), None, Op::Add { device: device(&pixel, Kind::Phone, "Pixel") }, admin_by(&p.phone, 2));
        let l1 = with(sign(d1, &p.phone, Some(&pixel)), android(t, &kp, &root_id));
        let s1 = check(None, &l1, &p.roots, T).unwrap();
        let mac = Signer::p256();
        let d2 = draft(
            p,
            person(),
            Some(&s1),
            Op::Add { device: device(&mac, Kind::Mac, "Mac") },
            By::Device { kid: pixel.kid() },
        );
        let bytes = d2.bytes();
        let l2 = with(sign(d2, &pixel, Some(&mac)), mac_attests(t, &bytes));
        let s2 = check(Some(&s1), &l2, &p.roots, T).unwrap();
        let cli = Signer::ed(30);
        let d3 = draft(
            p,
            person(),
            Some(&s2),
            Op::Add { device: device(&cli, Kind::Cli, "cli") },
            By::Device { kid: pixel.kid() },
        );
        let l3 = sign(d3, &pixel, Some(&cli));
        let links = vec![l1, l2, l3];
        let s = replay(&links, &p.roots, None, T).unwrap();
        (links, s, pixel)
    }

    fn reasons(c: &[Confirmation]) -> Vec<Option<Reason>> {
        c.iter().map(|c| c.reason).collect()
    }

    #[test]
    fn a_chains_phones_and_macs_are_confirmed_by_the_links_that_added_them() {
        let (p, t) = (ct::plane(), trust());
        let (links, s, _) = chain(&p, &t);
        let c = of_chain(&links, &s, &t.pins, Some(&t.list), T);
        assert_eq!(reasons(&c), [None, None, Some(Reason::Kind)]);
        assert!(c[0].confirmed && c[1].confirmed && !c[2].confirmed);
        assert_eq!(c[1].kid, s.devices[1].device.key.kid);
        // A device replaying later still counts the link as of its time, with a list from its own day.
        let later = Revocations::from_json(r#"{"entries": {"1": {"status": "REVOKED"}}}"#, T + 30 * DAY).unwrap();
        assert!(of_chain(&links, &s, &t.pins, Some(&later), T + 30 * DAY).iter().take(2).all(|c| c.confirmed));
        // No revocation list: nothing Android counts, and Apple still does.
        assert_eq!(reasons(&of_chain(&links, &s, &t.pins, None, T))[..2], [Some(Reason::Revoked), None]);
        // Production's pins hold neither test root.
        let prod = of_chain(&links, &s, &Pins::production(), Some(&t.list), T);
        assert_eq!(reasons(&prod)[..2], [Some(Reason::Root), Some(Reason::Root)]);
        // The attestation is outside the signed bytes: the chain's hashes don't change with it.
        let bare: Vec<Link> = links
            .iter()
            .cloned()
            .map(|mut l| {
                l.attestation = None;
                l
            })
            .collect();
        assert_eq!(replay(&bare, &p.roots, None, T).unwrap(), s);
        assert_eq!(
            reasons(&of_chain(&bare, &s, &t.pins, Some(&t.list), T))[..2],
            [Some(Reason::Missing), Some(Reason::Missing)]
        );
    }

    #[test]
    fn an_attestation_counts_only_beside_its_own_link() {
        let (p, t) = (ct::plane(), trust());
        let (links, s, pixel) = chain(&p, &t);
        let s1 = check(None, &links[0], &p.roots, T).unwrap();
        // The Mac's App Attest object moved to a link adding another Mac: it attested other bytes.
        let other = Signer::p256();
        let d = draft(
            &p,
            person(),
            Some(&s1),
            Op::Add { device: device(&other, Kind::Mac, "Mac") },
            By::Device { kid: pixel.kid() },
        );
        let moved = with(sign(d, &pixel, Some(&other)), links[1].attestation.clone().unwrap());
        let chain = vec![links[0].clone(), moved];
        let s2 = replay(&chain, &p.roots, None, T).unwrap();
        assert_eq!(reasons(&of_chain(&chain, &s2, &t.pins, Some(&t.list), T))[1], Some(Reason::Challenge));
        // The Pixel's Android attestation beside a link adding another phone: it certifies another key.
        let phone = Signer::p256();
        let d = draft(
            &p,
            person(),
            Some(&s1),
            Op::Add { device: device(&phone, Kind::Phone, "Phone") },
            By::Device { kid: pixel.kid() },
        );
        let moved = with(sign(d, &pixel, Some(&phone)), links[0].attestation.clone().unwrap());
        let chain = vec![links[0].clone(), moved];
        let s2 = replay(&chain, &p.roots, None, T).unwrap();
        assert_eq!(reasons(&of_chain(&chain, &s2, &t.pins, Some(&t.list), T))[1], Some(Reason::Key));
        // Links that aren't the ones the state came from confirm nothing.
        assert_eq!(reasons(&of_chain(&links[..1], &s, &t.pins, Some(&t.list), T))[1], Some(Reason::Malformed));
        assert_eq!(reasons(&of_chain(&chain, &s, &t.pins, Some(&t.list), T))[1], Some(Reason::Malformed));
    }

    #[test]
    fn a_rotated_key_is_confirmed_only_by_its_own_attestation() {
        let (p, t) = (ct::plane(), trust());
        let (links, s, pixel) = chain(&p, &t);
        let kp = device_key();
        let next = Signer::p256_from(&kp.serialize_der());
        let rotate = |a: Option<Attestation>| {
            let op = Op::Rotate { old: pixel.kid(), device: device(&next, Kind::Phone, "Pixel") };
            let mut l = sign(draft(&p, person(), Some(&s), op, By::Device { kid: pixel.kid() }), &pixel, Some(&next));
            l.attestation = a;
            let chain = [links.clone(), vec![l]].concat();
            let s = replay(&chain, &p.roots, None, T).unwrap();
            reasons(&of_chain(&chain, &s, &t.pins, Some(&t.list), T))[0]
        };
        assert_eq!(rotate(None), Some(Reason::Missing));
        assert_eq!(rotate(links[0].attestation.clone()), Some(Reason::Key));
        assert_eq!(rotate(Some(android(&t, &kp, &p.roots[0].root))), None);
    }

    #[test]
    fn only_a_link_bringing_in_a_device_carries_an_attestation() {
        let (p, t) = (ct::plane(), trust());
        let (links, s, pixel) = chain(&p, &t);
        let cli = s.devices[2].device.key.kid.clone();
        let revoke =
            sign(draft(&p, person(), Some(&s), Op::Revoke { kid: cli }, By::Device { kid: pixel.kid() }), &pixel, None);
        let a = links[0].attestation.clone().unwrap();
        assert!(check(Some(&s), &revoke, &p.roots, T).is_ok());
        assert_eq!(check(Some(&s), &with(revoke, a), &p.roots, T).unwrap_err().kind, ErrorKind::Kind);
        // As JSON it rides beside the signatures, and an unknown field in it is refused like anywhere in a link.
        let json = serde_json::to_value(&links[1]).unwrap();
        assert_eq!(json["attestation"]["format"], "apple-app-attest");
        assert_eq!(serde_json::from_value::<Link>(json.clone()).unwrap(), links[1]);
        let mut extra = json;
        extra["attestation"]["receipt"] = json!("AA");
        assert!(serde_json::from_value::<Link>(extra).is_err());
        // Both formats, through serde's internally tagged enum, which is where unknown fields slip by.
        let android = serde_json::to_value(&links[0]).unwrap();
        assert_eq!(serde_json::from_value::<Link>(android.clone()).unwrap(), links[0]);
        let mut extra = android;
        extra["attestation"]["challenge"] = json!("AA");
        assert!(serde_json::from_value::<Link>(extra).is_err());
        for bad in [
            r#"{"format": "android-key", "chain": ["AA"], "extra": 1}"#,
            r#"{"format": "apple-app-attest", "object": "AA", "keyId": "AQ", "extra": 1}"#,
            r#"{"format": "something-else", "chain": ["AA"]}"#,
        ] {
            assert!(serde_json::from_str::<Attestation>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_list_past_its_age_pauses_android_confirmations_and_says_so() {
        let (p, t) = (ct::plane(), trust());
        let (links, s, _) = chain(&p, &t);
        let plane_list = t.list.clone().max_age(72 * 3600);
        let at = |clock: i64| of_chain(&links, &s, &t.pins, Some(&plane_list), clock);
        assert!(at(T + 72 * 3600)[0].confirmed);
        let paused = &at(T + 73 * 3600)[0];
        assert_eq!(paused.reason, Some(Reason::Revoked));
        assert!(paused.why.as_deref().unwrap().starts_with("Android confirmations paused: Google's revocation list"));
        // Apple doesn't depend on it.
        assert!(at(T + 73 * 3600)[1].confirmed);
        // A device's list keeps the verifier's seven days, and no age stretches past them.
        assert!(of_chain(&links, &s, &t.pins, Some(&t.list), T + 6 * DAY)[0].confirmed);
        let longer = t.list.clone().max_age(30 * DAY);
        assert!(!of_chain(&links, &s, &t.pins, Some(&longer), T + 8 * DAY)[0].confirmed);
        let none = &of_chain(&links, &s, &t.pins, None, T)[0];
        assert!(none.why.as_deref().unwrap().contains("hasn't been fetched yet"));
    }

    #[test]
    fn a_fetched_list_replaces_the_kept_one_only_when_it_should() {
        let list = |serials: &[&str]| {
            let entries: serde_json::Map<String, Value> =
                serials.iter().map(|s| ((*s).to_string(), json!({"status": "REVOKED"}))).collect();
            Revocations::from_google(&json!({"entries": entries}).to_string(), T).unwrap()
        };
        let kept = list(&["1", "2", "3", "4"]);
        let at =
            |l: &Revocations, published: i64, kept: Option<(&Revocations, i64)>| l.replaces(Some(published), kept, T);
        assert_eq!(at(&list(&["1"]), 10, None), Ok(vec![]));
        assert_eq!(at(&list(&["1", "2", "3", "5"]), 10, Some((&kept, 10))), Ok(vec!["4".to_string()]));
        assert_eq!(at(&list(&["1", "2"]), 11, Some((&kept, 10))), Ok(vec!["3".to_string(), "4".to_string()]));
        assert_eq!(at(&list(&["1"]), 11, Some((&kept, 10))), Err(Refused::Shrunk { entries: 1, kept: 4 }));
        assert_eq!(at(&kept, 9, Some((&kept, 10))), Err(Refused::Older { published: 9, kept: 10 }));
        assert_eq!(at(&list(&[]), 11, Some((&kept, 10))), Err(Refused::Empty));
        // Undated, or dated ahead of the clock (which would refuse every real list after it), even with nothing kept.
        assert_eq!(kept.replaces(None, None, T), Err(Refused::Undated));
        assert_eq!(at(&kept, T + CLOCK_SKEW, None), Ok(vec![]));
        assert_eq!(at(&kept, T + CLOCK_SKEW + 1, None), Err(Refused::Future { published: T + CLOCK_SKEW + 1 }));
        // Read strictly: Google's shape only, serials in hex (any case), a status on each.
        assert_eq!(list(&["00AB"]).len(), 1);
        for bad in [
            r#"{"entries": {"xyz": {"status": "REVOKED"}}}"#,
            r#"{"entries": {"": {"status": "REVOKED"}}}"#,
            r#"{"entries": {"1a": {}}}"#,
            r#"{"entries": {"1a": {"status": 1}}}"#,
            r#"{"entries": {}, "more": 1}"#,
            r#"{"items": {}}"#,
            "[]",
        ] {
            assert!(Revocations::from_google(bad, T).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_plane_checks_the_certificates_at_its_own_clock() {
        let t = trust();
        let a = mac_attests(&t, b"a link");
        assert_eq!(current_at(&a, T), Ok(()));
        assert_eq!(current_at(&a, T + 3 * DAY).unwrap_err().reason, Reason::Expired);
        assert_eq!(current_at(&a, T - 2 * DAY).unwrap_err().reason, Reason::Expired);
        let kp = device_key();
        let android = android(&t, &kp, "fr_any");
        assert_eq!(current_at(&android, T), Ok(()));
        assert_eq!(current_at(&android, T - 2 * DAY).unwrap_err().reason, Reason::Expired);
        let junk = Attestation::AndroidKey { chain: vec!["AAAA".into()] };
        assert_eq!(current_at(&junk, T).unwrap_err().reason, Reason::Malformed);
    }
}
