//! One session's inbox on disk: an append-only JSON-lines file (mode 0600) of what reached it, numbered from 1, kept
//! until it's [`MAX_ITEMS`] long or [`MAX_AGE`] old. Reading never removes anything: the reader says where it got to
//! (`after`), so a reader that restarts or reads twice loses nothing.

use std::collections::VecDeque;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use fleetlayer_protocol::ext::InboxItem;

/// The most items kept per session.
pub const MAX_ITEMS: usize = 1000;
/// How long an item is kept.
pub const MAX_AGE: jiff::SignedDuration = jiff::SignedDuration::from_hours(14 * 24);
/// The most items one read returns.
pub const PAGE: usize = 50;

pub struct Queue {
    path: PathBuf,
    items: VecDeque<InboxItem>,
    /// The number the next item gets.
    next: u64,
    /// The highest number dropped unread or read, because the queue was full or the item too old.
    dropped: u64,
}

impl Queue {
    /// The queue in `path`, as far as it can be read: a line that doesn't parse is skipped.
    pub fn load(path: &Path) -> Queue {
        let mut items = VecDeque::new();
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines() {
                match serde_json::from_str::<InboxItem>(line) {
                    Ok(i) => items.push_back(i),
                    Err(e) => tracing::warn!(path = %path.display(), "skipping an inbox line that doesn't parse: {e}"),
                }
            }
        }
        // The numbering carries on from the highest it reached, even once every item has aged out: kept beside the
        // queue, so a reader further on than what's left is never handed new items under numbers it has passed.
        let kept = std::fs::read_to_string(next_path(path)).ok().and_then(|t| t.trim().parse::<u64>().ok());
        let last = items.back().map_or(0, |i| i.n).max(kept.map_or(0, |n| n.saturating_sub(1)));
        let dropped = items.front().map_or(last, |i| i.n.saturating_sub(1));
        let mut q = Queue { path: path.to_path_buf(), items, next: last + 1, dropped };
        if q.trim(jiff::Timestamp::now()) {
            q.rewrite();
        }
        q
    }

    /// Add an item, numbering it; returns its number.
    pub fn push(&mut self, mut item: InboxItem) -> u64 {
        item.n = self.next;
        self.next += 1;
        let n = item.n;
        if let Err(e) = write_private(&next_path(&self.path), &self.next.to_string()) {
            tracing::warn!(path = %self.path.display(), "keeping the inbox's numbering: {e}");
        }
        let line = serde_json::to_string(&item).unwrap_or_default();
        self.items.push_back(item);
        if self.trim(jiff::Timestamp::now()) {
            self.rewrite();
        } else if let Err(e) = append(&self.path, &line) {
            tracing::warn!(path = %self.path.display(), "writing the inbox: {e}");
        }
        n
    }

    /// The items after `after` (all kept when absent), at most [`PAGE`], and the `after` to ask with next.
    pub fn page(&self, after: Option<u64>) -> (Vec<InboxItem>, u64, bool) {
        let from = after.unwrap_or(0);
        let items: Vec<InboxItem> = self.items.iter().filter(|i| i.n > from).take(PAGE).cloned().collect();
        let next = items.last().map_or(from.max(self.dropped).min(self.last()), |i| i.n);
        // Asked from a point before what's kept, with something dropped after it: the reader missed those. Asked from
        // past the newest (the numbering was lost with its file): told so, with `next` back at the newest.
        let missed = after.is_some() && (from < self.dropped || from > self.last());
        (items, next, missed)
    }

    /// The newest item's number, 0 for none.
    pub fn last(&self) -> u64 {
        self.next - 1
    }

    /// Drop what's past [`MAX_ITEMS`] or [`MAX_AGE`]: whether anything went.
    fn trim(&mut self, now: jiff::Timestamp) -> bool {
        let mut changed = false;
        while let Some(front) = self.items.front() {
            let old = now.duration_since(front.at) > MAX_AGE;
            if self.items.len() <= MAX_ITEMS && !old {
                break;
            }
            self.dropped = front.n;
            self.items.pop_front();
            changed = true;
        }
        changed
    }

    fn rewrite(&self) {
        let text: String =
            self.items.iter().map(|i| serde_json::to_string(i).unwrap_or_default() + "\n").collect::<String>();
        let written = write_private(&next_path(&self.path), &self.next.to_string())
            .and_then(|()| write_private(&self.path, &text));
        if let Err(e) = written {
            tracing::warn!(path = %self.path.display(), "rewriting the inbox: {e}");
        }
    }
}

