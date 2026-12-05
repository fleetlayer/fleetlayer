//! Keeps a plain folder on disk and a [fleetlayer_sync] core the same, so agents, editors and git see ordinary files
//! while the core syncs them, end-to-end encrypted, with every other device.
//!
//! Each [Mirror::cycle] takes three steps:
//!
//! 1. **Push:** scan the folder, compare it with what the folder and the core last agreed on (the [State], kept in one
//!    file), and turn the differences into core operations. A file that vanished and reappeared with the same content
//!    is a rename; a folder most of whose files reappeared under a new one is a folder rename; new files go in as one
//!    batch ([fleetlayer_sync::Lb::write_files]); an edit on disk merges, through the version it started from, with
//!    whatever reached the core since ([fleetlayer_sync::Lb::write_from_base]).
//! 2. **Sync:** the core's own pull, three-way merge and push.
//! 3. **Pull:** write what changed in the core to disk, each file whole (a temporary file renamed into place), and note
//!    what was written so the next scan doesn't push it back.
//!
//! Deletes of more files than [Options::guard] in one cycle, made here or elsewhere, wait for a person: the batch is
//! [Mirror::paused] until [Mirror::approve_deletes] applies it or [Mirror::restore_deletes] puts the files back.
//! Two versions of a file that can't merge are both kept: one keeps the name and the other is saved beside it as
//! `name (conflict <device>).ext`, named after the device that found the conflict. With [Options::stamper], each
//! version this device sends carries a signed record of who wrote it ([writer]).

pub mod replace;
pub mod scan;
pub mod state;
pub mod writer;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fleetlayer_sync::Lb;
use fleetlayer_sync::io::docs::LocalDocuments;
use fleetlayer_sync::io::server::Server;
use fleetlayer_sync::model::errors::{LbErr, LbErrKind};
use fleetlayer_sync::model::file_metadata::{DocumentHmac, FileType};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub use scan::{DiskInfo, Ignore};
pub use state::{Entry, Hash, Paused, State};

use replace::{Displaced, Seen};
use scan::{absolute, is_under, join, mtime_of, name_of, parent_of};

/// How a [Mirror] behaves.
#[derive(Clone)]
pub struct Options {
    pub ignore: Ignore,
    /// Deletes of more than this many files in one cycle, made here or elsewhere, wait for a person.
    pub guard: usize,
    /// Names this device in conflict copies.
    pub device: String,
    /// Signs who wrote each version this device sends ([writer]). Without one, versions say nothing about it.
    pub stamper: Option<Arc<writer::Stamper>>,
}

impl fmt::Debug for Options {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Options")
            .field("ignore", &self.ignore)
            .field("guard", &self.guard)
            .field("device", &self.device)
            .field("stamper", &self.stamper.as_ref().map(|stamper| stamper.signer.node().to_string()))
            .finish()
    }
}

impl Default for Options {
    fn default() -> Self {
        Options { ignore: Ignore::default(), guard: 50, device: "this device".into(), stamper: None }
    }
}

/// What the mirror has done since it started, for readings and health checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub cycles: u64,
    pub pushed_creates: u64,
    pub pushed_writes: u64,
    pub pushed_moves: u64,
    pub pushed_deletes: u64,
    pub merged: u64,
    pub conflict_copies: u64,
    pub pulled_creates: u64,
    pub pulled_writes: u64,
    pub pulled_moves: u64,
    pub pulled_deletes: u64,
    /// Remote changes left for the next push, because the file changed on disk meanwhile.
    pub waiting_for_local: u64,
    pub paused_batches: u64,
    pub errors: u64,
    pub skipped: Vec<String>,
}

