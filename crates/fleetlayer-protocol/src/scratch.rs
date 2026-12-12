//! Where a session works when the person starting it names no folder (sc-12518): `~/fleetlayer/<its name>` on its
//! node, made there when missing. A phone has no way to know a path on the computer, and the home folder itself won't
//! do (Claude Code asks whether to trust it every time).

/// The folder under the node's home that holds sessions' own folders.
pub const ROOT: &str = "~/fleetlayer";

/// A session's own folder, from its name: lowercase (so `Docs` and `docs` share one), letters, digits, `-`, `_` and
/// `.` kept, every other run of characters one `-`, never starting with `.` or `-` (so never hidden, never `..`),
/// `session` when nothing is left.
pub fn folder(tab: &str) -> String {
    let mut name = String::new();
    for c in tab.trim().to_lowercase().chars() {
        if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
            name.push(c);
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_start_matches(['.', '-']).trim_end_matches('-');
    let name: String = name.chars().take(64).collect();
    format!("{ROOT}/{}", if name.is_empty() { "session" } else { &name })
}

/// The name a new session gets when none is typed: its harness and the next number on that node, counted past every
/// name the node has had, so a message meant for an ended `claude-1` never reaches a new one.
pub fn next_tab<'a>(harness: &str, seen: impl IntoIterator<Item = &'a str>) -> String {
    let prefix = format!("{harness}-");
    let last = seen.into_iter().filter_map(|t| t.strip_prefix(&prefix)?.parse::<u32>().ok()).max().unwrap_or(0);
    format!("{harness}-{}", last.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_named_after_the_session_and_stays_inside_the_root() {
        assert_eq!(folder("claude-1"), "~/fleetlayer/claude-1");
        assert_eq!(folder("Docs review"), "~/fleetlayer/docs-review");
        assert_eq!(folder(".hidden"), "~/fleetlayer/hidden");
        assert_eq!(folder("-x"), "~/fleetlayer/x");
        assert_eq!(folder("../../.ssh"), "~/fleetlayer/ssh");
        assert_eq!(folder("a/b"), "~/fleetlayer/a-b");
        assert_eq!(folder(".."), "~/fleetlayer/session");
        assert_eq!(folder("  "), "~/fleetlayer/session");
        assert_eq!(folder("billing!"), "~/fleetlayer/billing");
    }

    #[test]
    fn the_next_name_counts_past_every_name_the_node_has_had() {
        assert_eq!(next_tab("claude", []), "claude-1");
        assert_eq!(next_tab("claude", ["claude-1", "claude-3", "codex-7", "claude-x", "billing"]), "claude-4");
        assert_eq!(next_tab("codex", ["claude-1", "codex-7"]), "codex-8");
    }
}
