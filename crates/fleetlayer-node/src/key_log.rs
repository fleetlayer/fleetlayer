//! Checking the records this node takes against the key transparency log (sc-9497, sc-11064): the newest version of
//! the plane root it replays and each tenant's policy version it takes. Each is the head of a hash-linked chain (every
//! version names the one before it), so a head in the log commits the node to the history behind it; the owner's
//! devices check each subject's history as a whole.
//!
//! **The node reads the whole log itself.** It fetches every leaf since the last it read
//! (`GET /v1/key-log/leaves`, from the address in node.yaml, never one a plane names) and hashes them onto the tree's
//! right edge it keeps; they must give the root of the checkpoint it checks against. So nothing rests on a proof the
//! plane picks: the node knows every leaf of that checkpoint. Leaves name records only by a tag
//! ([`fleetlayer_tlog::key_leaf::tag`]), so the node recognises its own subjects and learns nothing of others.
//!
//! - **A record is taken only as its subject's newest.** Its tag must be in the log (within the checkpoint the node
//!   checked) with the record's hash, the next version's tag must not be, and no version within [`GAP_WINDOW`] past
//!   it either (a plane that left a version out to keep serving an older one). A record the node holds already that
//!   the log shows a newer version of is trusted for `max_lag` more, then refused: the node can't tell what the newer
//!   one changed.
//! - **The log is read in the background, and records are answered from what was read.** One refresh at a time per
//!   node reads the plane's newest checkpoint and the leaves since (at most every [`REUSE`] seconds, sooner when a
//!   record isn't there yet); the state is locked only to read it and to keep each page, never across a request to the
//!   plane. A record is answered from the last good check for `max_lag` after the moment that check is anchored to
//!   (its witnesses' cosignatures, or this node's clock without them): a plane that stops answering, or a crowd that
//!   uses up its read limits, only makes the node fall back on what it checked, never refuse at once.
//! - **The log's key** comes only with a binding signed by an admin of the root this node pins, now
//!   (`fleetlayer_plane::key_log::Binding`), dated no later than this node's clock allows, never from the plane's word.
//!   The node keeps the key with the newest binding it took; another key is taken only with a newer binding, and only
//!   once its whole log is read and shows the plane root's version as newest. Until then the kept key and log stand.
//! - **Witnesses** come only from node.yaml (`key_log:`, the same shape as `audit:`): the node checks their
//!   cosignatures with its own keys and counts its own quorum, each dated within `max_lag` and not ahead of its clock.
//!   The plane only chooses which checkpoint to send. A witnessed checkpoint smaller than what the node read (witnesses
//!   behind, or added since) must match the node's own leaves at that size.
//! - **Progress is kept page by page.** Each page of leaves is checked against the log's own signed checkpoint at
//!   exactly that size and kept before the next is read, so a node far behind (or new to a big log) gets there over
//!   several refreshes. A log past [`MAX_LOG`] leaves isn't read: the node says so and takes no signed record.
//! - **What it keeps is the plane root's**: after its user re-pins the plane to another root, it starts again, evidence
//!   included.
//! - **Evidence** (leaves that don't give the signed root, a tree that shrank or forked, a gap, a record logged with
//!   another hash) is kept in its state until a person acknowledges it (`fleetlayer node key-log ack`, with `--reset`
//!   to read the log again from the start), at most [`MAX_EVIDENCE`] findings, each once. A key an admin rotated is a
//!   notice, not evidence.
//! - **Without witnesses** the node checks the log's own signature and reads it the same way: that catches a plane
//!   rolling this node back or serving it a version the log shows a newer one of, never one showing other nodes another
//!   history or holding a version back from the log itself; its log says so once. **A node that doesn't trust its
//!   plane** (hosted) takes no signed record without witnesses in node.yaml.

use std::collections::{BTreeMap, HashMap};
use std::io::{Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use fleetlayer_plane::root::State as Root;
use fleetlayer_protocol::link as l;
use fleetlayer_tlog::key_leaf::{Kind, Opaque, tag};
use fleetlayer_tlog::{Checkpoint, Frontier, NoteVerifier, tree};
use serde::{Deserialize, Serialize};

use crate::Node;
use crate::audit::Witnesses;

/// How long a delivery waits for a refresh when what was read can't answer it yet.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);
/// Seconds between refreshes while what was read answers; [`ASK_AGAIN`] when a record isn't in it yet.
pub const REUSE: i64 = 30;
const ASK_AGAIN: i64 = 5;
/// The most leaves read for one refresh; a node further behind keeps what it read and goes on at the next.
pub const MAX_WALK: u64 = 65_536;
/// The biggest log this node reads: 64 MB of leaves on disk, about 100 MB of index in memory.
pub const MAX_LOG: u64 = 1_000_000;
/// How many versions past a subject's newest the node looks for one logged after a gap.
pub const GAP_WINDOW: u64 = 64;
/// How long a check counts without witnesses, whose own `max_lag` counts otherwise.
const LAG_WITHOUT_WITNESSES: i64 = 3600;
/// Seconds a cosignature or a binding may be dated ahead of this node's clock.
const SKEW: i64 = 300;
/// The largest reply read from the plane.
const MAX_BODY: usize = 1 << 20;
/// Findings kept until acknowledged, acknowledged ones kept, stale records named on health, and the checks kept to
/// date when a leaf was first covered.
pub const MAX_EVIDENCE: usize = 32;
const MAX_ACKNOWLEDGED: usize = 256;
const MAX_STALE: usize = 256;
const MAX_COVERED: usize = 256;
/// What this node keeps, in its state folder: the state, and every leaf read (tag and hash, 64 bytes each).
const STATE: &str = "key-log.json";
const LEAVES: &str = "key-log-leaves.bin";

static CONFIG: OnceLock<(Option<Witnesses>, bool)> = OnceLock::new();
/// Each node home's state, loaded once.
static HOMES: Mutex<BTreeMap<PathBuf, Arc<Home>>> = Mutex::new(BTreeMap::new());
/// What health shows: evidence not yet acknowledged, a passing notice, and held records trusted while stale.
static EVIDENCE: Mutex<Vec<String>> = Mutex::new(vec![]);
static NOTICE: Mutex<Option<String>> = Mutex::new(None);
static STALE: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
/// Why the last refresh failed, while the last good check is too old to answer from: the node refuses deliveries that
/// carry signed records until a refresh passes.
static FAILING: Mutex<Option<String>> = Mutex::new(None);
static NO_WITNESSES_SAID: AtomicBool = AtomicBool::new(false);

/// Set the witnesses from node.yaml's `key_log:`, and whether this node trusts its plane, once, when it starts.
pub fn configure(w: Option<Witnesses>, hosted: bool) {
    let _ = CONFIG.set((w, hosted));
}

fn witnesses() -> Option<&'static Witnesses> {
    CONFIG.get().and_then(|c| c.0.as_ref())
}

fn hosted() -> bool {
    CONFIG.get().is_some_and(|c| c.1)
}