#[derive(Debug)]
pub enum Error {
    Core(LbErr),
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Core(err) => write!(f, "sync: {}", err.kind),
            Error::Io(err) => write!(f, "disk: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<LbErr> for Error {
    fn from(err: LbErr) -> Self {
        Error::Core(err)
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

/// One file or folder in the core, where it sits.
#[derive(Clone, Debug)]
struct CoreFile {
    path: String,
    is_dir: bool,
    hmac: Option<DocumentHmac>,
}

/// The core's tree as paths.
struct CoreTree {
    files: HashMap<Uuid, CoreFile>,
    by_path: HashMap<String, Uuid>,
}

pub fn sha(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).into()
}

/// Keeps one folder and one core the same.
pub struct Mirror<S: Server, D: LocalDocuments> {
    lb: Lb<S, D>,
    dir: PathBuf,
    state_path: PathBuf,
    options: Options,
    state: State,
    root: Uuid,
    pub stats: Stats,
    /// When the last cycle finished without an error.
    pub last_success: Option<Instant>,
    /// No state was kept for this folder: the first cycle takes in the core's files before sending the folder's, so a
    /// file on both sides is adopted instead of sent twice.
    fresh: bool,
}

impl<S: Server, D: LocalDocuments> Mirror<S, D> {
    /// Mirrors `dir` (created if missing) into `lb`'s account, which has signed in and synced at least once, keeping
    /// its own state in `state_path`.
    pub async fn open(lb: Lb<S, D>, dir: &Path, state_path: &Path, options: Options) -> Result<Self, Error> {
        std::fs::create_dir_all(dir)?;
        let dir = dir.canonicalize()?;
        let root = lb.root().await?.id;
        let loaded = State::load(state_path)?;
        let fresh = loaded.is_none();
        let mut state = loaded.unwrap_or_default();
        state.track(root, Entry::folder(String::new()));
        Ok(Mirror {
            lb,
            dir,
            state_path: state_path.to_path_buf(),
            options,
            state,
            root,
            stats: Stats::default(),
            last_success: None,
            fresh,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn lb(&self) -> &Lb<S, D> {
        &self.lb
    }

    /// The deletes waiting for a person, if any.
    pub fn paused(&self) -> &Paused {
        &self.state.paused
    }

    /// One round: push the folder's changes, sync, write the core's changes to the folder.
    pub async fn cycle(&mut self) -> Result<(), Error> {
        let result = async {
            if self.fresh {
                self.lb.sync().await?;
                self.pull().await?;
                self.fresh = false;
            }
            self.push().await?;
            self.lb.sync().await?;
            self.pull().await?;
            Ok::<_, Error>(())
        }
        .await;
        self.stats.cycles += 1;
        self.state.save(&self.state_path)?;
        match result {
            Ok(()) => {
                self.last_success = Some(Instant::now());
                Ok(())
            }
            Err(err) => {
                self.stats.errors += 1;
                Err(err)
            }
        }
    }

    /// Cycles whenever the folder changes (once a burst of changes has settled) and every `interval` for changes
    /// elsewhere, until `stop` finishes. A failed cycle is logged and tried again on the next round.
    pub async fn run(&mut self, interval: Duration, stop: impl Future<Output = ()>) -> Result<(), Error> {
        use notify::{RecursiveMode, Watcher};
        let (sender, mut changes) = tokio::sync::mpsc::unbounded_channel::<()>();
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            let ours = event.paths.iter().all(|path| {
                path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(scan::TEMP_PREFIX))
            });
            if !ours {
                let _ = sender.send(());
            }
        })
        .map_err(|err| Error::Io(std::io::Error::other(err)))?;
        watcher.watch(&self.dir, RecursiveMode::Recursive).map_err(|err| Error::Io(std::io::Error::other(err)))?;

        tokio::pin!(stop);
        loop {
            if let Err(err) = self.cycle().await {
                tracing::warn!(dir = %self.dir.display(), %err, "sync cycle failed");
            }
            let changed = tokio::select! {
                _ = &mut stop => return Ok(()),
                got = changes.recv() => got.is_some(),
                _ = tokio::time::sleep(interval) => false,
            };
            if changed {
                // let the burst settle: 150 ms of quiet, at most 1 s
                let started = Instant::now();
                while started.elapsed() < Duration::from_secs(1) {
                    match tokio::time::timeout(Duration::from_millis(150), changes.recv()).await {
                        Ok(Some(())) => continue,
                        _ => break,
                    }
                }
            }
            while changes.try_recv().is_ok() {}
        }
    }

    /// Applies the paused deletes: files deleted here are deleted everywhere, files deleted elsewhere are removed
    /// here (unless edited here since).
    pub async fn approve_deletes(&mut self) -> Result<(), Error> {
        let paused = std::mem::take(&mut self.state.paused);
        let tree = self.core_tree().await?;
        let local = self.keep_unseen(paused.local, &tree);
        self.delete_in_core(local).await;
        let tree = self.core_tree().await?;
        self.delete_on_disk(paused.remote, &tree);
        self.state.save(&self.state_path)?;
        Ok(())
    }

    /// Undoes the paused deletes: files deleted here are written back from the core, and files deleted elsewhere are
    /// sent again as new files.
    pub async fn restore_deletes(&mut self) -> Result<(), Error> {
        let paused = std::mem::take(&mut self.state.paused);
        let tree = self.core_tree().await?;
        let mut local = paused.local;
        // folders first, so the files have somewhere to go
        local.sort_by_key(|id| self.state.get(id).map(|entry| entry.path.len()).unwrap_or(0));
        for id in local {
            let Some(entry) = self.state.get(&id).cloned() else { continue };
            if entry.is_dir {
                std::fs::create_dir_all(absolute(&self.dir, &entry.path))?;
                continue;
            }
            let Some(hmac) = tree.files.get(&id).and_then(|file| file.hmac) else { continue };
            match self.lb.read_document(id, false).await {
                Ok(content) => self.write_disk(id, &entry.path, &content, Some(hmac), None, false)?,
                Err(err) => self.error("restore", &entry.path, &err),
            }
        }
        for id in paused.remote {
            // still on disk: untracked, the next push sends it as a new file
            self.state.untrack(id);
        }
        self.state.save(&self.state_path)?;
        Ok(())
    }

    fn error(&mut self, what: &str, path: &str, err: &LbErr) {
        self.stats.errors += 1;
        tracing::warn!(dir = %self.dir.display(), path, kind = ?err.kind, "{what} failed");
    }

    // ------------------------------------------------------------------------------------------------------------
    // the core's side

    async fn core_tree(&self) -> Result<CoreTree, Error> {
        let listed = self.lb.list_metadatas().await?;
        let by_id: HashMap<Uuid, &fleetlayer_sync::model::file::File> =
            listed.iter().map(|file| (file.id, file)).collect();
        let mut paths: HashMap<Uuid, Option<String>> = HashMap::new();
        fn path_of(
            id: Uuid,
            root: Uuid,
            by_id: &HashMap<Uuid, &fleetlayer_sync::model::file::File>,
            memo: &mut HashMap<Uuid, Option<String>>,
            depth: usize,
        ) -> Option<String> {
            if id == root {
                return Some(String::new());
            }
            if let Some(path) = memo.get(&id) {
                return path.clone();
            }
            let file = by_id.get(&id)?;
            let path = if depth > 512 || matches!(file.file_type, FileType::Link { .. }) {
                None
            } else {
                path_of(file.parent, root, by_id, memo, depth + 1).map(|parent| join(&parent, &file.name))
            };
            memo.insert(id, path.clone());
            path
        }
        let mut tree = CoreTree { files: HashMap::new(), by_path: HashMap::new() };
        for file in &listed {
            if file.id == self.root {
                continue;
            }
            let Some(path) = path_of(file.id, self.root, &by_id, &mut paths, 0) else { continue };
            tree.by_path.insert(path.clone(), file.id);
            tree.files.insert(
                file.id,
                CoreFile { path, is_dir: file.file_type == FileType::Folder, hmac: file.document_hmac },
            );
        }
        Ok(tree)
    }

    async fn core_move(&mut self, id: Uuid, old: &str, new: &str) -> bool {
        let (old_parent, new_parent) = (parent_of(old), parent_of(new));
        if old_parent != new_parent {
            let Some(parent) = self.state.id_at(new_parent) else { return false };
            if let Err(err) = self.lb.move_file(&id, &parent).await {
                self.error("move", old, &err);
                return false;
            }
        }
        if name_of(old) != name_of(new)
            && let Err(err) = self.lb.rename_file(&id, name_of(new)).await
        {
            self.error("rename", old, &err);
            return false;
        }
        true
    }

    /// Deletes each file and folder in the core, only the topmost of each subtree (the core deletes what's under a
    /// deleted folder).
    async fn delete_in_core(&mut self, mut ids: Vec<Uuid>) {
        ids.retain(|id| self.state.get(id).is_some());
        ids.sort_by_key(|id| self.state.get(id).map(|entry| entry.path.len()).unwrap_or(0));
        let mut deleted_dirs: Vec<String> = vec![];
        for id in ids {
            let Some(entry) = self.state.get(&id).cloned() else { continue };
            if !deleted_dirs.iter().any(|dir| is_under(&entry.path, dir)) {
                match self.lb.delete(&id).await {
                    Ok(()) => self.stats.pushed_deletes += 1,
                    Err(err) if err.kind == LbErrKind::FileNonexistent => {}
                    Err(err) => self.error("delete", &entry.path, &err),
                }
                if entry.is_dir {
                    deleted_dirs.push(entry.path.clone());
                }
            }
            self.state.untrack(id);
        }
    }

    // ------------------------------------------------------------------------------------------------------------
    // the disk's side

    /// Writes `content` to `path` whole and notes it, so the next scan doesn't send it back. `expect` is the file the
    /// mirror last saw there (`None`: nothing): one that changed since is kept as a conflict copy, never overwritten
    /// ([replace]). `pending`: the core has this version from here and no sync has carried it yet.
    fn write_disk(
        &mut self,
        id: Uuid,
        path: &str,
        content: &[u8],
        base: Option<DocumentHmac>,
        expect: Option<Seen>,
        pending: bool,
    ) -> std::io::Result<()> {
        let target = absolute(&self.dir, path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = state::temp_beside(&target);
        std::fs::write(&temp, content)?;
        // the size and time of what this wrote, before anything else can touch the path: noting whatever is at the path
        // afterwards would take someone's write made just after for this one, and never send it
        let swapped = std::fs::metadata(&temp)
            .map(|metadata| Seen::of(&metadata))
            .and_then(|written| Ok((written, replace::swap_in(&temp, &target, expect)?)));
        let (written, displaced) = match swapped {
            Ok(swapped) => swapped,
            Err(err) => {
                let _ = std::fs::remove_file(&temp);
                return Err(err);
            }
        };
        if let Displaced::Changed(kept) = displaced {
            self.keep_aside(&kept, path);
        }
        self.state.track(
            id,
            Entry {
                path: path.to_string(),
                is_dir: false,
                hash: Some(sha(content)),
                size: written.size,
                mtime: written.mtime,
                base,
                pending,
            },
        );
        Ok(())
    }

    /// Keeps a file someone wrote while the mirror replaced or removed it, at `kept`, as a conflict copy beside `path`
    /// (it goes up on the next push).
    fn keep_aside(&mut self, kept: &Path, path: &str) {
        if kept == absolute(&self.dir, path) {
            return; // back at its own path
        }
        let copy = self.conflict_path(path, &HashMap::new());
        // a short name when the usual one won't do (too long for the filesystem), so the file never stays hidden
        let short = join(parent_of(path), &format!("conflict {}", &Uuid::new_v4().simple().to_string()[..8]));
        for copy in [copy, short] {
            match std::fs::rename(kept, absolute(&self.dir, &copy)) {
                Ok(()) => {
                    self.stats.conflict_copies += 1;
                    tracing::warn!(dir = %self.dir.display(), path, copy, "a file written while the mirror replaced it is kept as a copy");
                    return;
                }
                Err(err) => {
                    tracing::warn!(dir = %self.dir.display(), path, copy, %err, "keeping a file written meanwhile failed")
                }
            }
        }
    }

    /// Whether the file at `path` is still as the entry last saw it.
    fn disk_unchanged(&self, entry: &Entry) -> bool {
        std::fs::metadata(absolute(&self.dir, &entry.path))
            .map(|metadata| metadata.len() == entry.size && mtime_of(&metadata) == entry.mtime)
            .unwrap_or(false)
    }

    /// The signed record of who wrote `content`, read from `path` as `info` describes it.
    fn stamp(&self, path: &str, content: &[u8], info: &DiskInfo) -> Option<Vec<u8>> {
        let modified = (info.mtime / 1_000_000) as u64;
        self.options.stamper.as_ref().and_then(|stamper| stamper.stamp(path, content, modified))
    }

    /// A free name beside `path` for a version that couldn't be merged.
    fn conflict_path(&self, path: &str, taken: &HashMap<String, Uuid>) -> String {
        let name = name_of(path);
        let (stem, extension) = match name.rfind('.') {
            Some(at) if at > 0 => (&name[..at], &name[at..]),
            _ => (name, ""),
        };
        let device = self.options.device.replace('/', "-");
        for n in 1.. {
            let numbered = if n == 1 { String::new() } else { format!(" {n}") };
            let candidate = join(parent_of(path), &format!("{stem} (conflict {device}{numbered}){extension}"));
            if !absolute(&self.dir, &candidate).exists() && !taken.contains_key(&candidate) {
                return candidate;
            }
        }
        unreachable!()
    }

    /// Removes files deleted elsewhere from disk, unless they changed here since (those stay, untracked, and are sent
    /// again as new files), then the folders they leave empty.
    fn delete_on_disk(&mut self, ids: Vec<Uuid>, tree: &CoreTree) {
        let mut dirs = vec![];
        for id in ids {
            if tree.files.contains_key(&id) {
                continue; // back in the core
            }
            let Some(entry) = self.state.untrack(id) else { continue };
            if entry.is_dir {
                dirs.push(entry.path);
            } else if !entry.pending && self.disk_unchanged(&entry) {
                // moved away in one step, then checked: one written since the check stays
                let seen = Seen { size: entry.size, mtime: entry.mtime };
                match replace::take_away(&absolute(&self.dir, &entry.path), seen) {
                    Ok(Displaced::AsSeen) => self.stats.pulled_deletes += 1,
                    Ok(Displaced::Changed(kept)) => self.keep_aside(&kept, &entry.path),
                    Ok(Displaced::Nothing) => {}
                    Err(err) => tracing::warn!(path = entry.path, %err, "removing a file deleted elsewhere failed"),
                }
            }
        }
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.len()));
        for dir in dirs {
            let _ = std::fs::remove_dir(absolute(&self.dir, &dir)); // only when empty
        }
    }

    // ------------------------------------------------------------------------------------------------------------
    // push: disk to core

    async fn push(&mut self) -> Result<(), Error> {
        let mut skipped = vec![];
        let disk = scan::scan(&self.dir, &self.options.ignore, &mut skipped);
        self.stats.skipped = skipped;
        let tree = self.core_tree().await?;

        // a file put back while its delete waited isn't deleted any more
        let paused = &mut self.state.paused;
        let entries = &self.state.entries;
        paused.local.retain(|id| entries.get(id).is_some_and(|entry| !disk.contains_key(&entry.path)));
        let held: HashSet<Uuid> = paused.local.iter().chain(&paused.remote).copied().collect();

        self.push_folder_moves(&disk, &held).await;
        let gone = self.push_file_moves(&disk, &held).await;
        self.push_creates(&disk, &tree).await?;
        self.push_edits(&disk).await;
        self.push_deletes(gone, &tree).await;
        Ok(())
    }

    /// Folder renames and moves: a folder gone from disk most of whose files reappear under one new folder.
    async fn push_folder_moves(&mut self, disk: &BTreeMap<String, DiskInfo>, held: &HashSet<Uuid>) {
        loop {
            let gone: Vec<(Uuid, String)> = self
                .state
                .entries
                .iter()
                .filter(|(id, entry)| {
                    entry.is_dir && !entry.path.is_empty() && !disk.contains_key(&entry.path) && !held.contains(id)
                })
                .map(|(id, entry)| (*id, entry.path.clone()))
                .collect();
            let new: Vec<&String> = disk
                .iter()
                .filter(|(path, info)| info.is_dir && self.state.id_at(path).is_none())
                .map(|(path, _)| path)
                .collect();
            if gone.is_empty() || new.is_empty() {
                return;
            }
            let mut found = None;
            'gone: for (id, old) in &gone {
                let inside: Vec<String> = self
                    .state
                    .entries
                    .values()
                    .filter(|entry| is_under(&entry.path, old))
                    .map(|entry| entry.path[old.len()..].to_string())
                    .collect();
                if inside.is_empty() {
                    continue;
                }
                for candidate in &new {
                    let present = inside.iter().filter(|rest| disk.contains_key(&format!("{candidate}{rest}"))).count();
                    if present * 2 > inside.len() {
                        found = Some((*id, old.clone(), (*candidate).clone()));
                        break 'gone;
                    }
                }
            }
            let Some((id, old, new)) = found else { return };
            if !self.core_move(id, &old, &new).await {
                return;
            }
            self.state.retarget(&old, &new);
            self.stats.pushed_moves += 1;
        }
    }

