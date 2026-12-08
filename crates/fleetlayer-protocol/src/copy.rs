//! Fleetlayer's copy deck: the words the system shows people (a session's state, an approval's sentence and buttons,
//! empty screens), written once in `copy.toml` and used by the dashboard, both phone apps and the CLI. build.rs turns
//! the deck into the modules below; the phone apps get the same strings as `Copy.swift` and `Copy.kt`, which
//! [`tests::copy_files_are_current`] keeps in step.

include!(concat!(env!("OUT_DIR"), "/copy.rs"));

/// A deck string with its `{placeholder}`s filled in, in one pass, so a value that holds braces stays as it is. A
/// placeholder with no value is left as written.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let found = after
            .find('}')
            .and_then(|close| values.iter().find(|(k, _)| *k == &after[..close]).map(|(_, v)| (*v, close)));
        match found {
            Some((v, close)) => {
                out.push_str(v);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
#[path = "copy_gen.rs"]
#[allow(dead_code, reason = "the tests use the Swift and Kotlin halves; build.rs the Rust half")]
mod copy_gen;

#[cfg(test)]
mod tests {
    use super::*;

    const DECK: &str = include_str!("../copy.toml");

    fn repo(path: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
    }

    /// Copy.swift and Copy.kt hold the deck's strings as they are now; `UPDATE_COPY=1` rewrites them.
    #[test]
    fn copy_files_are_current() {
        let deck = copy_gen::parse(DECK).expect("copy.toml");
        let files = [
            ("apps/mobile/core/Sources/FleetlayerCore/Copy.swift", copy_gen::swift(&deck)),
            ("apps/mobile/shared/src/commonMain/kotlin/ai/fleetlayer/mobile/core/Copy.kt", copy_gen::kotlin(&deck)),
        ];
        let update = std::env::var_os("UPDATE_COPY").is_some();
        let mut stale = vec![];
        for (path, want) in files {
            let path = repo(path);
            let have = std::fs::read_to_string(&path).unwrap_or_default();
            if have != want {
                if update {
                    std::fs::write(&path, want).expect("writing a copy file");
                } else {
                    stale.push(path.display().to_string());
                }
            }
        }
        assert!(
            stale.is_empty(),
            "stale copy files (run scripts/on-dev copy): {stale:?}"
        );
    }

    #[test]
    fn fill_fills_once() {
        assert_eq!(session::on_machine("planning", "server"), "planning on server");
        assert_eq!(fill("{a} and {b}", &[("a", "{b}"), ("b", "x")]), "{b} and x");
        assert_eq!(fill("{missing} {", &[]), "{missing} {");
        assert_eq!(status::NEEDS_YOU, "Needs you");
    }

    #[test]
    fn the_deck_refuses_mistakes() {
        for (bad, why) in [
            ("[a]\nKey = \"x\"", "snake_case"),
            ("[a]\nk = 1", "string or a table"),
            ("[a]\nk = \"{Who} x\"", "snake_case"),
            ("[a]\nk = \"{who x\"", "no }"),
            ("[a]\nk = \"who} x\"", "no {"),
            ("[a]\ntype = \"x\"", "keyword"),
            ("[a]\nk = \" x\"", "space"),
            ("[a]\nb = \"x\"\n[a.b]\nc = \"y\"", "duplicate key"),
        ] {
            let e = copy_gen::parse(bad).err().unwrap_or_default();
            assert!(e.contains(why), "{bad:?}: {e}");
        }
    }

    #[test]
    fn swift_and_kotlin_interpolate_placeholders() {
        let deck = copy_gen::parse("[session]\non_machine = \"{name} on \\\"{machine}\\\" $1\"").expect("deck");
        let swift = copy_gen::swift(&deck);
        assert!(
            swift.contains(
                r#"public static func onMachine(name: String, machine: String) -> String { "\(name) on \"\(machine)\" $1" }"#
            ),
            "{swift}"
        );
        let kotlin = copy_gen::kotlin(&deck);
        assert!(
            kotlin.contains(r#"fun onMachine(name: String, machine: String): String = "${name} on \"${machine}\" \$1""#),
            "{kotlin}"
        );
    }
}
