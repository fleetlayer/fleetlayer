//! Who wrote each version of a file: the node, and the agent session when one did, in a record the node signs. The
//! core keeps it beside the version, encrypted with the file's key ([fleetlayer_sync::Lb::write_document_stamped]),
//! so the dashboard and other devices can say "written by ci@server, 10:31" and open a chat with that session.
//!
//! The record names the SHA-256 of the content it vouches for, so it can't be moved to another version: a reader
//! checks it against the content it reads, and the signature against the node's key. Which session wrote a file comes
//! from the harness's hooks: after an agent writes a file, its hook appends a line to the node's [Journal], and the
//! mirror finds the line whose path and content match when it sends that file.
//!
//! The record is lines of text:
//!
//! ```text
//! fleetlayer writer v1
//! node ci@server
//! session 4f1c…          (or "-": no session matched, a person or a program on that node)
//! at 1764910260000       (milliseconds since the epoch)
//! content 9f86d0…        (SHA-256 of the content, hex)
//! sig 3045…              (the node's signature of every line above, newline included, hex)
//! ```

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const HEADER: &str = "fleetlayer writer v1";
/// The longest a node or session name may be in a record.
const MAX_NAME: usize = 200;

/// Signs records as this node. The node's own key, kept where its agents can't read it, does the signing.
pub trait Signer: Send + Sync {
    /// The node's name, as other devices know it.
    fn node(&self) -> &str;
    fn sign(&self, message: &[u8]) -> Vec<u8>;
}

/// Who wrote a version, as its record says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub node: String,
    /// The agent session that wrote it, when the node's hooks saw one do it.
    pub session: Option<String>,
    /// Milliseconds since the epoch.
    pub at: u64,
    pub content: [u8; 32],
}

#[derive(Debug, PartialEq, Eq)]
pub enum StampError {
    Malformed,
    /// The record is for other content: another version's record.
    WrongContent,
    BadSignature,
}

impl Written {
    fn body(&self) -> String {
        format!(
            "{HEADER}\nnode {}\nsession {}\nat {}\ncontent {}\n",
            self.node,
            self.session.as_deref().unwrap_or("-"),
            self.at,
            hex(&self.content)
        )
    }

    /// The signed record.
    pub fn stamp(&self, signer: &dyn Signer) -> Vec<u8> {
        let body = self.body();
        let signature = signer.sign(body.as_bytes());
        format!("{body}sig {}\n", hex(&signature)).into_bytes()
    }

    /// Reads a record and checks it vouches for `content` and that `verify(node, message, signature)` accepts its
    /// signature (the reader knows each node's key).
    pub fn check(
        stamp: &[u8],
        content: &[u8],
        verify: impl FnOnce(&str, &[u8], &[u8]) -> bool,
    ) -> Result<Written, StampError> {
        let text = std::str::from_utf8(stamp).map_err(|_| StampError::Malformed)?;
        let at_sig = text.rfind("\nsig ").ok_or(StampError::Malformed)? + 1;
        let (body, sig_line) = text.split_at(at_sig);
        let signature = sig_line
            .strip_prefix("sig ")
            .and_then(|rest| rest.strip_suffix('\n'))
            .and_then(unhex)
            .ok_or(StampError::Malformed)?;
        let mut lines = body.strip_suffix('\n').ok_or(StampError::Malformed)?.split('\n');
        if lines.next() != Some(HEADER) {
            return Err(StampError::Malformed);
        }
        let mut field = |name: &str| -> Result<String, StampError> {
            let line = lines.next().ok_or(StampError::Malformed)?;
            Ok(line
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix(' '))
                .ok_or(StampError::Malformed)?
                .to_string())
        };
        let node = field("node")?;
        let session = field("session")?;
        let at = field("at")?.parse().map_err(|_| StampError::Malformed)?;
        let content_hash: [u8; 32] =
            unhex(&field("content")?).and_then(|bytes| bytes.try_into().ok()).ok_or(StampError::Malformed)?;
        if lines.next().is_some() || !name_ok(&node) || !(session == "-" || session_ok(&session)) {
            return Err(StampError::Malformed);
        }
        let written = Written { node, session: (session != "-").then_some(session), at, content: content_hash };
        // the body must be exactly what this record says, so nothing unsigned rides along
        if written.body() != body {
            return Err(StampError::Malformed);
        }
        if sha(content) != written.content {
            return Err(StampError::WrongContent);
        }
        if !verify(&written.node, body.as_bytes(), &signature) {
            return Err(StampError::BadSignature);
        }
        Ok(written)
    }
}

/// A name fit for one line of a record, and to show: no control characters, nothing that reorders or hides text.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
}

/// "-" stands for no session in a record, so no session is called that.
fn session_ok(session: &str) -> bool {
    session != "-" && name_ok(session)
}

