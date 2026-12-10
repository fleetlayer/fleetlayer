//! Where the node may ask [`super::on`] whether names are sealed and act on the answer (sc-10145). Code that works out a
//! session's name and sends it to the control plane uses [`super::on_for_request`], `Session::wire_name` /
//! `caller_on` or [`super::sealing`] / `address_of` instead, inside a request scope (`crate::link::one_request`): they
//! hold what the request sends to the moment it named a session in the clear, so it isn't sent once the node has begun
//! sealing. A new `sealed_names::on(` fails this test; if it truly sends nothing named in the clear through the link,
//! add it here with why.

/// File, how many times it calls `sealed_names::on(`, and why each is safe.
const ALLOWED: &[(&str, usize, &str)] = &[
    (
        "last_tabs.rs",
        1,
        "link/session_tab answers on the asking control plane's own connection, and answers no tab while names are sealed",
    ),
    ("link.rs", 3, "the hello's sealedNames flag (a bool, no name), and two tests"),
    (
        "sealed_directory.rs",
        2,
        "session reports go on the one link they were built for, published after the welcome; open_in reads an answer, \
        it sends nothing",
    ),
    (
        "sessions.rs",
        1,
        "the fallback when sealing() can't ask the control plane: sealed() then decides, and its caller records",
    ),
    (
        "start.rs",
        2,
        "the start's report records the hold itself (named_clear) in its own scope; the audit note goes into the \
        node's signed journal, not through the link",
    ),
    ("transcripts.rs", 1, "a transcript search answers on the asking control plane's own connection"),
];

#[test]
fn only_known_places_ask_whether_names_are_sealed_without_holding_the_request() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = vec![];
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !name.ends_with(".rs") || name == "sealed_names.rs" || name == "sealed_names_uses_tests.rs" {
            continue;
        }
        let n = std::fs::read_to_string(&path).unwrap().matches("sealed_names::on(").count();
        if n > 0 {
            found.push((name, n));
        }
    }
    found.sort();
    let allowed: Vec<(String, usize)> = ALLOWED.iter().map(|(f, n, _)| (f.to_string(), *n)).collect();
    assert_eq!(
        found, allowed,
        "sealed_names::on( is used somewhere new (or no longer): code that sends a session's name to the control plane \
         uses sealed_names::on_for_request, Session::wire_name/caller_on or sealed_names::sealing/address_of inside a \
         request (crates/fleetlayer-node/AGENTS.md); update ALLOWED in sealed_names_uses_tests.rs only for a use that \
         sends no clear name through the link, with why"
    );
}
