use super::*;
use crate::envelope::EdSigner;

fn state(admins: Vec<Admin>) -> State {
    State {
        root: "fr_x".into(),
        plane: "fp_x".into(),
        version: 2,
        hash: "h".into(),
        at: 0,
        recovery: "r".into(),
        admins,
        recovered: false,
    }
}

const REQ: Request = Request { plane: "fp_x", method: METHOD, path: SUBJECTS, query: None };

fn signers() -> (EdSigner, EdSigner) {
    (EdSigner::new(crate::Key::from_seed(&[1; 32])), EdSigner::new(crate::Key::from_seed(&[2; 32])))
}

#[test]
fn a_current_admin_reads_the_subjects_for_a_minute() {
    let (a, _) = signers();
    let s = state(vec![a.admin().clone()]);
    let p = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &a, 1_000).unwrap();
    assert_eq!(p.check(&REQ, &s, 1_000 + SKEW_S), Ok(()));
    assert_eq!(p.check(&REQ, &s, 1_000 - AHEAD_S), Ok(()));
    assert_eq!(ReadProof::from_header(&p.to_header()), Ok(p.clone()));
    let err = p.check(&REQ, &s, 1_001 + SKEW_S).unwrap_err();
    assert!(err.contains("clock") && err.starts_with(&a.admin().kid), "{err}");
    assert!(p.check(&REQ, &s, 999 - AHEAD_S).unwrap_err().contains("clock"));
    // Two proofs in the same second differ, so a replay store can tell them apart.
    let q = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &a, 1_000).unwrap();
    assert_ne!(p.nonce, q.nonce);
    assert_ne!(p.sig, q.sig);
}

#[test]
fn it_names_one_route_on_one_plane_with_no_query() {
    let (a, _) = signers();
    let s = state(vec![a.admin().clone()]);
    let p = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &a, 1_000).unwrap();
    let on = |plane, method, path, query| p.check(&Request { plane, method, path, query }, &s, 1_000);
    assert!(on("fp_y", METHOD, SUBJECTS, None).unwrap_err().contains("control plane fp_x, not fp_y"));
    assert!(on("fp_x", "POST", SUBJECTS, None).unwrap_err().contains("not POST"));
    for path in ["/v1/key-log/subjects/", "/v1/key-log/%73ubjects", "/v1/key-log", "/v1/key-log/subjects/x"] {
        assert!(on("fp_x", METHOD, path, None).unwrap_err().contains(&format!("not GET {path}")), "{path}");
    }
    assert!(on("fp_x", METHOD, SUBJECTS, Some("")).unwrap_err().contains("no query"));
    assert!(on("fp_x", METHOD, SUBJECTS, Some("a=b")).unwrap_err().contains("no query"));
    // A proof for another route is refused even where the request names that route.
    let other = ReadProof::make("fr_x", "fp_x", ("GET", "/v1/key-log/leaves"), &a, 1_000).unwrap();
    let req = Request { plane: "fp_x", method: "GET", path: "/v1/key-log/leaves", query: None };
    assert!(other.check(&req, &s, 1_000).unwrap_err().contains("can't be read with a proof"));
    // Another root.
    let p = ReadProof::make("fr_y", "fp_x", (METHOD, SUBJECTS), &a, 1_000).unwrap();
    assert!(p.check(&REQ, &s, 1_000).unwrap_err().contains("root fr_y"));
}

#[test]
fn only_an_admin_now_and_only_what_it_signed() {
    let (a, b) = signers();
    let s = state(vec![a.admin().clone()]);
    let p = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &a, 1_000).unwrap();
    // Removed from the admins, or never one: the refusal names the key.
    let err = p.check(&REQ, &state(vec![b.admin().clone()]), 1_000).unwrap_err();
    assert!(err.contains("admins now") && err.contains(&a.admin().kid), "{err}");
    let err = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &b, 1_000).unwrap().check(&REQ, &s, 1_000);
    assert!(err.unwrap_err().contains(&b.admin().kid));
    // Every signed field is bound.
    for f in [
        |p: &mut ReadProof| p.at += 1,
        |p: &mut ReadProof| p.nonce = "AAAAAAAAAAAAAAAAAAAAAA".into(),
        |p: &mut ReadProof| p.sig = b64(&[0; 64]),
    ] {
        let mut moved = p.clone();
        f(&mut moved);
        assert!(moved.check(&REQ, &s, 1_000).is_err());
    }
    // Claiming another admin's key without its signature.
    let mut claimed = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &b, 1_000).unwrap();
    claimed.signer = a.admin().clone();
    assert!(claimed.check(&REQ, &s, 1_000).is_err());
}

#[test]
fn each_route_refuses_the_other_kind_of_proof_as_such() {
    let (a, _) = signers();
    let policy = crate::policy_read::ReadProof::make("fr_x", "t", &a, 1_000).unwrap();
    let err = ReadProof::from_header(&policy.to_header()).unwrap_err();
    assert!(err.starts_with("wrong kind of proof") && err.contains("policy read"), "{err}");
    let mine = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &a, 1_000).unwrap();
    let err = crate::policy_read::ReadProof::from_header(&mine.to_header()).unwrap_err();
    assert!(err.starts_with("wrong kind of proof") && err.contains(KIND), "{err}");
    // A proof claiming another kind, or this kind with a policy proof's fields.
    let mut other = mine.clone();
    other.kind = "something else".into();
    assert!(ReadProof::from_header(&other.to_header()).unwrap_err().contains("a something else proof"));
    assert!(other.check(&REQ, &state(vec![a.admin().clone()]), 1_000).unwrap_err().contains("not a key-log read"));
    assert!(ReadProof::from_header("not base64!").is_err());
    let odd = b64(br#"{"kind":"key-log read","tenant":"t"}"#);
    assert!(ReadProof::from_header(&odd).unwrap_err().starts_with("not a key-log read proof"));
}

#[test]
fn the_signed_bytes_start_with_their_own_header() {
    let (a, _) = signers();
    let p = ReadProof::make("fr_x", "fp_x", (METHOD, SUBJECTS), &a, 1_000).unwrap();
    let b = bytes(&p);
    assert!(b.starts_with(HEADER.as_bytes()));
    assert!(!b.starts_with(crate::policy_read::HEADER.as_bytes()));
}
