//! `fleetlayer plane root key-log check`: the owner's key log monitor (sc-11086, docs/access-control.md, "The key
//! log's monitor"). One run on a fleet-key admin's device, or on any machine that pinned the fleet key with a key-log
//! token (sc-12369), reads the whole key transparency log and reports:
//!
//! 1. continuity: the checkpoint is signed by a key a current admin vouched for, its pinned witnesses cosigned it, and
//!    its tree grows from the one this device kept last (never smaller, the same root at the old size);
//! 2. every subject's newest record (the fleet key, each tenant's signed policy, each device chain) logged with its
//!    hash, nothing after it, and no gap before it the plane doesn't explain;
//! 3. every leaf the log marks as logged late or again (backfilled, rebuilt), from its marker leaf (sc-11949): just
//!    before it, or, in a log older than markers, in its one transition block, which a device that never followed the
//!    log takes only if its witnesses held those leaves before markers existed; any mark that appears for a leaf
//!    already checked, moves or disappears, and any the audit log disagrees with;
//! 4. every leaf that matches no record the plane serves.
//!
//! It writes nothing to the control plane. Its state, per control plane, is one file in the command line's state
//! folder ([`fleetlayer_plane::key_log_monitor`]), which the node on the device reads for its health. Exit codes: 0
//! clean, 1 findings, 2 couldn't check. What a leaf means (its tag, its encoding) and what vouches for a log key come
//! from the same functions nodes use: `fleetlayer_tlog::key_leaf` and `fleetlayer_plane::key_log::vouched`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use fleetlayer_plane::key_log_monitor::Health;
use fleetlayer_protocol::link as l;
use fleetlayer_tlog::key_leaf::{Kind, Marked, Opaque, TRANSITION, marker_hash, tag, transition_hash};
use fleetlayer_tlog::{Checkpoint, Cosigner, Frontier, NoteVerifier};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// A binding dated this far past the device's clock still counts, as on nodes.
const SKEW: i64 = 300;
/// The most leaves one run reads: a log past it can't be checked here.
const MAX_LOG: u64 = 10_000_000;
/// The highest record number a head may claim: past it, walking its tags would be the plane's choice of work.
const MAX_SEQ: u64 = 1_000_000;

/// A subject's newest record, as the plane serves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub subject: String,
    pub seq: u64,
    pub hash: String,
}

/// A leaf the plane's audit log says it logged late (`backfill`) or again (`rebuild`): a second record, checked against
/// the log's own markers, never taken on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Annotation {
    pub what: String,
    pub kind: String,
    pub subject: String,
    pub seq: u64,
}

impl Annotation {
    fn key(&self) -> String {
        format!("{}:{}:{}:{}", self.what, self.kind, self.subject, self.seq)
    }
}

/// `GET /v1/key-log/subjects`, as read.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct Subjects {
    #[serde(default)]
    pub policies: Vec<Head>,
    #[serde(default)]
    pub chains: Vec<Head>,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

/// What one run found (`findings`) and what it shows without finding fault (`notes`: each explained leaf, a pin
/// taken on first use).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<String>,
    pub notes: Vec<String>,
}

/// Everything the monitor keeps for one control plane, the health the node reads included.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(flatten)]
    pub health: Health,
    #[serde(default)]
    pub log_key: Option<String>,
    #[serde(default)]
    pub binding_at: i64,
    #[serde(default)]
    pub witnesses: Vec<String>,
    #[serde(default)]
    pub quorum: usize,
    /// The last checkpoint the monitor checked: its size and root (hex).
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub root: String,
    /// Every mark this device took from the log (sc-11949), by `what:kind:subject:seq`, with the leaf it names: a
    /// late one is taken from a transition block only if it's here already (or, on a first check, witnessed before
    /// markers). A device that checked before markers kept the control plane's explanations here, and its next run
    /// holds the transition block to them before it keeps the marks in their place.
    #[serde(default)]
    pub annotations: BTreeMap<String, u64>,
}

/// Check that `leaves` give the checkpoint `cp`, and that the tree at `kept` (size, root) is the same one: a smaller
/// tree or another root there is a fork.
pub fn continuity(leaves: &[Opaque], cp: &Checkpoint, kept: Option<(u64, [u8; 32])>) -> Report {
    let mut r = Report::default();
    if leaves.len() as u64 != cp.size {
        r.findings.push(format!("the control plane served {} leaves for a checkpoint of {}", leaves.len(), cp.size));
        return r;
    }
    if let Some((n, _)) = kept
        && cp.size < n
    {
        r.findings.push(format!(
            "the key log shrank: its checkpoint has {} leaves, and this device checked one of {n} before. The control \
             plane rewrote its log",
            cp.size
        ));
        return r;
    }
    let mut f = Frontier::new();
    for (i, leaf) in leaves.iter().enumerate() {
        if let Some((n, root)) = kept
            && n == i as u64
            && f.root() != root
        {
            r.findings.push(format!(
                "the key log forked: its first {n} leaves don't give the root this device checked at that size. The \
                 control plane rewrote its log"
            ));
            return r;
        }
        match leaf.leaf_hash() {
            Ok(h) => {
                f.push(h);
            }
            Err(e) => {
                r.findings.push(format!("leaf {i} isn't a key log leaf: {e}"));
                return r;
            }
        }
    }
    if let Some((n, root)) = kept
        && n == cp.size
        && f.root() != root
    {
        r.findings.push(format!(
            "the key log forked: a checkpoint of {n} leaves with another root than the one this device checked"
        ));
        return r;
    }
    if f.root() != cp.root {
        r.findings.push("the key log's leaves don't give the root its checkpoint signs".into());
    }
    r
}

/// How a monitor that never checked this log before takes a transition block's late markers (sc-11949): they name
/// leaves the log held before markers, which only the plane can say were late.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirstLate {
    /// Its pinned witnesses cosigned a checkpoint holding every leaf the late markers name, each before
    /// [`MARKER_CUTOFF`]: whatever they name was logged by a plane older than markers.
    Witnessed,
    /// The log has no witnesses: the late markers are the plane's word.
    NoWitnesses,
    /// Neither: why not, a finding.
    Refused(String),
}

