//! The post-quantum sealing's cryptography, checked from outside (sc-9054): age's ML-KEM-768 (RustCrypto `ml-kem`)
//! against aws-lc-rs's FIPS-validated ML-KEM-768 both ways, and age's post-quantum recipients against Go age (the
//! reference implementation) both ways.

use std::io::{Read, Write};

/// ML-KEM-768 from `ml-kem` (what age uses) and from aws-lc-rs agree: a key from either encapsulates to the other,
/// for many random keys, and every shared secret matches.
#[test]
fn ml_kem_768_agrees_with_aws_lc_rs_both_ways() {
    use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
    use ml_kem::{Decapsulate, Encapsulate, FromSeed, KeyExport, MlKem768};
    for round in 0..50u8 {
        // aws-lc-rs's key, ml-kem encapsulates, aws-lc-rs decapsulates.
        let dk = DecapsulationKey::generate(&ML_KEM_768).unwrap();
        let ek_bytes = dk.encapsulation_key().unwrap().key_bytes().unwrap();
        let ek = ml_kem::ml_kem_768::EncapsulationKey::new(ek_bytes.as_ref().try_into().unwrap()).unwrap();
        let (ct, ss) = ek.encapsulate();
        let got = dk.decapsulate(Ciphertext::from(ct.as_slice())).unwrap();
        assert_eq!(got.as_ref(), ss.as_slice(), "round {round}: aws-lc-rs key");

        // ml-kem's key (from a seed), aws-lc-rs encapsulates, ml-kem decapsulates.
        let mut seed = [0u8; 64];
        getrandom::fill(&mut seed).unwrap();
        let (dk2, ek2) = MlKem768::from_seed(&seed.into());
        let ek_aws = EncapsulationKey::new(&ML_KEM_768, ek2.to_bytes().as_slice()).unwrap();
        let (ct2, ss2) = ek_aws.encapsulate().unwrap();
        let got2 = dk2.decapsulate_slice(ct2.as_ref()).unwrap();
        assert_eq!(got2.as_slice(), ss2.as_ref(), "round {round}: ml-kem key");
    }
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!("{}/tests/fixtures/pq/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn go_identity() -> age::pq::Identity {
    fixture("go-pq-test.key").lines().find(|l| l.starts_with("AGE-SECRET-KEY-PQ-")).unwrap().parse().unwrap()
}

/// A file Go age v1.4.0 sealed to a post-quantum recipient opens here, with the key Go made.
#[test]
fn a_file_go_age_sealed_opens_here() {
    let text = fixture("go-sealed.age");
    let dec = age::Decryptor::new(age::armor::ArmoredReader::new(text.as_bytes())).unwrap();
    let mut plain = String::new();
    dec.decrypt(std::iter::once(&go_identity() as &dyn age::Identity)).unwrap().read_to_string(&mut plain).unwrap();
    assert_eq!(plain, "fleetlayer interop: sealed by Go age 1.4.0");
}

/// A file sealed here to the Go-made key's recipient. It was opened with Go age v1.4.0 (`age -d -i go-pq-test.key`)
/// when it was made, 3 Dec 2026, and gave this text; here it must still open the same way. With
/// FLEETLAYER_PQ_INTEROP_OUT set, a fresh one is written there to check by hand with Go age again.
#[test]
fn a_file_sealed_here_opens_with_go_age() {
    if let Some(out) = std::env::var_os("FLEETLAYER_PQ_INTEROP_OUT") {
        let to = go_identity().to_public();
        let enc = age::Encryptor::with_recipients(std::iter::once(&to as &dyn age::Recipient)).unwrap();
        let mut sealed = vec![];
        let a = age::armor::ArmoredWriter::wrap_output(&mut sealed, age::armor::Format::AsciiArmor).unwrap();
        let mut w = enc.wrap_output(a).unwrap();
        w.write_all(b"fleetlayer interop: sealed by Rust age 0.13.0").unwrap();
        w.finish().unwrap().finish().unwrap();
        std::fs::write(out, sealed).unwrap();
    }
    let text = fixture("rust-sealed.age");
    let dec = age::Decryptor::new(age::armor::ArmoredReader::new(text.as_bytes())).unwrap();
    let mut plain = String::new();
    dec.decrypt(std::iter::once(&go_identity() as &dyn age::Identity)).unwrap().read_to_string(&mut plain).unwrap();
    assert_eq!(plain, "fleetlayer interop: sealed by Rust age 0.13.0");
}

/// The sign-in service's put form seals in the browser with typage (plugins/signin/web/age.js), as a node's
/// `seal_nested` does: the post-quantum recipient inside, the X25519 one outside, armoured. A file it sealed opens here
/// with age, layer by layer.
#[test]
fn a_file_the_put_form_sealed_in_a_browser_opens_here() {
    let keys = fixture("browser-test.key");
    let line = |p: &str| keys.lines().find_map(|l| l.strip_prefix(p)).unwrap().to_string();
    #[allow(deprecated, reason = "age's classic X25519 keys: the outer layer of the hybrid seal is the node's classic key")]
    let x25519: age::x25519::Identity = format!("AGE-SECRET-KEY-1{}", line("x25519 ")).parse().unwrap();
    let pq: age::pq::Identity = format!("AGE-SECRET-KEY-PQ-1{}", line("pq ")).parse().unwrap();
    let text = fixture("browser-sealed.age");
    let dec = age::Decryptor::new(age::armor::ArmoredReader::new(text.as_bytes())).unwrap();
    let mut inner = vec![];
    dec.decrypt(std::iter::once(&x25519 as &dyn age::Identity)).unwrap().read_to_end(&mut inner).unwrap();
    let dec = age::Decryptor::new(&inner[..]).unwrap();
    let mut plain = String::new();
    dec.decrypt(std::iter::once(&pq as &dyn age::Identity)).unwrap().read_to_string(&mut plain).unwrap();
    assert_eq!(plain, r#"{"body":"sealed in a browser"}"#);
}
