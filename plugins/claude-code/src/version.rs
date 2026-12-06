//! Which Claude Code a new session would start with, so a session running an older one can be told a restart picks
//! the new one up (sc-10469). Read from where `claude` on PATH leads, without running it: the native installer links
//! it to `…/versions/<version>`, and npm's `cli.js` sits beside its package's `package.json`. Anything else: not known,
//! and no session is told anything.

use std::path::{Path, PathBuf};

/// The installed version, or `None` when it can't be told.
pub fn installed() -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let found = std::env::split_paths(&path).map(|d| d.join("claude")).find(|p| p.is_file())?;
    of(&std::fs::canonicalize(found).ok()?)
}

/// The version a resolved `claude` is.
pub fn of(target: &Path) -> Option<String> {
    let parent = target.parent()?;
    if parent.file_name().is_some_and(|n| n == "versions") {
        return target.file_name()?.to_str().filter(|v| looks_like(v)).map(str::to_string);
    }
    let package: PathBuf = parent.join("package.json");
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(package).ok()?).ok()?;
    let name = v["name"].as_str()?;
    (name == "@anthropic-ai/claude-code")
        .then(|| v["version"].as_str().filter(|v| looks_like(v)).map(str::to_string))?
}

fn looks_like(v: &str) -> bool {
    v.split('.').count() >= 2
        && v.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && v.starts_with(|c: char| c.is_ascii_digit())
}

/// Why a session running `running` needs a restart, when a new one would start with `installed`.
pub fn reason(running: Option<&str>, installed: Option<&str>) -> Option<String> {
    match (running, installed) {
        (Some(r), Some(i)) if r != i => Some(format!("Claude Code {i} is installed, and it runs {r}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_comes_from_the_native_link_or_npms_package() {
        let d = tempfile::tempdir().unwrap();
        let native = d.path().join("share/claude/versions/2.1.338");
        std::fs::create_dir_all(native.parent().unwrap()).unwrap();
        std::fs::write(&native, "").unwrap();
        assert_eq!(of(&native).as_deref(), Some("2.1.338"));
        let npm = d.path().join("lib/node_modules/@anthropic-ai/claude-code");
        std::fs::create_dir_all(&npm).unwrap();
        std::fs::write(npm.join("cli.js"), "").unwrap();
        std::fs::write(npm.join("package.json"), r#"{"name": "@anthropic-ai/claude-code", "version": "2.1.337"}"#)
            .unwrap();
        assert_eq!(of(&npm.join("cli.js")).as_deref(), Some("2.1.337"));
        // Another package's, or a folder that isn't versions/: not known.
        std::fs::write(npm.join("package.json"), r#"{"name": "other", "version": "1.0.0"}"#).unwrap();
        assert_eq!(of(&npm.join("cli.js")), None);
        assert_eq!(of(&d.path().join("bin/claude")), None);
    }

    #[test]
    fn a_restart_is_needed_only_when_both_are_known_and_differ() {
        assert_eq!(
            reason(Some("2.1.337"), Some("2.1.338")).as_deref(),
            Some("Claude Code 2.1.338 is installed, and it runs 2.1.337")
        );
        assert_eq!(reason(Some("2.1.338"), Some("2.1.338")), None);
        assert_eq!(reason(None, Some("2.1.338")), None);
        assert_eq!(reason(Some("2.1.337"), None), None);
    }
}