    /// File renames and moves: a file gone from disk whose content reappears at a new path. Returns the files and
    /// folders that are gone for good.
    async fn push_file_moves(&mut self, disk: &BTreeMap<String, DiskInfo>, held: &HashSet<Uuid>) -> Vec<Uuid> {
        let mut gone: HashSet<Uuid> = self
            .state
            .entries
            .iter()
            .filter(|(id, entry)| {
                !entry.path.is_empty()
                    && !held.contains(id)
                    && disk.get(&entry.path).is_none_or(|info| info.is_dir != entry.is_dir)
            })
            .map(|(id, _)| *id)
            .collect();
        let mut gone_by_hash: HashMap<Hash, Vec<Uuid>> = HashMap::new();
        for id in &gone {
            let entry = &self.state.entries[id];
            if let (false, Some(hash)) = (entry.is_dir, entry.hash) {
                gone_by_hash.entry(hash).or_default().push(*id);
            }
        }
        if gone_by_hash.is_empty() {
            return gone.into_iter().collect();
        }
        let new: Vec<String> = disk
            .iter()
            .filter(|(path, info)| !info.is_dir && self.state.id_at(path).is_none())
            .map(|(path, _)| path.clone())
            .collect();
        for path in new {
            let Ok(content) = std::fs::read(absolute(&self.dir, &path)) else { continue };
            let Some(id) = gone_by_hash.get_mut(&sha(&content)).and_then(Vec::pop) else { continue };
            let old = self.state.entries[&id].path.clone();
            if !self.ensure_folder(parent_of(&path)).await {
                gone_by_hash.entry(self.state.entries[&id].hash.unwrap_or_default()).or_default().push(id);
                continue;
            }
            if self.core_move(id, &old, &path).await {
                self.state.retarget(&old, &path);
                if let (Some(entry), Some(info)) = (self.state.get_mut(&id), disk.get(&path)) {
                    entry.size = info.size;
                    entry.mtime = info.mtime;
                }
                gone.remove(&id);
                self.stats.pushed_moves += 1;
            }
        }
        gone.into_iter().collect()
    }

