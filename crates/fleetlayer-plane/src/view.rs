//! The sealed channel of a browser view (sc-9817): a person's phone sees a session's browser tab, and taps and types in
//! it, through a stream the control plane relays unread. The phone dials, the node serving the browser accepts, in the
//! pattern of the plane link ([`crate::link`]), whose exchange and frame ciphers it uses:
//!
//! 1. The phone says hello: a nonce, an ephemeral X25519 key and an ephemeral ML-KEM-768 encapsulation key.
//! 2. The node answers with its nonce, ephemeral X25519 key and an ML-KEM ciphertext, and proves first: its workload key
//!    (the one a person confirmed at the sign-in service, which the phone checks there, never taking the control
//!    plane's copy) signs the transcript.
//! 3. The phone proves second, with its approver key (ES256 from the Secure Enclave or Android's keystore, or
//!    Ed25519), once the node's proof checks out.
//!
//! The transcript binds the protocol and suite, the view (tenant, node, stream, session, person and their ID, until) as the control
//! plane described it to both ends, both keys and the approver key's ID, both nonces, both ephemeral keys and the ML-KEM key and
//! ciphertext: a proof made for one view never opens another, and a plane that swaps a key or relabels a view breaks
//! the proofs. Session keys come from both secrets together under this protocol's own labels, one per direction, so
//! breaking X25519 alone reads nothing and nothing here ever shares keys with a plane link. Frames are
//! ChaCha20-Poly1305 with a counter nonce: one replayed, reordered or forged closes the view.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::link::{KEM_CT_LEN, KEM_KEY_LEN, SecretKey};
use crate::root::Admin;
use crate::unb64;

/// The protocol, said in the hello and bound into the transcript.
pub const PROTOCOL: &str = "fleetlayer-browser-view/1";
/// The one suite a view may use: the plane link's.
pub const SUITE: &str = crate::link::SUITE;
/// What every proof's signed bytes start with: the node's workload key signs nothing else under it
/// (`fleetlayer_secrets::workload::NodeKey::sign_view_proof`).
pub const PROOF_HEADER: &[u8] = b"fleetlayer-browser-view-proof/1\0";
const DOMAIN_TRANSCRIPT: &str = "fleetlayer-browser-view/1 transcript";
const INFO_P2N: &[u8] = b"fleetlayer-browser-view/1 phone to node";
const INFO_N2P: &[u8] = b"fleetlayer-browser-view/1 node to phone";

/// The view as the control plane described it to both ends: the phone from its request's answer, the node from
/// `link/browser_view_serve`. A plane that tells the two ends different things breaks the proofs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub tenant: String,
    pub node: String,
    pub stream_id: String,
    /// The session whose tab it is, `<tab>@<node>`, as the browser's stream names it.
    pub session: String,
    /// `person:<handle>`.
    pub person: String,
    /// The person's ID (`p_…`), as the sign-in service pins their phone's approver key under: the node refuses a phone
    /// pinned for anyone else.
    pub person_id: String,
    /// Until when, Unix milliseconds.
    pub until: i64,
}

/// The phone's hello.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hello {
    pub protocol: String,
    pub suite: String,
    /// base64url, 32 bytes.
    pub nonce: String,
    /// base64url, the phone's ephemeral X25519 key.
    pub eph: String,
    /// base64url, the phone's ephemeral ML-KEM-768 encapsulation key.
    pub kem_key: String,
    /// The phone's approver key, which proves in step 3.
    pub device: Admin,
    /// The approver key's ID at the control plane and the sign-in service (`apk_…`), which the node looks it up by.
    pub approver_key: String,
}

/// A hello's parts, decoded and checked: this protocol and suite only, a 32-byte nonce and ephemeral key, an ML-KEM-768
/// key, and an approver key whose ID matches it.
pub struct HelloParts {
    pub nonce: [u8; 32],
    pub eph: [u8; 32],
    pub kem_key: Vec<u8>,
}

