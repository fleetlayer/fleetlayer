//! Fleetlayer's basics in every Claude Code session: a `SessionStart` hook that prints the short index of how to work
//! on a fleet (`skills/fleetlayer/basics.md`, which the node installs with the `fleetlayer` skill), so the agent starts
//! with it in context and reads the detailed skills when it needs them (`docs/guides/agents-know-fleetlayer.md`).
//!
//! Claude Code adds what a `SessionStart` hook prints to the session's context, at startup, on resume, after `/clear`
//! and after compaction, so the basics survive a long session. Nothing in the person's `CLAUDE.md` changes: the hook
//! sits in `settings.json` beside the plugin's other hooks, marked as Fleetlayer's, and `basics: false` in the
//! plugin's config takes it out again. The file comes from the node's skill install, so `skills: false` in node.yaml
//! (or a skill of the person's own named `fleetlayer`) leaves the hook printing nothing at all.

use std::path::Path;

use serde_json::{Value, json};

/// What marks the hook as Fleetlayer's: a shell comment at the end of its command.
const MARK: &str = "# fleetlayer-claude-code basics";

/// The hook's command: print the installed basics, quietly and successfully whatever happens. From `$HOME`, which the
/// shell expands when the hook runs, so a settings file shared between machines works on each.
pub const COMMAND: &str =
    "cat \"$HOME\"/.claude/skills/fleetlayer/basics.md 2>/dev/null || true # fleetlayer-claude-code basics";

/// Whether one hook (an item of an entry's `hooks`) is this one.
fn ours(hook: &Value) -> bool {
    hook["command"].as_str().is_some_and(|c| c.ends_with(MARK))
}

/// Put the basics hook in `settings` (`on`), or take it out, leaving every other hook. Only the hook itself is taken
/// out of an entry that holds others too; an entry left empty by that goes. A hook already there as it should be stays
/// where it is. True when the file changed.
pub fn set(settings: &Path, on: bool) -> Result<bool, String> {
    let Some((path, before)) = crate::hooks::read_settings(settings, on)? else { return Ok(false) };
    let mut after = before.clone();
    let hooks = crate::hooks::hooks_of(&mut after, &path)?;
    let list = hooks.entry("SessionStart").or_insert_with(|| Value::Array(vec![]));
    let list = list.as_array_mut().ok_or_else(|| format!("hooks.SessionStart in {} isn't a list", path.display()))?;
    // Not async: Claude Code reads what it prints before the session's first turn.
    let want = json!({"type": "command", "command": COMMAND, "timeout": 5});
    let mut kept = false;
    let mut emptied = vec![];
    for (i, entry) in list.iter_mut().enumerate() {
        let Some(hs) = entry.get_mut("hooks").and_then(Value::as_array_mut) else { continue };
        let n = hs.len();
        hs.retain(|h| {
            if !ours(h) {
                return true;
            }
            let keep = on && !kept && *h == want;
            kept |= keep;
            keep
        });
        if n > 0 && hs.is_empty() {
            emptied.push(i);
        }
    }
    for i in emptied.into_iter().rev() {
        list.remove(i);
    }
    if on && !kept {
        list.push(json!({"hooks": [want]}));
    }
    crate::hooks::write_settings(&path, &before, after)
}

/// Whether the basics hook is in `settings` now.
fn present(settings: &Path) -> Result<bool, String> {
    let Some((_, v)) = crate::hooks::read_settings(settings, false)? else { return Ok(false) };
    Ok(v["hooks"]["SessionStart"]
        .as_array()
        .is_some_and(|l| l.iter().any(|e| e["hooks"].as_array().is_some_and(|hs| hs.iter().any(ours)))))
}

