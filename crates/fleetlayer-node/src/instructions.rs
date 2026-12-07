//! Fleet instructions (sc-8162): the tenant's shared instructions, which the control plane keeps and sends to each
//! node (`link/instructions`), written where each harness on this machine reads its global instructions.
//!
//! Fleetlayer owns only what it writes, and writes nothing until there are instructions for this node:
//! - **Claude Code:** `~/.claude/fleetlayer.md`, and one line `@~/.claude/fleetlayer.md` added to the end of
//!   `~/.claude/CLAUDE.md` if it isn't there (the file is created if missing). Nothing else in that file is moved or
//!   rewritten.
//! - **Gemini CLI:** `~/.gemini/fleetlayer.md`, and `@./fleetlayer.md` added to `~/.gemini/GEMINI.md` the same way.
//! - **Codex**, which can't import a file: a block between two marker lines at the end of `~/.codex/AGENTS.md`; only
//!   what's between the markers is ever changed.
//!
//! A harness is written for only when its folder exists. No instructions (none set, or none for this node), or
//! `instructions: false` in node.yaml, removes Fleetlayer's file and its Codex block, and nothing else. The import line
//! stays: people sync `~/.claude` between machines, so another node may still want the file it names, and an import
//! of a missing file is harmless. Removing it from a shared file would take it from every machine.

use std::path::{Path, PathBuf};

use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

/// The line Claude Code reads Fleetlayer's file through.
pub const CLAUDE_IMPORT: &str = "@~/.claude/fleetlayer.md";
/// Gemini CLI's, relative to its GEMINI.md.
pub const GEMINI_IMPORT: &str = "@./fleetlayer.md";
pub const BEGIN: &str = "<!-- fleetlayer instructions: begin (written by Fleetlayer; changes here are replaced) -->";
pub const END: &str = "<!-- fleetlayer instructions: end -->";

/// What the written file starts with: where it comes from, so nobody edits the copy.
fn header(version: i64) -> String {
    format!(
        "<!-- Fleet instructions, version {version}, written by Fleetlayer from the control plane. Don't edit this \
         copy, which is replaced: an admin changes it with `fleetlayer-control instructions set`. -->\n\n"
    )
}

/// `link/instructions`: write (or, with none, remove) this node's fleet instructions. Answers `{applied: version}`.
pub async fn serve(node: &crate::Node, i: l::Instructions) -> Result<Value, RpcError> {
    // From a plane it doesn't trust: neither written nor removed, so what's installed stays as it is (sc-10787).
    if crate::hosted::untrusted(node) {
        return Err(crate::hosted::refuse(
            node,
            "fleet instructions",
            "they'd change what every agent here reads as its own instructions; what's installed stays as it is",
        ));
    }
    let text = i.text.filter(|t| !t.trim().is_empty() && node.instructions);
    let home = node.home.clone();
    let version = i.version;
    let wrote = tokio::task::spawn_blocking(move || apply(&home, version, text.as_deref()))
        .await
        .map_err(|e| RpcError::internal(e.to_string()))?
        .map_err(RpcError::internal)?;
    if !wrote.is_empty() {
        tracing::info!(version, harnesses = ?wrote, "fleet instructions applied");
    }
    Ok(json!({"applied": version, "harnesses": wrote}))
}

/// Write `text` for every harness here (or remove Fleetlayer's, with none). Answers the harnesses written for.
pub fn apply(home: &Path, version: i64, text: Option<&str>) -> Result<Vec<&'static str>, String> {
    let mut done = vec![];
    let claude = home.join(".claude");
    if claude.is_dir() {
        own_file(&claude.join("fleetlayer.md"), &claude.join("CLAUDE.md"), CLAUDE_IMPORT, version, text)?;
        done.extend(text.map(|_| "claude"));
    }
    let gemini = home.join(".gemini");
    if gemini.is_dir() {
        own_file(&gemini.join("fleetlayer.md"), &gemini.join("GEMINI.md"), GEMINI_IMPORT, version, text)?;
        done.extend(text.map(|_| "gemini"));
    }
    let codex = home.join(".codex");
    if codex.is_dir() {
        block(&codex.join("AGENTS.md"), version, text)?;
        done.extend(text.map(|_| "codex"));
    }
    Ok(done)
}

/// One writer at a time for the person's global instruction files on this node: the import line here, and an
/// approved change to the person's own file (`crate::own_files`), each a check of the file and a write with nothing
/// between.
pub(crate) static GLOBAL_FILES: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Fleetlayer's own file, and the import line in the global file that reads it. With no text, only the file goes.
fn own_file(own: &Path, global: &Path, import: &str, version: i64, text: Option<&str>) -> Result<(), String> {
    let Some(t) = text else { return remove(own) };
    write(own, &format!("{}{}\n", header(version), t.trim_end()))?;
    // Another machine sharing this file (a synced ~/.claude) may add the line at the same moment: look again right
    // before writing, so the line is added once and a change made meanwhile isn't overwritten. On this node, nothing
    // else writes the file meanwhile.
    let _one = GLOBAL_FILES.lock().unwrap_or_else(|p| p.into_inner());
    for _ in 0..3 {
        let before = read_if(global)?.unwrap_or_default();
        if before.lines().any(|l| l == import) {
            return Ok(());
        }
        let after = with_line(&before, import);
        if read_if(global)?.unwrap_or_default() == before {
            return write(global, &after);
        }
    }
    Err(format!("{} kept changing while the import line was being added", global.display()))
}

