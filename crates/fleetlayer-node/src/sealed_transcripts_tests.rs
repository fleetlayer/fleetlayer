use super::*;
use base64::Engine;
use fleetlayer_plane::envelope::{EdSigner, Signer};

fn signer(seed: u8) -> EdSigner {
    EdSigner::new(fleetlayer_plane::Key::from_seed(&[seed; 32]))
}

fn trusting(pairs: &[(&EdSigner, &str)]) -> Senders {
    pairs.iter().map(|(s, n)| (s.admin().kid.clone(), (n.to_string(), s.admin().clone()))).collect()
}

fn sealing_to(reader: &age::pq::Identity, nonce: &str) -> Sealing {
    Sealing { nonce: nonce.into(), readers: vec![Reader::trusted(&reader.to_public().to_string()).unwrap()] }
}

fn range(nonce: &str) -> l::TranscriptRange {
    l::TranscriptRange { tail: Some(4096), timeline: Some(true), nonce: Some(nonce.into()), ..Default::default() }
}

fn chunk(session: &str, text: &str) -> l::TranscriptChunk {
    l::TranscriptChunk {
        session_id: session.into(),
        format: l::TRANSCRIPT_TIMELINE.into(),
        size: 900,
        offset: 100,
        next: 900,
        data: base64::engine::general_purpose::STANDARD.encode(text),
        cut: 0,
        skipped: 0,
        epoch: Some("e1".into()),
        sealed: None,
    }
}

const N1: &str = "0123456789abcdef0123456789abcdef";
const N2: &str = "fedcba9876543210fedcba9876543210";

#[test]
fn a_page_opens_only_for_its_reader_from_its_node_for_its_request() {
    let server = signer(1);
    let laptop = age::pq::Identity::generate();
    let plane = age::pq::Identity::generate();
    let senders = trusting(&[(&server, "server")]);
    let now = jiff::Timestamp::now();
    let page = chunk("s1", "{\"kind\":\"user\",\"text\":\"the secret plan\"}\n");
    let sealed =
        seal_page_with(&server, "server", &sealing_to(&laptop, N1), &range(N1), &names(), page.clone(), now).unwrap();
    // The plane sees the session and the format, nothing of the page.
    let text = serde_json::to_string(&sealed).unwrap();
    assert!(!text.contains("secret") && sealed.data.is_empty() && sealed.size == 0 && sealed.epoch.is_none(), "{text}");
    assert_eq!((sealed.session_id.as_str(), sealed.format.as_str()), ("s1", l::TRANSCRIPT_TIMELINE));
    assert_eq!(open_page_with(&laptop, &senders, "server", "review", &range(N1), sealed.clone()).unwrap(), page);
    // Not sealed to the plane.
    assert!(open_page_with(&plane, &senders, "server", "review", &range(N1), sealed.clone()).is_err());
    // Not from the node the read went to.
    let e = open_page_with(&laptop, &trusting(&[(&server, "desk")]), "server", "review", &range(N1), sealed.clone())
        .unwrap_err();
    assert!(e.contains("sealed by desk"), "{e}");
    // Replayed for another request: another nonce, or the same nonce with another range.
    assert!(open_page_with(&laptop, &senders, "server", "review", &range(N2), sealed.clone()).is_err());
    let other = l::TranscriptRange { tail: Some(8192), ..range(N1) };
    let e = open_page_with(&laptop, &senders, "server", "review", &other, sealed.clone()).unwrap_err();
    assert!(e.contains("another request"), "{e}");
    // Relabelled as another session's.
    let moved = l::TranscriptChunk { session_id: "s2".into(), ..sealed.clone() };
    let e = open_page_with(&laptop, &senders, "server", "review", &range(N1), moved).unwrap_err();
    assert!(e.contains("relabelled"), "{e}");
    // Sealed by a key the reader doesn't trust (the plane making a page of its own).
    let forged =
        seal_page_with(&signer(9), "server", &sealing_to(&laptop, N1), &range(N1), &names(), page, now).unwrap();
    assert!(open_page_with(&laptop, &senders, "server", "review", &range(N1), forged).is_err());
}

fn names() -> Vec<String> {
    vec!["s1".into(), "review".into()]
}

