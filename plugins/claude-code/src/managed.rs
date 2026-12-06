//! A hook of Fleetlayer's own in Claude Code's `settings.json` that the plugin puts in and takes out by a switch in its
//! config: the basics hook (`basics.rs`) and the hook that turns `AskUserQuestion` into `fleetlayer ask`
//! (`ask_hook.rs`). Each is one command hook, marked as Fleetlayer's by a shell comment at the end of its command, put
//! in beside the person's own hooks and taken out leaving them as they were. A hook the person deleted by hand stays
//! deleted across the node's restarts (it restarts at every update): a mark file records that the plugin wrote it.

use std::path::Path;

use serde_json::{Value, json};

/// How every managed hook's mark starts: the prompt hooks (`hooks.rs`) leave a command with it alone.
pub const MARK_PREFIX: &str = "# fleetlayer-claude-code ";

/// One hook the plugin manages.
pub struct Managed {
    /// What it's called in the log: "the {name} hook".
    pub name: &'static str,
    /// Claude Code's hook event (`SessionStart`, `PreToolUse`).
    pub event: &'static str,
    /// The event's matcher (a tool name), if it takes one.
    pub matcher: Option<&'static str>,
    /// The shell comment its command ends with.
    pub mark: &'static str,
    pub command: String,
    pub timeout: u64,
    /// The plugin config setting that takes it out, for the log.
    pub switch: &'static str,
}

impl Managed {
    fn ours(&self, hook: &Value) -> bool {
        hook["command"].as_str().is_some_and(|c| c.ends_with(self.mark))
    }

    fn want(&self) -> Value {
        json!({"type": "command", "command": self.command, "timeout": self.timeout})
    }

    /// Whether a hook of this one's may stay in `entry`: one with a matcher only in an entry with that matcher; one
    /// without (the basics hook) in any, wherever the person moved it.
    fn entry_matches(&self, entry: &Value) -> bool {
        self.matcher.is_none() || entry.get("matcher").and_then(Value::as_str) == self.matcher
    }
}

/// Put `m` in `settings` (`on`), or take it out, leaving every other hook. Only the hook itself is taken out of an
/// entry that holds others too; an entry left empty by that goes. A hook already there as it should be stays where it
/// is (another version of it, an older command, is replaced). True when the file changed.
pub fn set(m: &Managed, settings: &Path, on: bool) -> Result<bool, String> {
    let Some((path, before)) = crate::hooks::read_settings(settings, on)? else { return Ok(false) };
    let mut after = before.clone();
    let hooks = crate::hooks::hooks_of(&mut after, &path)?;
    let list = hooks.entry(m.event).or_insert_with(|| Value::Array(vec![]));
    let list = list.as_array_mut().ok_or_else(|| format!("hooks.{} in {} isn't a list", m.event, path.display()))?;
    let want = m.want();
    let mut kept = false;
    let mut emptied = vec![];
    for (i, entry) in list.iter_mut().enumerate() {
        let right_place = m.entry_matches(entry);
        let Some(hs) = entry.get_mut("hooks").and_then(Value::as_array_mut) else { continue };
        let n = hs.len();
        hs.retain(|h| {
            if !m.ours(h) {
                return true;
            }
            let keep = on && !kept && right_place && *h == want;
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
        let mut entry = json!({"hooks": [want]});
        if let Some(t) = m.matcher {
            entry["matcher"] = json!(t);
        }
        list.push(entry);
    }
    crate::hooks::write_settings(&path, &before, after)
}

/// Whether `m` is in `settings` now.
pub fn present(m: &Managed, settings: &Path) -> Result<bool, String> {
    let Some((_, v)) = crate::hooks::read_settings(settings, false)? else { return Ok(false) };
    Ok(v["hooks"][m.event]
        .as_array()
        .is_some_and(|l| l.iter().any(|e| e["hooks"].as_array().is_some_and(|hs| hs.iter().any(|h| m.ours(h))))))
}

/// What the plugin does with `m` as the node starts: `mark` records that the plugin wrote it to this settings file, so
/// a marked file without it is one the person took it out of, and it isn't put back. Off takes it out and clears the
/// mark, so on again puts it back. Answers what happened, for the log ("" for nothing).
pub fn at_start(m: &Managed, settings: &Path, on: bool, mark: &Path) -> Result<String, String> {
    let marked = std::fs::read_to_string(mark).is_ok_and(|t| t.trim() == settings.to_string_lossy());
    if !on {
        let changed = set(m, settings, false)?;
        let _ = std::fs::remove_file(mark);
        return Ok(if changed { format!("took the {} hook out", m.name) } else { String::new() });
    }
    if marked && !present(m, settings)? {
        return Ok(format!(
            "the {} hook was taken out by hand, so it stays out ({} in the plugin's config is the switch)",
            m.name, m.switch
        ));
    }
    let changed = set(m, settings, true)?;
    if let Some(dir) = mark.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(mark, settings.to_string_lossy().as_bytes()).map_err(|e| format!("{}: {e}", mark.display()))?;
    Ok(if changed { format!("installed the {} hook", m.name) } else { String::new() })
}