fn lag(w: Option<&Witnesses>) -> i64 {
    w.map_or(LAG_WITHOUT_WITNESSES, |w| i64::try_from(w.max_lag).unwrap_or(i64::MAX))
}

/// Read what the node keeps, so evidence from before a restart is on its health from the start.
pub fn load(node: &Node) {
    match read(&crate::sync::state_dir(node).join(STATE)) {
        Ok(k) => show(&k),
        Err(e) => tracing::warn!("the key log: {e}"),
    }
}

/// For the node's health.
pub fn problems() -> Vec<String> {
    let mut out: Vec<String> = EVIDENCE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    out.extend(NOTICE.lock().unwrap_or_else(|e| e.into_inner()).clone());
    out.extend(STALE.lock().unwrap_or_else(|e| e.into_inner()).values().cloned());
    out.extend(FAILING.lock().unwrap_or_else(|e| e.into_inner()).clone());
    if hosted() && witnesses().is_none() {
        out.push(
            "this node doesn't trust its control plane and has no key_log witnesses in node.yaml, so it takes no \
             signed record from it (docs/access-control.md, \"The key transparency log\")"
                .into(),
        );
    }
    out
}

fn failing_line(failed: Option<&Refused>, kept: &Kept, lag: i64, now: i64) -> Option<String> {
    let blocking = kept.checked_at == 0 || now - kept.checked_at > lag;
    failed.filter(|f| !f.evidence && blocking).map(|f| {
        format!(
            "the key log: {}; until a refresh passes, this node refuses deliveries that carry a signed fleet key or policy",
            plain(&f.why, MAX_REASON)
        )
    })
}

/// The longest reason a health line carries: it can hold text the control plane or a witness sent (an error body).
const MAX_REASON: usize = 300;

/// `s` as one plain line of at most `max` characters: control characters become spaces.
fn plain(s: &str, max: usize) -> String {
    let mut out: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

/// After a refresh: a failure is on the node's health only while it stops deliveries (no good check within the lag).
fn set_failing(failed: Option<&Refused>, kept: &Kept, lag: i64, now: i64) {
    let v = failing_line(failed, kept, lag, now);
    let mut cur = FAILING.lock().unwrap_or_else(|e| e.into_inner());
    if v.is_some() && cur.is_none() {
        tracing::warn!("{}", v.as_deref().unwrap_or_default());
    }
    *cur = v;
}

fn set_notice(v: Option<String>) {
    *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

fn clear_notice_if(part: &str) {
    let mut n = NOTICE.lock().unwrap_or_else(|e| e.into_inner());
    if n.as_deref().is_some_and(|n| n.contains(part)) {
        *n = None;
    }
}

fn stale_notice(key: String, v: Option<String>) {
    let mut s = STALE.lock().unwrap_or_else(|e| e.into_inner());
    match v {
        Some(v) if s.len() < MAX_STALE || s.contains_key(&key) => s.insert(key, v),
        Some(_) => None,
        None => s.remove(&key),
    };
}

/// Forget the stale notices of `r`'s subject: the node holds its newest now.
fn clear_stale(r: &Record) {
    STALE.lock().unwrap_or_else(|e| e.into_inner()).retain(|k, _| !r.same_subject(k));
}

fn show(k: &Kept) {
    *EVIDENCE.lock().unwrap_or_else(|e| e.into_inner()) = k
        .evidence
        .iter()
        .map(|e| format!("the key log: {} (seen {}; once looked into: fleetlayer node key-log ack)", e.why, when(e.at)))
        .collect();
}

fn when(at: i64) -> String {
    jiff::Timestamp::from_second(at).map_or_else(|_| at.to_string(), |t| t.to_string())
}

/// Something the node saw that only a lying or broken plane explains, kept until a person acknowledges it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub at: i64,
    pub why: String,
}

/// What the node keeps between checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Kept {
    /// The plane root (`fr_…`) it's all for: another root starts again.
    pub plane_root: Option<String>,
    /// The log's key, and the `at` of the newest admin binding taken for it: set only once a check passed with it.
    pub key: Option<String>,
    pub binding_at: i64,
    /// How many leaves were read, and the tree's right edge after them (stored index, base64 hash).
    pub size: u64,
    pub edge: Vec<(u64, String)>,
    /// The last good check: the moment it's anchored to (its witnesses' cosignatures, or this node's clock), and how
    /// many of the leaves read it covers.
    pub checked_at: i64,
    pub checked_size: u64,
    /// Each good check that covered more leaves: how many, and its moment. A held record the log shows a newer version
    /// of is trusted for the lag from the first check that covered that version, however often the node restarts.
    pub covered: Vec<(u64, i64)>,
    pub evidence: Vec<Seen>,
    pub acknowledged: Vec<Seen>,
    /// The plane showed another tree than the one this node read: nothing is taken until a person acknowledges it.
    pub forked: Option<Seen>,
    /// Another finding at the last refresh: nothing is taken until a refresh passes.
    pub unresolved: Option<Seen>,
}

impl Kept {
    /// The moment of the first check that covered leaf `index`: `None` when none has yet.
    fn covered_since(&self, index: u64) -> Option<i64> {
        self.covered.iter().find(|(size, _)| *size > index).map(|(_, at)| *at)
    }

    /// Note a good check of `size` leaves at `at`, when it covers more than the last; past [`MAX_COVERED`], the two
    /// oldest merge, keeping the earlier moment (so a record is trusted for less, never more).
    fn cover(&mut self, size: u64, at: i64) {
        if self.covered.last().is_some_and(|(s, _)| *s >= size) {
            return;
        }
        self.covered.push((size, at));
        if self.covered.len() > MAX_COVERED {
            let (_, first) = self.covered.remove(0);
            self.covered[0].1 = self.covered[0].1.min(first);
        }
    }
}

/// Why a check didn't pass: `evidence` when it can only mean a plane lying or broken, rather than one not ready yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: String,
    pub evidence: bool,
    /// Evidence of another tree than the one this node read: kept until a person acknowledges it.
    pub fork: bool,
}

fn not_yet(why: impl Into<String>) -> Refused {
    Refused { why: why.into(), evidence: false, fork: false }
}

fn evidence(why: impl Into<String>) -> Refused {
    Refused { why: why.into(), evidence: true, fork: false }
}

fn fork(why: impl Into<String>) -> Refused {
    Refused { why: why.into(), evidence: true, fork: true }
}

/// The end of a message about a tree the plane changed under this node.
const RESET_HINT: &str = "this node takes no signed record from the plane until a person looks into it (`fleetlayer node \
                          key-log ack --reset` reads the log again from the start)";

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

type Bytes32 = [u8; 32];

fn unhex(s: &str) -> Option<Bytes32> {
    hex::decode(s).ok()?.try_into().ok()
}

/// Every leaf read, by tag: where it is and its record's hash.
#[derive(Debug, Default)]
pub struct Mirror {
    index: HashMap<Bytes32, (u64, Bytes32)>,
}