/// Before this time (Unix seconds, 11 December 2026 00:00 UTC), the only control planes were older than markers
/// (sc-11949): to a device checking a log for the first time, a transition block may name only leaves its witnesses
/// cosigned before then. It's in the past, so nothing logged since can be named late (hosted audit, #399).
pub const MARKER_CUTOFF: u64 = 1_796_947_200;

/// A record's leaf found in the log: its seq, its index and its hash.
#[derive(Debug, Clone)]
struct Found {
    seq: u64,
    index: u64,
    tag: String,
    hash: String,
}

/// What the log says went in late or again, by marker: key `what:kind:subject:seq` to the marked leaf's index, and
/// whether its marker is in place (just before it) or late (in the transition block).
#[derive(Debug, Default)]
struct Marks {
    rebuilt: HashSet<u64>,
    backfilled: HashSet<u64>,
    in_place_backfills: Vec<u64>,
    /// Where each marker in place sits.
    in_place: Vec<u64>,
    late: BTreeMap<String, (u64, u64)>,
    seen: BTreeMap<String, u64>,
}

/// Match every leaf to a record the plane serves (`root` the fleet key's head, `subjects` the rest), check each
/// subject's history ends at its head, and read from the log itself what went in late or again: each such leaf has a
/// marker leaf just before it, or, in a log older than markers, in its one transition block (sc-11949). `kept` is
/// the explanations this device took before, `checked` how many leaves it checked before, and `first` how a device
/// that never checked it takes a transition block. Returns the report and the explanations to keep.
pub fn analyse(
    root_id: &str,
    root: &Head,
    subjects: &Subjects,
    leaves: &[Opaque],
    kept: &BTreeMap<String, u64>,
    checked: u64,
    first: &FirstLate,
) -> (Report, BTreeMap<String, u64>) {
    let mut r = Report::default();
    let mut index: HashMap<&str, (u64, &str)> = HashMap::new();
    for (i, leaf) in leaves.iter().enumerate() {
        if index.insert(leaf.tag.as_str(), (i as u64, leaf.hash.as_str())).is_some() {
            r.findings.push(format!("the key log holds one record's tag twice (leaf {i}, tag {})", leaf.tag));
        }
    }
    let mut matched: HashSet<String> = HashSet::new();
    let transition =
        tag(root_id, Kind::Marker, TRANSITION, 1).ok().and_then(|t| index.get(t.as_str()).map(|(i, _)| (t, *i)));
    if let Some((t, _)) = &transition {
        matched.insert(t.clone());
    }
    let mut subjects_found: Vec<(Kind, String, Vec<Found>)> = vec![];
    subjects_found.push((
        Kind::Root,
        root.subject.clone(),
        records(root_id, Kind::Root, root, &index, &mut matched, &mut r),
    ));
    for h in &subjects.policies {
        subjects_found.push((
            Kind::Policy,
            h.subject.clone(),
            records(root_id, Kind::Policy, h, &index, &mut matched, &mut r),
        ));
    }
    for h in &subjects.chains {
        subjects_found.push((
            Kind::ChainLink,
            h.subject.clone(),
            records(root_id, Kind::ChainLink, h, &index, &mut matched, &mut r),
        ));
    }
    let t_at = transition.as_ref().map(|(_, i)| *i);
    let mut marks = Marks::default();
    for (kind, subject, found) in &subjects_found {
        for (n, f) in found.iter().enumerate() {
            for what in Marked::ALL {
                mark(root_id, what, *kind, subject, f, n == 0, t_at, &index, &mut matched, &mut marks, &mut r);
            }
        }
    }
    for (kind, subject, found) in &subjects_found {
        gaps(&format!("{} {subject}", kind.name()), *kind, found, &marks, &mut r);
    }
    order(&subjects_found, &marks, &mut r);
    if let Some(t) = t_at {
        transition_block(leaves, t, &marks, &mut r);
        let late: Vec<(&String, &(u64, u64))> = marks.late.iter().collect();
        for (k, (i, _)) in &late {
            match kept.get(*k) {
                Some(was) if was == i => {}
                Some(was) => r
                    .findings
                    .push(format!("the key log's late marker {k} names leaf {i}, where this device kept leaf {was}")),
                None if checked > 0 => r.findings.push(format!(
                    "the key log's transition block names {k} (leaf {i}) as logged late, which this device never kept: \
                     a late marker for a leaf it had already checked as taken"
                )),
                None => match first {
                    FirstLate::Witnessed => r.notes.push(format!(
                        "logged before markers, named late in the transition block: {k} (leaf {i}), witnessed before \
                         markers existed"
                    )),
                    FirstLate::NoWitnesses => r.notes.push(format!(
                        "logged before markers, named late in the transition block: {k} (leaf {i}), on the control \
                         plane's word (its log has no witnesses)"
                    )),
                    FirstLate::Refused(why) => r
                        .findings
                        .push(format!("the key log's transition block names {k} (leaf {i}) as logged late, and {why}")),
                },
            }
        }
    }
    for (k, i) in &marks.seen {
        if !marks.late.contains_key(k) {
            r.notes.push(format!("marked in the key log: {k} (leaf {i})"));
        }
    }
    for (k, i) in kept {
        match marks.seen.get(k) {
            None => r.findings.push(format!("the key log no longer marks leaf {i} ({k}), as this device kept it")),
            Some(now) if now != i => r.findings.push(format!("the key log's mark {k} moved from leaf {i} to {now}")),
            _ => {}
        }
    }
    // The audit log is a second record of the same: one that disagrees with the log is a finding either way.
    let audited: HashSet<String> = subjects.annotations.iter().map(Annotation::key).collect();
    for a in &audited {
        if !marks.seen.contains_key(a) {
            r.findings.push(format!("the control plane's audit log says {a}, and the key log has no marker for it"));
        }
    }
    for k in marks.seen.keys() {
        if !audited.contains(k) {
            r.findings.push(format!("the key log marks {k}, and the control plane's audit log doesn't say so"));
        }
    }
    for (i, leaf) in leaves.iter().enumerate() {
        if !matched.contains(&leaf.tag) {
            r.findings.push(format!(
                "leaf {i} (tag {}) matches no record the control plane serves, and no marker of one: a record it \
                 logged and doesn't show",
                leaf.tag
            ));
        }
    }
    (r, marks.seen)
}