    /// Makes sure folder `path` and those above it are in the core and tracked, as they are on disk. False if one
    /// couldn't be created.
    async fn ensure_folder(&mut self, path: &str) -> bool {
        if self.state.id_at(path).is_some() {
            return true;
        }
        if !Box::pin(self.ensure_folder(parent_of(path))).await {
            return false;
        }
        let file = match self.lb.create_at_path(&format!("{path}/")).await {
            Ok(file) => file,
            // already in the core, from elsewhere
            Err(err) if matches!(err.kind, LbErrKind::Validation(_)) => match self.lb.get_by_path(path).await {
                Ok(file) if file.is_folder() => file,
                _ => return false,
            },
            Err(err) => {
                self.error("create folder", path, &err);
                return false;
            }
        };
        self.state.track(file.id, Entry::folder(path.to_string()));
        self.stats.pushed_creates += 1;
        true
    }

    /// New files and folders, in one batch. A path the core already has (a file created elsewhere that hasn't reached
    /// disk yet) is left for the pull, which moves this one aside.
    async fn push_creates(&mut self, disk: &BTreeMap<String, DiskInfo>, tree: &CoreTree) -> Result<(), Error> {
        let new: Vec<(&String, &DiskInfo)> = disk
            .iter()
            .filter(|(path, _)| self.state.id_at(path).is_none() && !tree.by_path.contains_key(*path))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let mut files: Vec<(String, Vec<u8>)> = vec![];
        let mut infos: Vec<DiskInfo> = vec![];
        let mut folders: Vec<String> = vec![];
        for (path, info) in new {
            if info.is_dir {
                folders.push(path.clone());
            } else if let Ok(content) = std::fs::read(absolute(&self.dir, path)) {
                files.push((path.clone(), content));
                infos.push(*info);
            }
        }

        let stamps: Vec<Option<Vec<u8>>> =
            files.iter().zip(&infos).map(|((path, content), info)| self.stamp(path, content, info)).collect();
        let written = match self.lb.write_files_stamped(&files, &stamps).await {
            Ok(ids) => ids.into_iter().map(Some).collect::<Vec<_>>(),
            // one path refused refuses the batch: find which, one at a time
            Err(_) => {
                let mut ids = vec![];
                for (file, stamp) in files.iter().zip(&stamps) {
                    match self.lb.write_files_stamped(std::slice::from_ref(file), std::slice::from_ref(stamp)).await {
                        Ok(written) => ids.push(written.first().copied()),
                        Err(err) => {
                            self.error("create", &file.0, &err);
                            ids.push(None);
                        }
                    }
                }
                ids
            }
        };
        for folder in &folders {
            let created_by_a_file = files.iter().any(|(path, _)| is_under(path, folder));
            if !created_by_a_file
                && let Err(err) = self.lb.create_at_path(&format!("{folder}/")).await
                && !matches!(err.kind, LbErrKind::Validation(_))
            {
                self.error("create folder", folder, &err);
            }
        }

        let after = self.core_tree().await?;
        for folder in folders {
            if let Some(id) = after.by_path.get(&folder) {
                self.state.track(*id, Entry::folder(folder));
                self.stats.pushed_creates += 1;
            }
        }
        // folders a file created on the way
        for (path, id) in &after.by_path {
            if after.files[id].is_dir && self.state.get(id).is_none() && disk.contains_key(path) {
                self.state.track(*id, Entry::folder(path.clone()));
            }
        }
        for (((path, content), info), id) in files.into_iter().zip(infos).zip(written) {
            let Some(id) = id else { continue };
            let base = after.files.get(&id).and_then(|file| file.hmac);
            self.state.track(
                id,
                Entry {
                    path,
                    is_dir: false,
                    hash: Some(sha(&content)),
                    size: info.size,
                    mtime: info.mtime,
                    base,
                    pending: false,
                },
            );
            self.stats.pushed_creates += 1;
        }
        Ok(())
    }

