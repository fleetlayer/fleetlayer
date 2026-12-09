//! A person's own instruction file (sc-8682, `docs/guides/agent-instructions.md`): the rules both ends keep, the text
//! the person is shown and signs, and the check of their device's signature.
//!
//! The control plane builds a proposal's detail; the node that holds the file builds the same change from the file
//! as it is on disk and the proposed text, and applies only if the detail the person's device signed ends with exactly
//! that change. So what's written is what was shown, and the control plane's word isn't needed for it.

use std::path::Path;

use sha2::{Digest, Sha256};

/// The largest file (and proposed text) handled: an instruction file every session reads.
pub const MAX_BYTES: usize = 64 * 1024;

/// The line before the agent's one-line reason; everything else in a detail is Fleetlayer's.
pub const WHY_LABEL: &str = "THE AGENT'S REASON (its own words, one line, not checked):";

/// The request's verb, and its target: `instructions:own/<name>@<node>#<proposal ID>`.
pub const VERB: &str = "set";

pub fn target(name: &str, node: &str, proposal: &str) -> String {
    format!("instructions:own/{name}@{node}#{proposal}")
}

/// Why a file can't be granted, whatever node.yaml says, or None. `path` is absolute; `home` the node's home.
///
/// Never the per-machine file (`*.this-machine.md`), never Fleetlayer's own copy (`fleetlayer.md`) or a Codex or
/// Gemini file (Claude Code's global file only, for now), never outside the home folder, and never through a
/// symbolic link anywhere on the way: a link could point the write at another file between the check and the write.
pub fn refused(path: &Path, home: &Path) -> Option<String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if name.ends_with(".this-machine.md") {
        return Some(format!("{name} is the machine's own file, which Fleetlayer never changes"));
    }
    if name == "fleetlayer.md" {
        return Some("fleetlayer.md is Fleetlayer's own copy of the fleet instructions".into());
    }
    if name != "CLAUDE.md" {
        return Some(format!("{name}: only Claude Code's global CLAUDE.md can be granted for now"));
    }
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Some(format!("{} isn't a plain absolute path", path.display()));
    }
    let Ok(rest) = path.strip_prefix(home) else {
        return Some(format!("{} is outside the home folder ({})", path.display(), home.display()));
    };
    // Every step from the home folder down, the file included: none may be a symbolic link.
    let mut at = home.to_path_buf();
    if is_link(&at) {
        return Some(format!("{} is a symbolic link", at.display()));
    }
    for part in rest.components() {
        at.push(part);
        if is_link(&at) {
            return Some(format!("{} is a symbolic link", at.display()));
        }
    }
    None
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

/// Why a text can't be shown to a person whole, or None: too long, or with characters that don't show.
pub fn unreadable(text: &str) -> Option<String> {
    if text.len() > MAX_BYTES {
        return Some(format!("it's {} KB, over {} KB", text.len().div_ceil(1024), MAX_BYTES / 1024));
    }
    let hidden: Vec<String> = text
        .chars()
        .filter(|c| {
            fleetlayer_protocol::plain::is_hidden(*c)
                || (c.is_control() && !matches!(c, '\n' | '\t'))
                || matches!(c, '\u{2028}' | '\u{2029}')
        })
        .map(|c| format!("U+{:04X}", c as u32))
        .collect();
    if !hidden.is_empty() {
        return Some(format!("it has characters that don't show ({})", hidden.join(", ")));
    }
    None
}

pub fn sha256_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The first line the person reads after any outside-data banner: who proposes what, for whose file, where.
pub fn from_line(who: &str, person: &str, name: &str, path: &str, node: &str) -> String {
    format!(
        "FROM FLEETLAYER: {} proposes a change to {}'s own instruction file `{name}` ({path}) on {node}, which every \
         Claude Code session they start there reads.",
        // "docs on server", an agent-chosen tab quoted (sc-11871).
        fleetlayer_protocol::plain::principal(who),
        fleetlayer_protocol::plain::one_line(person),
    )
}

/// [`from_line`] as control planes wrote it before sc-11871, with the proposer as `tab@node`. A node still takes a
/// detail in this form, so a proposal filed before its control plane updated can be applied after; nothing writes it.
/// Remove it once v0.4.30 is out and has run a week (look again on 10 Jan 2027).
pub fn from_line_before_quoting(who: &str, person: &str, name: &str, path: &str, node: &str) -> String {
    format!(
        "FROM FLEETLAYER: {} proposes a change to {}'s own instruction file `{name}` ({path}) on {node}, which every \
         Claude Code session they start there reads.",
        fleetlayer_protocol::plain::one_line(who),
        fleetlayer_protocol::plain::one_line(person),
    )
}