/// What the plugin does with the hook as the node starts. The node restarts at every update (every commit on a fleet
/// that follows main), so a hook the person deleted by hand must stay deleted: `mark` records that the plugin wrote it
/// to this settings file, and a marked file without the hook is one the person took it out of. `basics: false` takes
/// it out and clears the mark, so turning it on again puts it back. Answers what happened, for the log.
pub fn at_start(settings: &Path, on: bool, mark: &Path) -> Result<&'static str, String> {
    let marked = std::fs::read_to_string(mark).is_ok_and(|m| m.trim() == settings.to_string_lossy());
    if !on {
        let changed = set(settings, false)?;
        let _ = std::fs::remove_file(mark);
        return Ok(if changed { "took the basics hook out" } else { "" });
    }
    if marked && !present(settings)? {
        return Ok(
            "the basics hook was taken out by hand, so it stays out (basics: false in the plugin's config is the switch)",
        );
    }
    let changed = set(settings, true)?;
    if let Some(dir) = mark.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(mark, settings.to_string_lossy().as_bytes()).map_err(|e| format!("{}: {e}", mark.display()))?;
    Ok(if changed { "installed the basics hook" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hook_goes_in_beside_theirs_and_comes_out_leaving_the_file_as_it_was() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        let theirs = json!({"model": "opus", "hooks": {"SessionStart": [
            {"hooks": [{"type": "command", "command": "~/bin/their-greeting"}]}
        ]}});
        std::fs::write(&p, serde_json::to_vec(&theirs).unwrap()).unwrap();
        assert!(set(&p, true).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        let starts = v["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0], theirs["hooks"]["SessionStart"][0]);
        assert_eq!(starts[1]["hooks"][0]["command"], COMMAND);
        assert!(starts[1]["hooks"][0].get("async").is_none(), "read before the first turn");
        assert!(!set(&p, true).unwrap(), "already there: unchanged");
        assert!(set(&p, false).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v, theirs, "back to exactly what it was");
    }

    #[test]
    fn off_with_no_settings_file_writes_none_and_on_alone_leaves_no_empty_events() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        assert!(!set(&p, false).unwrap());
        assert!(!p.exists());
        assert!(set(&p, true).unwrap());
        assert!(set(&p, false).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v, json!({}));
    }

    #[test]
    fn the_prompt_hooks_and_the_basics_hook_leave_each_other_alone() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        let cmd = crate::hooks::command(Path::new("/opt/fl/fleetlayer-claude-code"), Path::new("/home/a"));
        crate::hooks::install(&p, &cmd).unwrap();
        set(&p, true).unwrap();
        crate::hooks::uninstall(&p).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["hooks"]["SessionStart"][0]["hooks"][0]["command"], COMMAND);
        assert_eq!(v["hooks"].as_object().unwrap().len(), 1, "only the basics hook is left");
        crate::hooks::install(&p, &cmd).unwrap();
        set(&p, false).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert!(v["hooks"].get("SessionStart").is_none());
        assert!(v["hooks"].get("PreToolUse").is_some());
    }

    /// The command really prints the file, and prints nothing (successfully) when there's none.
    #[test]
    fn the_command_prints_the_installed_basics_or_nothing() {
        let d = tempfile::tempdir().unwrap();
        let run = || {
            let out = std::process::Command::new("sh").arg("-c").arg(COMMAND).env("HOME", d.path()).output().unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(run(), "");
        let dir = d.path().join(".claude/skills/fleetlayer");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("basics.md"), "# Fleetlayer basics\n").unwrap();
        assert_eq!(run(), "# Fleetlayer basics\n");
    }

    #[test]
    fn only_the_hook_leaves_an_entry_shared_with_theirs_and_a_hook_in_place_stays_put() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        let mine = json!({"type": "command", "command": COMMAND, "timeout": 5});
        let theirs = json!({"type": "command", "command": "~/bin/their-greeting"});
        let shared = json!({"hooks": {"SessionStart": [{"hooks": [theirs, mine]}, {"hooks": [theirs]}]}});
        std::fs::write(&p, serde_json::to_vec(&shared).unwrap()).unwrap();
        assert!(!set(&p, true).unwrap(), "already there, not last: left where it is");
        assert!(set(&p, false).unwrap());
        let v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["hooks"]["SessionStart"], json!([{"hooks": [theirs]}, {"hooks": [theirs]}]));
    }

    #[test]
    fn the_persons_keys_keep_their_order() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        std::fs::write(&p, r#"{"zebra": 1, "hooks": {"Stop": []}, "alpha": 2}"#).unwrap();
        set(&p, true).unwrap();
        set(&p, false).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.find("zebra").unwrap() < text.find("alpha").unwrap(), "{text}");
    }

    #[test]
    fn a_hook_taken_out_by_hand_stays_out_across_restarts_until_switched_off_and_on() {
        let d = tempfile::tempdir().unwrap();
        let (p, mark) = (d.path().join("settings.json"), d.path().join("state/basics-hook"));
        assert_eq!(at_start(&p, true, &mark).unwrap(), "installed the basics hook");
        assert!(present(&p).unwrap());
        assert_eq!(at_start(&p, true, &mark).unwrap(), "", "a restart with it there changes nothing");
        set(&p, false).unwrap(); // the person deletes it by hand
        assert!(at_start(&p, true, &mark).unwrap().contains("by hand"));
        assert!(!present(&p).unwrap(), "not put back at the next start");
        at_start(&p, false, &mark).unwrap(); // basics: false
        assert!(!mark.exists());
        assert_eq!(at_start(&p, true, &mark).unwrap(), "installed the basics hook", "on again: back");
        assert!(present(&p).unwrap());
    }
}