/// Codex's block between the markers, at the end of its AGENTS.md.
fn block(file: &Path, version: i64, text: Option<&str>) -> Result<(), String> {
    let existing = read_if(file)?;
    let before = existing.clone().unwrap_or_default();
    let stripped = without_block(&before);
    match text {
        Some(t) => {
            let b = format!("{BEGIN}\n{}{}\n{END}", header(version), t.trim_end());
            let after = with_line(&stripped, &b);
            if after != before {
                write(file, &after)?;
            }
        }
        None if existing.is_some() => put_back(file, &before, stripped)?,
        None => {}
    }
    Ok(())
}

/// Write a global file back without Fleetlayer's block. A file left empty that held only the block was one Fleetlayer
/// created: it's removed, as it was before.
fn put_back(path: &Path, before: &str, after: String) -> Result<(), String> {
    if after == before {
        Ok(())
    } else if after.is_empty() {
        remove(path)
    } else {
        write(path, &after)
    }
}

/// `text` with `line` added at the end, on a line of its own; the text before it is unchanged. A text that ends with
/// a newline gets `line` and a newline; one that doesn't gets a newline and `line`, without one after it, so
/// [`without_block`] can tell the two apart and give the text back byte for byte. An empty text becomes the line and a
/// newline.
pub fn with_line(text: &str, line: &str) -> String {
    if text.is_empty() || text.ends_with('\n') { format!("{text}{line}\n") } else { format!("{text}\n{line}") }
}

/// `text` without Fleetlayer's block, undoing [`with_line`] the same way; the rest byte for byte.
pub fn without_block(text: &str) -> String {
    let Some(b) = text.find(BEGIN) else { return text.to_string() };
    let Some(e) = text[b..].find(END).map(|i| b + i + END.len()) else { return text.to_string() };
    let (mut start, mut end) = (b, e);
    if text[end..].starts_with('\n') {
        end += 1;
    } else if end == text.len() && start > 0 && text[..start].ends_with('\n') {
        start -= 1;
    }
    format!("{}{}", &text[..start], &text[end..])
}

fn read_if(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("reading {}: {e}", path.display())),
    }
}