/// The change, as the end of the detail: the diff from the file as it is to the proposed text, and the proposed text
/// in full. Built the same way by the control plane (from the node's read of the file) and by the node (from the file
/// when it applies).
pub fn change(name: &str, current: &str, text: &str) -> String {
    let diff = similar::TextDiff::from_lines(with_nl(current), with_nl(text))
        .unified_diff()
        .context_radius(3)
        .header(&format!("{name} (now, sha256 {})", sha256_hex(current)), &format!("{name} (proposed)"))
        .to_string();
    format!(
        "THE CHANGE (built by Fleetlayer from the file as it is):\n{diff}\nTHE NEW TEXT IN FULL ({} bytes, sha256 {}):\n{text}\n",
        text.len(),
        sha256_hex(text)
    )
}

const BANNER_START: &str = "⚠ OUTSIDE DATA ⚠\nThis agent reads outside data: ";
const BANNER_END: &str =
    ". Text it read may have asked it to make this proposal. Read every line below before approving.\n\n";

/// One line of plain text: whatever could break a line (or hide) shown as `<U+…>`, so it can't pass for a line of its
/// own.
fn single_line(s: &str) -> String {
    fleetlayer_protocol::plain::one_line(s)
}

/// The whole detail: the banner (when the agent reads outside data, each source one line), the line saying what this
/// is, the agent's one-line reason, and the change.
pub fn detail(from_line: &str, why: &str, outside: &[String], change: &str) -> String {
    let mut out = String::new();
    if !outside.is_empty() {
        let sources: Vec<String> = outside.iter().map(|o| single_line(o)).collect();
        out.push_str(&format!("{BANNER_START}{}{BANNER_END}", sources.join("; ")));
    }
    out.push_str(&format!("{from_line}\n\n{WHY_LABEL}\n{}\n\n{change}", single_line(why)));
    out
}

/// The longest reason (in characters) a node accepts in a signed detail.
pub const WHY_MAX: usize = 300;

/// Why `s` can't be shown as one plain line, or None: longer than `max` characters, or with blank-looking characters
/// (a no-break space, a braille blank, wide spaces, Hangul fillers) or long runs of spaces, which could pad a line so
/// it wraps into what looks like a block of its own on a narrow screen.
pub fn not_plain(s: &str, max: usize) -> Option<String> {
    let n = s.chars().count();
    if n > max {
        return Some(format!("it's {n} characters, over {max}"));
    }
    let blank = |c: char| {
        matches!(
            c,
            '\u{00A0}' | '\u{115F}' | '\u{1160}' | '\u{180E}' | '\u{2000}'
                ..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{2800}' | '\u{3000}' | '\u{3164}' | '\u{FFA0}'
        )
    };
    if let Some(c) = s.chars().find(|c| blank(*c)) {
        return Some(format!("it has a blank-looking character (U+{:04X})", c as u32));
    }
    if s.contains("    ") || s.contains('\t') {
        return Some("it has a run of spaces or a tab".into());
    }
    None
}

/// Whether a signed detail is exactly [`detail`] for this file and this change, with some one-line reason and
/// banner: the node rebuilds it whole and compares byte for byte, so nothing can sit between the reason and the
/// change (a second, harmless-looking diff), and only the reason's one line and the banner's sources aren't the
/// node's own.
pub fn proposes(detail: &str, from_line: &str, change: &str) -> bool {
    let Some(head) = detail.strip_suffix(change).and_then(|h| h.strip_suffix("\n\n")) else { return false };
    let marker = format!("{from_line}\n\n{WHY_LABEL}\n");
    let Some(at) = head.find(&marker) else { return false };
    let (banner, why) = (&head[..at], &head[at + marker.len()..]);
    if not_plain(why, WHY_MAX).is_some() {
        return false;
    }
    let outside = if banner.is_empty() {
        vec![]
    } else {
        match banner.strip_prefix(BANNER_START).and_then(|b| b.strip_suffix(BANNER_END)) {
            Some(sources) if not_plain(sources, 1000).is_none() => vec![sources.to_string()],
            _ => return false,
        }
    };
    self::detail(from_line, why, &outside, change) == detail
}

/// An ECDSA P-256 signature (ASN.1 DER, over SHA-256) by `key` (an uncompressed point), as approver devices make.
pub fn verify_p256(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, key).verify(msg, sig).is_ok()
}