impl Mirror {
    fn get(&self, t: &str) -> Option<(u64, Bytes32)> {
        unhex(t).and_then(|t| self.index.get(&t).copied())
    }

    fn add(&mut self, from: u64, leaves: &[(Bytes32, Bytes32)]) {
        for (i, (t, h)) in leaves.iter().enumerate() {
            self.index.entry(*t).or_insert((from + i as u64, *h));
        }
    }
}

/// A new key's log, read beside the kept one until it's all read.
struct Staged {
    kept: Kept,
    mirror: Mirror,
    leaves: Vec<(Bytes32, Bytes32)>,
}

/// One node home's state, as loaded.
struct Loaded {
    kept: Kept,
    mirror: Mirror,
    staged: Option<Staged>,
    /// When the plane was last asked (this node's clock, seconds), and why that refresh failed, if it did.
    asked: Option<i64>,
    failed: Option<Refused>,
    /// The plane doesn't serve the key log at all, or no admin vouched for its key yet, and nothing was relied on yet:
    /// records are taken unchecked (only by a node that trusts its plane and has no witnesses).
    unserved: bool,
}

impl Loaded {
    fn new(kept: Kept, mirror: Mirror) -> Loaded {
        Loaded { kept, mirror, staged: None, asked: None, failed: None, unserved: false }
    }
}

/// A node home: its state (locked only to read or keep it, never across a request to the plane), one refresh at a
/// time, and whether one is running, for those waiting on it.
struct Home {
    st: Mutex<Loaded>,
    walking: tokio::sync::Mutex<()>,
    refreshing: AtomicBool,
    done: tokio::sync::Notify,
}

fn lock(h: &Home) -> MutexGuard<'_, Loaded> {
    h.st.lock().unwrap_or_else(|e| e.into_inner())
}

/// `dir`'s home, loaded from disk the first time.
fn home(dir: &Path) -> Result<Arc<Home>, String> {
    let mut all = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = all.get(dir) {
        return Ok(h.clone());
    }
    let mut kept = read(&dir.join(STATE))?;
    let mirror = match load_leaves(dir, kept.size)? {
        Some(m) => m,
        None => {
            tracing::warn!("the key log: the leaves this node read are gone, so it reads the log again");
            kept = Kept {
                plane_root: kept.plane_root,
                binding_at: kept.binding_at,
                evidence: kept.evidence,
                acknowledged: kept.acknowledged,
                forked: kept.forked,
                unresolved: kept.unresolved,
                ..Kept::default()
            };
            Mirror::default()
        }
    };
    let h = Arc::new(Home {
        st: Mutex::new(Loaded::new(kept, mirror)),
        walking: tokio::sync::Mutex::new(()),
        refreshing: AtomicBool::new(false),
        done: tokio::sync::Notify::new(),
    });
    all.insert(dir.to_path_buf(), h.clone());
    Ok(h)
}

fn read(path: &Path) -> Result<Kept, String> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Kept::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn sync_dir(dir: &Path) -> Result<(), String> {
    std::fs::File::open(dir).and_then(|d| d.sync_all()).map_err(|e| format!("can't sync {}: {e}", dir.display()))
}

fn write(dir: &Path, k: &Kept) -> Result<(), String> {
    let path = dir.join(STATE);
    let text = serde_json::to_string(k).map_err(|e| e.to_string())?;
    fleetlayer_secrets::write::atomic(&path, &text).map_err(|e| format!("can't keep {}: {e}", path.display()))?;
    sync_dir(dir)
}

fn append_leaves(dir: &Path, from: u64, leaves: &[(Bytes32, Bytes32)]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(LEAVES);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.set_len(from * 64).map_err(|e| e.to_string())?;
    f.seek(std::io::SeekFrom::Start(from * 64)).map_err(|e| e.to_string())?;
    let mut buf = Vec::with_capacity(leaves.len() * 64);
    for (t, h) in leaves {
        buf.extend_from_slice(t);
        buf.extend_from_slice(h);
    }
    f.write_all(&buf).and_then(|()| f.sync_all()).map_err(|e| format!("{}: {e}", path.display()))?;
    sync_dir(dir)
}

fn frontier(k: &Kept) -> Result<Frontier, Refused> {
    let edge: HashMap<u64, tree::Hash> = k
        .edge
        .iter()
        .map(|(i, h)| Some((*i, b64().decode(h).ok()?.try_into().ok()?)))
        .collect::<Option<_>>()
        .ok_or_else(|| evidence("the kept key log tree isn't readable"))?;
    Frontier::resume(k.size, |i| edge.get(&i).copied()).map_err(|e| evidence(format!("the kept key log tree: {e}")))
}

fn keep_edge(k: &mut Kept, f: &Frontier) {
    k.size = f.size();
    k.edge = f.edge().into_iter().map(|(i, h)| (i, b64().encode(h))).collect();
}

/// Where the node reads the log: what it needs from the plane.
pub trait Source: Send + Sync {
    /// A checkpoint: the latest at least `cosigned` witnesses cosigned, the latest signed, or the one at `size`. `None`
    /// when the plane doesn't serve the key log at all (one older than this node).
    fn checkpoint(
        &self,
        cosigned: Option<u64>,
        size: Option<u64>,
    ) -> impl std::future::Future<Output = Result<Option<l::KeyCheckpoint>, String>> + Send;
    /// Leaves `from` to `to - 1`.
    fn leaves(&self, from: u64, to: u64) -> impl std::future::Future<Output = Result<l::KeyLeaves, String>> + Send;
}

/// The plane at the address node.yaml names, over HTTP, following no redirect.
pub struct Http {
    client: reqwest::Client,
    base: String,
}

impl Http {
    pub fn new(base: String) -> Result<Http, String> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Http { client, base })
    }

    /// `None` for a 404: a plane that doesn't serve the route.
    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Option<T>, String> {
        // Only numbers and words of our own go in a query, so they need no escaping.
        let q: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let url =
            if q.is_empty() { format!("{}{path}", self.base) } else { format!("{}{path}?{}", self.base, q.join("&")) };
        let mut r = self.client.get(&url).send().await.map_err(|e| format!("{url}: {e}"))?;
        let status = r.status();
        let mut body = vec![];
        while let Some(chunk) = r.chunk().await.map_err(|e| format!("{url}: {e}"))? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_BODY {
                return Err(format!("{url}: a reply larger than {MAX_BODY} bytes"));
            }
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let text = String::from_utf8_lossy(&body);
            return Err(format!("{url}: {status} {}", text.chars().take(300).collect::<String>()));
        }
        serde_json::from_slice(&body).map(Some).map_err(|e| format!("{url}: {e}"))
    }
}

impl Source for Http {
    async fn checkpoint(&self, cosigned: Option<u64>, size: Option<u64>) -> Result<Option<l::KeyCheckpoint>, String> {
        let mut q = vec![];
        if let Some(c) = cosigned {
            q.push(("cosigned", c.to_string()));
        }
        if let Some(s) = size {
            q.push(("size", s.to_string()));
        }
        self.get("/v1/key-log/checkpoint", &q).await
    }