#[test]
fn a_page_of_another_session_than_the_one_asked_for_is_refused() {
    let server = signer(1);
    let laptop = age::pq::Identity::generate();
    let senders = trusting(&[(&server, "server")]);
    // The reader asked for review; the plane had the node read deploy (s2) with the reader's own range and nonce.
    let deploy = vec!["s2".to_string(), "deploy".to_string()];
    let page = chunk("s2", "{\"kind\":\"user\",\"text\":\"rm -rf\"}\n");
    let swapped =
        seal_page_with(&server, "server", &sealing_to(&laptop, N1), &range(N1), &deploy, page, jiff::Timestamp::now())
            .unwrap();
    let e = open_page_with(&laptop, &senders, "server", "review", &range(N1), swapped.clone()).unwrap_err();
    assert!(e.contains("another session"), "{e}");
    // Asked for by its ID or its tab, the same page opens.
    assert!(open_page_with(&laptop, &senders, "server", "deploy", &range(N1), swapped.clone()).is_ok());
    assert!(open_page_with(&laptop, &senders, "server", "s2", &range(N1), swapped).is_ok());
}

#[test]
fn a_persons_machine_seals_to_her_devices_alone() {
    let key = |_: u8| Reader::trusted(&age::pq::Identity::generate().to_public().to_string()).unwrap();
    let (admin, hers) = (key(1), key(2));
    let kids = |r: &[Reader]| r.iter().map(|r| r.kid().to_string()).collect::<Vec<_>>();
    // Her machine: the admins' devices are left out, whatever the plane says.
    assert_eq!(kids(&person_readers(true, vec![admin.clone()], vec![hers.clone()])), kids(std::slice::from_ref(&hers)));
    // The admins' machine: theirs too, each key once.
    let both = person_readers(false, vec![admin.clone(), hers.clone()], vec![hers.clone()]);
    assert_eq!(kids(&both), kids(&[admin, hers]));
    assert!(person_readers(true, vec![], vec![]).is_empty());
}

fn hit(session: &str, offset: u64, excerpt: &str) -> l::TranscriptHit {
    l::TranscriptHit {
        session_id: session.into(),
        agent_id: None,
        tab: Some("review".into()),
        offset,
        kind: Some("user".into()),
        timestamp: Some("2026-12-07T10:00:00Z".into()),
        excerpt: excerpt.into(),
        score: Some(500),
        sealed: None,
    }
}

#[test]
fn search_hits_are_sealed_one_by_one_and_left_out_when_moved() {
    let server = signer(1);
    let laptop = age::pq::Identity::generate();
    let senders = trusting(&[(&server, "server")]);
    let query = l::TranscriptQuery { text: "deploy key".into(), nonce: Some(N1.into()), ..Default::default() };
    let mut hits = l::TranscriptHits {
        node: "server".into(),
        hits: vec![hit("s1", 10, "rotate the deploy key"), hit("s2", 20, "the deploy key leaked")],
        ..Default::default()
    };
    let now = jiff::Timestamp::now();
    seal_hits_with(&server, "server", &sealing_to(&laptop, N1), "deploy key", &mut hits, now).unwrap();
    let text = serde_json::to_string(&hits).unwrap();
    assert!(!text.contains("rotate") && !text.contains("leaked") && !text.contains("2026-12-07"), "{text}");
    // What the plane filters and ranks by stays.
    assert_eq!((hits.hits[1].session_id.as_str(), hits.hits[1].offset, hits.hits[1].score), ("s2", 20, Some(500)));

    let mut opened = hits.hits.clone();
    open_hits_with(&laptop, &senders, &|_| "server".into(), &query, &mut opened);
    assert_eq!(opened, vec![hit("s1", 10, "rotate the deploy key"), hit("s2", 20, "the deploy key leaked")]);

    // The plane swaps one hit's envelope onto another hit, or replays the search for other text: left out.
    let mut moved = hits.hits.clone();
    moved[0].sealed = moved[1].sealed.clone();
    open_hits_with(&laptop, &senders, &|_| "server".into(), &query, &mut moved);
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].offset, 20);
    let other = l::TranscriptQuery { text: "deploy".into(), ..query.clone() };
    let mut replayed = hits.hits.clone();
    open_hits_with(&laptop, &senders, &|_| "server".into(), &other, &mut replayed);
    assert!(replayed.is_empty());
    // Said to come from another node.
    // The same hit twice: shown once.
    let mut twice = vec![hits.hits[0].clone(), hits.hits[0].clone()];
    open_hits_with(&laptop, &senders, &|_| "server".into(), &query, &mut twice);
    assert_eq!(twice.len(), 1);
    let mut elsewhere = hits.hits.clone();
    open_hits_with(&laptop, &senders, &|_| "desk".into(), &query, &mut elsewhere);
    assert!(elsewhere.is_empty());
}