/// Look for `what`'s marker of the record leaf `f` (of `kind` `subject`, `first` its subject's first leaf in the log)
/// and check it: it names `f`'s very bytes, and sits just before it, or in the transition block at `t` naming a leaf
/// before it. A backfill marks only a fleet key's or tenant's first leaf.
#[allow(clippy::too_many_arguments, reason = "one marker's whole context, checked in one place")]
fn mark(
    root_id: &str,
    what: Marked,
    kind: Kind,
    subject: &str,
    f: &Found,
    first: bool,
    t: Option<u64>,
    index: &HashMap<&str, (u64, &str)>,
    matched: &mut HashSet<String>,
    marks: &mut Marks,
    r: &mut Report,
) {
    let marked = format!("{}:{}:{subject}", what.name(), kind.name());
    let Ok(mt) = tag(root_id, Kind::Marker, &marked, f.seq) else { return };
    let Some((j, hash)) = index.get(mt.as_str()) else { return };
    matched.insert(mt.clone());
    let key = format!("{marked}:{}", f.seq);
    if *hash != marker_hash(what, &Opaque { tag: f.tag.clone(), hash: f.hash.clone() }) {
        r.findings.push(format!("the key log's marker {key} (leaf {j}) doesn't name the bytes of leaf {}", f.index));
        return;
    }
    let late = match t {
        _ if j + 1 == f.index => false,
        Some(t) if *j > t && f.index < t => true,
        _ => {
            r.findings.push(format!(
                "the key log's marker {key} (leaf {j}) is neither just before leaf {} nor in the transition block \
                 naming a leaf before it",
                f.index
            ));
            return;
        }
    };
    if what == Marked::Backfill && (!matches!(kind, Kind::Root | Kind::Policy) || !first) {
        r.findings.push(format!(
            "the key log marks {key} (leaf {}) as backfilled, but only a fleet key's or tenant's first leaf ever is",
            f.index
        ));
        return;
    }
    match what {
        Marked::Rebuild => marks.rebuilt.insert(f.index),
        Marked::Backfill => {
            if !late {
                marks.in_place_backfills.push(f.index);
            }
            marks.backfilled.insert(f.index)
        }
    };
    if late {
        marks.late.insert(key.clone(), (f.index, *j));
    } else {
        marks.in_place.push(*j);
    }
    marks.seen.insert(key, f.index);
}

/// The transition block at `t`: exactly the late markers, each straight after it in order, with nothing between, and
/// the transition's hash over them; never a marker in place before it, and never empty.
fn transition_block(leaves: &[Opaque], t: u64, marks: &Marks, r: &mut Report) {
    let mut at: Vec<u64> = marks.late.values().map(|(_, j)| *j).collect();
    at.sort_unstable();
    if at.is_empty() {
        r.findings.push(format!(
            "the key log's transition (leaf {t}) names no late leaf: a transition is written only to name some"
        ));
        return;
    }
    if at.iter().enumerate().any(|(n, j)| *j != t + 1 + n as u64) {
        r.findings
            .push(format!("the key log's transition block (from leaf {t}) has other leaves between its late markers"));
        return;
    }
    let block: Vec<Opaque> = at.iter().map(|j| leaves[*j as usize].clone()).collect();
    if leaves[t as usize].hash != transition_hash(&block) {
        r.findings.push(format!(
            "the key log's transition (leaf {t}) doesn't commit to the {} late markers after it",
            block.len()
        ));
    }
    if let Some(i) = marks.in_place.iter().filter(|j| **j < t).min() {
        r.findings.push(format!(
            "the key log has a marker in place (leaf {i}) before its transition (leaf {t}): a log with markers never \
             needs one"
        ));
    }
}

/// What went in late comes first: rebuilt leaves before every other record's leaf, and backfills marked in place
/// before every leaf logged as taken.
fn order(found: &[(Kind, String, Vec<Found>)], marks: &Marks, r: &mut Report) {
    let all = || found.iter().flat_map(|(_, _, f)| f.iter().map(|f| f.index));
    let taken = all().filter(|i| !marks.rebuilt.contains(i) && !marks.backfilled.contains(i)).min();
    let not_rebuilt = all().filter(|i| !marks.rebuilt.contains(i)).min();
    if let (Some(last), Some(other)) = (marks.rebuilt.iter().max(), not_rebuilt)
        && last > &other
    {
        r.findings.push(format!(
            "the key log's leaf {last} is marked as logged again from its first version, after leaf {other}: those \
             come before everything else"
        ));
    }
    if let (Some(last), Some(other)) = (marks.in_place_backfills.iter().max(), taken)
        && last > &other
    {
        r.findings.push(format!(
            "the key log backfills leaf {last} after leaf {other}, logged as taken: backfill happens before the log \
             takes records, never after"
        ));
    }
}

/// The leaves of `h`'s records, 1 to one past its head, through `index` (every leaf read, by tag): the head logged with
/// its hash and nothing after it. Every leaf it finds goes in `matched`; returns them in order.
fn records(
    root_id: &str,
    kind: Kind,
    h: &Head,
    index: &HashMap<&str, (u64, &str)>,
    matched: &mut HashSet<String>,
    r: &mut Report,
) -> Vec<Found> {
    let name = format!("{} {}", kind.name(), h.subject);
    let mut out = vec![];
    if h.seq == 0 || h.seq > MAX_SEQ {
        r.findings.push(format!("the control plane serves {name} at record {}, which no log can hold", h.seq));
        return out;
    }
    for seq in 1..=h.seq + 1 {
        let Ok(t) = tag(root_id, kind, &h.subject, seq) else {
            r.findings.push(format!("the control plane serves {name}, which no tag can name"));
            return out;
        };
        match index.get(t.as_str()) {
            Some((i, hash)) => {
                matched.insert(t.clone());
                if seq == h.seq + 1 {
                    r.findings.push(format!(
                        "the key log holds {name} record {seq} (leaf {i}), newer than the record {} the control \
                         plane serves: it hides its newest",
                        h.seq
                    ));
                } else if seq == h.seq && *hash != h.hash {
                    r.findings.push(format!(
                        "the key log holds {name} record {seq} with another hash than the one the control plane \
                         serves"
                    ));
                }
                out.push(Found { seq, index: *i, tag: t, hash: (*hash).to_string() });
            }
            None if seq == h.seq => r
                .findings
                .push(format!("the key log has no leaf for {name} record {seq}, the newest the control plane serves")),
            None => {}
        }
    }
    out
}

