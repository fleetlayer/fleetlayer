//! The manual over MCP (sc-11731): the skills a release ships, served by the node's MCP server as resources and
//! prompts, for an agent whose harness Fleetlayer doesn't install skills into. The same files the node installs into
//! Claude Code's and Codex's skills folders (`skills::shipped`), read as they are on disk, so there's one source.
//!
//! - Resources: every Markdown file of every skill, `fleetlayer://skill/<skill>/<file>` (the core manual is
//!   `fleetlayer://skill/fleetlayer/SKILL.md`). Only a URI in the list can be read: nothing outside the skills folder.
//! - Prompts: one per skill, named after it, holding its SKILL.md, for clients that list prompts.
//! - The server's instructions name the core manual, and a call the server can't make (no such tool, a missing or bad
//!   argument) points back to its section on the MCP tools.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// The core manual's URI.
pub const CORE: &str = "fleetlayer://skill/fleetlayer/SKILL.md";
const SCHEME: &str = "fleetlayer://skill/";
/// A skill file longer than this isn't served (the longest today is about 90 KB).
const MAX_BYTES: u64 = 512 * 1024;
const MARKDOWN: &str = "text/markdown";

/// The line the server's instructions end with, when this install ships skills.
pub fn instructions(dir: Option<&Path>) -> Option<String> {
    dir.filter(|d| d.join("fleetlayer/SKILL.md").is_file()).map(|_| {
        format!(
            "\n\nThe manual is the resource {CORE} (also the prompt `fleetlayer`): read it before your first call. Every \
             skill it names is a resource too."
        )
    })
}

/// What a call the server couldn't make adds, when this install ships the manual.
pub fn hint(dir: Option<&Path>) -> Option<String> {
    instructions(dir).map(|_| format!(" (how to call the tools: \"Fleetlayer's MCP tools\" in the resource {CORE})"))
}

/// Each skill's Markdown files: its URI, its name (`<skill>/<file>`) and its path. Regular files only, never through a
/// symbolic link, sorted by URI.
fn files(dir: &Path) -> Vec<(String, String, PathBuf)> {
    let mut out = vec![];
    let Ok(skills) = std::fs::read_dir(dir) else { return out };
    for skill in skills.flatten() {
        let Ok(t) = skill.file_type() else { continue };
        let Some(name) = skill.file_name().to_str().map(str::to_string) else { continue };
        if t.is_dir() && !name.starts_with('.') {
            walk(&skill.path(), &name, 0, &mut out);
        }
    }
    out.sort();
    out
}

fn walk(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<(String, String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let (Ok(t), Some(name)) = (e.file_type(), e.file_name().to_str().map(str::to_string)) else { continue };
        if name.starts_with('.') {
            continue;
        }
        let rel = format!("{prefix}/{name}");
        if t.is_dir() && depth < 3 {
            walk(&e.path(), &rel, depth + 1, out);
        } else if t.is_file() && name.ends_with(".md") && e.metadata().is_ok_and(|m| m.len() <= MAX_BYTES) {
            out.push((format!("{SCHEME}{rel}"), rel, e.path()));
        }
    }
}

/// A SKILL.md's `description:` line from its front matter.
fn description(text: &str) -> Option<String> {
    let front = text.strip_prefix("---\n")?.split("\n---").next()?;
    let d = front.lines().find_map(|l| l.strip_prefix("description:"))?.trim().trim_matches('"');
    (!d.is_empty()).then(|| d.to_string())
}

/// `resources/list`.
pub fn list(dir: Option<&Path>) -> Value {
    let resources: Vec<Value> = dir
        .map(files)
        .unwrap_or_default()
        .into_iter()
        .map(|(uri, name, path)| {
            let mut r = json!({"uri": uri, "name": name, "mimeType": MARKDOWN});
            if name.ends_with("/SKILL.md")
                && let Some(d) = std::fs::read_to_string(&path).ok().as_deref().and_then(description)
            {
                r["description"] = json!(d);
            }
            r
        })
        .collect();
    json!({"resources": resources})
}

/// `resources/read`: only a URI the list holds.
pub fn read(dir: Option<&Path>, uri: &str) -> Result<Value, String> {
    let path = dir
        .map(files)
        .unwrap_or_default()
        .into_iter()
        .find(|(u, ..)| u == uri)
        .map(|(.., p)| p)
        .ok_or_else(|| format!("no resource {uri}: resources/list names them"))?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("couldn't read {uri}: {e}"))?;
    Ok(json!({"contents": [{"uri": uri, "mimeType": MARKDOWN, "text": text}]}))
}

/// The skills with a SKILL.md, by name, and its path.
fn skills(dir: Option<&Path>) -> Vec<(String, PathBuf)> {
    dir.map(files)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, name, path)| {
            name.strip_suffix("/SKILL.md").filter(|s| !s.contains('/')).map(|s| (s.into(), path))
        })
        .collect()
}

