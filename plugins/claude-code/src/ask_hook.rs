//! Questions that don't stop the session (sc-10149): a `PreToolUse` hook on `AskUserQuestion` that runs `fleetlayer ask
//! hook`. Where the node's questions plugin serves the session, that refuses the call with a reason telling the agent
//! to ask with `fleetlayer ask` (its questions already written as the form to pass) and carry on, saying when the person
//! is away or asleep; anywhere else, and whenever it can't tell, it lets the call through. Off by default (`ask: true`
//! in the plugin's config turns it on), kept like the basics hook (`managed.rs`).

use std::path::Path;

use crate::managed::Managed;

/// What marks the hook as Fleetlayer's: a shell comment at the end of its command.
const MARK: &str = "# fleetlayer-claude-code ask";

/// The hook's command: the `fleetlayer` CLI installed beside this plugin, by a path that doesn't depend on the session's
/// PATH (as the plugin's own hooks, `hooks::command`), successful whatever happens, so a failure lets the question
/// through.
pub fn command(exe: &Path, home: &Path) -> String {
    let cli = exe.with_file_name("fleetlayer");
    let quote = |p: &str| p.replace('\'', "'\\''");
    let path = match cli.strip_prefix(home) {
        Ok(rel) if !home.as_os_str().is_empty() => format!("\"$HOME\"/'{}'", quote(&rel.to_string_lossy())),
        _ => format!("'{}'", quote(&cli.to_string_lossy())),
    };
    format!("{path} ask hook 2>/dev/null || true {MARK}")
}

/// The hook, as [`crate::managed`] keeps it. Not async: Claude Code waits for its answer before showing the question.
pub fn hook(exe: &Path, home: &Path) -> Managed {
    Managed {
        name: "AskUserQuestion",
        event: "PreToolUse",
        matcher: Some("AskUserQuestion"),
        mark: MARK,
        command: command(exe, home),
        timeout: 15,
        switch: "ask: false",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn the_hook_runs_the_cli_beside_the_plugin_on_ask_user_question_only() {
        let (exe, home) = (Path::new("/home/a/.local/bin/fleetlayer-claude-code"), Path::new("/home/a"));
        assert_eq!(command(exe, home), "\"$HOME\"/'.local/bin/fleetlayer' ask hook 2>/dev/null || true # fleetlayer-claude-code ask");
        assert_eq!(
            command(Path::new("/opt/fl/fleetlayer-claude-code"), home),
            "'/opt/fl/fleetlayer' ask hook 2>/dev/null || true # fleetlayer-claude-code ask"
        );
        let d = tempfile::tempdir().unwrap();
        let (p, mark) = (d.path().join("settings.json"), d.path().join("state/ask-hook"));
        let h = hook(exe, home);
        assert_eq!(crate::managed::at_start(&h, &p, true, &mark).unwrap(), "installed the AskUserQuestion hook");
        crate::basics::set(&p, true).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "AskUserQuestion");
        assert!(v["hooks"]["PreToolUse"][0]["hooks"][0].get("async").is_none(), "its answer is waited for");
        // Moved (the plugin's path changed): replaced, not added twice.
        let moved = hook(Path::new("/opt/fl/fleetlayer-claude-code"), home);
        assert!(crate::managed::set(&moved, &p, true).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        // Off: out, leaving the basics hook.
        assert_eq!(crate::managed::at_start(&moved, &p, false, &mark).unwrap(), "took the AskUserQuestion hook out");
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert!(v["hooks"].get("PreToolUse").is_none());
        assert_eq!(v["hooks"]["SessionStart"][0]["hooks"][0]["command"], crate::basics::COMMAND);
    }

    /// The prompt hooks' install and uninstall (which run after it at every start) leave it, and theirs, alone.
    #[test]
    fn the_prompt_hooks_leave_the_ask_hook_alone() {
        let d = tempfile::tempdir().unwrap();
        let (p, mark) = (d.path().join("settings.json"), d.path().join("state/ask-hook"));
        let (exe, home) = (Path::new("/home/a/.local/bin/fleetlayer-claude-code"), Path::new("/home/a"));
        let cmd = crate::hooks::command(exe, home);
        crate::hooks::install(&p, &cmd).unwrap();
        crate::managed::at_start(&hook(exe, home), &p, true, &mark).unwrap();
        crate::hooks::install(&p, &cmd).unwrap();
        let has = || crate::managed::present(&hook(exe, home), &p).unwrap();
        assert!(has(), "install leaves it");
        crate::hooks::uninstall(&p).unwrap();
        assert!(has(), "uninstall leaves it");
        assert_eq!(crate::managed::at_start(&hook(exe, home), &p, true, &mark).unwrap(), "", "not seen as taken out");
    }
}
