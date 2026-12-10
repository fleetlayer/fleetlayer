//! `fleetlayer plane root key-log check`: the owner's key log monitor (sc-11086, docs/access-control.md, "The key
//! log's monitor"). One run on a fleet-key admin's device reads the whole key transparency log and reports:
//!
//! 1. continuity: the checkpoint is signed by a key a current admin vouched for, its pinned witnesses cosigned it, and
//!    its tree grows from the one this device kept last (never smaller, the same root at the old size);
//! 2. every subject's newest record (the fleet key, each tenant's signed policy, each device chain) logged with its
//!    hash, nothing after it, and no gap before it the plane doesn't explain;
//! 3. every leaf the plane says it logged late or again (backfilled, rebuilt), on a line of its own, and any such
//!    explanation that appears for a leaf already checked, changes or disappears;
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
use fleetlayer_tlog::key_leaf::{Kind, Opaque, tag};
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

/// A leaf the plane says it logged late (`backfill`) or again (`rebuild`), from its audit log.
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
    /// Every explanation seen, by `what:kind:subject:seq`, with the leaf it named.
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

/// Match every leaf to a record the plane serves (`root` the fleet key's head, `subjects` the rest) and check each
/// subject's history ends at its head. `kept` is the explanations seen before and `checked` how many leaves a run
/// checked before; returns the report and the explanations to keep.
pub fn analyse(
    root_id: &str,
    root: &Head,
    subjects: &Subjects,
    leaves: &[Opaque],
    kept: &BTreeMap<String, u64>,
    checked: u64,
) -> (Report, BTreeMap<String, u64>) {
    let mut r = Report::default();
    let mut index: HashMap<&str, (u64, &str)> = HashMap::new();
    for (i, leaf) in leaves.iter().enumerate() {
        if index.insert(leaf.tag.as_str(), (i as u64, leaf.hash.as_str())).is_some() {
            r.findings.push(format!("the key log holds one record's tag twice (leaf {i}, tag {})", leaf.tag));
        }
    }
    // The explanations, by the tag of the leaf each names.
    let mut explained: HashMap<String, &Annotation> = HashMap::new();
    let mut seen = BTreeMap::new();
    for a in &subjects.annotations {
        let Ok(kind) = Kind::parse(&a.kind) else {
            r.findings.push(format!("the control plane explains a leaf of an unknown kind {:?}", a.kind));
            continue;
        };
        let Ok(t) = tag(root_id, kind, &a.subject, a.seq) else {
            r.findings
                .push(format!("the control plane explains a record no tag can name ({} {:?})", a.kind, a.subject));
            continue;
        };
        let what = format!("{}, {} {} record {}", a.what, a.kind, a.subject, a.seq);
        if a.what != "backfill" && a.what != "rebuild" {
            r.findings.push(format!("the control plane explains a leaf in a way the monitor doesn't know ({what})"));
            continue;
        }
        if a.what == "backfill" && kind == Kind::ChainLink {
            r.findings
                .push(format!("the control plane says it backfilled {what}, but no device chain is ever backfilled"));
        }
        match index.get(t.as_str()) {
            Some((i, _)) => {
                r.notes.push(format!("explained by the control plane: {what} (leaf {i})"));
                seen.insert(a.key(), *i);
                match kept.get(&a.key()) {
                    None if *i < checked => r.findings.push(format!(
                        "the control plane explains leaf {i} only now ({what}), after this device checked it: an \
                         explanation added after the fact"
                    )),
                    Some(k) if k != i => {
                        r.findings.push(format!("the control plane's explanation {what} moved from leaf {k} to {i}"))
                    }
                    _ => {}
                }
                explained.insert(t, a);
            }
            None => r.notes.push(format!("the control plane explains {what}, which the key log doesn't hold yet")),
        }
    }
    // Version 1's leaves are logged again once, before anything else, so rebuilt leaves are the log's first ones; and
    // once a checkpoint was checked clean the rebuild is long done (sc-11997).
    let rebuilt: Vec<(&String, &u64)> = seen.iter().filter(|(k, _)| k.starts_with("rebuild:")).collect();
    // Each at a leaf of its own and every one below their count: exactly the leaves 0 to n-1.
    let mut at: HashSet<u64> = HashSet::new();
    for (k, i) in &rebuilt {
        if !at.insert(**i) {
            r.findings.push(format!("the control plane names leaf {i} as logged again twice (one is {k})"));
        }
        if **i >= rebuilt.len() as u64 {
            r.findings.push(format!(
                "the control plane says leaf {i} ({k}) was logged again from the log's first version, but it isn't \
                 among the log's first {} leaves, where every such leaf is",
                rebuilt.len()
            ));
        }
        if checked > 0 && !kept.contains_key(*k) {
            r.findings.push(format!(
                "the control plane names a new leaf logged again from the log's first version ({k}, leaf {i}), after \
                 this device checked the log: that happens once, before anything else is logged"
            ));
        }
    }
    for (k, i) in kept {
        if !seen.contains_key(k) {
            r.findings.push(format!("the control plane no longer explains leaf {i} ({k}), as it did before"));
        }
    }
    let mut matched: HashSet<String> = HashSet::new();
    let backfills: HashSet<String> =
        explained.iter().filter(|(_, a)| a.what == "backfill").map(|(t, _)| t.clone()).collect();
    walk(root_id, Kind::Root, root, &index, &backfills, &mut matched, &mut r);
    for h in &subjects.policies {
        walk(root_id, Kind::Policy, h, &index, &backfills, &mut matched, &mut r);
    }
    for h in &subjects.chains {
        walk(root_id, Kind::ChainLink, h, &index, &backfills, &mut matched, &mut r);
    }
    for (i, leaf) in leaves.iter().enumerate() {
        if !matched.contains(&leaf.tag) {
            r.findings.push(format!(
                "leaf {i} (tag {}) matches no record the control plane serves: a record it logged and doesn't show",
                leaf.tag
            ));
        }
    }
    (r, seen)
}