/// Every gap in a subject's records `found` is a finding, but two: the records before a fleet key's or tenant's first
/// leaf, when that leaf is marked backfilled; and a gap the log's first version left, between two leaves both marked
/// as logged again from it.
fn gaps(name: &str, kind: Kind, found: &[Found], marks: &Marks, r: &mut Report) {
    let mut prev: Option<&Found> = None;
    for f in found {
        let from = prev.map_or(1, |p| p.seq + 1);
        if f.seq > from {
            let range =
                if from == f.seq - 1 { format!("record {from}") } else { format!("records {from} to {}", f.seq - 1) };
            let backfilled =
                prev.is_none() && matches!(kind, Kind::Root | Kind::Policy) && marks.backfilled.contains(&f.index);
            let rebuilt = prev.is_some_and(|p| marks.rebuilt.contains(&p.index)) && marks.rebuilt.contains(&f.index);
            if backfilled {
                r.notes.push(format!("{name}: {range} not logged, explained by its backfill of record {}", f.seq));
            } else if rebuilt {
                r.notes.push(format!(
                    "{name}: {range} not logged by the log's first version, kept as it was when logged again"
                ));
            } else {
                r.findings.push(format!("the key log has no leaf for {name} {range}, a gap before record {}", f.seq));
            }
        }
        prev = Some(f);
    }
}

/// Pin the witnesses on the first run (or with `--rewitness`): the ones named, or none only when `--no-witnesses` says
/// so. Later runs take the pinned ones, and refuse others. What to say about it, or why it can't go on.
pub fn pin_witnesses(st: &mut State, ask: &Ask, base: &str) -> Result<Vec<String>, String> {
    let quorum = ask.quorum.unwrap_or(ask.witnesses.len());
    let mut notes = vec![];
    if st.log_key.is_none() || ask.rewitness {
        if ask.no_witnesses && !ask.witnesses.is_empty() {
            return Err("--no-witnesses and --witness say opposite things: give one".into());
        }
        if ask.witnesses.is_empty() && !ask.no_witnesses {
            return Err(format!(
                "this device hasn't pinned the key log's witnesses for {base} yet. Name them: `fleetlayer plane root \
                 key-log check --url {base} --witness <name>+<id>+<key>` (repeat --witness \
                 for each, --quorum for how many must cosign), or, for a control plane whose log has no witnesses, \
                 the same with --no-witnesses in place of --witness"
            ));
        }
        if !ask.witnesses.is_empty() && (quorum == 0 || quorum > ask.witnesses.len()) {
            return Err(format!(
                "a quorum of {quorum} of {} witnesses can't be met: 1 to {}",
                ask.witnesses.len(),
                ask.witnesses.len()
            ));
        }
        st.witnesses = ask.witnesses.clone();
        st.quorum = if ask.no_witnesses { 0 } else { quorum };
        st.health.no_witnesses = ask.no_witnesses;
        notes.push(if ask.no_witnesses {
            "pinned no witnesses, as --no-witnesses asks: later runs check without any, until --rewitness".to_string()
        } else {
            format!(
                "pinned {} witness{} (quorum {quorum}) on first use: later runs need the same ones, or --rewitness",
                ask.witnesses.len(),
                if ask.witnesses.len() == 1 { "" } else { "es" }
            )
        });
    } else if (!ask.witnesses.is_empty() && (ask.witnesses != st.witnesses || quorum != st.quorum))
        || (ask.no_witnesses && !st.health.no_witnesses)
    {
        return Err("these aren't the witnesses this device pinned for the control plane: pass the same --witness \
                    keys, or --rewitness to pin new ones"
            .into());
    }
    if st.health.no_witnesses {
        notes.push("checked without witnesses (pinned with --no-witnesses): the log is the one the control plane chose to show this device".into());
    }
    Ok(notes)
}

/// What the person asked for.
pub struct Ask {
    pub url: String,
    /// A key-log (or admin) token's file; without it, the subjects are read with proofs from this device's key.
    pub token_file: Option<PathBuf>,
    pub witnesses: Vec<String>,
    pub quorum: Option<usize>,
    pub rewitness: bool,
    pub no_witnesses: bool,
    pub accept: bool,
    pub checkpoint: Option<PathBuf>,
    pub every: i64,
}

/// How a run reads the subjects, which only the fleet key's admins and key-log tokens may list: with a token (a key-log
/// token, sc-12369, or the admin token), or with a proof signed by this device's admin key for each request
/// (sc-12342).
pub enum Reader {
    Token(zeroize::Zeroizing<String>),
    Device(Box<dyn FnMut() -> anyhow::Result<String> + Send>),
}

impl Reader {
    /// The header that authorises one request.
    fn header(&mut self) -> anyhow::Result<(&'static str, String)> {
        match self {
            Reader::Token(t) => Ok(("authorization", format!("Bearer {}", t.trim()))),
            Reader::Device(proof) => Ok((fleetlayer_plane::policy_read::HTTP_HEADER, proof()?)),
        }
    }
}

/// How a run ended.
pub enum Outcome {
    Clean(Report),
    Found(Report),
    Unchecked(String),
}

impl Outcome {
    pub fn code(&self) -> i32 {
        match self {
            Outcome::Clean(_) => 0,
            Outcome::Found(_) => 1,
            Outcome::Unchecked(_) => 2,
        }
    }
}

