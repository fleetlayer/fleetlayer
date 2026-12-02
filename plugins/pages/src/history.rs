//! Every version of every page, kept by the service (`docs/plugins/pages.md`, "History"): whoever changes a page (an
//! agent writing its folder, a person saving in the editor, a sync from another machine), the version before is kept,
//! so nothing a page ever said is lost.
//!
//! - **Watching:** every 10 seconds the service looks at each page folder's files (names, sizes and change times; a
//!   file is read only when those change). A page that changed is recorded once it has held still for one look, so a
//!   burst of writes (a page and its pictures) makes one version; one that keeps changing is recorded every minute.
//! - **Where:** in the service's state folder, never the vault, so nothing extra syncs to phones or the search index,
//!   and an agent writing the vault can't remove or rewrite what's kept. `history/pages/<space>/<folder>.jsonl` holds
//!   one version a line: when, who, and each file's content hash. The contents are stored once each, compressed, under
//!   `history/blobs/<ab>/<sha256>`, so an unchanged picture costs nothing per version.
//! - **Who:** a save in the editor is recorded as the person; a change seen on disk as `disk`, with the page's agent
//!   (its `session:`) as the likely writer, or the session that pushed it.
//! - **Kept forever.** Nothing here deletes a version by itself.
//! - **Files:** what's served, as the page's own folder holds it: no hidden or `_` names, no symbolic links (never
//!   followed), at most [`MAX_FILE`] bytes a file and [`MAX_FILES`] files a page.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::space::{self, SpaceConfig};

/// How often the folders are looked at.
pub const EVERY: Duration = Duration::from_secs(10);
/// A page that keeps changing is still recorded this often.
const AT_MOST_WAIT: Duration = Duration::from_secs(60);
/// A bigger file isn't kept (and the version notes it).
pub const MAX_FILE: u64 = 50 << 20;
/// A page with more files than this has only these kept.
const MAX_FILES: usize = 500;
/// The state disk is low below this much free space, or [`LOW_SHARE`] of it.
const LOW_BYTES: u64 = 1 << 30;
const LOW_SHARE: f64 = 0.05;

/// One version of a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    /// 1 for the first version kept, counting up.
    pub n: u64,
    /// When it was recorded (RFC 3339).
    pub at: String,
    /// `person:<handle>` for an editor save, `disk` for a change seen on disk, `restore:<n>` with the person for a
    /// restore (`person:<handle> restore:<n>`).
    pub who: String,
    /// For a change seen on disk: the session that likely made it (the page's `session:`, or its pusher).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Each file, by its path in the page's folder: its content's SHA-256 (hex). Empty when the page was removed.
    pub files: BTreeMap<String, String>,
    /// Files left out (too big): their paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
}

/// What a page's folder holds now, as last read: each file's size, change time and hash.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Seen {
    files: BTreeMap<String, (u64, i128, String)>,
    skipped: Vec<String>,
}

impl Seen {
    fn hashes(&self) -> BTreeMap<String, String> {
        self.files.iter().map(|(p, (_, _, h))| (p.clone(), h.clone())).collect()
    }
}

/// One page as the watcher knows it.
#[derive(Debug, Default)]
struct Page {
    /// The files as last read.
    seen: Seen,
    /// The last version's files.
    kept: Option<BTreeMap<String, String>>,
    /// A change not recorded yet: since when.
    changing: Option<Instant>,
}

/// The history of every page of every space.
pub struct History {
    dir: PathBuf,
    pages: Mutex<HashMap<(String, String), Page>>,
    /// One writer at a time to a page's versions (the sweep, a save, a restore).
    write: Mutex<()>,
}

