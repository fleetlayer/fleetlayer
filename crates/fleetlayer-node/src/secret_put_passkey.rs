//! A put a person signed with her passkey, on the sign-in service's put form (sc-10117, option C). The form's WebAuthn
//! assertion has the SHA-256 of [`l::passkey_put_message`] over the put's body as its challenge; this node checks it
//! with the passkey's public key as the sign-in service serves it now (`/workload/passkeys/<tenant>/<id>`, asked each time,
//! never cached, so a removed passkey or someone who left fails at once), for the person the put names, in this node's
//! own fleet: the client data (type, challenge, the sign-in service's origin, never cross-origin), the authenticator
//! data (the relying party, user presence and verification) and the signature. Then the same rules as a device's put:
//! this node's owner, or a person `identity: put_secrets_from` lists.

use base64::Engine;
use fleetlayer_protocol::link::{self as l, PasskeyKey, PasskeySigner, SecretPlain, SignedPut};
use ring::signature::{self as sig, UnparsedPublicKey};
use sha2::{Digest, Sha256};

use super::{DEVICE_ASKS, device_may_put, now_ms};
use crate::Node;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// User present and user verified, in the authenticator data's flags.
const UP: u8 = 0x01;
const UV: u8 = 0x04;

pub(super) async fn passkey_check(node: &Node, pk: &PasskeySigner, plain: &SecretPlain, signed: &SignedPut) -> Result<(), String> {
    if signed.device.is_some() || !signed.sig.is_empty() {
        return Err("a put signed by a passkey carries no other signature".into());
    }
    if plain.signer != l::person_signer(&pk.person) {
        return Err("it names another signer than the passkey's person".into());
    }
    let Some(identity) = &node.workload_identity else {
        return Err("a secret put with a passkey needs this node to have a sign-in service (identity: in node.yaml)".into());
    };
    if plain.target != node.name {
        return Err(format!("it was sealed for {}, not this node", plain.target));
    }
    let issuer = crate::openbao::issuer(node)?;
    let tenant = crate::openbao::my_tenant(node).await?;
    if plain.tenant.as_deref() != Some(tenant.as_str()) {
        return Err("it was put in another fleet than this node's".into());
    }
    if !DEVICE_ASKS.lock().await.allow(now_ms()) {
        return Err("too many puts from phones and computers this minute: try again shortly".into());
    }
    let key = passkey_key(&issuer, &tenant, &pk.passkey).await?;
    check_assertion(pk, &key, &issuer, &tenant, signed.body.as_bytes())?;
    let owner = crate::openbao::owner_of(node, &node.name, 60).await;
    device_may_put(&pk.person, owner, &identity.put_secrets_from)
}

/// The passkey `id` as the sign-in service at `issuer` serves it for someone in `tenant` (never the control plane's word).
async fn passkey_key(issuer: &str, tenant: &str, id: &str) -> Result<PasskeyKey, String> {
    if tenant.is_empty() || !tenant.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return Err("this node's tenant isn't an ID".into());
    }
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
        return Err("the passkey's ID isn't one".into());
    }
    let r = crate::openbao::client()?
        .get(format!("{issuer}/workload/passkeys/{tenant}/{id}"))
        .send()
        .await
        .map_err(|e| format!("the sign-in service ({issuer}) can't be reached: {e}"))?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("that passkey isn't one {issuer} knows (removed, or waiting for the operator's approval)"));
    }
    if !r.status().is_success() {
        return Err(format!("the sign-in service answered {}", r.status()));
    }
    let k: PasskeyKey = serde_json::from_slice(&r.bytes().await.map_err(|e| e.to_string())?)
        .map_err(|_| "the sign-in service's answer isn't a passkey's key".to_string())?;
    if k.passkey != id {
        return Err("the sign-in service answered for another passkey".into());
    }
    Ok(k)
}

/// The relying party IDs a passkey of the sign-in service at `issuer` may be for: its host, or a domain above it (as
/// its `passkey_domain` may be) with a dot in it; an address's host alone. This doesn't rule out a public suffix
/// (`co.uk`): the exact origin check binds the assertion to the sign-in service, and browsers refuse a public suffix as
/// a relying party anyway.
fn rp_id_ok(issuer: &reqwest::Url, rp: &str) -> bool {
    let Some(host) = issuer.host_str() else { return false };
    let address = host.starts_with('[') || host.parse::<std::net::IpAddr>().is_ok();
    rp == host || (!address && rp.contains('.') && host.ends_with(&format!(".{rp}")))
}

