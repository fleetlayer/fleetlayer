//! The command line's side of device chains: the links it signs check under the chain's rules, and its pins catch a
//! plane that rolls a chain back or swaps it.

use fleetlayer_plane::Key;

use super::*;

const PLANE: &str = "fp_abcdefghijklmnopqrstuvwxyz";

fn keys(seed: u8) -> DeviceKeys {
    DeviceKeys { sign: Key::from_seed(&[seed; 32]), seal: age::pq::Identity::generate() }
}

/// A root whose one admin is `keys(1)`: its versions and state.
fn rooted() -> (Vec<Version>, root::State) {
    let k = keys(1);
    let admin = admin_of(&k).unwrap();
    let v = root::first(PLANE, &admin, &Key::from_seed(&[9; 32]).public(), now()).sign(&k.sign);
    let s = root::check(None, &v, now()).unwrap();
    (vec![v], s)
}

#[test]
fn a_root_admins_first_link_and_its_revokes_check() {
    let (versions, root) = rooted();
    let roots = chain::root_states(&versions, Some(&root.root), now()).unwrap();
    let me = keys(1);
    let person = person_for(&admin_of(&me).unwrap());
    let first = first_link(&root, &me, &person, "laptop", now()).unwrap();
    let s1 = chain::check(None, &first, &roots, now()).unwrap();
    assert_eq!(s1.owner, Owner::Person { id: person.clone() });
    assert_eq!(s1.chain, chain::chain_id(&first.link.bytes()));
    assert!(!s1.devices[0].by_admin);

    // A second device, added by hand here as the apps will, then revoked by this one.
    let other = keys(2);
    let add = Draft {
        plane: PLANE.into(),
        root: root.root.clone(),
        owner: s1.owner.clone(),
        chain: Some(s1.chain.clone()),
        seq: 2,
        prev: Some(s1.hash.clone()),
        at: now(),
        op: Op::Add {
            device: Device { key: admin_of(&other).unwrap(), kind: Kind::Cli, label: "desktop".into(), login: None },
        },
        by: By::Device { kid: admin_of(&me).unwrap().kid },
    };
    let bytes = add.bytes();
    let l2 = add.signed(&me.sign.sign_raw(&bytes), Some(&other.sign.sign_raw(&bytes)));
    let s2 = chain::check(Some(&s1), &l2, &roots, now()).unwrap();
    let kid = admin_of(&other).unwrap().kid;
    let l3 = revoke_link(&s2, &me, &kid, now()).unwrap();
    let s3 = chain::check(Some(&s2), &l3, &roots, now()).unwrap();
    assert!(s3.device(&kid).is_none());
    // Only a device on the chain revokes, and only a device that's there.
    assert!(revoke_link(&s2, &keys(3), &kid, now()).is_err());
    assert!(revoke_link(&s3, &me, &kid, now()).is_err());
}

#[test]
fn pins_catch_a_rolled_back_or_swapped_chain() {
    let (versions, root) = rooted();
    let roots = chain::root_states(&versions, Some(&root.root), now()).unwrap();
    let me = keys(1);
    let person = person_for(&admin_of(&me).unwrap());
    let owner = Owner::Person { id: person.clone() };
    let first = first_link(&root, &me, &person, "laptop", now()).unwrap();
    let s1 = chain::check(None, &first, &roots, now()).unwrap();
    let l2 = revoke_link(&s1, &me, &admin_of(&me).unwrap().kid, now()).unwrap();
    let mut pins = ChainPins::default();
    let links = vec![first.clone(), l2];
    let s = checked(&links, &roots, &owner, &mut pins, now()).unwrap();
    assert_eq!(pins.seen[&s.chain], Seen { seq: 2, hash: s.hash.clone() });
    // Served again without its last link: refused.
    assert!(checked(&links[..1], &roots, &owner, &mut pins, now()).is_err());
    // Someone else's chain, for this person: refused.
    let kim = Owner::Person { id: "p_kim".into() };
    assert!(checked(&links, &roots, &kim, &mut ChainPins::default(), now()).is_err());
}

#[test]
fn chain_pins_round_trip_and_start_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert!(read_chain_pins(dir.path()).unwrap().is_empty());
    let mut all = BTreeMap::new();
    let mut p = ChainPins { mine: Some("fc_x".into()), ..Default::default() };
    p.seen.insert("fc_x".into(), Seen { seq: 3, hash: "ab".into() });
    all.insert(PLANE.to_string(), p);
    write_chain_pins(dir.path(), &all).unwrap();
    assert_eq!(read_chain_pins(dir.path()).unwrap(), all);
}

#[test]
fn numbers_are_read_as_three_groups_of_the_sas_range() {
    use super::enrol::read_numbers;
    assert_eq!(read_numbers("1234 5678 9012"), Some([1234, 5678, 9012]));
    assert_eq!(read_numbers(" 1000-9191, 4000 "), Some([1000, 9191, 4000]));
    assert_eq!(read_numbers("1234 5678"), None);
    assert_eq!(read_numbers("1234 5678 9192"), None, "9191 is the highest");
    assert_eq!(read_numbers("0999 5678 9012"), None);
    assert_eq!(read_numbers("12345678 9012"), None);
}

#[test]
fn an_ending_is_told_in_this_devices_words() {
    use super::enrol::ending;
    assert_eq!(ending("m.mismatched_sas", "anything the other side wrote"), fleetlayer_plane::enrol::MISMATCH);
    assert!(ending("fleetlayer.raced", "").starts_with("someone else used this code"));
    assert_eq!(ending("m.user", "stopped"), "the other device ended the enrolment (m.user): stopped");
    // Text that could hide or reorder what's shown, or a long one, isn't shown at all.
    assert_eq!(ending("m.user", "ok\u{202e}gnorw"), "the other device ended the enrolment (m.user): start again");
    assert_eq!(ending("m.user", &"x".repeat(301)), "the other device ended the enrolment (m.user): start again");
    assert_eq!(ending("M U", "x"), "the other device ended the enrolment (?): x");
}

#[test]
fn adding_a_device_and_approving_never_take_the_passphrase_from_the_environment() {
    let url = "https://plane.example".to_string();
    let start = ChainCommand::Start { url: url.clone(), person: None, handle: None, name: None, label: "cli".into() };
    assert!(!env_passphrase_unlocks(&start), "starting a chain puts a key that decides on it");
    assert!(!env_passphrase_unlocks(&ChainCommand::AddDevice { url: url.clone() }));
    assert!(!env_passphrase_unlocks(&ChainCommand::Approve { url: url.clone(), id: "ap_1".into() }));
    assert!(
        env_passphrase_unlocks(&ChainCommand::Deny { url: url.clone(), id: "ap_1".into() }),
        "refusing only narrows"
    );
    assert!(env_passphrase_unlocks(&ChainCommand::Show { url, person: None, plane: false }));
}
