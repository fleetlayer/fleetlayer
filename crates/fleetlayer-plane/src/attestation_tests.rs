//! The attestation checks, through vectors made here with test roots: one case per rule, so every rule is seen to
//! refuse. `fixture_for_the_apps` prints the vectors (`attestation-vectors.json`); `the_vectors_still_check` checks
//! the copy kept in the repository, which the apps check too.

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

fn b64(b: &[u8]) -> String {
    crate::b64(b)
}

fn time(t: i64) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp(t).unwrap()
}

// ---- DER, for KeyDescriptions and Apple's nonce ----

fn len(n: usize) -> Vec<u8> {
    if n < 0x80 {
        vec![n as u8]
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
        let mut out = vec![0x80 | bytes.len() as u8];
        out.extend(bytes);
        out
    }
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

/// What a test KeyDescription says; the default is a good StrongBox key.
#[derive(Clone)]
struct Kd {
    version: i64,
    security: i64,
    challenge: Vec<u8>,
    purposes: Vec<i64>,
    no_auth_required: bool,
    user_auth_type: Option<i64>,
    auth_timeout: Option<i64>,
    origin: i64,
    locked: bool,
    boot_state: i64,
    packages: Vec<&'static str>,
    digests: Vec<[u8; 32]>,
}

const DIGEST: [u8; 32] = [7; 32];

impl Default for Kd {
    fn default() -> Kd {
        Kd {
            version: 300,
            security: 2,
            challenge: android_challenge(PLANE, ROOT, OWNER).to_vec(),
            purposes: vec![2],
            no_auth_required: false,
            user_auth_type: Some(2),
            auth_timeout: None,
            origin: 0,
            locked: true,
            boot_state: 0,
            packages: vec![ANDROID_PACKAGE],
            digests: vec![DIGEST],
        }
    }
}

impl Kd {
    fn der(&self) -> Vec<u8> {
        let app_id = seq(&[
            set(&self.packages.iter().map(|p| seq(&[octets(p.as_bytes()), int(1)])).collect::<Vec<_>>()),
            set(&self.digests.iter().map(|d| octets(d)).collect::<Vec<_>>()),
        ]);
        let software = seq(&[explicit(709, octets(&app_id))]);
        let mut hw = vec![
            explicit(1, set(&self.purposes.iter().map(|&p| int(p)).collect::<Vec<_>>())),
            explicit(2, int(3)),
            explicit(3, int(256)),
            explicit(10, int(1)),
        ];
        if self.no_auth_required {
            hw.push(explicit(503, tlv(&[0x05], &[])));
        }
        if let Some(t) = self.user_auth_type {
            hw.push(explicit(504, int(t)));
        }
        if let Some(t) = self.auth_timeout {
            hw.push(explicit(505, int(t)));
        }
        hw.push(explicit(702, int(self.origin)));
        hw.push(explicit(
            704,
            seq(&[octets(&[9; 32]), boolean(self.locked), enumerated(self.boot_state), octets(&[8; 32])]),
        ));
        hw.push(explicit(706, int(202_612)));
        seq(&[
            int(self.version),
            enumerated(self.security),
            int(self.version),
            enumerated(self.security),
            octets(&self.challenge),
            octets(&[]),
            software,
            seq(&hw),
        ])
    }
}

// ---- Certificates ----

struct Ca {
    der: Vec<u8>,
    issuer: Issuer<'static, KeyPair>,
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

fn root(name: &str) -> Ca {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
    let p = params(name, NOW - 3650 * DAY, NOW + 3650 * DAY, true);
    let der = p.self_signed(&key).unwrap().der().to_vec();
    Ca { der, issuer: Issuer::new(p, key) }
}

fn intermediate(name: &str, parent: &Ca, p: CertificateParams) -> Ca {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
    let der = p.signed_by(&key, &parent.issuer).unwrap().der().to_vec();
    let _ = name;
    Ca { der, issuer: Issuer::new(p, key) }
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

const KEY_DESCRIPTION: &[u64] = &[1, 3, 6, 1, 4, 1, 11129, 2, 1, 17];
const NONCE: &[u64] = &[1, 2, 840, 113635, 100, 8, 2];

fn device_key() -> KeyPair {
    KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap()
}

// ---- Cases ----

struct Case {
    name: &'static str,
    kind: Kind,
    device_key: Vec<u8>,
    attestation: Option<Attestation>,
    at: i64,
    now: Option<i64>,
    development: bool,
    no_revocations: bool,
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
            no_revocations: false,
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
            "appleDevelopment": self.development,
            "noRevocations": self.no_revocations,
            "confirmed": self.expect.is_none(),
            "reason": self.expect,
        })
    }
}