    async fn leaves(&self, from: u64, to: u64) -> Result<l::KeyLeaves, String> {
        self.get("/v1/key-log/leaves", &[("from", from.to_string()), ("to", to.to_string())])
            .await?
            .ok_or_else(|| "the control plane doesn't serve the key log's leaves".to_string())
    }
}

/// `page`, read from `from` to `to`, checked: exactly as many leaves as asked for, each well formed, no tag twice
/// (here or among those read before), and pushed onto the tree `f` they must give `root`. The leaves to keep.
pub fn check_page(
    f: &mut Frontier,
    m: &Mirror,
    from: u64,
    to: u64,
    page: &l::KeyLeaves,
    root: &tree::Hash,
) -> Result<Vec<(Bytes32, Bytes32)>, Refused> {
    if page.leaves.len() as u64 != to - from {
        return Err(evidence(format!(
            "the control plane sent {} key log leaves for {from} to {to}, not {}",
            page.leaves.len(),
            to - from
        )));
    }
    let mut out = Vec::with_capacity(page.leaves.len());
    let mut seen = std::collections::HashSet::new();
    for w in &page.leaves {
        let o = Opaque { tag: w.tag.clone(), hash: w.hash.clone() };
        let leaf = o.leaf_hash().map_err(|e| evidence(format!("a key log leaf: {e}")))?;
        let (t, h) = (unhex(&o.tag).unwrap_or_default(), unhex(&o.hash).unwrap_or_default());
        if m.index.contains_key(&t) || !seen.insert(t) {
            return Err(evidence(format!("the key log holds one record's tag twice ({})", o.tag)));
        }
        f.push(leaf);
        out.push((t, h));
    }
    if f.root() != *root {
        return Err(fork(format!(
            "the key log's leaves up to {to} don't give the root its checkpoint signs, so its tree isn't the one this \
             node read: {RESET_HINT}"
        )));
    }
    Ok(out)
}

/// The leaves file cut to `size` leaves (anything past what the state says was checked goes, a torn last one too),
/// and its leaves by tag. A file shorter than `size` means what was kept is gone: start again.
fn load_leaves(dir: &Path, size: u64) -> Result<Option<Mirror>, String> {
    let path = dir.join(LEAVES);
    let mut f = match std::fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((size == 0).then(Mirror::default)),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let want = size * 64;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len < want {
        return Ok(None);
    }
    if len > want {
        f.set_len(want).map_err(|e| format!("{}: {e}", path.display()))?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    f.seek(std::io::SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut m = Mirror::default();
    each_leaf(&mut f, size, |i, t, h| {
        m.index.entry(t).or_insert((i, h));
    })
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(m))
}

/// Read `n` leaves from `r`, a page at a time, handing each to `each` with its index.
fn each_leaf(r: &mut impl std::io::Read, n: u64, mut each: impl FnMut(u64, Bytes32, Bytes32)) -> std::io::Result<()> {
    let mut buf = vec![0u8; 64 * 4096];
    let mut i = 0;
    while i < n {
        let take = usize::try_from((n - i).min(4096)).unwrap_or(4096);
        r.read_exact(&mut buf[..take * 64])?;
        for c in buf[..take * 64].as_chunks::<64>().0 {
            let (t, h) = c.split_at(32);
            each(i, t.try_into().unwrap_or_default(), h.try_into().unwrap_or_default());
            i += 1;
        }
    }
    Ok(())
}

/// The tree root of the first `size` leaves this node kept.
fn root_at(dir: &Path, size: u64) -> Result<tree::Hash, String> {
    let path = dir.join(LEAVES);
    let mut f = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut fr = Frontier::new();
    let mut bad = None;
    each_leaf(&mut f, size, |_, t, h| match (Opaque { tag: hex::encode(t), hash: hex::encode(h) }).leaf_hash() {
        Ok(leaf) => {
            fr.push(leaf);
        }
        Err(e) => bad = Some(e),
    })
    .map_err(|e| format!("{}: {e}", path.display()))?;
    match bad {
        Some(e) => Err(format!("{}: {e}", path.display())),
        None => Ok(fr.root()),
    }
}

/// The admins' newest binding of `key` that checks out against the root now and isn't dated ahead of this node's
/// clock: its `at` (`fleetlayer_plane::key_log::vouched`, which the owner's monitor uses too).
fn vouched(key: &str, bindings: &[serde_json::Value], root: &Root, now: i64) -> Option<i64> {
    fleetlayer_plane::key_log::vouched(key, bindings, root, now, SKEW)
}

/// What a checkpoint the plane served gives, once checked.
pub struct Checked {
    /// What to keep once the whole check passes (a new key starts the log again).
    pub next: Kept,
    pub cp: Checkpoint,
    pub log: NoteVerifier,
    /// The key changed, vouched for by an admin: a notice, kept only once the new log is read.
    pub changed: Option<String>,
    /// The moment this check is anchored to: the quorum's oldest fresh cosignature, or `now` without witnesses.
    pub anchored: i64,
}

/// Check the plane's checkpoint `reply` from what this node kept: its key vouched for by an admin of `root` now, the
/// log's signature, and with witnesses `w` their quorum's cosignatures, fresh.
pub fn check_checkpoint(
    kept: &Kept,
    w: Option<&Witnesses>,
    root: &Root,
    reply: &l::KeyCheckpoint,
    now: i64,
) -> Result<Checked, Refused> {
    if reply.bindings.len() > l::MAX_KEY_BINDINGS {
        return Err(not_yet(format!("the control plane sent more than {} key log bindings", l::MAX_KEY_BINDINGS)));
    }
    let mut next = kept.clone();
    let mut changed = None;
    let Some(at) = vouched(&reply.log_key, &reply.bindings, root, now) else {
        return Err(not_yet(format!(
            "no admin of the fleet key has vouched for its key log key {} (an admin runs `fleetlayer plane root key-log`)",
            reply.log_key
        )));
    };
    match &kept.key {
        Some(k) if *k != reply.log_key => {
            if at <= kept.binding_at {
                return Err(evidence(format!(
                    "the plane serves another key log key ({}) than the one this node keeps ({k}), with no newer admin \
                     binding. If the plane was replaced, re-pin it (fleetlayer plane root show --url <plane> --repin, \
                     as this node's user); if an admin rotated the key, they sign its binding again; otherwise tell \
                     the other admins",
                    reply.log_key
                )));
            }
            changed = Some(format!("the key log's key changed from {k} to {}, vouched for by an admin", reply.log_key));
            next.key = Some(reply.log_key.clone());
            next.binding_at = at;
            next.size = 0;
            next.edge.clear();
            next.covered.clear();
            next.checked_at = 0;
            next.checked_size = 0;
        }
        // A key change cut short kept no key, only the newer binding's moment: never one older than that.
        None if at < kept.binding_at => {
            return Err(evidence(format!(
                "the plane serves the key log key {}, vouched for by an admin binding older than the one this node \
                 took for its newest key",
                reply.log_key
            )));
        }
        _ => {
            next.key = Some(reply.log_key.clone());
            next.binding_at = next.binding_at.max(at);
        }
    }
    let log = NoteVerifier::parse(&reply.log_key).map_err(|e| evidence(format!("the key log's key: {e}")))?;
    let Some(note) = &reply.checkpoint else {
        return Err(not_yet(if w.is_some() {
            "the key log has no checkpoint its witnesses cosigned yet"
        } else {
            "the key log has no checkpoint yet"
        }));
    };
    let (cp, note) = Checkpoint::open(note, &log).map_err(|e| evidence(format!("the key log's checkpoint: {e}")))?;
    let mut anchored = now;
    if let Some(w) = w {
        let times: Vec<i64> =
            w.keys.iter().filter_map(|k| k.cosigned(&note)).filter_map(|t| i64::try_from(t).ok()).collect();
        if times.len() < w.quorum {
            return Err(not_yet(format!(
                "the key log's checkpoint carries {} of the {} witness cosignatures this node needs",
                times.len(),
                w.quorum
            )));
        }
        let lag = lag(Some(w));
        let mut fresh: Vec<i64> = times.into_iter().filter(|t| now - *t <= lag && *t <= now + SKEW).collect();
        if fresh.len() < w.quorum || w.quorum == 0 {
            return Err(not_yet(format!(
                "the key log's witnesses didn't cosign within the last {} s (or dated it ahead of this node's clock): \
                 a newer checkpoint is needed",
                w.max_lag
            )));
        }
        // Newest first: the quorum's oldest is the moment all of them vouch for, never later than this node's clock.
        fresh.sort_unstable_by(|a, b| b.cmp(a));
        anchored = fresh[w.quorum - 1].min(now);
    }
    if cp.size > MAX_LOG {
        return Err(not_yet(format!(
            "the key log has {} entries, more than the {MAX_LOG} this node reads, so it takes no signed record from \
             this plane",
            cp.size
        )));
    }
    Ok(Checked { next, cp, log, changed, anchored })
}

/// What the log says of one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// Its subject's newest.
    Newest,
    /// Not in the log read so far, or past the checkpoint last checked.
    Missing,
    /// The log holds newer versions: the newest, and where the first newer one is among the leaves.
    Older { newest: u64, next_at: u64 },
}

