//! One recovery kit for both of a plane's recovery keys (`docs/plane-root.md`, "A plane set up by its owner's app").
//!
//! A plane its owner's app sets up (a hosted cell) has two recovery keys from one kit seed: the root's (the seed itself
//! is its Ed25519 seed) and the plane signer's ([`crate::root::signer_recovery_key`], HKDF of the seed). The control
//! plane sees only their public halves, which it can't link to each other, so the device that makes version 1 of the
//! root sends a proof beside it: one statement naming version 1 and both public keys, signed by both keys. The control
//! plane takes version 1 on such a plane only with a proof whose signer key is the one on the plane's card and whose
//! root key is the one version 1 names. Whoever makes the root must hold both private halves, so the root can't be made
//! around a recovery key other than the kit's (a CLI that drew a fresh one, an app that lost its seed): one plane, one
//! kit.
//!
//! The proof doesn't show the signer's key was derived from the root's (that would take the seed): it shows one holder
//! has both and named them together for this root. The apps and the CLI always derive both from one seed.
//!
//! What's signed is lines of `name length:value` under a header, as in a root version, so the apps build the bytes
//! without a JSON library ([`tests::VECTOR`] pins them).

use serde::{Deserialize, Serialize};

use crate::root::{self, Version};
use crate::{Key, b64, public_from_b64, unb64};

pub const HEADER: &str = "fleetlayer plane root kit v1\n";
/// The HTTP header that carries the proof with `POST /v1/plane/root`: the proof's JSON, base64url without padding.
pub const HTTP_HEADER: &str = "fleetlayer-kit-proof";

/// Both recovery keys' public halves (base64url) and their signatures (base64url, 64 bytes each) over [`bytes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub root_recovery: String,
    pub plane_recovery: String,
    pub root_sig: String,
    pub plane_sig: String,
}

fn line(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("{name} {}:{value}\n", value.len()));
}

/// The bytes both keys sign: the header, the plane, version 1's hash (hex, as the next version names it), and the
/// root's and the plane's recovery keys (base64url).
pub fn bytes(plane: &str, version_hash: &str, root_recovery: &str, plane_recovery: &str) -> Vec<u8> {
    let mut out = HEADER.to_string();
    line(&mut out, "plane", plane);
    line(&mut out, "version", version_hash);
    line(&mut out, "root_recovery", root_recovery);
    line(&mut out, "plane_recovery", plane_recovery);
    out.into_bytes()
}

/// The proof for version 1 `v1`, from the kit's recovery key (the root's): the signer's key is derived from its seed.
pub fn prove(v1: &Version, kit: &Key) -> Proof {
    let signer = root::signer_recovery_key(&kit.seed());
    let (rr, pr) = (b64(&kit.public()), b64(&signer.public()));
    let msg = bytes(&v1.draft.plane, &root::hash(&v1.draft.bytes()), &rr, &pr);
    Proof {
        root_sig: b64(&kit.sign_raw(&msg)),
        plane_sig: b64(&signer.sign_raw(&msg)),
        root_recovery: rr,
        plane_recovery: pr,
    }
}

fn check_sig(public: &[u8; 32], msg: &[u8], sig: &str, whose: &str) -> Result<(), String> {
    let raw: [u8; 64] = unb64(sig)?.try_into().map_err(|_| format!("the {whose} signature is 64 bytes"))?;
    ed25519_dalek::VerifyingKey::from_bytes(public)
        .map_err(|e| format!("the {whose} key: {e}"))?
        .verify_strict(msg, &ed25519_dalek::Signature::from_bytes(&raw))
        .map_err(|_| format!("the {whose} recovery key's signature doesn't check out"))
}