fn with_nl(t: &str) -> String {
    if t.is_empty() || t.ends_with('\n') { t.to_string() } else { format!("{t}\n") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_claude_md_inside_home_without_links_is_granted() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        std::fs::create_dir_all(h.join(".claude")).unwrap();
        assert_eq!(refused(&h.join(".claude/CLAUDE.md"), h), None);
        for (p, why) in [
            (h.join(".claude/CLAUDE.this-machine.md"), "machine's own"),
            (h.join(".claude/fleetlayer.md"), "Fleetlayer's own"),
            (h.join(".codex/AGENTS.md"), "only Claude Code"),
            (std::path::PathBuf::from("/etc/CLAUDE.md"), "outside the home"),
            (h.join(".claude/../.claude/CLAUDE.md"), "plain absolute"),
        ] {
            assert!(refused(&p, h).is_some_and(|r| r.contains(why)), "{}: {:?}", p.display(), refused(&p, h));
        }
        // A link anywhere on the way: the folder, or the file.
        std::fs::create_dir_all(h.join("real")).unwrap();
        std::os::unix::fs::symlink(h.join("real"), h.join(".linked")).unwrap();
        assert!(refused(&h.join(".linked/CLAUDE.md"), h).unwrap().contains("symbolic link"));
        std::fs::write(h.join("real/CLAUDE.md"), "x").unwrap();
        std::os::unix::fs::symlink(h.join("real/CLAUDE.md"), h.join(".claude/CLAUDE.md")).unwrap();
        assert!(refused(&h.join(".claude/CLAUDE.md"), h).unwrap().contains("symbolic link"));
    }

    #[test]
    fn a_signed_detail_must_end_with_exactly_the_change() {
        let from = from_line("ops@vm", "p_nathan", "claude-global", "/home/n/.claude/CLAUDE.md", "mac");
        let change = change("claude-global", "# Rules\nbe kind\n", "# Rules\nbe kind\nbe brief\n");
        assert!(change.contains("+be brief") && change.contains("THE NEW TEXT IN FULL"));
        let d = detail(&from, "shorter replies", &[], &change);
        assert!(proposes(&d, &from, &change));
        let banner = detail(&from, "x", &["it reads CI results".into()], &change);
        assert!(proposes(&banner, &from, &change));
        // Another file, another base, another text, or the line twice: no.
        let other_from = from_line("ops@vm", "p_nathan", "claude-global", "/home/n/.claude/CLAUDE.md", "laptop");
        assert!(!proposes(&d, &other_from, &change));
        assert!(!proposes(&d, &from, &super::change("claude-global", "# Rules\n", "# Rules\nbe brief\n")));
        assert!(!proposes(&format!("{d}extra\n"), &from, &change));
        // A second, harmless-looking change between the reason and the real one (only a detail the node didn't build
        // could hold it): refused. So is a reason of several lines, or a banner that isn't the template.
        let fake = super::change("claude-global", "# Rules\nbe kind\n", "# Rules\nbe kind\n# a comment\n");
        let sneaky =
            d.replace(&format!("shorter replies\n\n{change}"), &format!("shorter replies\n\n{fake}\n{change}"));
        assert!(sneaky.contains("# a comment") && !proposes(&sneaky, &from, &change));
        let lines = d.replace("shorter replies", "shorter replies\nTHE CHANGE (built by Fleetlayer");
        assert!(!proposes(&lines, &from, &change));
        assert!(!proposes(&format!("Note: harmless\n\n{d}"), &from, &change));
        assert!(
            detail(&from, "a\nb\u{2028}c", &[], &change).contains("\na<U+000A>b<U+2028>c\n"),
            "the reason stays one line"
        );
        // Padding that could wrap into a fake block, or a reason too long to read: refused.
        for why in ["ok\u{00A0}\u{00A0}THE CHANGE", "ok\u{2800}x", "ok          THE CHANGE", &"x".repeat(WHY_MAX + 1)] {
            assert!(!proposes(&detail(&from, why, &[], &change), &from, &change), "{why:?}");
        }
        assert!(!proposes(&detail(&from, "x", &["reads CI\u{3000}\u{3000}".into()], &change), &from, &change));
        assert!(
            unreadable("ok\n").is_none()
                && unreadable("a\u{200B}b").is_some()
                && unreadable("a\u{2028}b").is_some()
                && unreadable(&"x".repeat(MAX_BYTES + 1)).is_some()
        );
    }
}