fn read_state(path: &Path) -> anyhow::Result<Option<State>> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b).with_context(|| path.display().to_string())?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn write_state(path: &Path, s: &State) -> anyhow::Result<()> {
    let dir = path.parent().ok_or_else(|| anyhow!("{} has no folder", path.display()))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.{}", std::process::id(), crate::plane_root::now()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

async fn fetch<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    auth: Option<(&str, &str)>,
) -> anyhow::Result<T> {
    let mut req = client.get(url);
    if let Some((name, value)) = auth {
        req = req.header(name, value);
    }
    let r = req.send().await.with_context(|| url.to_string())?;
    let status = r.status();
    let text = r.text().await.with_context(|| url.to_string())?;
    if !status.is_success() {
        anyhow::bail!("{url}: {} {}", status.as_u16(), crate::plane_policy::shown(&text));
    }
    serde_json::from_str(&text).with_context(|| url.to_string())
}

/// One run against the control plane at `ask.url`, its state in `state_dir`, the fleet key pinned in `config_dir`.
pub async fn check(config_dir: &Path, state_dir: &Path, ask: &Ask, now: i64) -> anyhow::Result<Outcome> {
    let client = crate::plane_root::client()?;
    let base = crate::plane_root::base_url(&ask.url)?;
    let pins = crate::plane_root::read_pins(config_dir)?;
    let (id, versions, s, _) = crate::plane_root::fetch_for(&client, &base, &pins, None, false, None).await?;
    let pin = pins.get(&id);
    crate::plane_root::check_pin(pin, &versions, &s)?;
    // With a token (a key-log token on an unattended machine, sc-12369), any machine that pinned the fleet key may
    // check; without one, this device's admin key signs each read, so it must be one of the fleet key's admins.
    let mut reader = match &ask.token_file {
        Some(f) => {
            Reader::Token(zeroize::Zeroizing::new(std::fs::read_to_string(f).with_context(|| f.display().to_string())?))
        }
        None => {
            let me = pin.and_then(|p| p.device.as_deref());
            if !s.admins.iter().any(|a| Some(a.kid.as_str()) == me) {
                anyhow::bail!(
                    "this device isn't an admin of control plane {id}'s fleet key, so it can't sign the key log's \
                     reads: run this on an admin's device, or give it a key-log token (--token-file; `fleetlayer \
                     admin token add <name> --scope key-log` on the control plane)"
                );
            }
            Reader::Device(Box::new(crate::plane_root::key_log_reader(config_dir, &id, &s.root, &s.plane)))
        }
    };
    let path = fleetlayer_plane::key_log_monitor::path(state_dir, &id);
    let mut st = read_state(&path)?.unwrap_or_default();
    st.health.plane = id.clone();
    st.health.url = base.clone();
    st.health.every = ask.every;
    let outcome = run_once(&client, &base, &mut reader, &s, ask, (&mut st, &path), now).await;
    // The plane served a log: kept beside its pin too, so deleting this state can't reopen `--unlogged-root`.
    if st.log_key.is_some() && !pin.is_some_and(|p| p.served_key_log) {
        let mut pins = crate::plane_root::read_pins(config_dir)?;
        if let Some(p) = pins.get_mut(&id) {
            p.served_key_log = true;
            crate::plane_root::write_pins(config_dir, &pins)?;
        }
    }
    match &outcome {
        Ok(Outcome::Clean(_)) => {
            st.health.checked_at = now;
            st.health.clean_at = now;
            st.health.findings.clear();
            st.health.unchecked = None;
        }
        Ok(Outcome::Found(r)) => {
            st.health.checked_at = now;
            st.health.findings = r.findings.clone();
            st.health.unchecked = None;
        }
        Ok(Outcome::Unchecked(why)) => st.health.unchecked = Some(why.clone()),
        Err(e) => st.health.unchecked = Some(format!("{e:#}")),
    }
    write_state(&path, &st)?;
    outcome.or_else(|e| Ok(Outcome::Unchecked(format!("{e:#}"))))
}