/// Where the number the next item gets is kept: beside the queue.
fn next_path(path: &Path) -> PathBuf {
    path.with_extension("next")
}

/// Replace `path`'s content through a 0600 file beside it.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .and_then(|()| std::fs::rename(&tmp, path))
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
    writeln!(f, "{line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(text: &str, at: jiff::Timestamp) -> InboxItem {
        InboxItem {
            n: 0,
            at,
            kind: "message".into(),
            subkind: None,
            from: None,
            text: text.into(),
            body: None,
            untrusted: false,
            id: None,
        }
    }

    #[test]
    fn items_are_numbered_kept_across_a_restart_and_read_from_a_point() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut q = Queue::load(&path);
        assert_eq!(q.page(None), (vec![], 0, false));
        let now = jiff::Timestamp::now();
        assert_eq!(q.push(item("one", now)), 1);
        assert_eq!(q.push(item("two", now)), 2);
        let q = Queue::load(&path);
        let (items, next, missed) = q.page(Some(1));
        assert_eq!((items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), next, missed), (vec!["two"], 2, false));
        assert_eq!(q.page(Some(2)), (vec![], 2, false));
        let mut q = q;
        assert_eq!(q.push(item("three", now)), 3, "numbering carries on after a restart");
        let mode = std::fs::metadata(&path).unwrap().permissions();
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777, 0o600);
    }

    #[test]
    fn a_full_queue_drops_the_oldest_and_a_reader_behind_it_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut q = Queue::load(&path);
        let now = jiff::Timestamp::now();
        for i in 0..MAX_ITEMS + 3 {
            q.push(item(&i.to_string(), now));
        }
        let (items, _, missed) = q.page(Some(0));
        assert!(missed);
        assert_eq!(items[0].n, 4);
        assert!(!q.page(Some(3)).2, "a reader that got as far as what was dropped missed nothing");
        let q = Queue::load(&path);
        assert_eq!((q.items.len(), q.last()), (MAX_ITEMS, MAX_ITEMS as u64 + 3));
    }

    #[test]
    fn the_numbering_carries_on_after_every_item_aged_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut q = Queue::load(&path);
        let old = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(15 * 24);
        for _ in 0..3 {
            q.push(item("old", old));
        }
        // Loaded twice: the first load empties the file, the second finds nothing in it.
        Queue::load(&path);
        let mut q = Queue::load(&path);
        assert_eq!(q.last(), 3);
        assert_eq!(q.page(Some(3)), (vec![], 3, false), "a reader at 3 missed nothing new");
        assert_eq!(q.push(item("new", jiff::Timestamp::now())), 4);
        assert_eq!(q.page(Some(3)).0[0].text, "new");
    }

    #[test]
    fn a_reader_past_the_newest_is_told_and_brought_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut q = Queue::load(&dir.path().join("s.jsonl"));
        q.push(item("one", jiff::Timestamp::now()));
        assert_eq!(q.page(Some(300)), (vec![], 1, true));
    }

    #[test]
    fn old_items_go_when_the_queue_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut q = Queue::load(&path);
        let old = jiff::Timestamp::now() - jiff::SignedDuration::from_hours(15 * 24);
        q.push(item("old", old));
        q.push(item("new", jiff::Timestamp::now()));
        let q = Queue::load(&path);
        let (items, next, _) = q.page(None);
        assert_eq!((items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), next), (vec!["new"], 2));
    }
}