fn run(case: &Value, pins: &Pins, revoked: &Revocations, link: &[u8]) -> Result<(), Unconfirmed> {
    let mut pins = pins.clone();
    pins.apple_development = case["appleDevelopment"].as_bool().unwrap();
    let key = crate::unb64(case["deviceKey"].as_str().unwrap()).unwrap();
    let attestation: Option<Attestation> = serde_json::from_value(case["attestation"].clone()).unwrap();
    let subject = Subject {
        kind: serde_json::from_value(case["kind"].clone()).unwrap(),
        device_key: &key,
        link_bytes: link,
        plane: PLANE,
        root: ROOT,
        owner: OWNER,
        at: case["at"].as_i64().unwrap(),
        now: case["now"].as_i64(),
    };
    let revocations = (!case["noRevocations"].as_bool().unwrap()).then_some(revoked);
    confirm(attestation.as_ref(), &subject, &pins, revocations)
}

fn check(case: &Value, pins: &Pins, revoked: &Revocations, link: &[u8]) {
    let name = case["name"].as_str().unwrap();
    let got = run(case, pins, revoked, link);
    let want: Option<Reason> = serde_json::from_value(case["reason"].clone()).unwrap();
    match (got, want) {
        (Ok(()), None) => {}
        (Err(e), Some(w)) => assert_eq!(e.reason, w, "{name}: {}", e.message),
        (got, want) => panic!("{name}: got {got:?}, want {want:?}"),
    }
}

const REVOKED_SERIAL: u64 = 0x2c8c_dddf_d5e0;