    /// Edits to files the core already has.
    async fn push_edits(&mut self, disk: &BTreeMap<String, DiskInfo>) {
        let changed: Vec<(Uuid, DiskInfo)> = self
            .state
            .entries
            .iter()
            .filter(|(_, entry)| !entry.is_dir)
            .filter_map(|(id, entry)| {
                let info = disk.get(&entry.path)?;
                (!info.is_dir && (info.size != entry.size || info.mtime != entry.mtime)).then_some((*id, *info))
            })
            .collect();
        for (id, info) in changed {
            let Some(entry) = self.state.get(&id).cloned() else { continue };
            let Ok(ours) = std::fs::read(absolute(&self.dir, &entry.path)) else { continue };
            let hash = sha(&ours);
            if Some(hash) == entry.hash {
                if let Some(entry) = self.state.get_mut(&id) {
                    entry.size = info.size;
                    entry.mtime = info.mtime;
                }
                continue;
            }
            self.push_edit(id, entry, ours, hash, info).await;
        }
    }

    async fn push_edit(&mut self, id: Uuid, entry: Entry, ours: Vec<u8>, hash: Hash, info: DiskInfo) {
        let base = match entry.base {
            Some(hmac) => self.lb.read_document_version(id, hmac).await.ok(),
            None => Some(vec![]),
        };
        let result = match &base {
            Some(base) => {
                let stamp = self.stamp(&entry.path, &ours, &info);
                self.lb.write_from_base_stamped(id, base, ours.clone(), None, stamp.as_deref()).await
            }
            None => Err(LbErrKind::ReReadRequired.into()),
        };
        match result {
            Ok((hmac, merged)) => {
                self.stats.pushed_writes += 1;
                if merged {
                    // the core merged this edit with changes it already had: put the result on disk, pending until a
                    // sync carries it (a delete from elsewhere can still drop it, and then the file stays)
                    self.stats.merged += 1;
                    let seen = Entry { size: info.size, mtime: info.mtime, ..entry.clone() };
                    if let Ok(content) = self.lb.read_document(id, false).await
                        && self.disk_unchanged(&seen)
                    {
                        let expect = Some(Seen { size: info.size, mtime: info.mtime });
                        if let Err(err) = self.write_disk(id, &entry.path, &content, hmac, expect, true) {
                            tracing::warn!(path = entry.path, %err, "writing a merge failed");
                        }
                    }
                    // Changed again meanwhile (or the write failed): the note keeps the version the file started from,
                    // so the next push merges from there. Noting the merge as its base would leave the other side's
                    // changes off this disk, and the next merge from that base would undo them.
                    return;
                }
                if let Some(entry) = self.state.get_mut(&id) {
                    entry.hash = Some(hash);
                    entry.size = info.size;
                    entry.mtime = info.mtime;
                    entry.base = hmac;
                    entry.pending = true;
                }
            }
            Err(err) if err.kind == LbErrKind::ReReadRequired => {
                // no merge for these versions: theirs goes to a copy, ours keeps the name
                self.keep_both(id, &entry, &ours, hash, info).await;
            }
            Err(err) => self.error("write", &entry.path, &err),
        }
    }