/// One write an agent's hook saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLine {
    /// Relative to the synced folder, `/`-separated.
    pub path: String,
    /// SHA-256 of what the agent wrote, hex.
    pub sha256: String,
    pub session: String,
    /// Milliseconds since the epoch, after the write.
    pub at: u64,
}

/// path → (content hash → (session, when)).
type Seen = HashMap<String, HashMap<[u8; 32], (String, u64)>>;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The writes agents' hooks report: a folder of one file per day (`writes-<day>.jsonl`, the day counted from the
/// epoch), one JSON line per write. Hooks only append, to today's file; the reader reads today's and yesterday's and
/// deletes older ones, which nothing writes to any more, so no hook's line is lost to a rewrite.
pub struct Journal {
    dir: PathBuf,
    state: Mutex<JournalState>,
}

#[derive(Default)]
struct JournalState {
    seen: Seen,
    /// How far each day's file has been read.
    read_to: HashMap<u64, u64>,
}

impl Journal {
    /// How long a reported write is remembered: long enough for the mirror to send it.
    pub const KEEP: Duration = Duration::from_millis(DAY_MS);

    pub fn new(dir: PathBuf) -> Self {
        Journal { dir, state: Mutex::new(JournalState::default()) }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, day: u64) -> PathBuf {
        self.dir.join(format!("writes-{day}.jsonl"))
    }

    /// Appends a write (what a hook does), in one write call so lines from several hooks don't interleave.
    pub fn record(&self, line: &JournalLine) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut bytes = serde_json::to_vec(line).map_err(std::io::Error::other)?;
        bytes.push(b'\n');
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(self.file(now_ms() / DAY_MS))?;
        file.write_all(&bytes)
    }

    /// The session that wrote exactly `content` at `path`, if a hook reported it at or after `modified` (the file's
    /// modification time, in milliseconds): an older report is for an earlier write that the file has since gone
    /// back to.
    pub fn session_for(&self, path: &str, content: &[u8], modified: u64) -> Option<String> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        self.read_new(&mut state);
        let (session, at) = state.seen.get(path)?.get(&sha(content))?;
        // a second of slack for file systems whose times are coarse
        (*at + 1000 >= modified).then(|| session.clone())
    }

    /// Reads what was appended since the last read.
    fn read_new(&self, state: &mut JournalState) {
        let now = now_ms();
        let today = now / DAY_MS;
        let oldest = now.saturating_sub(DAY_MS);
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let day = name
                    .to_str()
                    .and_then(|name| name.strip_prefix("writes-"))
                    .and_then(|rest| rest.strip_suffix(".jsonl"))
                    .and_then(|day| day.parse::<u64>().ok());
                if let Some(day) = day
                    && day + 1 < today
                {
                    let _ = std::fs::remove_file(entry.path());
                    state.read_to.remove(&day);
                }
            }
        }
        for day in [today.saturating_sub(1), today] {
            let Ok(file) = std::fs::File::open(self.file(day)) else { continue };
            let len = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
            let read_to = state.read_to.entry(day).or_insert(0);
            if len < *read_to {
                *read_to = 0; // replaced: read it again
            }
            let mut reader = std::io::BufReader::new(file);
            if std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(*read_to)).is_err() {
                continue;
            }
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    // a line still being written: read it next time
                    Ok(_) if line.last() != Some(&b'\n') => break,
                    Ok(read) => *read_to += read as u64,
                }
                // a line that isn't a write is skipped, never read again
                let Ok(write) = serde_json::from_slice::<JournalLine>(&line) else { continue };
                let Some(hash) = unhex(&write.sha256).and_then(|bytes| <[u8; 32]>::try_from(bytes).ok()) else {
                    continue;
                };
                if write.at >= oldest && session_ok(&write.session) {
                    let writes = state.seen.entry(write.path).or_default();
                    // the latest report of the same content wins
                    if writes.get(&hash).is_none_or(|(_, at)| *at <= write.at) {
                        writes.insert(hash, (write.session, write.at));
                    }
                }
            }
        }
        for writes in state.seen.values_mut() {
            writes.retain(|_, (_, at)| *at >= oldest);
        }
        state.seen.retain(|_, writes| !writes.is_empty());
    }
}

/// What the mirror stamps each version it sends with.
pub struct Stamper {
    pub signer: Box<dyn Signer>,
    /// Where agents' hooks report their writes; without one, records name only the node.
    pub journal: Option<Journal>,
}