/// SHA-256 of `data`, hex.
pub fn hash(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn now() -> String {
    jiff::Timestamp::now().to_string()
}

impl History {
    /// The history kept under `state/history`.
    pub fn new(state: &Path) -> std::io::Result<History> {
        let dir = state.join("history");
        std::fs::create_dir_all(dir.join("blobs"))?;
        std::fs::create_dir_all(dir.join("pages"))?;
        Ok(History { dir, pages: Mutex::default(), write: Mutex::default() })
    }

    fn log_path(&self, space: &str, folder: &str) -> PathBuf {
        self.dir.join("pages").join(space).join(format!("{folder}.jsonl"))
    }

    fn blob_path(&self, h: &str) -> PathBuf {
        self.dir.join("blobs").join(&h[..2]).join(h)
    }

    /// Stores `data` under its hash, once.
    fn put(&self, data: &[u8]) -> std::io::Result<String> {
        let h = hash(data);
        let path = self.blob_path(&h);
        if path.exists() {
            return Ok(h);
        }
        let parent = path.parent().expect("a blob has a folder");
        std::fs::create_dir_all(parent)?;
        let tmp = parent.join(format!(".{h}.tmp"));
        let mut z = flate2::write::DeflateEncoder::new(std::fs::File::create(&tmp)?, flate2::Compression::best());
        z.write_all(data)?;
        z.finish()?.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(h)
    }

    /// A kept file's contents, by its hash.
    pub fn get(&self, h: &str) -> Option<Vec<u8>> {
        if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut out = vec![];
        flate2::read::DeflateDecoder::new(std::fs::File::open(self.blob_path(h)).ok()?)
            .take(MAX_FILE + 1)
            .read_to_end(&mut out)
            .ok()?;
        (hash(&out) == h).then_some(out)
    }

    /// Every version of a page, oldest first.
    pub fn versions(&self, space: &str, folder: &str) -> Vec<Version> {
        let Ok(text) = std::fs::read_to_string(self.log_path(space, folder)) else { return vec![] };
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    fn append(&self, space: &str, folder: &str, v: &Version) -> std::io::Result<()> {
        let path = self.log_path(space, folder);
        std::fs::create_dir_all(path.parent().expect("a log has a folder"))?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        let mut line = serde_json::to_vec(v).map_err(std::io::Error::other)?;
        line.push(b'\n');
        f.write_all(&line)?;
        f.sync_data()
    }

    /// Reads a page's folder as it is now, reusing what `before` read for files whose size and change time are the
    /// same, and storing the contents of the rest.
    fn read_page(&self, dir: &Path, before: &Seen) -> Seen {
        let mut seen = Seen::default();
        let mut stack = vec![PathBuf::new()];
        while let Some(rel) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(dir.join(&rel)) else { continue };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name();
                let s = name.to_string_lossy();
                if s.starts_with('.') || s.starts_with('_') {
                    continue;
                }
                // Never through a link: its metadata is the link's own.
                let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };
                let path = rel.join(&name);
                if m.is_dir() {
                    stack.push(path);
                    continue;
                }
                if !m.is_file() {
                    continue;
                }
                let key = path.to_string_lossy().into_owned();
                if seen.files.len() >= MAX_FILES || m.len() > MAX_FILE {
                    seen.skipped.push(key);
                    continue;
                }
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as i128);
                if let Some((size, t, h)) = before.files.get(&key)
                    && *size == m.len()
                    && *t == mtime
                {
                    seen.files.insert(key, (*size, *t, h.clone()));
                    continue;
                }
                // Read through the same no-links opening as serving does.
                let Some((mut f, fm)) = space::open_beneath(dir, &key) else { continue };
                let mut data = Vec::with_capacity(fm.len() as usize);
                if (&mut f).take(MAX_FILE + 1).read_to_end(&mut data).is_err() || data.len() as u64 > MAX_FILE {
                    continue;
                }
                match self.put(&data) {
                    Ok(h) => {
                        seen.files.insert(key, (fm.len(), mtime, h));
                    }
                    Err(e) => tracing::warn!("keeping {}: {e}", dir.join(&key).display()),
                }
            }
        }
        seen
    }

    /// One look at every page of `spaces`: records what changed and held still since the last look. `agent` names the
    /// session likely to have written a page (its `session:`, or its pusher).
    pub fn sweep(&self, spaces: &BTreeMap<String, SpaceConfig>, agent: &dyn Fn(&str, &str) -> Option<String>) {
        for (name, cfg) in spaces {
            let Ok(rd) = std::fs::read_dir(&cfg.dir) else { continue };
            let mut folders: Vec<String> = rd
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|f| space::valid_folder(f))
                .collect();
            folders.sort();
            // Pages known before that are gone now.
            let gone: Vec<String> = {
                let pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
                pages
                    .iter()
                    .filter(|((s, f), p)| {
                        s == name && !folders.contains(f) && p.kept.as_ref().is_some_and(|k| !k.is_empty())
                    })
                    .map(|((_, f), _)| f.clone())
                    .collect()
            };
            for f in folders.iter().chain(gone.iter()) {
                self.look(name, f, &cfg.dir.join(f), agent);
            }
        }
    }

    /// One look at one page.
    fn look(&self, space: &str, folder: &str, dir: &Path, agent: &dyn Fn(&str, &str) -> Option<String>) {
        let key = (space.to_string(), folder.to_string());
        let before = {
            let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
            let p = pages.entry(key.clone()).or_default();
            if p.kept.is_none() {
                p.kept = Some(self.versions(space, folder).last().map(|v| v.files.clone()).unwrap_or_default());
            }
            p.seen.clone()
        };
        let now_seen = if dir.is_dir() { self.read_page(dir, &before) } else { Seen::default() };
        let _w = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let p = pages.entry(key).or_default();
        let hashes = now_seen.hashes();
        let changed = p.kept.as_ref() != Some(&hashes);
        let still = now_seen.hashes() == p.seen.hashes();
        p.seen = now_seen;
        if !changed {
            p.changing = None;
            return;
        }
        let since = *p.changing.get_or_insert_with(Instant::now);
        // Recorded once it has held still for a look (or keeps changing for a minute), and right away the first time.
        let first = p.kept.as_ref().is_some_and(BTreeMap::is_empty) && !hashes.is_empty();
        if !(first || still || since.elapsed() >= AT_MOST_WAIT) {
            return;
        }
        let n = self.versions(space, folder).last().map_or(0, |v| v.n) + 1;
        let v = Version {
            n,
            at: now(),
            who: "disk".into(),
            agent: if n == 1 { None } else { agent(space, folder) },
            files: hashes.clone(),
            skipped: p.seen.skipped.clone(),
        };
        match self.append(space, folder, &v) {
            Ok(()) => {
                p.kept = Some(hashes);
                p.changing = None;
            }
            Err(e) => tracing::warn!("recording a version of {space}/{folder}: {e}"),
        }
    }

    /// Records the page as it is now, as `who` (a save in the editor, a restore), at once: the next look sees no
    /// change. The version's number, or none when nothing changed.
    pub fn record(&self, space: &str, folder: &str, dir: &Path, who: &str) -> std::io::Result<Option<u64>> {
        self.record_at(space, folder, dir, who, &now())
    }

    /// [`History::record`], dated `at` (the demo's fixed clock).
    pub fn record_at(
        &self,
        space: &str,
        folder: &str,
        dir: &Path,
        who: &str,
        at: &str,
    ) -> std::io::Result<Option<u64>> {
        let key = (space.to_string(), folder.to_string());
        let before = self.pages.lock().unwrap_or_else(|e| e.into_inner()).get(&key).map(|p| p.seen.clone());
        let seen = self.read_page(dir, &before.unwrap_or_default());
        let _w = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let last = self.versions(space, folder).last().cloned();
        let hashes = seen.hashes();
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let p = pages.entry(key).or_default();
        if last.as_ref().is_some_and(|l| l.files == hashes) {
            p.seen = seen;
            p.kept = Some(hashes);
            p.changing = None;
            return Ok(None);
        }
        let n = last.map_or(0, |l| l.n) + 1;
        let v = Version {
            n,
            at: at.to_string(),
            who: who.to_string(),
            agent: None,
            files: hashes.clone(),
            skipped: seen.skipped.clone(),
        };
        self.append(space, folder, &v)?;
        p.seen = seen;
        p.kept = Some(hashes);
        p.changing = None;
        Ok(Some(n))
    }

    /// Records the page's current state before a change the service makes (a save, a restore) when the watcher hasn't
    /// yet, so the version before it is kept even if it changed on disk less than a look ago.
    pub fn catch_up(&self, space: &str, folder: &str, dir: &Path) -> std::io::Result<()> {
        let key = (space.to_string(), folder.to_string());
        let before = self.pages.lock().unwrap_or_else(|e| e.into_inner()).get(&key).map(|p| p.seen.clone());
        let seen = self.read_page(dir, &before.unwrap_or_default());
        let hashes = seen.hashes();
        let _w = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let last = self.versions(space, folder).last().cloned();
        if last.as_ref().is_some_and(|l| l.files == hashes) || hashes.is_empty() {
            return Ok(());
        }
        let n = last.map_or(0, |l| l.n) + 1;
        let v = Version { n, at: now(), who: "disk".into(), agent: None, files: hashes.clone(), skipped: seen.skipped };
        self.append(space, folder, &v)?;
        let mut pages = self.pages.lock().unwrap_or_else(|e| e.into_inner());
        let p = pages.entry(key).or_default();
        p.kept = Some(hashes);
        p.changing = None;
        Ok(())
    }

    /// The space on disk a space's history takes: each kept file it refers to, counted once (compressed).
    pub fn size(&self, space: &str) -> u64 {
        let Ok(rd) = std::fs::read_dir(self.dir.join("pages").join(space)) else { return 0 };
        let mut blobs = std::collections::HashSet::new();
        let mut total = 0;
        for e in rd.flatten() {
            total += e.metadata().map_or(0, |m| m.len());
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            for v in text.lines().filter_map(|l| serde_json::from_str::<Version>(l).ok()) {
                blobs.extend(v.files.into_values());
            }
        }
        total + blobs.iter().map(|h| std::fs::metadata(self.blob_path(h)).map_or(0, |m| m.len())).sum::<u64>()
    }

    /// A problem when the disk the history is kept on is nearly full.
    pub fn disk_problem(&self) -> Option<String> {
        let s = rustix::fs::statvfs(&self.dir).ok()?;
        let free = s.f_bavail.saturating_mul(s.f_frsize);
        let total = s.f_blocks.saturating_mul(s.f_frsize);
        let low = free < LOW_BYTES || (total > 0 && (free as f64) < LOW_SHARE * total as f64);
        low.then(|| {
            format!(
                "the disk that keeps pages' history ({}) has {} MB free: free some space, or move the state folder",
                self.dir.display(),
                free >> 20
            )
        })
    }
}