/// Check `p` for version 1 `v1` on a plane whose card names `plane_recovery_hash` (the raw SHA-256 of the signer's
/// recovery key): the signer's key is that one, the root's is the one `v1` names, and both signed this version.
pub fn check(p: &Proof, v1: &Version, plane_recovery_hash: &[u8]) -> Result<(), String> {
    if v1.draft.version != 1 {
        return Err("a kit proof goes only with version 1".into());
    }
    let rr = public_from_b64(&p.root_recovery).map_err(|e| format!("the fleet key's recovery key: {e}"))?;
    let pr = public_from_b64(&p.plane_recovery).map_err(|e| format!("the control plane's recovery key: {e}"))?;
    if root::recovery_hash(&rr) != v1.draft.recovery {
        return Err("the fleet key's recovery key in the proof isn't the one version 1 names".into());
    }
    if <sha2::Sha256 as sha2::Digest>::digest(pr).as_slice() != plane_recovery_hash {
        return Err("the control plane's recovery key in the proof isn't the one its signer was set up with".into());
    }
    let msg = bytes(&v1.draft.plane, &root::hash(&v1.draft.bytes()), &p.root_recovery, &p.plane_recovery);
    check_sig(&rr, &msg, &p.root_sig, "fleet key's")?;
    check_sig(&pr, &msg, &p.plane_sig, "control plane's")
}

/// Check the root a plane serves (`versions`, from version 1, and the kit proof served beside them) against its card,
/// which has checked out ([`crate::check_card`]). A card that says [`crate::RECOVERY_KIT`] is a plane its owner's app
/// set up: its version 1 counts only with a proof that checks against the card, or whoever hosts it could have made the
/// root around a recovery key of its own. Any other card is a plane set up by hand, and there's nothing to check.
pub fn check_served(card: &crate::Card, versions: &[Version], proof: Option<&Proof>) -> Result<(), String> {
    if card.recovery.as_deref() != Some(crate::RECOVERY_KIT) {
        return Ok(());
    }
    let v1 = versions.first().filter(|v| v.draft.version == 1).ok_or("the fleet key has no version 1")?;
    let p = proof.ok_or(
        "this control plane was set up by its owner's app, and it serves no kit proof for its fleet key: the fleet key \
         may not be the owner's",
    )?;
    check(p, v1, &unb64(&card.recovery_hash)?).map_err(|e| format!("the fleet key's kit proof doesn't check out: {e}"))
}

/// The proof as the HTTP header carries it.
pub fn to_header(p: &Proof) -> String {
    b64(serde_json::to_string(p).expect("a proof serialises").as_bytes())
}