/// Every case, built from fresh test roots and keys.
fn vectors() -> Value {
    let android_root = root("Test Android root");
    let android_ca = intermediate(
        "Test Android CA",
        &android_root,
        params("Test Android CA", NOW - 3650 * DAY, NOW + 3650 * DAY, true),
    );
    let apple_root = root("Test Apple root");
    let apple_ca =
        intermediate("Test Apple CA", &apple_root, params("Test Apple CA", NOW - 3650 * DAY, NOW + 3650 * DAY, true));
    let stranger_root = root("Test Android root");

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

    let mut cases: Vec<Case> = vec![];

    // ---- Android ----
    let android = |kd: &Kd, key: &KeyPair, ca: &Ca, root: &Ca, from: i64, to: i64, serial: Option<u64>| {
        let leaf = leaf(key, ca, from, to, vec![CustomExtension::from_oid_content(KEY_DESCRIPTION, kd.der())], serial);
        Attestation::AndroidKey { chain: vec![b64(&leaf), b64(&ca.der), b64(&root.der)] }
    };
    let good = |kd: &Kd| {
        let key = device_key();
        let a = android(kd, &key, &android_ca, &android_root, NOW - DAY, NOW + 3650 * DAY, None);
        (key.public_key_raw().to_vec(), a)
    };
    let mut add = |name, kd: Kd, expect| {
        let (key, a) = good(&kd);
        cases.push(Case::new(name, Kind::Phone, &key, a, expect));
    };
    add("android strongbox", Kd::default(), None);
    add("android tee, device credential", Kd { security: 1, user_auth_type: Some(1), ..Kd::default() }, None);
    add(
        "android challenge for another person",
        Kd { challenge: android_challenge(PLANE, ROOT, "person:p_other").to_vec(), ..Kd::default() },
        Some(Reason::Challenge),
    );
    add("android challenge of 31 bytes", Kd { challenge: vec![1; 31], ..Kd::default() }, Some(Reason::Challenge));
    add("android software key", Kd { security: 0, ..Kd::default() }, Some(Reason::SecurityLevel));
    add("android keymaster 4.1", Kd { version: 41, ..Kd::default() }, Some(Reason::SecurityLevel));
    add("android encrypting key", Kd { purposes: vec![0, 2], ..Kd::default() }, Some(Reason::Authorizations));
    add(
        "android no auth required",
        Kd { no_auth_required: true, user_auth_type: None, ..Kd::default() },
        Some(Reason::Authorizations),
    );
    add("android no user auth type", Kd { user_auth_type: None, ..Kd::default() }, Some(Reason::Authorizations));
    add("android usable for 5 minutes", Kd { auth_timeout: Some(300), ..Kd::default() }, Some(Reason::Authorizations));
    add("android imported key", Kd { origin: 2, ..Kd::default() }, Some(Reason::Authorizations));
    add("android unlocked bootloader", Kd { locked: false, ..Kd::default() }, Some(Reason::Boot));
    add("android self-signed boot", Kd { boot_state: 1, ..Kd::default() }, Some(Reason::Boot));
    add("android another package", Kd { packages: vec!["com.example.other"], ..Kd::default() }, Some(Reason::App));
    add(
        "android shared user ID",
        Kd { packages: vec![ANDROID_PACKAGE, "com.example.other"], ..Kd::default() },
        Some(Reason::App),
    );
    add("android another signing certificate", Kd { digests: vec![[6; 32]], ..Kd::default() }, Some(Reason::App));
    add(
        "android an extra signing certificate",
        Kd { digests: vec![DIGEST, [6; 32]], ..Kd::default() },
        Some(Reason::App),
    );

    let kd = Kd::default();
    {
        let key = device_key();
        let other = device_key();
        let a = android(&kd, &key, &android_ca, &android_root, NOW - DAY, NOW + 3650 * DAY, None);
        cases.push(Case::new(
            "android key isn't the link's",
            Kind::Phone,
            other.public_key_raw(),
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
        let mut c =
            Case::new("android without a revocation list", Kind::Phone, key.public_key_raw(), a, Some(Reason::Revoked));
        c.no_revocations = true;
        cases.push(c);
    }
    {
        let key = device_key();
        let a = android(&kd, &key, &android_ca, &android_root, NOW - DAY, NOW + 3650 * DAY, Some(REVOKED_SERIAL));
        cases.push(Case::new("android revoked", Kind::Phone, key.public_key_raw(), a, Some(Reason::Revoked)));
    }
    {
        let key = device_key();
        let a = android(&kd, &key, &android_ca, &android_root, NOW - 30 * DAY, NOW - DAY, None);
        cases.push(Case::new(
            "android expired at the link's time",
            Kind::Phone,
            key.public_key_raw(),
            a.clone(),
            Some(Reason::Expired),
        ));
        let mut c = Case::new(
            "android backdated link, at the plane",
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
    {
        let key = device_key();
        let a = android(&kd, &key, &android_ca, &stranger_root, NOW - DAY, NOW + 3650 * DAY, None);
        let Attestation::AndroidKey { chain } = &a else { unreachable!() };
        let mut c = chain.clone();
        c[2] = b64(&stranger_root.der);
        cases.push(Case::new(
            "android unpinned root",
            Kind::Phone,
            key.public_key_raw(),
            Attestation::AndroidKey { chain: c },
            Some(Reason::Root),
        ));
    }
    {
        // The CA certificate re-signed by a key that isn't the root's, under the root's name.
        let forged = intermediate(
            "Test Android CA",
            &stranger_root,
            params("Test Android CA", NOW - 3650 * DAY, NOW + 3650 * DAY, true),
        );
        let key = device_key();
        let l = leaf(
            &key,
            &forged,
            NOW - DAY,
            NOW + 3650 * DAY,
            vec![CustomExtension::from_oid_content(KEY_DESCRIPTION, kd.der())],
            None,
        );
        let a = Attestation::AndroidKey { chain: vec![b64(&l), b64(&forged.der), b64(&android_root.der)] };
        cases.push(Case::new(
            "android CA not signed by the root",
            Kind::Phone,
            key.public_key_raw(),
            a,
            Some(Reason::Path),
        ));
    }
    {
        let not_ca = intermediate(
            "Test Android CA",
            &android_root,
            params("Test Android CA", NOW - 3650 * DAY, NOW + 3650 * DAY, false),
        );
        let key = device_key();
        let l = leaf(
            &key,
            &not_ca,
            NOW - DAY,
            NOW + 3650 * DAY,
            vec![CustomExtension::from_oid_content(KEY_DESCRIPTION, kd.der())],
            None,
        );
        let a = Attestation::AndroidKey { chain: vec![b64(&l), b64(&not_ca.der), b64(&android_root.der)] };
        cases.push(Case::new("android signer isn't a CA", Kind::Phone, key.public_key_raw(), a, Some(Reason::Path)));
    }
    {
        let key = device_key();
        let a = android(&kd, &key, &android_ca, &android_root, NOW - DAY, NOW + 3650 * DAY, None);
        let Attestation::AndroidKey { chain } = &a else { unreachable!() };
        let swapped = vec![chain[1].clone(), chain[0].clone(), chain[2].clone()];
        cases.push(Case::new(
            "android out of order",
            Kind::Phone,
            key.public_key_raw(),
            Attestation::AndroidKey { chain: swapped },
            Some(Reason::Path),
        ));
        let mut long = vec![chain[0].clone()];
        long.extend(std::iter::repeat_n(chain[1].clone(), 5));
        long.push(chain[2].clone());
        cases.push(Case::new(
            "android seven certificates",
            Kind::Phone,
            key.public_key_raw(),
            Attestation::AndroidKey { chain: long },
            Some(Reason::Path),
        ));
        let only_leaf = vec![chain[0].clone()];
        cases.push(Case::new(
            "android leaf only",
            Kind::Phone,
            key.public_key_raw(),
            Attestation::AndroidKey { chain: only_leaf },
            Some(Reason::Path),
        ));
    }
    {
        let mut p = params("Test Android CA", NOW - 3650 * DAY, NOW + 3650 * DAY, true);
        p.custom_extensions = vec![CustomExtension::from_oid_content(KEY_DESCRIPTION, kd.der())];
        let carrying = intermediate("Test Android CA", &android_root, p);
        let key = device_key();
        let l = leaf(
            &key,
            &carrying,
            NOW - DAY,
            NOW + 3650 * DAY,
            vec![CustomExtension::from_oid_content(KEY_DESCRIPTION, kd.der())],
            None,
        );
        let a = Attestation::AndroidKey { chain: vec![b64(&l), b64(&carrying.der), b64(&android_root.der)] };
        cases.push(Case::new(
            "android extension above the leaf",
            Kind::Phone,
            key.public_key_raw(),
            a,
            Some(Reason::Path),
        ));
        let bare = leaf(&key, &android_ca, NOW - DAY, NOW + 3650 * DAY, vec![], None);
        let a = Attestation::AndroidKey { chain: vec![b64(&bare), b64(&android_ca.der), b64(&android_root.der)] };
        cases.push(Case::new(
            "android leaf without the extension",
            Kind::Phone,
            key.public_key_raw(),
            a,
            Some(Reason::Malformed),
        ));
    }

    // ---- Apple ----
    struct Ap<'a> {
        app_id: &'a str,
        link: &'a [u8],
        aaguid: &'a [u8; 16],
        count: u32,
        cred_id_ok: bool,
        key_id_ok: bool,
        from: i64,
        to: i64,
    }
    let ap = Ap {
        app_id: IPHONE_APP,
        link: LINK.as_bytes(),
        aaguid: b"appattest\0\0\0\0\0\0\0",
        count: 0,
        cred_id_ok: true,
        key_id_ok: true,
        from: NOW - DAY,
        to: NOW + 2 * DAY,
    };
    let apple = |o: &Ap, ca: &Ca| {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let key_id = sha256(&[key.public_key_raw()]);
        let mut auth = sha256(&[o.app_id.as_bytes()]).to_vec();
        auth.push(0x40);
        auth.extend(o.count.to_be_bytes());
        auth.extend(o.aaguid);
        auth.extend(32u16.to_be_bytes());
        auth.extend(if o.cred_id_ok { key_id } else { [3; 32] });
        auth.extend([0xa0]); // the COSE key, which the checks don't read
        let nonce = sha256(&[&auth, &sha256(&[o.link])]);
        let ext = seq(&[explicit(1, octets(&nonce))]);
        let cred = leaf(&key, ca, o.from, o.to, vec![CustomExtension::from_oid_content(NONCE, ext)], None);
        let object = ciborium::Value::Map(vec![
            ("fmt".into(), "apple-appattest".into()),
            (
                "attStmt".into(),
                ciborium::Value::Map(vec![
                    (
                        "x5c".into(),
                        ciborium::Value::Array(vec![
                            ciborium::Value::Bytes(cred),
                            ciborium::Value::Bytes(ca.der.clone()),
                        ]),
                    ),
                    ("receipt".into(), ciborium::Value::Bytes(vec![1, 2, 3])),
                ]),
            ),
            ("authData".into(), ciborium::Value::Bytes(auth)),
        ]);
        let mut bytes = vec![];
        ciborium::into_writer(&object, &mut bytes).unwrap();
        let key_id = if o.key_id_ok { key_id } else { [4; 32] };
        Attestation::AppleAppAttest { object: b64(&bytes), key_id: b64(&key_id) }
    };
    // The chain key the link brings in: App Attest doesn't certify it (the app's own check does).
    let se = device_key();
    let se = se.public_key_raw().to_vec();
    let mut add = |name, kind, o: &Ap, ca: &Ca, expect| cases.push(Case::new(name, kind, &se, apple(o, ca), expect));
    add("apple iphone", Kind::Phone, &ap, &apple_ca, None);
    add("apple mac", Kind::Mac, &Ap { app_id: MAC_APP, ..ap }, &apple_ca, None);
    add("apple iphone app for a mac", Kind::Mac, &ap, &apple_ca, Some(Reason::App));
    add(
        "apple another app",
        Kind::Phone,
        &Ap { app_id: "TEAMID9999.com.example.other", ..ap },
        &apple_ca,
        Some(Reason::App),
    );
    add(
        "apple another link's bytes",
        Kind::Phone,
        &Ap { link: b"another link", ..ap },
        &apple_ca,
        Some(Reason::Challenge),
    );
    add(
        "apple key ID isn't the credential's",
        Kind::Phone,
        &Ap { key_id_ok: false, ..ap },
        &apple_ca,
        Some(Reason::Key),
    );
    add(
        "apple credential ID isn't the key ID",
        Kind::Phone,
        &Ap { cred_id_ok: false, ..ap },
        &apple_ca,
        Some(Reason::Key),
    );
    add("apple counter isn't 0", Kind::Phone, &Ap { count: 1, ..ap }, &apple_ca, Some(Reason::Malformed));
    add(
        "apple development build",
        Kind::Phone,
        &Ap { aaguid: b"appattestdevelop", ..ap },
        &apple_ca,
        Some(Reason::Development),
    );
    add(
        "apple expired credential",
        Kind::Phone,
        &Ap { from: NOW - 5 * DAY, to: NOW - 2 * DAY, ..ap },
        &apple_ca,
        Some(Reason::Expired),
    );
    let stranger_ca = intermediate(
        "Test Apple CA",
        &stranger_root,
        params("Test Apple CA", NOW - 3650 * DAY, NOW + 3650 * DAY, true),
    );
    add("apple unpinned root", Kind::Phone, &ap, &stranger_ca, Some(Reason::Root));
    add("apple for a command line", Kind::Cli, &ap, &apple_ca, Some(Reason::Kind));
    let mut c = Case::new(
        "apple development build, allowed by a test's pins",
        Kind::Phone,
        &se,
        apple(&Ap { aaguid: b"appattestdevelop", ..ap }, &apple_ca),
        None,
    );
    c.development = true;
    cases.push(c);
    let mut c = Case::new("no attestation", Kind::Phone, &se, apple(&ap, &apple_ca), Some(Reason::Missing));
    c.attestation = None;
    cases.push(c);

    json!({
        "about": "Device attestation vectors (sc-11235): each case is checked against the link bytes, plane, root and person below, with these pins and this revocation list. Made with test roots by fleetlayer-plane's fixture_for_the_apps.",
        "plane": PLANE,
        "root": ROOT,
        "owner": OWNER,
        "linkBytes": LINK,
        "androidChallenge": b64(&android_challenge(PLANE, ROOT, OWNER)),
        "pins": pins,
        "revoked": [format!("{REVOKED_SERIAL:x}")],
        "cases": cases.iter().map(Case::json).collect::<Vec<_>>(),
    })
}

fn check_all(v: &Value) -> usize {
    let pins: Pins = serde_json::from_value(v["pins"].clone()).unwrap();
    let revoked = Revocations::from_serials(v["revoked"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()));
    let link = v["linkBytes"].as_str().unwrap().as_bytes();
    let cases = v["cases"].as_array().unwrap();
    for case in cases {
        check(case, &pins, &revoked, link);
    }
    cases.len()
}

#[test]
fn every_rule_refuses_and_the_good_cases_confirm() {
    let v = vectors();
    assert!(check_all(&v) > 40);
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
    assert!(check_all(&v) > 40);
    assert_eq!(v["androidChallenge"], b64(&android_challenge(PLANE, ROOT, OWNER)));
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
    // https://www.apple.com/certificateinfo/ and https://android.googleapis.com/attestation/root.
    assert_eq!(hashes(&pins.apple_roots), ["1ae751fd29896d0f1f13fe226c063f445d40d8938acc6245c251ecc0679330bd"]);
    assert_eq!(
        hashes(&pins.android_roots),
        [
            "feb2ea7551ee316ed4bb443c8293b884dbfdea40b603ee3e4f4a897e4580fbae",
            "3ee44512a1af2beb39c889490c60ea3f82e43f5d5a5532f5ab9419f676cd07ec",
        ]
    );
    assert!(!pins.apple_development);
}

#[test]
fn googles_status_list_reads() {
    let list = Revocations::from_json(r#"{"entries": {"02c8cdddfd5e0": {"status": "REVOKED", "reason": "KEY_COMPROMISE"}, "8350192447815228107": {"status": "SUSPENDED"}}}"#).unwrap();
    assert!(list.revoked(&[0x2c, 0x8c, 0xdd, 0xdf, 0xd5, 0xe0]));
    assert!(list.revoked(&[0x00, 0x2c, 0x8c, 0xdd, 0xdf, 0xd5, 0xe0]), "a DER serial's leading zero");
    assert!(!list.revoked(&[0x2c]));
    assert!(Revocations::from_json("[]").is_err());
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
    };
    let pins = Pins::production();
    let none = Revocations::default();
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
        assert!(confirm(Some(&a), &subject, &pins, Some(&none)).is_err());
        let a = Attestation::AppleAppAttest { object: s.clone(), key_id: s };
        assert!(confirm(Some(&a), &subject, &pins, Some(&none)).is_err());
    }
}