/// A record the node is about to take or already holds: its kind (`root`, `policy`, `chain-link`), whose it is, which
/// one and its own hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub kind: String,
    pub subject: String,
    pub seq: u64,
    pub hash: String,
    /// Whether the node holds it already (a root version or policy it took before), rather than about to take it.
    pub held: bool,
}

impl Record {
    fn key(&self) -> String {
        format!("{}:{}:{}", self.kind, self.subject, self.seq)
    }

    /// Whether a stale mark's key is this record's subject's.
    fn same_subject(&self, key: &str) -> bool {
        key.rsplit_once(':').is_some_and(|(p, _)| p == format!("{}:{}", self.kind, self.subject))
    }
}

/// Where `r` stands among the leaves read, on the plane root `plane_root`, counting it present only within the first
/// `limit` leaves (the checkpoint last checked); a newer version anywhere counts. Evidence when the log holds it with
/// another hash, or a version past a gap.
pub fn standing(m: &Mirror, plane_root: &str, r: &Record, limit: u64) -> Result<Standing, Refused> {
    let kind = Kind::parse(&r.kind).map_err(not_yet)?;
    // Room to look past the newest without overflowing (only an admin-signed record could come this close).
    if r.seq > u64::MAX / 2 {
        return Err(not_yet(format!("{} {} version {} is past any the key log holds", r.kind, r.subject, r.seq)));
    }
    let t = |seq: u64| tag(plane_root, kind, &r.subject, seq).map_err(not_yet);
    let Some((at, h)) = m.get(&t(r.seq)?) else { return Ok(Standing::Missing) };
    if unhex(&r.hash) != Some(h) {
        return Err(evidence(format!(
            "{} {} version {} is in the key log with another hash",
            r.kind, r.subject, r.seq
        )));
    }
    let mut newest = r.seq;
    while m.get(&t(newest + 1)?).is_some() {
        newest += 1;
    }
    for past in newest + 2..=newest + 1 + GAP_WINDOW {
        if m.get(&t(past)?).is_some() {
            return Err(evidence(format!(
                "the key log holds {} {} version {past} but not version {}: one was left out",
                r.kind,
                r.subject,
                newest + 1
            )));
        }
    }
    Ok(if newest != r.seq {
        let next_at = m.get(&t(r.seq + 1)?).map_or(0, |(at, _)| at);
        Standing::Older { newest, next_at }
    } else if at >= limit {
        Standing::Missing
    } else {
        Standing::Newest
    })
}

fn catching_up(read: u64, size: u64) -> Refused {
    not_yet(format!("this node is catching up with the key log ({read} of {size} entries read): try again"))
}

/// Bring what `home` keeps (or, `staged`, the new key's log beside it) up to the checkpoint `cp` signed by `log`,
/// reading at most [`MAX_WALK`] leaves from `src` into `dir`. Each page is checked against the log's own signed
/// checkpoint at its end, and kept before the next is read; the state is locked only to keep it. `Ok(true)` once
/// it's there.
async fn walk(
    dir: &Path,
    src: &impl Source,
    home: &Home,
    staged: bool,
    cp: &Checkpoint,
    log: &NoteVerifier,
) -> Result<bool, Refused> {
    let mut f = {
        let st = lock(home);
        let k = if staged { st.staged.as_ref().map(|s| &s.kept) } else { Some(&st.kept) };
        frontier(k.ok_or_else(|| not_yet("the key log's new key was dropped meanwhile"))?)?
    };
    if f.size() == cp.size {
        if f.root() != cp.root {
            return Err(fork(format!(
                "the key log shows another tree of {} entries than the one this node read: {RESET_HINT}",
                cp.size
            )));
        }
        return Ok(true);
    }
    let stop = cp.size.min(f.size() + MAX_WALK);
    while f.size() < stop {
        let from = f.size();
        let to = stop.min(from + l::MAX_KEY_LEAVES);
        // The page's end: the checkpoint itself, or the log's own signed one at exactly that size.
        let root = if to == cp.size {
            cp.root
        } else {
            let at = src
                .checkpoint(None, Some(to))
                .await
                .map_err(|e| not_yet(format!("the key log's checkpoint at {to}: {e}")))?;
            let note = at
                .and_then(|a| a.checkpoint)
                .ok_or_else(|| not_yet(format!("the control plane has no key log checkpoint at {to}")))?;
            let (c, _) =
                Checkpoint::open(&note, log).map_err(|e| evidence(format!("the key log's checkpoint at {to}: {e}")))?;
            if c.size != to {
                return Err(evidence(format!(
                    "the control plane sent the key log's checkpoint at {} for {to}",
                    c.size
                )));
            }
            c.root
        };
        let page =
            src.leaves(from, to).await.map_err(|e| not_yet(format!("the key log's leaves {from} to {to}: {e}")))?;
        let mut next = f.clone();
        {
            let mut st = lock(home);
            if staged {
                let s = st.staged.as_mut().ok_or_else(|| not_yet("the key log's new key was dropped meanwhile"))?;
                let got = check_page(&mut next, &s.mirror, from, to, &page, &root)?;
                s.mirror.add(from, &got);
                s.leaves.extend(got);
                keep_edge(&mut s.kept, &next);
            } else {
                let got = check_page(&mut next, &st.mirror, from, to, &page, &root)?;
                append_leaves(dir, from, &got).map_err(not_yet)?;
                let mut k = st.kept.clone();
                keep_edge(&mut k, &next);
                write(dir, &k).map_err(not_yet)?;
                st.mirror.add(from, &got);
                st.kept = k;
            }
        }
        f = next;
    }
    Ok(f.size() == cp.size)
}