/// The proof from its HTTP header.
pub fn from_header(h: &str) -> Result<Proof, String> {
    let json = unb64(h.trim()).map_err(|e| format!("the kit proof isn't base64url: {e}"))?;
    serde_json::from_slice(&json).map_err(|e| format!("not a kit proof: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::{Admin, Alg};
    use sha2::{Digest, Sha256};

    const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";
    const NOW: i64 = 1_765_000_000;

    /// The bytes for a fixed statement, which the apps build the same way.
    pub const VECTOR: &str = "fleetlayer plane root kit v1\nplane 29:fp_abcdefghijklmnopqrstuvwxyz\nversion 64:0000000000000000000000000000000000000000000000000000000000000000\nroot_recovery 3:abc\nplane_recovery 3:def\n";

    fn kit() -> Key {
        Key::from_seed(&std::array::from_fn(|i| i as u8))
    }

    fn v1(recovery: &[u8; 32]) -> Version {
        let device = Key::from_seed(&[1; 32]);
        let a = Admin::new(Alg::EdDSA, &device.public()).unwrap();
        root::first(PLANE, &a, recovery, NOW).sign(&device)
    }

    fn signer_hash(kit: &Key) -> Vec<u8> {
        Sha256::digest(root::signer_recovery_key(&kit.seed()).public()).to_vec()
    }

    #[test]
    fn the_bytes_are_the_apps_bytes() {
        let msg = bytes(PLANE, &"0".repeat(64), "abc", "def");
        assert_eq!(String::from_utf8(msg).unwrap(), VECTOR);
    }

    /// For the apps: version 1 of a fixed draft, the proof's keys and signatures.
    #[test]
    fn the_proof_for_the_vector_kit() {
        let v = v1(&kit().public());
        let p = prove(&v, &kit());
        check(&p, &v, &signer_hash(&kit())).unwrap();
        // Pinned so the apps can check against them: version 1 by the device key from seed 01 01 … 01, at NOW, and the
        // proof by the kit seed 00 01 … 1f (Ed25519 signatures are deterministic).
        assert_eq!(v.sig, "pnqJUKGIn0OeaIRJAKabTygG4Iwt5uw8qFGcVmSa3hs31zHXnnY5dCUdy0cc7S_z9IkjE6ps_7FpvoDosmGxDg");
        assert_eq!(p.root_recovery, "A6EHv_POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg");
        assert_eq!(p.plane_recovery, "PRl6jM7lyxZd1YUcJeO9o45AqYPMJ8wJHlZ2-ms4hh4");
        assert_eq!(
            p.root_sig,
            "Uot2_uSzqYmfE3gBFnOtxKNLTG5G6lW5YRXueqdO0cYJACk7dQERSY_Qgcnbh4HORyWS0JnkDKqVCJmHJ3B9Bw"
        );
        assert_eq!(
            p.plane_sig,
            "hZEWM7YSCMV7td16n1qfyiF_0TuhI1WouFiLrKR_ulPZLI8GRaspzrMKdj5Tsbu-GzH8QtPmd_Qx23dTcKVfDQ"
        );
        assert_eq!(p.plane_recovery, b64(&root::signer_recovery_key(&kit().seed()).public()));
        assert_eq!(from_header(&to_header(&p)).unwrap(), p);
    }

    #[test]
    fn a_root_recovery_key_from_another_kit_is_refused() {
        let other = Key::from_seed(&[7; 32]);
        // The CLI's old way: a fresh root recovery key, proved with its own kit, on a plane set up with ours.
        let v = v1(&other.public());
        let p = prove(&v, &other);
        assert!(check(&p, &v, &signer_hash(&kit())).unwrap_err().contains("its signer was set up with"));
        // A proof from our kit for a version that names another root recovery key.
        let p = prove(&v1(&kit().public()), &kit());
        assert!(check(&p, &v, &signer_hash(&kit())).unwrap_err().contains("version 1 names"));
    }

    fn card(kit: &Key, recovery: Option<&str>) -> crate::Card {
        crate::Card {
            v: 1,
            id: PLANE.into(),
            genesis: String::new(),
            recovery_hash: b64(&signer_hash(kit)),
            recovery: recovery.map(str::to_string),
            history: vec![],
            keys: vec![],
            issued: NOW,
            expires: NOW + 60,
        }
    }

    #[test]
    fn a_root_served_for_a_kit_card_needs_its_proof() {
        let v = v1(&kit().public());
        let p = prove(&v, &kit());
        let kit_card = card(&kit(), Some(crate::RECOVERY_KIT));
        check_served(&kit_card, std::slice::from_ref(&v), Some(&p)).unwrap();
        let none = check_served(&kit_card, std::slice::from_ref(&v), None).unwrap_err();
        assert!(none.contains("serves no kit proof"), "{none}");
        // The host made the root around a recovery key of its own, and proved it with that key's own kit.
        let other = Key::from_seed(&[7; 32]);
        let theirs = v1(&other.public());
        let e = check_served(&kit_card, std::slice::from_ref(&theirs), Some(&prove(&theirs, &other))).unwrap_err();
        assert!(e.contains("its signer was set up with"), "{e}");
        assert!(check_served(&kit_card, &[], Some(&p)).unwrap_err().contains("no version 1"));
        // A plane set up by hand: nothing to check, with or without a proof.
        check_served(&card(&kit(), None), std::slice::from_ref(&theirs), None).unwrap();
    }

    #[test]
    fn a_proof_for_another_version_or_with_a_bad_signature_is_refused() {
        let v = v1(&kit().public());
        let mut p = prove(&v, &kit());
        let later = v1(&kit().public());
        let mut moved = later.clone();
        moved.draft.at += 1;
        let moved = Version { sig: later.sig, ..moved };
        assert!(check(&p, &moved, &signer_hash(&kit())).unwrap_err().contains("doesn't check out"));
        p.plane_sig = p.root_sig.clone();
        assert!(check(&p, &v, &signer_hash(&kit())).unwrap_err().contains("control plane's recovery key's signature"));
        let mut p = prove(&v, &kit());
        p.root_sig = "AAAA".into();
        assert!(check(&p, &v, &signer_hash(&kit())).unwrap_err().contains("64 bytes"));
        assert!(from_header("not base64 !").is_err());
        assert!(from_header(&b64(b"{\"root_recovery\":\"x\"}")).is_err());
    }
}