/// Write in one rename, keeping the file's mode (0644 for a new one).
fn write(path: &Path, text: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
    let tmp: PathBuf = path.with_extension(format!("fleetlayer-{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
    std::fs::rename(&tmp, path).map_err(|e| format!("writing {}: {e}", path.display()))
}

fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("removing {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Every shape of a person's file: Fleetlayer's line goes after their text, which is unchanged.
    #[test]
    fn the_import_line_goes_after_the_persons_text() {
        for before in ["", "a", "a\n", "a\n\n", "# Mine\n\nno newline at the end", "\n", "a\r\nb\r\n"] {
            let with = with_line(before, CLAUDE_IMPORT);
            assert!(with.lines().any(|l| l == CLAUDE_IMPORT), "{before:?}");
            assert!(with.starts_with(before), "{before:?}: the person's text moved");
            assert!(with.len() <= before.len() + CLAUDE_IMPORT.len() + 1, "{before:?}");
        }
    }

    #[test]
    fn the_codex_block_comes_and_goes_byte_for_byte() {
        for before in ["", "a", "a\n", "x\n\n## Rules\n- one"] {
            let b = format!("{BEGIN}\nhi\n{END}");
            let with = with_line(before, &b);
            assert_eq!(without_block(&with), before, "{before:?}");
        }
        // Text after the block (the person's, added later) is kept.
        let t = format!("a\n{BEGIN}\nhi\n{END}\nb\n");
        assert_eq!(without_block(&t), "a\nb\n");
        // A begin marker without an end is left alone.
        let broken = format!("a\n{BEGIN}\nhi\n");
        assert_eq!(without_block(&broken), broken);
    }

    fn home() -> tempfile::TempDir {
        let h = tempfile::tempdir().unwrap();
        for d in [".claude", ".codex", ".gemini"] {
            std::fs::create_dir(h.path().join(d)).unwrap();
        }
        h
    }

    #[test]
    fn written_for_each_harness_and_removed_exactly() {
        let h = home();
        let p = h.path();
        let claude_md = "# My rules\n\nBe brief."; // no newline at the end
        let agents_md = "Codex rules\n";
        std::fs::write(p.join(".claude/CLAUDE.md"), claude_md).unwrap();
        std::fs::write(p.join(".codex/AGENTS.md"), agents_md).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p.join(".claude/CLAUDE.md"), std::fs::Permissions::from_mode(0o600)).unwrap();

        let done = apply(p, 3, Some("Never push to main.\n")).unwrap();
        assert_eq!(done, vec!["claude", "gemini", "codex"]);
        let ours = std::fs::read_to_string(p.join(".claude/fleetlayer.md")).unwrap();
        assert!(ours.contains("version 3") && ours.ends_with("Never push to main.\n"), "{ours}");
        let c = std::fs::read_to_string(p.join(".claude/CLAUDE.md")).unwrap();
        assert_eq!(c, format!("{claude_md}\n{CLAUDE_IMPORT}"));
        let mode = std::fs::metadata(p.join(".claude/CLAUDE.md")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the person's file keeps its mode");
        // Gemini's file didn't exist: it's created with just the import.
        assert_eq!(std::fs::read_to_string(p.join(".gemini/GEMINI.md")).unwrap(), format!("{GEMINI_IMPORT}\n"));
        let a = std::fs::read_to_string(p.join(".codex/AGENTS.md")).unwrap();
        assert!(a.starts_with(agents_md) && a.contains("Never push to main.") && a.ends_with(&format!("{END}\n")));

        // A new version replaces the text; the import line isn't added twice, the block is replaced in place.
        apply(p, 4, Some("Never push to main. Ever.")).unwrap();
        let c2 = std::fs::read_to_string(p.join(".claude/CLAUDE.md")).unwrap();
        assert_eq!(c2, c);
        let a2 = std::fs::read_to_string(p.join(".codex/AGENTS.md")).unwrap();
        assert_eq!(a2.matches(BEGIN).count(), 1);
        assert!(a2.contains("Ever.") && a2.contains("version 4") && a2.starts_with(agents_md));

        // None: Fleetlayer's files and Codex's block go. The import lines stay (another machine syncing the file may
        // still want them; an import of a missing file is harmless), and nothing else changes.
        let done = apply(p, 5, None).unwrap();
        assert!(done.is_empty());
        assert!(!p.join(".claude/fleetlayer.md").exists() && !p.join(".gemini/fleetlayer.md").exists());
        assert_eq!(std::fs::read_to_string(p.join(".claude/CLAUDE.md")).unwrap(), c);
        assert_eq!(std::fs::read_to_string(p.join(".codex/AGENTS.md")).unwrap(), agents_md);
        assert_eq!(std::fs::read_to_string(p.join(".gemini/GEMINI.md")).unwrap(), format!("{GEMINI_IMPORT}\n"));
        // Set again: the line already there isn't added twice.
        apply(p, 6, Some("back")).unwrap();
        assert_eq!(std::fs::read_to_string(p.join(".claude/CLAUDE.md")).unwrap(), c);
        let mode = std::fs::metadata(p.join(".claude/CLAUDE.md")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn nothing_is_written_without_instructions_or_a_harness() {
        let h = tempfile::tempdir().unwrap();
        std::fs::create_dir(h.path().join(".claude")).unwrap();
        apply(h.path(), 0, None).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(h.path().join(".claude")).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        // Only harnesses whose folder exists get anything.
        assert_eq!(apply(h.path(), 1, Some("x")).unwrap(), vec!["claude"]);
        assert!(!h.path().join(".codex").exists() && !h.path().join(".gemini").exists());
        left = std::fs::read_dir(h.path().join(".claude")).unwrap().collect();
        assert_eq!(left.len(), 2, "fleetlayer.md and CLAUDE.md, no temporary files");
    }

    #[tokio::test]
    async fn a_node_that_opted_out_removes_and_writes_nothing() {
        let h = home();
        let p = h.path();
        std::fs::write(p.join(".claude/CLAUDE.md"), "mine\n").unwrap();
        apply(p, 1, Some("x")).unwrap();
        let mut node = crate::Node::for_test(p);
        Arc::get_mut(&mut node).unwrap().instructions = false;
        let r = serve(&node, l::Instructions { version: 2, text: Some("y".into()) }).await.unwrap();
        assert_eq!(r["applied"], 2);
        assert_eq!(std::fs::read_to_string(p.join(".claude/CLAUDE.md")).unwrap(), format!("mine\n{CLAUDE_IMPORT}\n"));
        assert!(!p.join(".claude/fleetlayer.md").exists());
    }

    #[tokio::test]
    async fn an_untrusted_plane_neither_writes_nor_removes_them() {
        let h = home();
        let p = h.path();
        apply(p, 1, Some("x")).unwrap();
        let files = [".claude/CLAUDE.md", ".claude/fleetlayer.md", ".gemini/fleetlayer.md", ".codex/AGENTS.md"];
        let before: Vec<String> = files.iter().map(|f| std::fs::read_to_string(p.join(f)).unwrap()).collect();
        let mut node = crate::Node::for_test(p);
        Arc::get_mut(&mut node).unwrap().control = Some(crate::config::ControlConfig {
            url: "wss://acme.fleetlayer.cloud/v1/link".into(),
            token_file: "/t".into(),
            untrusted: None,
        });
        for text in [Some("planted".to_string()), None] {
            let e = serve(&node, l::Instructions { version: 2, text }).await.unwrap_err();
            assert!(e.message.contains("doesn't take fleet instructions"), "{}", e.message);
        }
        let after: Vec<String> = files.iter().map(|f| std::fs::read_to_string(p.join(f)).unwrap()).collect();
        assert_eq!(before, after);
    }
}