/// Whether `home` should ask the plane again: another root, never asked, or asked [`REUSE`] seconds ago
/// ([`ASK_AGAIN`] when what was read can't answer, `need`).
fn due(home: &Home, root: &Root, now: i64, need: bool) -> bool {
    let st = lock(home);
    let every = if need { ASK_AGAIN } else { REUSE };
    st.kept.plane_root.as_deref() != Some(root.root.as_str())
        || st.asked.is_none_or(|a| !(0..every).contains(&(now - a)))
}

/// Ask the plane for its newest checkpoint and read the leaves since, one refresh at a time per home; what it saw
/// that only a lying plane explains is kept as evidence. A notice when the log's key changed.
async fn refresh(
    dir: &Path,
    home: &Home,
    src: &impl Source,
    w: Option<&Witnesses>,
    hosted: bool,
    root: &Root,
    now: i64,
) -> Result<Option<String>, Refused> {
    let _one = home.walking.lock().await;
    {
        let mut st = lock(home);
        // Another plane root (its user re-pinned the plane): everything kept was the old root's, evidence included.
        if st.kept.plane_root.as_deref() != Some(root.root.as_str()) {
            let k = Kept { plane_root: Some(root.root.clone()), ..Kept::default() };
            append_leaves(dir, 0, &[]).map_err(not_yet)?;
            write(dir, &k).map_err(not_yet)?;
            show(&k);
            *st = Loaded::new(k, Mirror::default());
        }
        // Another refresh ran while this one waited.
        if st.asked.is_some_and(|a| (0..ASK_AGAIN).contains(&(now - a))) {
            return st.failed.clone().map_or(Ok(None), Err);
        }
    }
    let out = refresh_from(dir, home, src, w, hosted, root, now).await;
    let mut st = lock(home);
    st.asked = Some(now);
    st.failed = out.as_ref().err().cloned();
    match &out {
        Err(e) if e.evidence => {
            tracing::warn!("the key log: {}", e.why);
            keep_evidence_in(dir, &mut st, &e.why, now);
            let mut k = st.kept.clone();
            let seen = Some(Seen { at: now, why: e.why.clone() });
            if e.fork {
                k.forked = k.forked.or(seen);
            } else {
                k.unresolved = seen;
            }
            keep_state(dir, &mut st, k);
        }
        Ok(changed) => {
            if st.kept.unresolved.is_some() {
                let k = Kept { unresolved: None, ..st.kept.clone() };
                keep_state(dir, &mut st, k);
            }
            if let Some(c) = changed {
                set_notice(Some(c.clone()));
            }
        }
        _ => {}
    }
    if !st.unserved {
        set_failing(out.as_ref().err(), &st.kept, lag(w), now);
    } else {
        set_failing(None, &st.kept, lag(w), now);
    }
    out
}

/// Keep `k` as `st`'s state, on disk first.
fn keep_state(dir: &Path, st: &mut Loaded, k: Kept) {
    match write(dir, &k) {
        Ok(()) => st.kept = k,
        Err(e) => tracing::warn!("the key log: keeping what it saw: {e}"),
    }
}

async fn refresh_from(
    dir: &Path,
    home: &Home,
    src: &impl Source,
    w: Option<&Witnesses>,
    hosted: bool,
    root: &Root,
    now: i64,
) -> Result<Option<String>, Refused> {
    let served = src
        .checkpoint(w.map(|w| w.quorum as u64), None)
        .await
        .map_err(|e| not_yet(format!("the key log's checkpoint: {e}")))?;
    let Some(reply) = served else {
        // A plane older than this node, during an update: taken unchecked only where nothing was relied on yet.
        let mut st = lock(home);
        st.unserved = w.is_none() && !hosted && st.kept.key.is_none();
        if st.unserved {
            set_notice(Some(
                "the control plane doesn't serve the key log yet (update it): signed records are taken unchecked against it"
                    .into(),
            ));
            return Ok(None);
        }
        return Err(not_yet("the control plane doesn't serve the key log"));
    };
    // A plane whose key log no admin has vouched for yet (one set up before the log, until an admin runs `fleetlayer
    // plane root key-log`): like one that doesn't serve the log, taken unchecked only by a node that trusts its plane,
    // has no witnesses and never kept a key. One that kept a key goes on standing by it.
    if w.is_none() && !hosted && vouched(&reply.log_key, &reply.bindings, root, now).is_none() {
        let mut st = lock(home);
        st.unserved = st.kept.key.is_none();
        if st.unserved {
            set_notice(Some(
                "no admin has vouched for the control plane's key log key yet (an admin runs `fleetlayer plane root \
                 key-log`): signed records are taken unchecked against it"
                    .into(),
            ));
            return Ok(None);
        }
    }
    let kept = {
        let mut st = lock(home);
        st.unserved = false;
        st.kept.clone()
    };
    clear_notice_if("doesn't serve the key log");
    clear_notice_if("no admin has vouched");
    let Checked { next, cp, log, changed, anchored } = check_checkpoint(&kept, w, root, &reply, now)?;
    // The plane root's own version: a new key is kept only once its log shows it as newest.
    let head = Record {
        kind: Kind::Root.name().into(),
        subject: root.root.clone(),
        seq: root.version,
        hash: root.hash.clone(),
        held: true,
    };
    let unrooted = |s: Result<Standing, Refused>| match s {
        Err(e) => Some(e),
        Ok(Standing::Missing) => Some(not_yet(format!(
            "the fleet key's version {} isn't in the key log yet, so its key isn't taken",
            root.version
        ))),
        Ok(_) => None,
    };
    if changed.is_some() {
        // Read the new key's log beside the kept one, which stands until this one is read whole.
        {
            let mut st = lock(home);
            if st.staged.as_ref().is_none_or(|s| s.kept.key != next.key) {
                st.staged = Some(Staged { kept: next.clone(), mirror: Mirror::default(), leaves: vec![] });
            }
        }
        if !walk(dir, src, home, true, &cp, &log).await? {
            let read = lock(home).staged.as_ref().map_or(0, |s| s.kept.size);
            return Err(catching_up(read, cp.size));
        }
        let mut st = lock(home);
        let s = st.staged.take().ok_or_else(|| not_yet("the key log's new key was dropped meanwhile"))?;
        if let Some(e) = unrooted(standing(&s.mirror, &root.root, &head, cp.size)) {
            st.staged = (!e.evidence).then_some(s);
            return Err(e);
        }
        // The old log showed a newer root version than the new one does: a new key mustn't roll the root back.
        if let Ok(Standing::Older { newest, .. }) = standing(&st.mirror, &root.root, &head, st.kept.checked_size) {
            return Err(evidence(format!(
                "the key log's new key's log shows the fleet key's version {} as its newest, but its old one held \
                 version {newest}",
                root.version
            )));
        }
        let k = Kept {
            plane_root: st.kept.plane_root.clone(),
            checked_at: anchored,
            checked_size: cp.size,
            covered: vec![(cp.size, anchored)],
            evidence: st.kept.evidence.clone(),
            acknowledged: st.kept.acknowledged.clone(),
            forked: st.kept.forked.clone(),
            unresolved: st.kept.unresolved.clone(),
            ..s.kept
        };
        // No key and no leaves first, so a node cut short here never reads the new leaves under the old key; only the
        // new binding's moment, so it takes no older key meanwhile.
        let between =
            Kept { key: None, size: 0, edge: vec![], checked_at: 0, checked_size: 0, covered: vec![], ..k.clone() };
        write(dir, &between).map_err(not_yet)?;
        append_leaves(dir, 0, &s.leaves).map_err(not_yet)?;
        write(dir, &k).map_err(not_yet)?;
        st.kept = k;
        st.mirror = s.mirror;
        return Ok(changed);
    }
    let limit = if cp.size < kept.size {
        // Fewer leaves than this node read (its witnesses behind, or added since): the same tree at that size.
        if root_at(dir, cp.size).map_err(not_yet)? != cp.root {
            return Err(fork(format!(
                "the key log's checkpoint of {} entries doesn't match the first {} this node read: {RESET_HINT}",
                cp.size, cp.size
            )));
        }
        cp.size
    } else {
        if !walk(dir, src, home, false, &cp, &log).await? {
            return Err(catching_up(lock(home).kept.size, cp.size));
        }
        cp.size
    };
    let mut st = lock(home);
    let mut k = st.kept.clone();
    k.key = next.key;
    k.binding_at = next.binding_at;
    k.checked_at = anchored;
    k.checked_size = limit;
    k.cover(limit, anchored);
    write(dir, &k).map_err(not_yet)?;
    st.kept = k;
    Ok(None)
}