/// The assertion `pk` against the passkey's key `key`, for `body`, made on the sign-in service at `issuer`, in `tenant`.
pub(crate) fn check_assertion(pk: &PasskeySigner, key: &PasskeyKey, issuer: &str, tenant: &str, body: &[u8]) -> Result<(), String> {
    if key.passkey != pk.passkey {
        return Err("the sign-in service answered for another passkey".into());
    }
    if key.tenant != tenant {
        return Err("the passkey belongs to someone in another fleet than this node's".into());
    }
    if key.person != pk.person {
        return Err("the passkey is someone other's than the person the put names".into());
    }
    let issuer = reqwest::Url::parse(issuer).map_err(|_| "this node's identity issuer isn't an address".to_string())?;
    if !rp_id_ok(&issuer, &key.rp_id) {
        return Err(format!("the passkey is for {}, not this node's sign-in service", key.rp_id));
    }
    let bad = |what: &str| format!("the passkey's {what} isn't base64url");
    let client = B64.decode(&pk.client_data_json).map_err(|_| bad("client data"))?;
    let auth = B64.decode(&pk.authenticator_data).map_err(|_| bad("authenticator data"))?;
    let signature = B64.decode(&pk.signature).map_err(|_| bad("signature"))?;

    let c: serde_json::Value = serde_json::from_slice(&client).map_err(|_| "the passkey's client data isn't JSON".to_string())?;
    if c["type"] != "webauthn.get" {
        return Err("the passkey's assertion isn't a sign-in assertion (webauthn.get)".into());
    }
    let challenge = B64.encode(Sha256::digest(l::passkey_put_message(body)));
    if c["challenge"].as_str() != Some(challenge.as_str()) {
        return Err("the passkey signed something other than this put".into());
    }
    if c["origin"].as_str() != Some(issuer.origin().ascii_serialization().as_str()) {
        return Err("the passkey was used on another site than this node's sign-in service".into());
    }
    if !matches!(c.get("crossOrigin"), None | Some(serde_json::Value::Bool(false))) || c.get("topOrigin").is_some() {
        return Err("the passkey was used inside another site's page".into());
    }

    if auth.len() < 37 {
        return Err("the passkey's authenticator data is too short".into());
    }
    if auth[..32] != Sha256::digest(key.rp_id.as_bytes())[..] {
        return Err("the passkey's assertion is for another relying party".into());
    }
    if auth[32] & UP == 0 || auth[32] & UV == 0 {
        return Err("the passkey's assertion was made without the person present and verified".into());
    }

    let mut signed = auth;
    signed.extend_from_slice(&Sha256::digest(&client));
    let key_bytes = B64.decode(&key.key).map_err(|_| "the sign-in service's key for the passkey isn't base64url".to_string())?;
    let ok = match key.alg.as_str() {
        "ES256" => UnparsedPublicKey::new(&sig::ECDSA_P256_SHA256_ASN1, &key_bytes).verify(&signed, &signature),
        "EdDSA" => UnparsedPublicKey::new(&sig::ED25519, &key_bytes).verify(&signed, &signature),
        "RS256" => {
            let e = B64
                .decode(key.e.as_deref().unwrap_or_default())
                .map_err(|_| "the sign-in service's key for the passkey has no exponent".to_string())?;
            sig::RsaPublicKeyComponents { n: &key_bytes, e: &e }.verify(&sig::RSA_PKCS1_2048_8192_SHA256, &signed, &signature)
        }
        other => return Err(format!("the passkey's algorithm ({other}) isn't one this node checks")),
    };
    ok.map_err(|_| "the passkey's signature doesn't match its key at the sign-in service".to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair};
    use serde_json::json;

    use super::*;

    const ISSUER: &str = "https://signin.example.com";

    /// An authenticator: signs as a browser's passkey would, over the client data the browser makes.
    pub(crate) enum Authenticator {
        P256(EcdsaKeyPair),
        Ed(Ed25519KeyPair),
    }

    impl Authenticator {
        pub(crate) fn p256() -> Authenticator {
            let rng = ring::rand::SystemRandom::new();
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            Authenticator::P256(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap())
        }

        fn ed() -> Authenticator {
            let rng = ring::rand::SystemRandom::new();
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
            Authenticator::Ed(Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap())
        }

        pub(crate) fn key(&self, tenant: &str, person: &str, passkey: &str) -> PasskeyKey {
            let (alg, k) = match self {
                Authenticator::P256(k) => ("ES256", k.public_key().as_ref().to_vec()),
                Authenticator::Ed(k) => ("EdDSA", k.public_key().as_ref().to_vec()),
            };
            PasskeyKey {
                passkey: passkey.into(),
                tenant: tenant.into(),
                person: person.into(),
                rp_id: rp_of(ISSUER),
                alg: alg.into(),
                key: B64.encode(k),
                e: None,
            }
        }

        /// An assertion over `client` (the client data as JSON) with `flags`, for relying party `rp`.
        pub(crate) fn assert(&self, person: &str, passkey: &str, client: serde_json::Value, rp: &str, flags: u8) -> PasskeySigner {
            let client = serde_json::to_vec(&client).unwrap();
            let mut auth = Sha256::digest(rp.as_bytes()).to_vec();
            auth.push(flags);
            auth.extend_from_slice(&[0, 0, 0, 0]);
            let mut msg = auth.clone();
            msg.extend_from_slice(&Sha256::digest(&client));
            let signature = match self {
                Authenticator::P256(k) => k.sign(&ring::rand::SystemRandom::new(), &msg).unwrap().as_ref().to_vec(),
                Authenticator::Ed(k) => k.sign(&msg).as_ref().to_vec(),
            };
            PasskeySigner {
                person: person.into(),
                passkey: passkey.into(),
                authenticator_data: B64.encode(auth),
                client_data_json: B64.encode(client),
                signature: B64.encode(signature),
            }
        }
    }

    /// The client data a browser makes on the sign-in service for a put of `body`.
    pub(crate) fn client_data(body: &[u8], origin: &str) -> serde_json::Value {
        json!({"type": "webauthn.get", "challenge": B64.encode(Sha256::digest(l::passkey_put_message(body))),
               "origin": origin, "crossOrigin": false})
    }

    /// The relying party a test passkey is for: the issuer's host's parent, or the host itself for an address.
    pub(crate) fn rp_of(issuer: &str) -> String {
        let host = reqwest::Url::parse(issuer).unwrap().host_str().unwrap().to_string();
        if host.parse::<std::net::IpAddr>().is_ok() { host } else { host.split_once('.').unwrap().1.to_string() }
    }

    const PK: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn a_passkeys_put_is_checked_against_its_key_the_site_and_the_body() {
        for a in [Authenticator::p256(), Authenticator::ed()] {
            let body = br#"{"kind":"put"}"#;
            let key = a.key("t_home", "p_a", PK);
            let good = a.assert("p_a", PK, client_data(body, ISSUER), "example.com", UP | UV);
            assert_eq!(check_assertion(&good, &key, ISSUER, "t_home", body), Ok(()));
            let refused = |pk: &PasskeySigner, key: &PasskeyKey, body: &[u8], why: &str| {
                let e = check_assertion(pk, key, ISSUER, "t_home", body).unwrap_err();
                assert!(e.contains(why), "expected {why:?}, got {e:?}");
            };
            // Another fleet, another person's passkey, another body.
            refused(&good, &a.key("t_acme", "p_a", PK), body, "another fleet");
            refused(&good, &a.key("t_home", "p_b", PK), body, "someone other");
            refused(&good, &key, br#"{"kind":"other"}"#, "something other");
            // Signed by another passkey's key.
            refused(&good, &Authenticator::p256().key("t_home", "p_a", PK), body, "doesn't match");
            // A sign-in assertion, the device domain's message, another site, inside another site's page.
            let mut c = client_data(body, ISSUER);
            c["type"] = json!("webauthn.create");
            refused(&a.assert("p_a", PK, c, "example.com", UP | UV), &key, body, "webauthn.get");
            let mut c = client_data(body, ISSUER);
            c["challenge"] = json!(B64.encode(Sha256::digest(l::device_put_message(body))));
            refused(&a.assert("p_a", PK, c, "example.com", UP | UV), &key, body, "something other");
            let c = client_data(body, "https://evil.example.com");
            refused(&a.assert("p_a", PK, c, "example.com", UP | UV), &key, body, "another site");
            let c = client_data(body, "https://signin.example.com:8443");
            refused(&a.assert("p_a", PK, c, "example.com", UP | UV), &key, body, "another site");
            let mut c = client_data(body, ISSUER);
            c["crossOrigin"] = json!(true);
            refused(&a.assert("p_a", PK, c, "example.com", UP | UV), &key, body, "another site's page");
            let mut c = client_data(body, ISSUER);
            c["topOrigin"] = json!("https://evil.example.org");
            refused(&a.assert("p_a", PK, c, "example.com", UP | UV), &key, body, "another site's page");
            // Without the person verified or present; for another relying party.
            refused(&a.assert("p_a", PK, client_data(body, ISSUER), "example.com", UP), &key, body, "present and verified");
            refused(&a.assert("p_a", PK, client_data(body, ISSUER), "example.com", UV), &key, body, "present and verified");
            refused(&a.assert("p_a", PK, client_data(body, ISSUER), "other.com", UP | UV), &key, body, "another relying party");
            // A relying party the sign-in service names that isn't its host or above it.
            let mut wide = key.clone();
            wide.rp_id = "com".into();
            refused(&good, &wide, body, "not this node's sign-in service");
            wide.rp_id = "elsewhere.org".into();
            refused(&good, &wide, body, "not this node's sign-in service");
            assert!(!rp_id_ok(&reqwest::Url::parse("https://10.0.5.1").unwrap(), "0.5.1"), "an address's suffix");
            assert!(rp_id_ok(&reqwest::Url::parse("https://10.0.5.1").unwrap(), "10.0.5.1"));
            // An unknown algorithm.
            let mut odd = key.clone();
            odd.alg = "ES512".into();
            refused(&good, &odd, body, "isn't one this node checks");
        }
    }
}