    async fn keep_both(&mut self, id: Uuid, entry: &Entry, ours: &[u8], hash: Hash, info: DiskInfo) {
        let (their_hmac, theirs) = match self.lb.read_document_with_hmac(id, false).await {
            Ok(read) => read,
            Err(err) => return self.error("read", &entry.path, &err),
        };
        // the copy is still their version: it keeps their record of who wrote it, if a sync hasn't replaced that
        // version since it was read
        let their_stamp = match self.lb.read_stamp(id).await {
            Ok((hmac, stamp)) if hmac == their_hmac => stamp,
            _ => None,
        };
        let taken = HashMap::new();
        let copy = self.conflict_path(&entry.path, &taken);
        match self.lb.write_files_stamped(&[(copy.clone(), theirs.clone())], &[their_stamp]).await {
            Ok(ids) => {
                if let Some(copy_id) = ids.first() {
                    let hmac = self.lb.get_file_by_id(*copy_id).await.ok().and_then(|file| file.document_hmac);
                    if let Err(err) = self.write_disk(*copy_id, &copy, &theirs, hmac, None, false) {
                        tracing::warn!(path = copy, %err, "writing a conflict copy failed");
                    }
                    self.stats.conflict_copies += 1;
                }
            }
            Err(err) => return self.error("conflict copy", &copy, &err),
        }
        let stamp = self.stamp(&entry.path, ours, &info);
        if let Err(err) = self.lb.write_document_stamped(id, ours, stamp.as_deref()).await {
            return self.error("write", &entry.path, &err);
        }
        let hmac = self.lb.get_file_by_id(id).await.ok().and_then(|file| file.document_hmac);
        if let Some(entry) = self.state.get_mut(&id) {
            entry.hash = Some(hash);
            entry.size = info.size;
            entry.mtime = info.mtime;
            entry.base = hmac;
            entry.pending = true;
        }
        self.stats.pushed_writes += 1;
    }