#[test]
fn a_nonce_is_long_and_plain() {
    assert!(nonce_ok(N1));
    assert!(nonce_ok(&nonce().unwrap()));
    assert!(!nonce_ok("short"));
    assert!(!nonce_ok(&format!("{N1} extra")));
    assert!(!nonce_ok(&"a".repeat(129)));
}

/// Prints a sealed timeline page (as the plane passes it on) sealed to the phone app's age test key (`AgePqTests`),
/// signed by seed `[1; 32]` as node `laptop`, for the newest page with the plane's default tail and nonce `N1`, for the
/// phone's fixture (`SealedTranscriptsTests.aRustSealedPageOpens`): `scripts/on-dev test --bins --
/// fixture_page_for_the_phone --ignored --nocapture`. Age sealing is random, so each run prints a different page.
#[test]
#[ignore = "prints a fixture for the phone app's tests"]
fn fixture_page_for_the_phone() {
    const PHONE: &str = include_str!("../tests/fixtures/phone-age-recipient.txt");
    let s = Sealing { nonce: N1.into(), readers: vec![Reader::trusted(PHONE.trim()).unwrap()] };
    let range =
        l::TranscriptRange { tail: Some(2 << 20), timeline: Some(true), nonce: Some(N1.into()), ..Default::default() };
    let names: Vec<String> = ["s1", "web", "web (laptop)"].map(String::from).to_vec();
    let page = chunk("s1", "{\"id\":\"10.0\",\"kind\":\"user\",\"text\":\"hi\"}\n");
    let sealed = seal_page_with(&signer(1), "laptop", &s, &range, &names, page, jiff::Timestamp::now()).unwrap();
    println!("{}", serde_json::to_string(&sealed).unwrap());
}

/// The dashboard reading for a person (sc-10439): sealed to its node only when that machine has this one's owner, and
/// on a person's machine only for her; an owner that can't be confirmed refuses.
#[test]
fn a_page_for_a_person_goes_only_to_a_machine_of_the_same_owner() {
    let p = |s: &str| Ok(Some(s.to_string()));
    assert!(same_owner_for_person("masha-mac", "masha-box", "p_masha", p("p_masha"), p("p_masha")).is_ok());
    let e = same_owner_for_person("masha-mac", "laptop", "p_masha", p("p_masha"), p("p_nathan")).unwrap_err();
    assert!(e.contains("sealed to p_masha's devices") && e.contains("laptop isn't theirs"), "{e}");
    let e = same_owner_for_person("masha-mac", "masha-box", "p_nathan", p("p_masha"), p("p_masha")).unwrap_err();
    assert!(e.contains("read only for them"), "an admin isn't read for on her machine: {e}");
    assert!(same_owner_for_person("ci", "build", "p_dana", p("team:infra"), p("team:infra")).is_ok());
    assert!(same_owner_for_person("ci", "box", "p_dana", Ok(None), Ok(None)).is_ok(), "nobody's alike");
    assert!(same_owner_for_person("ci", "box", "p_dana", p("team:infra"), Ok(None)).is_err());
    let e = same_owner_for_person("mac", "box", "p_masha", Err("offline".into()), p("p_masha")).unwrap_err();
    assert!(e.contains("can't be confirmed") && e.contains("offline"), "{e}");
    assert!(same_owner_for_person("mac", "box", "p_masha", p("p_masha"), Err("offline".into())).is_err());
}

#[test]
fn a_sealing_node_refuses_a_delegate_read_and_another_serves_it() {
    let e = no_delegate(true, "masha-mac", true).unwrap_err();
    assert!(e.message.contains("through its own node"), "{}", e.message);
    assert!(no_delegate(false, "box", true).is_ok());
    assert!(no_delegate(true, "masha-mac", false).is_ok());
}