/// What what was read says of some records.
enum Answer {
    Taken,
    Refused(Refused),
    /// What was read can't answer: a refresh might.
    NotReady(String),
}

/// Answer `records` from what `home` read, without asking the plane.
fn evaluate(
    dir: &Path,
    home: &Home,
    root: &Root,
    records: &[Record],
    (w, hosted): (Option<&Witnesses>, bool),
    now: i64,
) -> Answer {
    let lag = lag(w);
    let mut st = lock(home);
    if st.kept.plane_root.as_deref() != Some(root.root.as_str()) {
        return Answer::NotReady("this node hasn't read the key log for this fleet key yet".into());
    }
    if let Some(f) = &st.kept.forked {
        return Answer::Refused(fork(format!("{} (seen {})", f.why, when(f.at))));
    }
    if let Some(e) = st.failed.as_ref().filter(|f| f.evidence) {
        return Answer::Refused(e.clone());
    }
    if let Some(u) = &st.kept.unresolved {
        return Answer::NotReady(format!(
            "the key log's last refresh found: {} (seen {}): a refresh must pass first",
            u.why,
            when(u.at)
        ));
    }
    if st.unserved && w.is_none() && !hosted {
        return Answer::Taken;
    }
    let failed = st.failed.as_ref().map(|f| format!(" ({})", f.why)).unwrap_or_default();
    if st.kept.key.is_none() || st.kept.checked_at == 0 {
        return Answer::NotReady(format!("this node hasn't checked the key log yet{failed}"));
    }
    if now - st.kept.checked_at > lag || st.kept.checked_at > now + SKEW {
        return Answer::NotReady(format!(
            "this node's last check of the key log is from {}, more than {lag} s ago (or ahead of its clock){failed}",
            when(st.kept.checked_at)
        ));
    }
    let (mut refusal, mut missing) = (None, None);
    for r in records {
        let s = standing(&st.mirror, &root.root, r, st.kept.checked_size);
        match s {
            Err(e) => {
                if e.evidence {
                    tracing::warn!("the key log: {}", e.why);
                    keep_evidence_in(dir, &mut st, &e.why, now);
                }
                return Answer::Refused(e);
            }
            Ok(Standing::Newest) => clear_stale(r),
            Ok(Standing::Missing) => {
                missing.get_or_insert_with(|| {
                    format!(
                        "{} {} version {} isn't in the key log's {} checkpoint yet",
                        r.kind,
                        r.subject,
                        r.seq,
                        if w.is_some() { "witnessed" } else { "latest" }
                    )
                });
            }
            Ok(Standing::Older { newest, next_at }) => {
                let why = format!(
                    "the key log holds {} {} version {newest}, but the control plane sent version {}",
                    r.kind, r.subject, r.seq
                );
                // Held: trusted for the lag from the first good check that covered the next version; one no check
                // covered yet (read, not checked) stays trusted until one does.
                let since = st.kept.covered_since(next_at);
                if !r.held {
                    refusal.get_or_insert_with(|| not_yet(why));
                } else if let Some(since) = since.filter(|t| now - t > lag) {
                    stale_notice(r.key(), None);
                    refusal.get_or_insert_with(|| {
                        not_yet(format!("{why}, for over {lag} s (since {}): not trusted any more", when(since)))
                    });
                } else {
                    let from = since.map_or_else(|| "once a check covers it".to_string(), when);
                    stale_notice(r.key(), Some(format!("the key log: {why} (trusted for {lag} s from {from})")));
                }
            }
        }
    }
    match (refusal, missing) {
        (Some(r), _) => Answer::Refused(r),
        (None, Some(m)) => Answer::NotReady(m),
        (None, None) => Answer::Taken,
    }
}