/// Walk `h`'s records, 1 to one past its head, through `index` (every leaf read, by tag): the head logged with its hash,
/// nothing after it, and no gap a backfill (`backfills`, the tags of backfilled leaves) doesn't explain. Every leaf it
/// matches goes in `matched`.
fn walk(
    root_id: &str,
    kind: Kind,
    h: &Head,
    index: &HashMap<&str, (u64, &str)>,
    backfills: &HashSet<String>,
    matched: &mut HashSet<String>,
    r: &mut Report,
) {
    let name = format!("{} {}", kind.name(), h.subject);
    if h.seq == 0 || h.seq > MAX_SEQ {
        r.findings.push(format!("the control plane serves {name} at record {}, which no log can hold", h.seq));
        return;
    }
    let mut gap: Option<u64> = None;
    for seq in 1..=h.seq + 1 {
        let Ok(t) = tag(root_id, kind, &h.subject, seq) else {
            r.findings.push(format!("the control plane serves {name}, which no tag can name"));
            return;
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
                if let Some(from) = gap.take() {
                    let range = if from == seq - 1 {
                        format!("record {from}")
                    } else {
                        format!("records {from} to {}", seq - 1)
                    };
                    // Only a backfill explains a gap: the head of a fleet key or tenant that had no leaf, so
                    // the records before its first leaf (sc-11997). Any other gap is a finding.
                    let backfilled = from == 1 && matches!(kind, Kind::Root | Kind::Policy) && backfills.contains(&t);
                    if backfilled {
                        r.notes.push(format!("{name}: {range} not logged, explained by its backfill of record {seq}"));
                    } else {
                        r.findings
                            .push(format!("the key log has no leaf for {name} {range}, a gap before record {seq}"));
                    }
                }
            }
            None if seq == h.seq => {
                r.findings.push(format!(
                    "the key log has no leaf for {name} record {seq}, the newest the control plane serves"
                ));
                gap = None;
            }
            None if seq < h.seq => {
                gap.get_or_insert(seq);
            }
            None => {}
        }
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
                 key-log check --url {base} --admin-token-file <file> --witness <name>+<id>+<key>` (repeat --witness \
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
    pub admin_token_file: PathBuf,
    pub witnesses: Vec<String>,
    pub quorum: Option<usize>,
    pub rewitness: bool,
    pub no_witnesses: bool,
    pub accept: bool,
    pub checkpoint: Option<PathBuf>,
    pub every: i64,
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
    bearer: Option<&str>,
) -> anyhow::Result<T> {
    let mut req = client.get(url);
    if let Some(b) = bearer {
        req = req.bearer_auth(b);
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
    let me = pin.and_then(|p| p.device.as_deref());
    if !s.admins.iter().any(|a| Some(a.kid.as_str()) == me) {
        anyhow::bail!(
            "this device isn't an admin of control plane {id}'s fleet key, and only a fleet-key admin can explain \
             every leaf of its key log: run this on an admin's device"
        );
    }
    let token =
        std::fs::read_to_string(&ask.admin_token_file).with_context(|| ask.admin_token_file.display().to_string())?;
    let path = fleetlayer_plane::key_log_monitor::path(state_dir, &id);
    let mut st = read_state(&path)?.unwrap_or_default();
    st.health.plane = id.clone();
    st.health.url = base.clone();
    st.health.every = ask.every;
    let outcome = run_once(&client, &base, token.trim(), &s, ask, (&mut st, &path), now).await;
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
    token: &str,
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
    let subjects: Subjects = fetch(client, &format!("{base}/v1/key-log/subjects"), Some(token)).await?;
    let root = Head { subject: s.root.clone(), seq: s.version, hash: s.hash.clone() };
    let (r, seen) = analyse(&s.root, &root, &subjects, &leaves, &st.annotations, kept_tree.map_or(0, |(n, _)| n));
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
/// logged, and no gap before it that a backfill this device's monitor checked (`kept`, its explanations) doesn't
/// explain. Only the monitor's own pinned explanations count here, never the control plane's word now.
pub fn root_standing(head: &Head, leaves: &[Opaque], kept: &BTreeMap<String, u64>) -> Report {
    let mut r = Report::default();
    let index: HashMap<&str, (u64, &str)> =
        leaves.iter().enumerate().map(|(i, l)| (l.tag.as_str(), (i as u64, l.hash.as_str()))).collect();
    let prefix = format!("backfill:root:{}:", head.subject);
    let backfills: HashSet<String> = kept
        .keys()
        .filter_map(|k| k.strip_prefix(&prefix)?.parse::<u64>().ok())
        .filter_map(|seq| tag(&head.subject, Kind::Root, &head.subject, seq).ok())
        .collect();
    walk(&head.subject, Kind::Root, head, &index, &backfills, &mut HashSet::new(), &mut r);
    r
}

/// The refusal for a device whose monitor hasn't checked `base`'s key log yet: the command that does, filled in.
fn monitor_first(base: &str, why: &str) -> anyhow::Error {
    anyhow!(
        "{why}, so this device can't check that the fleet key version it was shown is the newest. Run the key log \
         monitor first: `fleetlayer plane root key-log check --url {base} --admin-token-file <file> --witness \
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
             --url {base} --admin-token-file <file>` for the whole log",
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