/// The run itself; `st` is updated with what to keep (only a clean run moves the checkpoint and the explanations on).
async fn run_once(
    client: &reqwest::Client,
    base: &str,
    reader: &mut Reader,
    s: &fleetlayer_plane::root::State,
    ask: &Ask,
    (st, path): (&mut State, &Path),
    now: i64,
) -> anyhow::Result<Outcome> {
    let mut notes = vec![];
    match pin_witnesses(st, ask, base) {
        Ok(mut n) => notes.append(&mut n),
        Err(why) => return Ok(Outcome::Unchecked(why)),
    }
    let cosigners = cosigners(st)?;
    let q = if st.quorum > 0 { format!("?cosigned={}", st.quorum) } else { String::new() };
    let reply: l::KeyCheckpoint = fetch(client, &format!("{base}/v1/key-log/checkpoint{q}"), None).await?;
    let Some(at) = fleetlayer_plane::key_log::vouched(&reply.log_key, &reply.bindings, s, now, SKEW) else {
        return Ok(Outcome::Unchecked(format!(
            "no current admin vouches for the key log key {}: one runs `fleetlayer plane root key-log --url {base}`",
            reply.log_key
        )));
    };
    let mut kept_tree = None;
    match &st.log_key {
        Some(k) if *k != reply.log_key => {
            if at <= st.binding_at {
                let r = Report {
                    findings: vec![format!(
                        "the control plane serves another key log key ({}) than the one this device checked ({k}), \
                         with no newer admin binding",
                        reply.log_key
                    )],
                    notes,
                };
                return Ok(Outcome::Found(r));
            }
            notes.push(format!("the key log's key changed from {k} to {}, vouched for by an admin: checking the new log from its start", reply.log_key));
            st.size = 0;
            st.root.clear();
            st.annotations.clear();
        }
        Some(_) => kept_tree = kept(st)?,
        _ => {}
    }
    let log = NoteVerifier::parse(&reply.log_key).map_err(|e| anyhow!("the key log's key: {e}"))?;
    if kept_tree.is_none()
        && let Some(f) = &ask.checkpoint
    {
        let text = std::fs::read_to_string(f).with_context(|| f.display().to_string())?;
        let (seed, _) = Checkpoint::open(&text, &log).map_err(|e| anyhow!("{}: {e}", f.display()))?;
        notes.push(format!("started from the checkpoint in {} ({} leaves)", f.display(), seed.size));
        kept_tree = Some((seed.size, seed.root));
    } else if kept_tree.is_none() {
        notes.push("first check of this log: its checkpoint is pinned on first use (--checkpoint starts from one saved elsewhere)".into());
    }
    let Some(note) = &reply.checkpoint else {
        return Ok(Outcome::Unchecked("the key log has no checkpoint its witnesses cosigned yet".into()));
    };
    let (cp, note) = Checkpoint::open(note, &log).map_err(|e| anyhow!("the key log's checkpoint: {e}"))?;
    let cosigned = cosigners.iter().filter(|c| c.cosigned(&note).is_some()).count();
    if cosigned < st.quorum {
        return Ok(Outcome::Unchecked(format!(
            "the key log's checkpoint carries {cosigned} of the {} witness cosignatures needed",
            st.quorum
        )));
    }
    if cp.size > MAX_LOG {
        return Ok(Outcome::Unchecked(format!(
            "the key log has {} leaves, more than the {MAX_LOG} one run reads",
            cp.size
        )));
    }
    let leaves = match read_leaves(client, base, cp.size).await? {
        Ok(leaves) => leaves,
        Err(f) => return Ok(Outcome::Found(Report { findings: vec![f], notes })),
    };
    let mut report = continuity(&leaves, &cp, kept_tree);
    let continuous = report.findings.is_empty();
    // Read last, and only here: a run that can't read them never pins the log `sign-policy` checks against.
    let (name, value) = reader.header().context("reading the key log's subjects as this device's admin key")?;
    let subjects: Subjects = fetch(client, &format!("{base}/v1/key-log/subjects"), Some((name, &value))).await?;
    let root = Head { subject: s.root.clone(), seq: s.version, hash: s.hash.clone() };
    // A device that never followed this log takes a transition block only if its witnesses held what it names
    // before markers existed (sc-11949).
    let first = if st.size == 0 {
        first_late(client, base, &s.root, &leaves, &log, &cosigners, st.quorum).await?
    } else {
        FirstLate::Refused("this device followed the log before it".into())
    };
    let (r, seen) = analyse(&s.root, &root, &subjects, &leaves, &st.annotations, st.size, &first);
    if continuous {
        report.findings.extend(r.findings);
        report.notes.extend(r.notes);
    }
    notes.append(&mut report.notes);
    report.notes = notes;
    st.log_key = Some(reply.log_key.clone());
    st.binding_at = st.binding_at.max(at);
    // A finding stays until the log is clean or the person, having looked into it, accepts this log as checked:
    // never a log that doesn't extend the one this device checked, which would move it onto another history.
    if !report.findings.is_empty() {
        if ask.accept && !continuous {
            report.notes.push(refuse_accept(path));
        }
        if !takes(ask.accept, continuous, || accepted(&report.findings))? {
            return Ok(Outcome::Found(report));
        }
    }
    for f in std::mem::take(&mut report.findings) {
        report.notes.push(format!("accepted after review: {f}"));
    }
    st.annotations = seen;
    st.size = cp.size;
    st.root = hex::encode(cp.root);
    Ok(Outcome::Clean(report))
}

/// How a device that never checked this log takes its transition block, if it has one: by a checkpoint holding every
/// leaf the block names that a quorum of its pinned witnesses cosigned before [`MARKER_CUTOFF`], or on the plane's word
/// when the log has no witnesses.
async fn first_late(
    client: &reqwest::Client,
    base: &str,
    root_id: &str,
    leaves: &[Opaque],
    log: &NoteVerifier,
    cosigners: &[Cosigner],
    quorum: usize,
) -> anyhow::Result<FirstLate> {
    let t = tag(root_id, Kind::Marker, TRANSITION, 1).map_err(|e| anyhow!(e))?;
    let Some(at) = leaves.iter().position(|l| l.tag == t) else {
        return Ok(FirstLate::Refused("the log has no transition".into()));
    };
    if quorum == 0 {
        return Ok(FirstLate::NoWitnesses);
    }
    let Some(need) = late_reach(leaves, at) else {
        return Ok(FirstLate::Refused("its block names no leaf before it".into()));
    };
    let url = format!("{base}/v1/key-log/checkpoint?cosigned={quorum}&cosigned_from={need}");
    let reply: l::KeyCheckpoint = fetch(client, &url, None).await?;
    let Some(note) = reply.checkpoint else {
        return Ok(FirstLate::Refused(format!(
            "its witnesses cosigned no checkpoint holding the {need} leaves its block reaches back over"
        )));
    };
    Ok(witnessed_before(&note, need, leaves, log, cosigners, quorum))
}

/// How many leaves a checkpoint must hold to hold every leaf the late markers after the transition at `t` name: one
/// past the furthest, or None when the block names none. Matched by hash, which binds the marked leaf's tag and hash;
/// anything else wrong with the block is `analyse`'s to find.
pub fn late_reach(leaves: &[Opaque], t: usize) -> Option<u64> {
    let mut named: HashMap<String, usize> = HashMap::new();
    for (i, l) in leaves.iter().enumerate().take(t) {
        for what in Marked::ALL {
            named.insert(marker_hash(what, l), i);
        }
    }
    leaves.iter().skip(t + 1).map_while(|m| named.get(&m.hash)).max().map(|i| *i as u64 + 1)
}