impl Stamper {
    /// The signed record for `content`, sent to the core at `path`, whose file was last modified at `modified`
    /// (milliseconds since the epoch).
    pub fn stamp(&self, path: &str, content: &[u8], modified: u64) -> Option<Vec<u8>> {
        let node = self.signer.node();
        if !name_ok(node) {
            return None;
        }
        let session = self.journal.as_ref().and_then(|journal| journal.session_for(path, content, modified));
        Some(Written { node: node.to_string(), session, at: now_ms(), content: sha(content) }.stamp(&*self.signer))
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_millis() as u64).unwrap_or(0)
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in signature: the message's hash under the node's name.
    struct Fake(&'static str);
    impl Signer for Fake {
        fn node(&self) -> &str {
            self.0
        }
        fn sign(&self, message: &[u8]) -> Vec<u8> {
            sha(&[self.0.as_bytes(), message].concat()).to_vec()
        }
    }
    fn verify(node: &str, message: &[u8], signature: &[u8]) -> bool {
        sha(&[node.as_bytes(), message].concat()).as_slice() == signature
    }

    #[test]
    fn a_record_checks_against_its_content_and_signature() {
        let written = Written { node: "ci@server".into(), session: Some("s1".into()), at: 5, content: sha(b"hello") };
        let stamp = written.stamp(&Fake("ci@server"));
        assert_eq!(Written::check(&stamp, b"hello", verify), Ok(written.clone()));
        assert_eq!(Written::check(&stamp, b"other", verify), Err(StampError::WrongContent));
        assert_eq!(Written::check(&stamp, b"hello", |_, _, _| false), Err(StampError::BadSignature));

        // another node can't claim it
        let forged = String::from_utf8(stamp.clone()).unwrap().replace("node ci@server", "node web@server");
        assert_eq!(Written::check(forged.as_bytes(), b"hello", verify), Err(StampError::BadSignature));
        // nothing unsigned rides along
        let extra = String::from_utf8(stamp).unwrap().replacen("at 5\n", "at 5\nnote hi\n", 1);
        assert_eq!(Written::check(extra.as_bytes(), b"hello", verify), Err(StampError::Malformed));
        let nobody = Written { session: None, ..written };
        assert_eq!(Written::check(&nobody.stamp(&Fake("ci@server")), b"hello", verify), Ok(nobody));
    }

    #[test]
    fn the_journal_names_the_session_whose_content_matches() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::new(dir.path().join("writes"));
        assert_eq!(journal.session_for("a.md", b"x", 0), None);
        let line = |path: &str, content: &[u8], session: &str, at: u64| JournalLine {
            path: path.into(),
            sha256: hex(&sha(content)),
            session: session.into(),
            at,
        };
        let now = now_ms();
        journal.record(&line("a.md", b"one", "s1", now)).unwrap();
        journal.record(&line("a.md", b"two", "s2", now)).unwrap();
        journal.record(&line("b.md", b"old", "s3", now - Journal::KEEP.as_millis() as u64 - 1)).unwrap();
        journal.record(&line("e.md", b"e", "-", now)).unwrap();
        assert_eq!(journal.session_for("a.md", b"one", now).as_deref(), Some("s1"));
        assert_eq!(journal.session_for("a.md", b"two", now).as_deref(), Some("s2"));
        assert_eq!(journal.session_for("a.md", b"three", now), None);
        assert_eq!(journal.session_for("b.md", b"old", 0), None);
        assert_eq!(journal.session_for("e.md", b"e", 0), None);
        // the file went back to that content later: the report is for the earlier write
        assert_eq!(journal.session_for("a.md", b"one", now + 60_000), None);

        // read again from where it left off, past a line that isn't text
        let today = journal.file(now / DAY_MS);
        let mut file = std::fs::OpenOptions::new().append(true).open(&today).unwrap();
        file.write_all(b"\xff\xfe not a write\n").unwrap();
        journal.record(&line("c.md", b"new", "s4", now)).unwrap();
        assert_eq!(journal.session_for("c.md", b"new", now).as_deref(), Some("s4"));
        // a half-written line waits for the rest
        file.write_all(br#"{"path":"d.md","sha256":""#).unwrap();
        assert_eq!(journal.session_for("d.md", b"d", 0), None);
        let rest = format!(r#"{}","session":"s5","at":{now}}}"#, hex(&sha(b"d")));
        file.write_all(format!("{rest}\n").as_bytes()).unwrap();
        assert_eq!(journal.session_for("d.md", b"d", 0).as_deref(), Some("s5"));

        // days nothing writes to any more are deleted
        let old = journal.file(now / DAY_MS - 3);
        std::fs::write(&old, "").unwrap();
        journal.session_for("a.md", b"one", 0);
        assert!(!old.exists());
        assert!(today.exists());
    }

    #[test]
    fn names_that_could_mislead_are_refused() {
        assert!(name_ok("ci@server"));
        for name in ["", "a\nb", "evil\u{202e}txt.md", "zero\u{200b}width", "line\u{2028}sep"] {
            assert!(!name_ok(name), "{name:?}");
        }
        assert!(!session_ok("-"));
    }
}
