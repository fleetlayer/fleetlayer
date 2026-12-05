//! What the folder and the core last agreed on, kept in one file beside the core's data so a restart picks up where it
//! left off instead of comparing every file again.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};

use fleetlayer_sync::model::file_metadata::DocumentHmac;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub type Hash = [u8; 32];

/// One file or folder as it was when the folder and the core last matched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Relative and `/`-separated; "" is the folder itself.
    pub path: String,
    pub is_dir: bool,
    /// The content's SHA-256, as written to or read from disk.
    pub hash: Option<Hash>,
    pub size: u64,
    pub mtime: u128,
    /// The core's version of the content the disk holds: the base an edit on disk started from.
    pub base: Option<DocumentHmac>,
    /// An edit from disk the core took but no sync has confirmed yet. A delete from elsewhere that crossed it leaves
    /// the file on disk, to go up again.
    #[serde(default)]
    pub pending: bool,
}

impl Entry {
    pub fn folder(path: String) -> Self {
        Entry { path, is_dir: true, hash: None, size: 0, mtime: 0, base: None, pending: false }
    }
}

/// A batch of deletes the guard held back, waiting for a person's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paused {
    /// Files deleted from the folder on this machine, by id.
    pub local: Vec<Uuid>,
    /// Files deleted elsewhere, still on disk here, by id.
    pub remote: Vec<Uuid>,
    /// The paths, as they were, for the question to the person.
    pub paths: Vec<String>,
}

impl Paused {
    pub fn is_empty(&self) -> bool {
        self.local.is_empty() && self.remote.is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct State {
    pub entries: HashMap<Uuid, Entry>,
    pub paused: Paused,
    #[serde(skip)]
    by_path: BTreeMap<String, Uuid>,
}

impl State {
    pub fn load(path: &Path) -> io::Result<Option<State>> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut state: State =
                    serde_json::from_slice(&bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                state.by_path = state.entries.iter().map(|(id, entry)| (entry.path.clone(), *id)).collect();
                Ok(Some(state))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Writes the state to `path` whole or not at all.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(io::Error::other)?;
        let temp = temp_beside(path);
        std::fs::write(&temp, bytes)?;
        std::fs::rename(&temp, path)
    }

    pub fn id_at(&self, path: &str) -> Option<Uuid> {
        self.by_path.get(path).copied()
    }

    pub fn get(&self, id: &Uuid) -> Option<&Entry> {
        self.entries.get(id)
    }

    pub fn get_mut(&mut self, id: &Uuid) -> Option<&mut Entry> {
        self.entries.get_mut(id)
    }

    pub fn track(&mut self, id: Uuid, entry: Entry) {
        self.untrack(id);
        if let Some(other) = self.by_path.insert(entry.path.clone(), id) {
            // another file held this path: it's been replaced
            if other != id {
                self.entries.remove(&other);
            }
        }
        self.entries.insert(id, entry);
    }

    pub fn untrack(&mut self, id: Uuid) -> Option<Entry> {
        let entry = self.entries.remove(&id)?;
        if self.by_path.get(&entry.path) == Some(&id) {
            self.by_path.remove(&entry.path);
        }
        Some(entry)
    }

    /// Moves `from` and everything under it to `to`, in this table only.
    pub fn retarget(&mut self, from: &str, to: &str) {
        let moved: Vec<(Uuid, String)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.path == from || crate::scan::is_under(&entry.path, from))
            .map(|(id, entry)| (*id, format!("{to}{}", &entry.path[from.len()..])))
            .collect();
        for (id, _) in &moved {
            let old = self.entries[id].path.clone();
            if self.by_path.get(&old) == Some(id) {
                self.by_path.remove(&old);
            }
        }
        for (id, path) in moved {
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.path = path.clone();
            }
            self.by_path.insert(path, id);
        }
    }

    /// The ids of every entry under `dir`, deepest first.
    pub fn under(&self, dir: &str) -> Vec<Uuid> {
        let mut found: Vec<(usize, Uuid)> = self
            .entries
            .iter()
            .filter(|(_, entry)| crate::scan::is_under(&entry.path, dir))
            .map(|(id, entry)| (entry.path.len(), *id))
            .collect();
        found.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
        found.into_iter().map(|(_, id)| id).collect()
    }
}

/// A hidden temporary name beside `path`, short whatever `path`'s name is (a long name plus a prefix could pass the
/// filesystem's limit).
pub fn temp_beside(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}{}", crate::scan::TEMP_PREFIX, Uuid::new_v4().simple()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Entry {
        Entry {
            path: path.into(),
            is_dir: false,
            hash: Some([1; 32]),
            size: 1,
            mtime: 2,
            base: Some([3; 32]),
            pending: false,
        }
    }

    #[test]
    fn retarget_moves_a_folder_and_its_contents() {
        let mut state = State::default();
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        state.track(a, Entry::folder("a".into()));
        state.track(b, file("a/b.md"));
        state.track(c, file("ab.md"));
        state.retarget("a", "x/y");
        assert_eq!(state.id_at("x/y"), Some(a));
        assert_eq!(state.id_at("x/y/b.md"), Some(b));
        assert_eq!(state.id_at("ab.md"), Some(c));
        assert_eq!(state.id_at("a/b.md"), None);
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        assert!(State::load(&path).unwrap().is_none());
        let mut state = State::default();
        let id = Uuid::new_v4();
        state.track(id, file("n.md"));
        state.paused.local.push(id);
        state.save(&path).unwrap();
        let loaded = State::load(&path).unwrap().unwrap();
        assert_eq!(loaded.id_at("n.md"), Some(id));
        assert_eq!(loaded.get(&id), Some(&file("n.md")));
        assert_eq!(loaded.paused.local, vec![id]);
    }
}