    /// Takes out of `ids` (deleted here) what was deleted without seeing the core's newer version: a file whose core
    /// version isn't the one on disk, and a folder holding such a file, or one this mirror never had. Those are
    /// untracked instead of deleted, and the pull writes them back.
    fn keep_unseen(&mut self, ids: Vec<Uuid>, tree: &CoreTree) -> Vec<Uuid> {
        let state = &self.state;
        let newer = |id: &Uuid, file: &CoreFile| {
            !file.is_dir && file.hmac.is_some() && state.get(id).is_none_or(|entry| entry.base != file.hmac)
        };
        let (unseen, deleted): (Vec<Uuid>, Vec<Uuid>) = ids.into_iter().partition(|id| {
            let (Some(entry), Some(core)) = (state.get(id), tree.files.get(id)) else { return false };
            if entry.is_dir {
                tree.files.iter().any(|(id, file)| is_under(&file.path, &core.path) && newer(id, file))
            } else {
                newer(id, core)
            }
        });
        for id in unseen {
            if let Some(entry) = self.state.untrack(id) {
                tracing::info!(path = entry.path, "deleted here, but a newer version came meanwhile: kept");
            }
        }
        deleted
    }

    /// Deletes, behind the guard.
    async fn push_deletes(&mut self, gone: Vec<Uuid>, tree: &CoreTree) {
        let gone: Vec<Uuid> = gone.into_iter().filter(|id| self.state.get(id).is_some()).collect();
        let gone = self.keep_unseen(gone, tree);
        let files = gone.iter().filter(|id| self.state.get(id).is_some_and(|entry| !entry.is_dir)).count();
        if files > self.options.guard {
            self.stats.paused_batches += 1;
            tracing::warn!(dir = %self.dir.display(), files, "many files deleted here at once: waiting for approval");
            for id in &gone {
                if let Some(entry) = self.state.get(id) {
                    self.state.paused.paths.push(entry.path.clone());
                }
            }
            self.state.paused.local.extend(gone);
            return;
        }
        self.delete_in_core(gone).await;
    }

    // ------------------------------------------------------------------------------------------------------------
    // pull: core to disk

