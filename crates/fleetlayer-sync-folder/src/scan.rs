//! What's in the folder on disk, leaving out what never syncs.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// The prefix of the files this engine writes before renaming them into place.
pub const TEMP_PREFIX: &str = ".fleetlayer-sync-";

/// Names that never sync, wherever they are: code travels through git, and build output and editors' scratch files
/// are rebuilt or thrown away.
const IGNORED_NAMES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    ".DS_Store",
    "Thumbs.db",
    "desktop.ini",
    ".Trash",
    ".obsidian-cache",
];

/// What sync knows about one path on disk without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskInfo {
    pub is_dir: bool,
    pub size: u64,
    /// Nanoseconds since the epoch.
    pub mtime: u128,
}

/// Which paths sync leaves alone.
#[derive(Clone, Debug, Default)]
pub struct Ignore {
    /// More names to leave out, matched against each path's last part.
    pub names: Vec<String>,
}

impl Ignore {
    /// Whether a file or folder called `name` stays out of sync.
    pub fn ignores(&self, name: &str) -> bool {
        IGNORED_NAMES.contains(&name)
            || self.names.iter().any(|ignored| ignored == name)
            || name.starts_with(TEMP_PREFIX)
            // editors' swap, backup and lock files
            || name.ends_with('~')
            || name.ends_with(".swp")
            || name.ends_with(".swx")
            || name.ends_with(".tmp")
            || name.starts_with(".#")
            || name.starts_with("~$")
            || (name.starts_with('#') && name.ends_with('#'))
    }
}

pub fn mtime_of(metadata: &std::fs::Metadata) -> u128 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|since| since.as_nanos())
        .unwrap_or(0)
}

/// Every path under `dir` that syncs, relative and `/`-separated ("a/b.md"), parents before their children. Symbolic
/// links, names that aren't UTF-8 and anything else that isn't a plain file or folder are left out, and counted in
/// `skipped`.
pub fn scan(dir: &Path, ignore: &Ignore, skipped: &mut Vec<String>) -> BTreeMap<String, DiskInfo> {
    let mut found = BTreeMap::new();
    let mut folders = vec![String::new()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(absolute(dir, &folder)) else { continue };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                skipped.push(format!("{folder}/{}", entry.file_name().to_string_lossy()));
                continue;
            };
            if ignore.ignores(&name) {
                continue;
            }
            let path = join(&folder, &name);
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else { continue };
            let kind = metadata.file_type();
            if !kind.is_dir() && !kind.is_file() {
                skipped.push(path);
                continue;
            }
            let info = DiskInfo { is_dir: kind.is_dir(), size: metadata.len(), mtime: mtime_of(&metadata) };
            if info.is_dir {
                folders.push(path.clone());
            }
            found.insert(path, info);
        }
    }
    found
}

pub fn absolute(dir: &Path, path: &str) -> std::path::PathBuf {
    if path.is_empty() { dir.to_path_buf() } else { dir.join(path) }
}

pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }
}

pub fn parent_of(path: &str) -> &str {
    path.rfind('/').map(|at| &path[..at]).unwrap_or("")
}

pub fn name_of(path: &str) -> &str {
    path.rfind('/').map(|at| &path[at + 1..]).unwrap_or(path)
}

/// Whether `path` is inside folder `dir` (never `dir` itself).
pub fn is_under(path: &str, dir: &str) -> bool {
    if dir.is_empty() {
        return !path.is_empty();
    }
    path.len() > dir.len() && path.starts_with(dir) && path.as_bytes()[dir.len()] == b'/'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_build_output_and_editor_scratch() {
        let ignore = Ignore { names: vec!["private".into()] };
        for name in [".git", "node_modules", "target", ".notes.md.swp", "notes.md~", ".#notes.md", "~$doc.docx", "#x#"]
        {
            assert!(ignore.ignores(name), "{name}");
        }
        assert!(ignore.ignores("private"));
        assert!(ignore.ignores(&format!("{TEMP_PREFIX}123")));
        for name in ["notes.md", "targets.md", ".gitignore", "plan~old.md"] {
            assert!(!ignore.ignores(name), "{name}");
        }
    }

    #[test]
    fn paths() {
        assert_eq!(parent_of("a/b/c.md"), "a/b");
        assert_eq!(parent_of("c.md"), "");
        assert_eq!(name_of("a/b/c.md"), "c.md");
        assert!(is_under("a/b", "a"));
        assert!(!is_under("ab", "a"));
        assert!(!is_under("a", "a"));
        assert!(is_under("a", ""));
    }

    #[test]
    fn scan_leaves_out_ignored_and_links() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("notes/.git")).unwrap();
        std::fs::write(dir.path().join("notes/a.md"), "a").unwrap();
        std::fs::write(dir.path().join("notes/.git/HEAD"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("notes/a.md"), dir.path().join("link.md")).unwrap();
        let mut skipped = vec![];
        let found = scan(dir.path(), &Ignore::default(), &mut skipped);
        assert_eq!(found.keys().collect::<Vec<_>>(), vec!["notes", "notes/a.md"]);
        assert!(found["notes"].is_dir);
        #[cfg(unix)]
        assert_eq!(skipped, vec!["link.md"]);
    }
}