impl Hello {
    /// The hello's parts, or why it's refused: another protocol or suite (no other is spoken), fields that aren't
    /// strict base64url of the right length, or an approver key that doesn't check out.
    pub fn check(&self) -> Result<HelloParts, String> {
        if self.protocol != PROTOCOL || self.suite != SUITE {
            return Err(format!("a browser view speaks {PROTOCOL} with {SUITE} only"));
        }
        let b32 = |s: &str, what: &str| -> Result<[u8; 32], String> {
            unb64(s)?.try_into().map_err(|_| format!("the hello's {what} isn't 32 bytes"))
        };
        let kem_key = unb64(&self.kem_key)?;
        if kem_key.len() != KEM_KEY_LEN {
            return Err(format!("an ML-KEM-768 key is {KEM_KEY_LEN} bytes"));
        }
        self.device.public()?;
        let id_ok = self.approver_key.strip_prefix("apk_").is_some_and(|r| {
            !r.is_empty() && r.len() <= 64 && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
        if !id_ok {
            return Err("the hello's approver key ID isn't one".into());
        }
        Ok(HelloParts { nonce: b32(&self.nonce, "nonce")?, eph: b32(&self.eph, "ephemeral key")?, kem_key })
    }
}

/// The node's answer and proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Accept {
    pub nonce: String,
    pub eph: String,
    pub kem_ct: String,
    /// The node's workload key's fingerprint, as its sign-in binding names it.
    pub kid: String,
    /// base64url: the node's Ed25519 signature over [`proof_message`] as [`Role::Node`].
    pub proof: String,
}

/// The phone's proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prove {
    /// base64url: the approver key's signature over [`proof_message`] as [`Role::Phone`].
    pub proof: String,
}

/// Which end a proof is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Phone,
    Node,
}

impl Role {
    fn as_bytes(self) -> &'static [u8] {
        match self {
            Role::Phone => b"phone",
            Role::Node => b"node",
        }
    }
}

/// What one handshake said, in order (each part length-prefixed). `node` is the node's workload key: its fingerprint
/// and its bytes, both bound.
pub fn transcript(
    view: &View,
    node: (&str, &[u8; 32]),
    (device, approver_key): (&Admin, &str),
    nonces: (&[u8; 32], &[u8; 32]),
    ephs: (&[u8; 32], &[u8; 32]),
    kem_key: &[u8],
    kem_ct: &[u8],
) -> Result<[u8; 32], String> {
    if kem_key.len() != KEM_KEY_LEN || kem_ct.len() != KEM_CT_LEN {
        return Err(format!("ML-KEM-768 keys are {KEM_KEY_LEN} bytes and ciphertexts {KEM_CT_LEN}"));
    }
    let until = view.until.to_be_bytes();
    let device_key = device.public()?;
    let parts: [&[u8]; 20] = [
        PROTOCOL.as_bytes(),
        SUITE.as_bytes(),
        view.tenant.as_bytes(),
        view.node.as_bytes(),
        view.stream_id.as_bytes(),
        view.session.as_bytes(),
        view.person.as_bytes(),
        view.person_id.as_bytes(),
        &until,
        node.0.as_bytes(),
        node.1,
        device.alg.name().as_bytes(),
        &device_key,
        approver_key.as_bytes(),
        nonces.0,
        nonces.1,
        ephs.0,
        ephs.1,
        kem_key,
        kem_ct,
    ];
    let mut d = Sha256::new();
    d.update(DOMAIN_TRANSCRIPT.as_bytes());
    d.update([0u8]);
    for p in parts {
        d.update((p.len() as u64).to_be_bytes());
        d.update(p);
    }
    Ok(d.finalize().into())
}

/// The bytes a proof signs: [`PROOF_HEADER`], the role, a zero byte and the transcript.
pub fn proof_message(role: Role, transcript: &[u8; 32]) -> Vec<u8> {
    let mut m = PROOF_HEADER.to_vec();
    m.extend_from_slice(role.as_bytes());
    m.push(0);
    m.extend_from_slice(transcript);
    m
}

/// Check the node's proof with its workload key (32 bytes, Ed25519), the one the phone checked at the sign-in service.
pub fn check_node_proof(workload_key: &[u8; 32], proof: &[u8], transcript: &[u8; 32]) -> Result<(), String> {
    let sig: [u8; 64] = proof.try_into().map_err(|_| "the node's proof isn't an Ed25519 signature".to_string())?;
    let key = ed25519_dalek::VerifyingKey::from_bytes(workload_key).map_err(|e| format!("not an Ed25519 key: {e}"))?;
    key.verify_strict(&proof_message(Role::Node, transcript), &ed25519_dalek::Signature::from_bytes(&sig))
        .map_err(|_| "the node's proof doesn't check out against its key: a swapped key, or another view".to_string())
}