/// Check `records` against the key log, from the state kept in `dir`, reading the plane through `src` when what was
/// read can't answer or is due a refresh, and waiting for that refresh: what [`prove`] does, without its background
/// task and time limit, for tests. Answers a notice when the log's key changed.
#[cfg(test)]
pub async fn check_in(
    dir: &Path,
    src: &impl Source,
    w: Option<&Witnesses>,
    hosted: bool,
    root: &Root,
    records: &[Record],
    now: i64,
) -> Result<Option<String>, Refused> {
    let home = home(dir).map_err(not_yet)?;
    let first = evaluate(dir, &home, root, records, (w, hosted), now);
    let need = match first {
        Answer::Refused(r) => return Err(r),
        Answer::Taken => false,
        Answer::NotReady(_) => true,
    };
    if !due(&home, root, now, need) {
        return match first {
            Answer::NotReady(why) => Err(not_yet(why)),
            _ => Ok(None),
        };
    }
    let refreshed = refresh(dir, &home, src, w, hosted, root, now).await;
    match evaluate(dir, &home, root, records, (w, hosted), now) {
        Answer::Taken => Ok(refreshed.ok().flatten()),
        Answer::Refused(r) => Err(r),
        Answer::NotReady(why) => Err(refreshed.err().unwrap_or_else(|| not_yet(why))),
    }
}

/// Keep `why` as evidence in `st`, once, and at most [`MAX_EVIDENCE`] findings until they're acknowledged.
fn keep_evidence_in(dir: &Path, st: &mut Loaded, why: &str, now: i64) {
    if st.kept.evidence.iter().any(|e| e.why == why) {
        return;
    }
    if st.kept.evidence.len() >= MAX_EVIDENCE {
        tracing::warn!(
            "the key log: {MAX_EVIDENCE} findings wait to be acknowledged already, so this one isn't kept: {why}"
        );
        return;
    }
    let mut k = st.kept.clone();
    k.evidence.push(Seen { at: now, why: why.to_string() });
    match write(dir, &k) {
        Ok(()) => {
            show(&k);
            st.kept = k;
        }
        Err(e) => tracing::warn!("the key log: keeping what it saw: {e}"),
    }
}

/// [`keep_evidence_in`] `dir`'s state.
#[cfg(test)]
pub fn keep_evidence(dir: &Path, why: &str, now: i64) -> Result<Kept, String> {
    let h = home(dir)?;
    let mut st = lock(&h);
    keep_evidence_in(dir, &mut st, why, now);
    Ok(st.kept.clone())
}

/// Acknowledge the evidence kept in `dir` (`fleetlayer node key-log ack`): moved to `acknowledged`, the newest
/// [`MAX_ACKNOWLEDGED`] kept. With `reset`, also forget the leaves read, to read the log again from the start. Answers
/// how many.
pub async fn ack_in(dir: &Path, reset: bool) -> Result<usize, String> {
    let h = home(dir)?;
    // A reset waits for a refresh under way: it replaces what that refresh reads into.
    let _one = if reset { Some(h.walking.lock().await) } else { None };
    let mut st = lock(&h);
    let mut k = st.kept.clone();
    let moved = std::mem::take(&mut k.evidence);
    let n = moved.len();
    k.acknowledged.extend(moved);
    let over = k.acknowledged.len().saturating_sub(MAX_ACKNOWLEDGED);
    k.acknowledged.drain(..over);
    k.forked = None;
    k.unresolved = None;
    if reset {
        append_leaves(dir, 0, &[])?;
        k = Kept { plane_root: k.plane_root, acknowledged: k.acknowledged, ..Kept::default() };
    }
    write(dir, &k)?;
    show(&k);
    if reset {
        *st = Loaded::new(k, Mirror::default());
    } else {
        st.kept = k;
        st.failed = st.failed.take().filter(|f| !f.evidence);
    }
    Ok(n)
}

/// [`ack_in`] this node's state.
pub async fn ack(node: &Node, reset: bool) -> Result<usize, String> {
    ack_in(&crate::sync::state_dir(node), reset).await
}

/// Refresh `h` from `src` in the background, unless a refresh is running already (`false`). However it ends, a panic
/// included, the flag clears and those waiting are told.
fn spawn_refresh<S: Source + 'static>(
    h: &Arc<Home>,
    dir: PathBuf,
    src: S,
    (w, hosted): (Option<&'static Witnesses>, bool),
    root: Root,
    now: i64,
) -> bool {
    if h.refreshing.swap(true, Ordering::SeqCst) {
        return false;
    }
    struct Running(Arc<Home>);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.refreshing.store(false, Ordering::SeqCst);
            self.0.done.notify_waiters();
        }
    }
    let running = Running(h.clone());
    tokio::spawn(async move {
        let running = running;
        let _ = refresh(&dir, &running.0, &src, w, hosted, &root, now).await;
    });
    true
}

/// Check `records` (chain heads this node is about to take or holds) against the key log, on the root `root` now.
/// Answered from what was read while it can; a refresh runs in the background when it's due, and a delivery waits for
/// one (at most [`ANSWER_WITHIN`]) only when what was read can't answer. `Err` says why the node doesn't take or trust
/// them.
pub async fn prove(node: &Node, root: &Root, records: Vec<Record>) -> Result<(), String> {
    // No control plane, nothing to check against (a node on its own, tests).
    let Some(control) = node.control.as_ref() else { return Ok(()) };
    if records.is_empty() {
        return Ok(());
    }
    let w = witnesses();
    let hosted = crate::hosted::untrusted(node);
    if hosted && w.is_none() {
        return Err(
            "this node doesn't trust its control plane and has no key_log witnesses in node.yaml, so it takes \
                    no signed record from it (docs/access-control.md, \"The key transparency log\")"
                .into(),
        );
    }
    let dir = crate::sync::state_dir(node);
    let h = home(&dir)?;
    let now = jiff::Timestamp::now().as_second();
    let need = match evaluate(&dir, &h, root, &records, (w, hosted), now) {
        Answer::Refused(r) => return Err(r.why),
        Answer::Taken => false,
        Answer::NotReady(_) => true,
    };
    if due(&h, root, now, need) {
        let done = h.done.notified();
        tokio::pin!(done);
        done.as_mut().enable();
        // One refresh at a time: one already running is waited for rather than joined by another.
        if !h.refreshing.load(Ordering::SeqCst) {
            // The address node.yaml names, never one the plane moved the node to.
            let base =
                crate::seal_devices::base_of(&control.url).ok_or("its control plane's address isn't one to ask")?;
            spawn_refresh(&h, dir.clone(), Http::new(base)?, (w, hosted), root.clone(), now);
        }
        if need {
            let _ = tokio::time::timeout(ANSWER_WITHIN, done).await;
        }
    }
    let out = if need {
        match evaluate(&dir, &h, root, &records, (w, hosted), jiff::Timestamp::now().as_second()) {
            Answer::Taken => Ok(()),
            Answer::Refused(r) => Err(r.why),
            Answer::NotReady(why) => Err(if h.refreshing.load(Ordering::SeqCst) {
                format!("this node is still reading the key log: try again ({why})")
            } else {
                why
            }),
        }
    } else {
        Ok(())
    };
    if out.is_ok() && w.is_none() && !NO_WITNESSES_SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(
            "no key_log witnesses in node.yaml: the key log is checked for rollback of this node only, never for a \
             fork shown to other nodes"
        );
    }
    out
}

#[cfg(test)]
#[path = "key_log_tests.rs"]
mod tests;