/// Whether `note` is a checkpoint of at least `need` of `leaves`, signed by `log`, giving their root, with `quorum` of
/// `cosigners` cosigning it before [`MARKER_CUTOFF`].
pub fn witnessed_before(
    note: &str,
    need: u64,
    leaves: &[Opaque],
    log: &NoteVerifier,
    cosigners: &[Cosigner],
    quorum: usize,
) -> FirstLate {
    let Ok((cp, note)) = Checkpoint::open(note, log) else {
        return FirstLate::Refused("the checkpoint its witnesses held it in isn't signed by the log's key".into());
    };
    if cp.size < need || cp.size > leaves.len() as u64 {
        return FirstLate::Refused(format!(
            "the checkpoint its witnesses held it in has {} leaves, not {need} to {}",
            cp.size,
            leaves.len()
        ));
    }
    let mut f = Frontier::new();
    for leaf in &leaves[..cp.size as usize] {
        match leaf.leaf_hash() {
            Ok(h) => {
                f.push(h);
            }
            Err(e) => return FirstLate::Refused(format!("a leaf before it isn't a key log leaf: {e}")),
        }
    }
    if f.root() != cp.root {
        return FirstLate::Refused("the checkpoint its witnesses held it in is of another history".into());
    }
    let before = cosigners.iter().filter(|c| c.cosigned(&note).is_some_and(|at| at < MARKER_CUTOFF)).count();
    if before < quorum {
        return FirstLate::Refused(format!(
            "only {before} of the {quorum} witnesses needed held the leaves it names before markers existed: it can't \
             be told from history the control plane hid and named late since"
        ));
    }
    FirstLate::Witnessed
}

/// Whether a run with findings is taken as checked: only with `--accept`, only for a log that extends the one this
/// device checked (never asking the person otherwise), and only when they say yes.
pub fn takes(accept: bool, continuous: bool, yes: impl FnOnce() -> anyhow::Result<bool>) -> anyhow::Result<bool> {
    Ok(accept && continuous && yes()?)
}

/// Why `--accept` doesn't take a log that doesn't extend the kept one, and what to do instead.
pub fn refuse_accept(state: &Path) -> String {
    format!(
        "--accept takes only a log that extends the one this device checked; this one doesn't, so taking it would move \
         this device onto another history. If you're sure it's right (the control plane was replaced and you checked \
         its new log another way), start over: remove {} and run the check again, which pins the log on first use",
        state.display()
    )
}

/// Ask at the terminal whether to take a log with `findings` as checked. Only a person answers: never a pipe.
fn accepted(findings: &[String]) -> anyhow::Result<bool> {
    eprintln!("This run found:");
    for f in findings {
        eprintln!("  {f}");
    }
    let a = crate::plane_root::ask(
        "Take this key log as checked, these included, so later runs check from here? Type yes after you've looked \
         into each: ",
        false,
    )?;
    Ok(a.trim() == "yes")
}

/// The witnesses `st` pinned, read.
fn cosigners(st: &State) -> anyhow::Result<Vec<Cosigner>> {
    let c: Vec<Cosigner> = st
        .witnesses
        .iter()
        .map(|w| Cosigner::parse(w).map_err(|e| anyhow!("witness {w}: {e}")))
        .collect::<Result<_, _>>()?;
    if st.quorum > c.len() {
        anyhow::bail!("a quorum of {} needs as many witnesses", st.quorum);
    }
    Ok(c)
}

/// The tree `st` kept: its size and root, once a run checked one.
fn kept(st: &State) -> anyhow::Result<Option<(u64, [u8; 32])>> {
    if st.size == 0 {
        return Ok(None);
    }
    let root: [u8; 32] =
        hex::decode(&st.root).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| anyhow!("the kept root isn't hex"))?;
    Ok(Some((st.size, root)))
}

/// Every leaf of a log of `size`, read a page at a time; a page short of what was asked for is a finding.
async fn read_leaves(client: &reqwest::Client, base: &str, size: u64) -> anyhow::Result<Result<Vec<Opaque>, String>> {
    let mut leaves = Vec::with_capacity(size as usize);
    while (leaves.len() as u64) < size {
        let from = leaves.len() as u64;
        let to = (from + l::MAX_KEY_LEAVES).min(size);
        let page: l::KeyLeaves = fetch(client, &format!("{base}/v1/key-log/leaves?from={from}&to={to}"), None).await?;
        if page.leaves.len() as u64 != to - from {
            return Ok(Err(format!("the control plane sent {} leaves for {from} to {to}", page.leaves.len())));
        }
        leaves.extend(page.leaves.into_iter().map(|w| Opaque { tag: w.tag, hash: w.hash }));
    }
    Ok(Ok(leaves))
}

/// Where the fleet key version `head` stands in the log `leaves` (sc-11099): logged with its hash, no newer version
/// logged, and no gap before it unless its first leaf is marked backfilled, by a marker in place just before it in
/// the log or by a late one this device's monitor took (`kept`, its explanations). A transition block's markers count
/// only once the monitor has checked them, never on the control plane's word now.
pub fn root_standing(head: &Head, leaves: &[Opaque], kept: &BTreeMap<String, u64>) -> Report {
    let mut r = Report::default();
    let index: HashMap<&str, (u64, &str)> =
        leaves.iter().enumerate().map(|(i, l)| (l.tag.as_str(), (i as u64, l.hash.as_str()))).collect();
    let found = records(&head.subject, Kind::Root, head, &index, &mut HashSet::new(), &mut r);
    let mut marks = Marks::default();
    if let Some(f) = found.first() {
        let key = format!("backfill:root:{}:{}", head.subject, f.seq);
        let in_place = tag(&head.subject, Kind::Marker, &format!("backfill:root:{}", head.subject), f.seq)
            .ok()
            .and_then(|t| index.get(t.as_str()).copied())
            .is_some_and(|(j, hash)| {
                j + 1 == f.index
                    && hash == marker_hash(Marked::Backfill, &Opaque { tag: f.tag.clone(), hash: f.hash.clone() })
            });
        if in_place || kept.get(&key) == Some(&f.index) {
            marks.backfilled.insert(f.index);
        }
    }
    gaps(&format!("root {}", head.subject), Kind::Root, &found, &marks, &mut r);
    r
}

/// The refusal for a device whose monitor hasn't checked `base`'s key log yet: the command that does, filled in.
fn monitor_first(base: &str, why: &str) -> anyhow::Error {
    anyhow!(
        "{why}, so this device can't check that the fleet key version it was shown is the newest. Run the key log \
         monitor first: `fleetlayer plane root key-log check --url {base} --witness \
         <name>+<id>+<key>` (repeat --witness for each, --quorum for how many must cosign; --no-witnesses in place of \
         --witness only for a control plane whose log has none), then sign again"
    )
}