/// Check the phone's proof with the approver key its hello named.
pub fn check_phone_proof(device: &Admin, proof: &[u8], transcript: &[u8; 32]) -> Result<(), String> {
    device
        .verifies(&proof_message(Role::Phone, transcript), proof)
        .map_err(|_| "the phone's proof doesn't check out against its approver key".to_string())
}

/// The two directions' keys (phone to node, node to phone), from both secrets, under this protocol's labels.
pub fn session_keys(x25519: &[u8; 32], mlkem: &[u8; 32], transcript: &[u8; 32]) -> (SecretKey, SecretKey) {
    crate::link::session_keys_for((INFO_P2N, INFO_N2P), x25519, mlkem, transcript)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{Ephemeral, KemSecret, Opener, Sealer, encapsulate};
    use ed25519_dalek::Signer;

    fn view() -> View {
        View {
            tenant: "default".into(),
            node: "mac".into(),
            stream_id: "s1".into(),
            session: "review@agents".into(),
            person: "person:nathan".into(),
            person_id: "p_nathan".into(),
            until: 1_800_000_000_000,
        }
    }

    fn key(seed: u8) -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
    }

    /// A whole handshake: both ends get the same keys, each proof checks out only for this view, these keys and its
    /// own role, and frames open only in order, only once, only in their own direction.
    #[test]
    fn a_view_handshake_binds_the_view_and_both_keys() {
        let (node_key, phone_key) = (key(1), key(2));
        let nk = node_key.verifying_key().to_bytes();
        let device = Admin::new(crate::root::Alg::EdDSA, phone_key.verifying_key().as_bytes()).unwrap();
        // 1. The phone's hello.
        let (pe, pk) = (Ephemeral::generate().unwrap(), KemSecret::generate().unwrap());
        let (pn, kem_key) = ([7u8; 32], pk.public());
        // 2. The node's answer.
        let ne = Ephemeral::generate().unwrap();
        let nn = [9u8; 32];
        let (ct, node_mlkem) = encapsulate(&kem_key).unwrap();
        let t = transcript(
            &view(),
            ("kid1", &nk),
            (&device, "apk_1"),
            (&pn, &nn),
            (&pe.public(), &ne.public()),
            &kem_key,
            &ct,
        )
        .unwrap();
        let node_proof = node_key.sign(&proof_message(Role::Node, &t)).to_bytes();
        // The phone checks it, then proves.
        check_node_proof(node_key.verifying_key().as_bytes(), &node_proof, &t).unwrap();
        assert!(check_node_proof(key(3).verifying_key().as_bytes(), &node_proof, &t).is_err(), "a swapped node key");
        let phone_proof = phone_key.sign(&proof_message(Role::Phone, &t)).to_bytes();
        check_phone_proof(&device, &phone_proof, &t).unwrap();
        assert!(check_phone_proof(&device, &node_proof, &t).is_err(), "a proof for the other role");
        // Another view, node key ID or device gives another transcript.
        let mut other = view();
        other.stream_id = "s2".into();
        let t2 = transcript(
            &other,
            ("kid1", &nk),
            (&device, "apk_1"),
            (&pn, &nn),
            (&pe.public(), &ne.public()),
            &kem_key,
            &ct,
        )
        .unwrap();
        assert!(check_node_proof(node_key.verifying_key().as_bytes(), &node_proof, &t2).is_err());
        let t3 = transcript(
            &view(),
            ("kid2", &nk),
            (&device, "apk_1"),
            (&pn, &nn),
            (&pe.public(), &ne.public()),
            &kem_key,
            &ct,
        )
        .unwrap();
        assert_ne!(t, t3);
        let swapped = Admin::new(crate::root::Alg::EdDSA, key(4).verifying_key().as_bytes()).unwrap();
        let t4 = transcript(
            &view(),
            ("kid1", &nk),
            (&swapped, "apk_1"),
            (&pn, &nn),
            (&pe.public(), &ne.public()),
            &kem_key,
            &ct,
        )
        .unwrap();
        assert_ne!(t, t4);
        let t5 = transcript(
            &view(),
            ("kid1", &nk),
            (&device, "apk_2"),
            (&pn, &nn),
            (&pe.public(), &ne.public()),
            &kem_key,
            &ct,
        )
        .unwrap();
        assert_ne!(t, t5, "another approver key ID");
        let mut someone_else = view();
        someone_else.person_id = "p_dana".into();
        let t6 = transcript(
            &someone_else,
            ("kid1", &nk),
            (&device, "apk_1"),
            (&pn, &nn),
            (&pe.public(), &ne.public()),
            &kem_key,
            &ct,
        )
        .unwrap();
        assert_ne!(t, t6, "another person");
        assert!(
            transcript(
                &view(),
                ("kid1", &nk),
                (&device, "apk_1"),
                (&pn, &nn),
                (&pe.public(), &ne.public()),
                &kem_key[1..],
                &ct
            )
            .is_err()
        );
        // Both ends' keys.
        let phone_x = pe.agree(&ne.public()).unwrap();
        let phone_m = pk.decapsulate(&ct).unwrap();
        let node_x = ne.agree(&pe.public()).unwrap();
        let (p2n, n2p) = session_keys(&phone_x, &phone_m, &t);
        let (p2n_node, n2p_node) = session_keys(&node_x, &node_mlkem, &t);
        assert_eq!((*p2n, *n2p), (*p2n_node, *n2p_node));
        assert_ne!(*p2n, *n2p, "one key a direction");
        let (link_d2a, _) = crate::link::session_keys(&phone_x, &phone_m, &t);
        assert_ne!(*link_d2a, *p2n, "never a control plane link's keys");
        let (mut seal, mut open) = (Sealer::new(&p2n), Opener::new(&p2n_node));
        let (a, b) = (seal.seal(b"tap 10 20").unwrap(), seal.seal(b"text hi").unwrap());
        assert!(open.open(&b).is_err(), "out of order");
        let mut open = Opener::new(&p2n_node);
        assert_eq!(open.open(&a).unwrap(), b"tap 10 20");
        assert!(open.open(&a).is_err(), "replayed");
        assert!(Opener::new(&n2p).open(&a).is_err(), "the other direction's key");
    }

    /// Only this protocol and suite, strict base64url, the right lengths and an approver key that checks out.
    #[test]
    fn a_hello_is_checked_before_anything_else() {
        use base64::Engine;
        let enc = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
        let device = Admin::new(crate::root::Alg::EdDSA, key(2).verifying_key().as_bytes()).unwrap();
        let good = Hello {
            protocol: PROTOCOL.into(),
            suite: SUITE.into(),
            nonce: enc(&[1; 32]),
            eph: enc(&[2; 32]),
            kem_key: enc(&KemSecret::generate().unwrap().public()),
            device: device.clone(),
            approver_key: "apk_1".into(),
        };
        let parts = good.check().unwrap();
        assert_eq!((parts.nonce, parts.eph), ([1; 32], [2; 32]));
        let refused = |f: &dyn Fn(&mut Hello)| {
            let mut h = good.clone();
            f(&mut h);
            h.check().is_err()
        };
        assert!(refused(&|h| h.protocol = "fleetlayer-browser-view/2".into()));
        assert!(refused(&|h| h.suite = "x25519/hkdf-sha256/chacha20poly1305".into()), "no classical suite");
        assert!(refused(&|h| h.nonce = enc(&[1; 31])));
        assert!(refused(&|h| h.eph = format!("{}=", enc(&[2; 32]))), "padding isn't strict base64url");
        assert!(refused(&|h| h.kem_key = enc(&[0; 32])));
        assert!(refused(&|h| h.device.kid = "aaaaaaaaaaaaaaaa".into()), "a key ID that isn't its key's");
        assert!(refused(&|h| h.approver_key = "apk_../x".into()), "an approver key ID that isn't one");
        assert!(refused(&|h| h.approver_key = "key_1".into()));
    }

    /// Proofs start with the header the node's workload key signs under, and nothing else it signs does.
    #[test]
    fn proofs_carry_their_own_header() {
        let m = proof_message(Role::Node, &[0u8; 32]);
        assert!(m.starts_with(PROOF_HEADER));
        assert!(!m.starts_with(b"fleetlayer envelope v1\n"));
    }
}
