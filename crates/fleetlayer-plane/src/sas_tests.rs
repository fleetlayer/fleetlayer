use serde_json::{Value, json};

use super::*;

const VECTORS: &str = include_str!("../tests/fixtures/sas-vectors.json");
/// A start message, as canonical JSON (keys sorted, no spaces).
const START: &str = r#"{"from_device":"ALICEPHONE","hashes":["sha256"],"key_agreement_protocols":["curve25519-hkdf-sha256"],"message_authentication_codes":["hkdf-hmac-sha256.v2"],"method":"m.sas.v1","short_authentication_string":["decimal","emoji"],"transaction_id":"txn-1"}"#;

/// The vectors' values, worked out here from the two fixed secrets.
fn worked_out() -> Value {
    let (alice, bob) = (Sas::from_secret([1; 32]), Sas::from_secret([2; 32]));
    let (a, b) = (alice.agree(&bob.public_b64()).unwrap(), bob.agree(&alice.public_b64()).unwrap());
    let ap = Party { user: "p_alice", device: "ALICEPHONE", key: &alice.public_b64() };
    let bp = Party { user: "p_alice", device: "ALICEMAC", key: &bob.public_b64() };
    let info = sas_info(&ap, &bp, "txn-1");
    assert_eq!(a.bytes(&info), b.bytes(&info));
    let key_info = mac_info(&bp, &ap, "txn-1", "ed25519:ALICEMAC");
    let ids_info = mac_info(&bp, &ap, "txn-1", "KEY_IDS");
    let device_key = &STANDARD_NO_PAD.encode(b"a-device-key-of-thirty-two-bytes");
    json!({
        "alice": {"secret": hex(&[1; 32]), "public": alice.public_b64()},
        "bob": {"secret": hex(&[2; 32]), "public": bob.public_b64()},
        "start": START,
        "commitment": commitment(&bob.public_b64(), START),
        "sasInfo": info,
        "bytes": hex(&a.bytes(&info)),
        "decimals": a.decimals(&info),
        "emoji": a.emoji_indices(&info),
        "mac": {
            "keyInfo": key_info,
            "key": device_key,
            "keyMac": b.mac(device_key, &key_info),
            "idsInfo": ids_info,
            "ids": "ed25519:ALICEMAC",
            "idsMac": b.mac("ed25519:ALICEMAC", &ids_info),
        },
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn the_vectors_hold() {
    let want: Value = serde_json::from_str(VECTORS).unwrap();
    assert_eq!(worked_out(), want, "regenerate with `cargo test -p fleetlayer-plane print_sas_vectors -- --ignored --nocapture`");
}

#[test]
#[ignore = "prints the vectors to save in tests/fixtures/sas-vectors.json"]
fn print_sas_vectors() {
    println!("{}", serde_json::to_string_pretty(&worked_out()).unwrap());
}

#[test]
fn both_sides_agree_and_macs_check_only_their_own_input() {
    let (alice, bob) = (Sas::new().unwrap(), Sas::new().unwrap());
    let (a, b) = (alice.agree(&bob.public_b64()).unwrap(), bob.agree(&alice.public_b64()).unwrap());
    assert_eq!(a.decimals("info"), b.decimals("info"));
    assert_ne!(a.bytes("info"), a.bytes("other info"));
    let mac = a.mac("input", "mac info");
    assert!(b.check_mac("input", "mac info", &mac));
    assert!(!b.check_mac("input2", "mac info", &mac));
    assert!(!b.check_mac("input", "other info", &mac));
    assert!(!b.check_mac("input", "mac info", "not base64!"));
    // A third device's key gives another code.
    let eve = Sas::new().unwrap();
    assert_ne!(alice.agree(&eve.public_b64()).unwrap().bytes("info"), a.bytes("info"));
}

#[test]
fn a_key_of_small_order_is_refused() {
    let alice = Sas::new().unwrap();
    // The identity point, and a point of order 8: each makes an all-zero secret.
    let zero = STANDARD_NO_PAD.encode([0u8; 32]);
    let h = "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800";
    let order8: Vec<u8> = (0..32).map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).unwrap()).collect();
    for k in [zero, STANDARD_NO_PAD.encode(order8)] {
        assert!(alice.agree(&k).is_err(), "{k}");
    }
    assert!(alice.agree("short").is_err());
}

#[test]
fn a_commitment_checks_only_its_key_and_start() {
    let bob = Sas::new().unwrap();
    let c = commitment(&bob.public_b64(), START);
    assert!(check_commitment(&c, &bob.public_b64(), START));
    assert!(!check_commitment(&c, &Sas::new().unwrap().public_b64(), START));
    assert!(!check_commitment(&c, &bob.public_b64(), &START.replace("txn-1", "txn-2")));
}

#[test]
fn the_numbers_and_emoji_come_from_the_bits_the_specification_names() {
    assert_eq!(decimals(&[0; 6]), [1000, 1000, 1000]);
    assert_eq!(decimals(&[0xff; 6]), [9191, 9191, 9191]);
    assert_eq!(emoji_indices(&[0; 6]), [0; 7]);
    assert_eq!(emoji_indices(&[0xff; 6]), [63; 7]);
    // 0b000001_000010_000011_000100_000101_000110_000111_xxxxxx
    let b = [0x04, 0x20, 0xc4, 0x14, 0x61, 0xc0];
    assert_eq!(emoji_indices(&b), [1, 2, 3, 4, 5, 6, 7]);
}

/// Bit for bit against vodozemac, the Matrix project's implementation, both ways round.
#[test]
fn it_matches_vodozemac() {
    use vodozemac::sas::Sas as Theirs;
    for _ in 0..20 {
        let ours = Sas::new().unwrap();
        let theirs = Theirs::new();
        let their_key = theirs.public_key().to_base64();
        let theirs = theirs.diffie_hellman_with_raw(&ours.public_b64()).unwrap();
        let ours = ours.agree(&their_key).unwrap();
        let info = "MATRIX_KEY_VERIFICATION_SAS|@a:x|A|k1|@b:x|B|k2|txn";
        let tb = theirs.bytes(info);
        assert_eq!(&ours.bytes(info), tb.as_bytes());
        let (d1, d2, d3) = tb.decimals();
        assert_eq!(ours.decimals(info), [d1, d2, d3]);
        assert_eq!(ours.emoji_indices(info), tb.emoji_indices());
        let mac = theirs.calculate_mac("ed25519:KEY", "mac info").to_base64();
        assert_eq!(ours.mac("ed25519:KEY", "mac info"), mac);
        assert!(ours.check_mac("ed25519:KEY", "mac info", &mac));
    }
}