/// `prompts/list`.
pub fn prompts(dir: Option<&Path>) -> Value {
    let prompts: Vec<Value> = skills(dir)
        .into_iter()
        .map(|(name, path)| {
            let d = std::fs::read_to_string(path).ok().as_deref().and_then(description);
            json!({"name": name, "description": d.unwrap_or_else(|| format!("The {name} skill"))})
        })
        .collect();
    json!({"prompts": prompts})
}

/// `prompts/get`: the skill's SKILL.md, as a message from the person.
pub fn prompt(dir: Option<&Path>, name: &str) -> Result<Value, String> {
    let (_, path) = skills(dir)
        .into_iter()
        .find(|(n, _)| n == name)
        .ok_or_else(|| format!("no prompt {name}: prompts/list names them"))?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("couldn't read the {name} skill: {e}"))?;
    Ok(json!({
        "description": description(&text),
        "messages": [{"role": "user", "content": {"type": "text", "text": text}}],
    }))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// The skills as a release lays them out (`scripts/collect-skills`): the repository's `skills/` folders and each
    /// plugin's `skill/`, named by their own `name:`.
    fn shipped(into: &Path) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut sources: Vec<_> = std::fs::read_dir(root.join("skills")).unwrap().flatten().map(|e| e.path()).collect();
        for p in std::fs::read_dir(root.join("plugins")).unwrap().flatten() {
            sources.push(p.path().join("skill"));
        }
        for src in sources.into_iter().filter(|s| s.join("SKILL.md").is_file()) {
            let text = std::fs::read_to_string(src.join("SKILL.md")).unwrap();
            let name = text.lines().find_map(|l| l.strip_prefix("name:")).unwrap().trim().to_string();
            let dest = into.join(&name);
            std::fs::create_dir_all(&dest).unwrap();
            for f in std::fs::read_dir(&src).unwrap().flatten().filter(|f| f.path().is_file()) {
                std::fs::copy(f.path(), dest.join(f.file_name())).unwrap();
            }
        }
    }

    #[test]
    fn the_shipped_skills_are_served_as_they_are() {
        let d = tempfile::tempdir().unwrap();
        shipped(d.path());
        let dir = Some(d.path());
        let list = super::list(dir);
        let uris: Vec<&str> =
            list["resources"].as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap()).collect();
        assert!(uris.contains(&super::CORE) && uris.contains(&"fleetlayer://skill/fleetlayer/basics.md"), "{uris:?}");
        let core = list["resources"].as_array().unwrap().iter().find(|r| r["uri"] == super::CORE).unwrap();
        assert!(core["description"].as_str().unwrap().starts_with("Work with the other agent sessions"));
        // Word for word the file the release ships.
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/fleetlayer/SKILL.md");
        let served = super::read(dir, super::CORE).unwrap();
        assert_eq!(served["contents"][0]["text"], std::fs::read_to_string(&repo).unwrap());
        let prompt = super::prompt(dir, "fleetlayer").unwrap();
        assert_eq!(prompt["messages"][0]["content"]["text"], served["contents"][0]["text"]);
        let names = super::prompts(dir);
        assert!(names["prompts"].as_array().unwrap().iter().any(|p| p["name"] == "fleetlayer-events"));
        // The manual names the MCP tools' section the hint points to.
        assert!(std::fs::read_to_string(&repo).unwrap().contains("## Fleetlayer's MCP tools"));
        assert!(super::instructions(dir).unwrap().contains(super::CORE));
    }

    #[test]
    fn only_a_listed_uri_is_read_and_nothing_without_skills() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("s")).unwrap();
        std::fs::write(d.path().join("s/SKILL.md"), "---\nname: s\ndescription: \"A skill\"\n---\n# S\n").unwrap();
        std::fs::write(d.path().join("secret.md"), "outside any skill").unwrap();
        std::fs::write(d.path().join("s/notes.txt"), "not Markdown").unwrap();
        let dir = Some(d.path());
        assert_eq!(super::list(dir)["resources"].as_array().unwrap().len(), 1);
        assert_eq!(super::list(dir)["resources"][0]["description"], "A skill");
        for uri in ["fleetlayer://skill/../secret.md", "fleetlayer://skill/s/notes.txt", "fleetlayer://skill/s/../../x"]
        {
            assert!(super::read(dir, uri).is_err(), "{uri}");
        }
        assert!(super::prompt(dir, "nope").is_err());
        assert!(super::instructions(dir).is_none() && super::hint(dir).is_none(), "no core manual: no pointer to one");
        assert!(super::list(None)["resources"].as_array().unwrap().is_empty());
        assert!(super::instructions(None).is_none());
    }
}