/// Before `sign-policy` replays anything (sc-11099): check that the fleet key version `s` the control plane at `base`
/// served is the key log's newest for it, against a checkpoint cosigned by the witnesses this device's monitor pinned
/// and grown from the tree it kept. The notes to show; an error refuses.
///
/// `unlogged_root` signs once without the check, only on a control plane that serves no key log and that this device
/// never saw serve one (`served_before`, kept beside its pin, nor any monitor state): one that stopped serving its log
/// is refused whatever the flag says. Also says whether the plane served a log, for the pin to keep.
pub async fn check_root(
    client: &reqwest::Client,
    base: &str,
    state_dir: &Path,
    s: &fleetlayer_plane::root::State,
    (unlogged_root, served_before): (bool, bool),
    now: i64,
) -> anyhow::Result<(Vec<String>, bool)> {
    let path = fleetlayer_plane::key_log_monitor::path(state_dir, &s.plane);
    let st = read_state(&path)?;
    let q = st.as_ref().filter(|st| st.quorum > 0).map(|st| format!("?cosigned={}", st.quorum)).unwrap_or_default();
    let url = format!("{base}/v1/key-log/checkpoint{q}");
    let r = client.get(&url).send().await.with_context(|| url.clone())?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        if st.is_some() || served_before {
            anyhow::bail!(
                "control plane {} no longer serves its key log, which this device has seen it serve before: a \
                 control plane that stops serving its log may be hiding a newer fleet key version. Not signing",
                s.plane
            );
        }
        if !unlogged_root {
            anyhow::bail!(
                "control plane {} serves no key log, so this device can't check that fleet key version {} is the \
                 newest. If it's a control plane from before the key log, --unlogged-root signs this once without \
                 that check",
                s.plane,
                s.version
            );
        }
        return Ok((
            vec![format!(
                "NOT CHECKED: control plane {} serves no key log, so fleet key version {} wasn't checked against any \
                 log (--unlogged-root, this run only)",
                s.plane, s.version
            )],
            false,
        ));
    }
    if unlogged_root {
        anyhow::bail!("--unlogged-root is only for a control plane that serves no key log, and {} serves one", s.plane);
    }
    let status = r.status();
    let text = r.text().await.with_context(|| url.clone())?;
    if !status.is_success() {
        anyhow::bail!("{url}: {} {}", status.as_u16(), crate::plane_policy::shown(&text));
    }
    let reply: l::KeyCheckpoint = serde_json::from_str(&text).with_context(|| url.clone())?;
    let Some(st) = st.filter(|st| st.log_key.is_some()) else {
        return Err(monitor_first(base, "this device's key log monitor hasn't checked this control plane's log yet"));
    };
    if st.log_key.as_deref() != Some(reply.log_key.as_str()) {
        return Err(monitor_first(base, "the control plane's key log key isn't the one this device's monitor checked"));
    }
    if fleetlayer_plane::key_log::vouched(&reply.log_key, &reply.bindings, s, now, SKEW).is_none() {
        anyhow::bail!(
            "no current admin vouches for the key log key {}: one runs `fleetlayer plane root key-log --url {base}`",
            reply.log_key
        );
    }
    let log = NoteVerifier::parse(&reply.log_key).map_err(|e| anyhow!("the key log's key: {e}"))?;
    let note = reply
        .checkpoint
        .as_deref()
        .ok_or_else(|| anyhow!("the key log has no checkpoint its witnesses cosigned yet"))?;
    let (cp, note) = Checkpoint::open(note, &log).map_err(|e| anyhow!("the key log's checkpoint: {e}"))?;
    let cosigned = cosigners(&st)?.iter().filter(|c| c.cosigned(&note).is_some()).count();
    if cosigned < st.quorum {
        anyhow::bail!("the key log's checkpoint carries {cosigned} of the {} witness cosignatures needed", st.quorum);
    }
    if cp.size > MAX_LOG {
        anyhow::bail!("the key log has {} leaves, more than the {MAX_LOG} this device reads", cp.size);
    }
    let leaves = read_leaves(client, base, cp.size).await?.map_err(|f| anyhow!("{f}: not signing"))?;
    let mut r = continuity(&leaves, &cp, kept(&st)?);
    if r.findings.is_empty() {
        let head = Head { subject: s.root.clone(), seq: s.version, hash: s.hash.clone() };
        r = root_standing(&head, &leaves, &st.annotations);
    }
    if !r.findings.is_empty() {
        anyhow::bail!(
            "the key log doesn't show fleet key version {} as the newest, so the control plane may be hiding a newer \
             one (in which an admin may have been removed). Not signing. {}. Run `fleetlayer plane root key-log check \
             --url {base}` for the whole log",
            s.version,
            r.findings.join("; ")
        );
    }
    let mut notes = vec![format!("Checked against the key log: fleet key version {} is its newest.", s.version)];
    if st.health.no_witnesses {
        notes.push(
            "The key log was checked without witnesses (pinned with --no-witnesses): it's the log the control plane \
             chose to show this device."
                .into(),
        );
    }
    Ok((notes, true))
}

/// Print `o`, as text or JSON, and give its exit code.
pub fn show(o: &Outcome, json_out: bool) -> i32 {
    if json_out {
        let v = match o {
            Outcome::Clean(r) => json!({"result": "clean", "findings": [], "notes": r.notes}),
            Outcome::Found(r) => json!({"result": "found", "findings": r.findings, "notes": r.notes}),
            Outcome::Unchecked(why) => json!({"result": "unchecked", "why": why}),
        };
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return o.code();
    }
    match o {
        Outcome::Clean(r) | Outcome::Found(r) => {
            for n in &r.notes {
                println!("  {n}");
            }
            for f in &r.findings {
                println!("FOUND: {f}");
            }
            if r.findings.is_empty() {
                println!("The key log checks out.");
            }
        }
        Outcome::Unchecked(why) => eprintln!("fleetlayer: couldn't check the key log: {why}"),
    }
    o.code()
}

#[cfg(test)]
#[path = "key_log_check_tests.rs"]
mod tests;