    async fn pull(&mut self) -> Result<(), Error> {
        let tree = self.core_tree().await?;
        let held: HashSet<Uuid> = self.state.paused.local.iter().chain(&self.state.paused.remote).copied().collect();

        // edits the sync carried
        for (id, entry) in self.state.entries.iter_mut() {
            if entry.pending && tree.files.get(id).is_some_and(|file| file.hmac == entry.base) {
                entry.pending = false;
            }
        }

        // deletes, behind the guard
        let gone: Vec<Uuid> = self
            .state
            .entries
            .keys()
            .filter(|id| **id != self.root && !tree.files.contains_key(id) && !held.contains(id))
            .copied()
            .collect();
        let files = gone.iter().filter(|id| self.state.get(id).is_some_and(|entry| !entry.is_dir)).count();
        if files > self.options.guard {
            self.stats.paused_batches += 1;
            tracing::warn!(dir = %self.dir.display(), files, "many files deleted elsewhere at once: waiting for approval");
            for id in &gone {
                if let Some(entry) = self.state.get(id) {
                    self.state.paused.paths.push(entry.path.clone());
                }
            }
            self.state.paused.remote.extend(gone);
        } else {
            self.delete_on_disk(gone, &tree);
        }

        // moves and renames, folders first and shallowest first
        let mut moves: Vec<(Uuid, String, bool)> = self
            .state
            .entries
            .iter()
            .filter_map(|(id, entry)| {
                let file = tree.files.get(id)?;
                (file.path != entry.path).then(|| (*id, file.path.clone(), entry.is_dir))
            })
            .collect();
        moves.sort_by_key(|(_, path, is_dir)| (!is_dir, path.matches('/').count()));
        for (id, new, _) in moves {
            let Some(old) = self.state.get(&id).map(|entry| entry.path.clone()) else { continue };
            if old == new {
                continue; // moved with its folder
            }
            let (from, to) = (absolute(&self.dir, &old), absolute(&self.dir, &new));
            if to.exists() {
                let aside = self.conflict_path(&new, &tree.by_path);
                let _ = std::fs::rename(&to, absolute(&self.dir, &aside));
                self.stats.conflict_copies += 1;
            }
            if let Some(parent) = to.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::rename(&from, &to).is_ok() {
                self.state.retarget(&old, &new);
                self.stats.pulled_moves += 1;
            }
        }

        // new files and folders, parents first
        let mut new: Vec<(Uuid, CoreFile)> = tree
            .files
            .iter()
            .filter(|(id, _)| self.state.get(id).is_none())
            .map(|(id, file)| (*id, file.clone()))
            .collect();
        new.sort_by(|a, b| a.1.path.cmp(&b.1.path));
        for (id, file) in new {
            let target = absolute(&self.dir, &file.path);
            if file.is_dir {
                if target.is_file() {
                    let aside = self.conflict_path(&file.path, &tree.by_path);
                    let _ = std::fs::rename(&target, absolute(&self.dir, &aside));
                }
                if std::fs::create_dir_all(&target).is_ok() {
                    self.state.track(id, Entry::folder(file.path.clone()));
                    self.stats.pulled_creates += 1;
                }
                continue;
            }
            let Some(hmac) = file.hmac else { continue }; // no content yet
            let content = match self.lb.read_document(id, false).await {
                Ok(content) => content,
                Err(err) => {
                    self.error("read", &file.path, &err);
                    continue;
                }
            };
            // its size and time before its content: read after, they could be of a write made just after the read,
            // and that write would be taken for this content and never sent
            let before = std::fs::metadata(&target).ok().filter(|metadata| metadata.is_file());
            if let Ok(existing) = std::fs::read(&target) {
                if sha(&existing) == sha(&content) {
                    // the same file on both sides: adopt it
                    if let Some(metadata) = before {
                        self.state.track(
                            id,
                            Entry {
                                path: file.path.clone(),
                                is_dir: false,
                                hash: Some(sha(&content)),
                                size: metadata.len(),
                                mtime: mtime_of(&metadata),
                                base: Some(hmac),
                                pending: false,
                            },
                        );
                    }
                    continue;
                }
                // a different file of this device's holds the path: it moves aside, and goes up next push
                let aside = self.conflict_path(&file.path, &tree.by_path);
                let _ = std::fs::rename(&target, absolute(&self.dir, &aside));
                self.stats.conflict_copies += 1;
            } else if target.is_dir() {
                continue; // a folder of this device's holds it: left for a person
            }
            match self.write_disk(id, &file.path, &content, Some(hmac), None, false) {
                Ok(()) => self.stats.pulled_creates += 1,
                Err(err) => tracing::warn!(path = file.path, %err, "writing a new file failed"),
            }
        }

        // content that changed elsewhere
        let changed: Vec<(Uuid, DocumentHmac)> = self
            .state
            .entries
            .iter()
            .filter(|(id, entry)| !entry.is_dir && !held.contains(id))
            .filter_map(|(id, entry)| {
                let hmac = tree.files.get(id)?.hmac?;
                (Some(hmac) != entry.base).then_some((*id, hmac))
            })
            .collect();
        for (id, hmac) in changed {
            let Some(entry) = self.state.get(&id).cloned() else { continue };
            let content = match self.lb.read_document(id, false).await {
                Ok(content) => content,
                Err(err) => {
                    self.error("read", &entry.path, &err);
                    continue;
                }
            };
            if Some(sha(&content)) == entry.hash {
                if let Some(entry) = self.state.get_mut(&id) {
                    entry.base = Some(hmac);
                }
                continue;
            }
            if !self.disk_unchanged(&entry) {
                // edited here meanwhile: the next push merges the two through the base
                self.stats.waiting_for_local += 1;
                continue;
            }
            let expect = Some(Seen { size: entry.size, mtime: entry.mtime });
            match self.write_disk(id, &entry.path, &content, Some(hmac), expect, false) {
                Ok(()) => self.stats.pulled_writes += 1,
                Err(err) => tracing::warn!(path = entry.path, %err, "writing a change failed"),
            }
        }
        Ok(())
    }
}