/// Bytes as people read them (`1.2 MB`).
pub fn human_size(n: u64) -> String {
    match n {
        n if n < 1 << 10 => format!("{n} bytes"),
        n if n < 1 << 20 => format!("{:.0} KB", n as f64 / 1024.0),
        n if n < 1 << 30 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(dir: &Path) -> BTreeMap<String, SpaceConfig> {
        let cfg: SpaceConfig = serde_json::from_value(serde_json::json!({"dir": dir})).unwrap();
        BTreeMap::from([("personal".to_string(), cfg)])
    }

    #[test]
    fn a_page_is_kept_as_it_was_before_each_change_once_it_holds_still() {
        let vault = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let h = History::new(state.path()).unwrap();
        let page = vault.path().join("2026-12-02-qa");
        std::fs::create_dir_all(page.join("img")).unwrap();
        std::fs::write(page.join("index.md"), "# QA\n\nFirst.\n").unwrap();
        std::fs::write(page.join("img/shot.jpg"), b"jpeg").unwrap();
        std::fs::write(page.join(".hidden"), b"no").unwrap();
        let spaces = space(vault.path());
        let agent = |_: &str, _: &str| Some("qa@agents".to_string());
        h.sweep(&spaces, &agent);
        let v = h.versions("personal", "2026-12-02-qa");
        assert_eq!(v.len(), 1, "the first sight is kept at once: {v:?}");
        assert_eq!(v[0].files.keys().collect::<Vec<_>>(), ["img/shot.jpg", "index.md"]);
        assert_eq!(v[0].agent, None);
        // A change is recorded once it holds still for a look.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(page.join("index.md"), "# QA\n\nSecond.\n").unwrap();
        h.sweep(&spaces, &agent);
        assert_eq!(h.versions("personal", "2026-12-02-qa").len(), 1, "still changing");
        h.sweep(&spaces, &agent);
        let v = h.versions("personal", "2026-12-02-qa");
        assert_eq!(v.len(), 2);
        assert_eq!((v[1].who.as_str(), v[1].agent.as_deref()), ("disk", Some("qa@agents")));
        assert_eq!(h.get(&v[0].files["index.md"]).unwrap(), b"# QA\n\nFirst.\n");
        assert_eq!(v[0].files["img/shot.jpg"], v[1].files["img/shot.jpg"], "an unchanged picture is the same blob");
        // Nothing changed: nothing recorded.
        h.sweep(&spaces, &agent);
        assert_eq!(h.versions("personal", "2026-12-02-qa").len(), 2);
        // A save is recorded at once, as the person; the next look sees nothing new.
        std::fs::write(page.join("index.md"), "# QA\n\nThird.\n").unwrap();
        assert_eq!(h.record("personal", "2026-12-02-qa", &page, "person:nathan").unwrap(), Some(3));
        h.sweep(&spaces, &agent);
        h.sweep(&spaces, &agent);
        let v = h.versions("personal", "2026-12-02-qa");
        assert_eq!((v.len(), v[2].who.as_str()), (3, "person:nathan"));
        // A page removed is a version with no files, and a new history starts from it.
        std::fs::remove_dir_all(&page).unwrap();
        h.sweep(&spaces, &agent);
        h.sweep(&spaces, &agent);
        let v = h.versions("personal", "2026-12-02-qa");
        assert!(v.last().unwrap().files.is_empty(), "{v:?}");
        assert!(h.size("personal") > 0);
    }

    #[test]
    fn links_and_oversized_files_are_never_kept() {
        let vault = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let secret = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(secret.path(), b"secret").unwrap();
        let h = History::new(state.path()).unwrap();
        let page = vault.path().join("p");
        std::fs::create_dir_all(&page).unwrap();
        std::fs::write(page.join("index.md"), "# P\n").unwrap();
        std::os::unix::fs::symlink(secret.path(), page.join("leak.txt")).unwrap();
        std::os::unix::fs::symlink(secret.path().parent().unwrap(), page.join("dir")).unwrap();
        h.sweep(&space(vault.path()), &|_, _| None);
        let v = h.versions("personal", "p");
        assert_eq!(v[0].files.keys().collect::<Vec<_>>(), ["index.md"]);
        // A kept file is only ever read back by its hash.
        assert_eq!(h.get("../../etc/passwd"), None);
    }

    #[test]
    fn a_page_that_keeps_changing_is_still_recorded() {
        let vault = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let h = History::new(state.path()).unwrap();
        let page = vault.path().join("p");
        std::fs::create_dir_all(&page).unwrap();
        std::fs::write(page.join("index.md"), "0").unwrap();
        let spaces = space(vault.path());
        h.sweep(&spaces, &|_, _| None);
        std::fs::write(page.join("index.md"), "1").unwrap();
        h.sweep(&spaces, &|_, _| None);
        // As if a minute of changes had passed.
        h.pages.lock().unwrap().get_mut(&("personal".into(), "p".into())).unwrap().changing =
            Some(Instant::now() - AT_MOST_WAIT);
        std::fs::write(page.join("index.md"), "22").unwrap();
        h.sweep(&spaces, &|_, _| None);
        assert_eq!(h.versions("personal", "p").len(), 2);
        assert_eq!(human_size(1536), "2 KB");
    }
}
