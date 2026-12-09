//! What this node did, signed with its sign key and put in the control plane's audit log (sc-9496): before it runs a
//! shared command, it signs a statement saying so, sends it (`link/audit_append`) and checks the receipt: the entry
//! carries its statement unchanged and says what it says, sits in a tree the log's key signed, and that tree contains
//! the last one it checked. It keeps each receipt, so a plane that later drops or rewrites the entry can't show a tree
//! that matches it. Every ten minutes it checks the log's latest checkpoint still contains the last one it saw. A log
//! that doesn't hold up is a problem in the node's health until it restarts: it's evidence.
//!
//! Other things a node does for others (sc-9601) are signed the same way. The rare ones that hand something over
//! (a secret resolved or sealed for someone, a password typed into a page, a handoff) wait for their receipt like a
//! command, and don't happen without one. The frequent ones (shared tool calls, bundles applied) are written to a
//! journal first (`note`) and signed in batches every few seconds (`flush`): one statement lists them, or, when the
//! list is longer than the log takes, its first part and the SHA-256 of the whole, which the node keeps with the
//! receipt. `docs/access-control.md` ("Statements nodes sign") describes it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::code;
use fleetlayer_secrets::workload::{NodeKey, Statement};
use fleetlayer_tlog::{AuditEntry, Checkpoint, Cosigner, Note, NoteVerifier, Receipt, tree};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Node;

/// How often the log's latest checkpoint is checked against the last one seen.
const CHECK_EVERY: Duration = Duration::from_secs(600);
/// How long a statement's answer may take.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);
/// The control plane's code for a statement whose seq isn't above the node's last one (`node_statements::STALE_SEQ`).
const STALE_SEQ: i64 = -32020;
/// The most of a statement's detail the control plane takes (`node_statements::MAX_DETAIL`): longer ones are cut, with
/// a hash of the whole.
const MAX_DETAIL: usize = 4096;
/// What to do when the log broke on purpose, said with each piece of evidence.
const RECOVER: &str = "If the control plane was restored from a backup, rolled back to a version without audit \
                       statements, or its audit key replaced on purpose, remove ~/.local/state/fleetlayer/audit/state.json \
                       on this machine (the receipts stay); otherwise keep it as evidence and look into the control plane";
/// How often the journal of actions is signed into the log, one batch at a time: 3 statements a minute, so a node that
/// talks to other fleets (10 a minute) keeps room for the actions that wait for their receipt.
const FLUSH_EVERY: Duration = Duration::from_secs(20);
/// Actions in one batch statement: 10 a second, sustained.
const BATCH_MAX: usize = 200;
/// The journal's largest size: past it, actions aren't journaled (and that's a problem in the node's health).
const JOURNAL_MAX: u64 = 64 * 1024 * 1024;
/// How long journaled actions may wait for the log before it's a problem in the node's health.
const BACKLOG_LAG: i64 = 900;
const JOURNAL: &str = "journal.jsonl";
/// The batch being sent: taken from the journal whole, removed once every action in it has a receipt.
const SENDING: &str = "journal.sending.jsonl";
/// How far into [`SENDING`] the batches with receipts reach, in bytes.
const SENT: &str = "journal.sent";
/// Actions that couldn't be journaled, until a statement has told the log ([`Dropped`]).
const DROPPED: &str = "journal.dropped.json";
/// The node's own key for hashing tool calls' arguments (`args_hash`): only the node and those holding its files can
/// check a hash, so the plane can't guess arguments from one.
const ARGS_KEY: &str = "args-key";
/// How long a receipt may wait, by default, for a checkpoint the witnesses cosigned that contains it.
const MAX_LAG: u64 = 3600;
/// The longest `max_lag` node.yaml may set: a week.
const MAX_LAG_LIMIT: u64 = 7 * 24 * 3600;
/// Receipts tracked one by one while they wait for the witnesses. Past it, the newest entry stands for the rest: its
/// size grows with each receipt and it keeps the oldest time, so no receipt goes unchecked.
const MAX_PENDING: usize = 10_000;

/// `audit:` in node.yaml: the witnesses this node holds the audit log to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AuditConfig {
    /// Their cosignature keys (C2SP vkeys, `<name>+<id>+<base64(0x04 || key)>`), as each witness publishes it.
    #[serde(default)]
    pub witnesses: Vec<String>,
    /// How many of them must cosign a checkpoint (all of them when absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quorum: Option<usize>,
    /// Seconds a receipt may wait for a cosigned checkpoint that contains it (3600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lag: Option<u64>,
}

/// The witnesses, read and checked.
#[derive(Debug, Clone)]
pub struct Witnesses {
    pub(crate) keys: Vec<Cosigner>,
    pub(crate) quorum: usize,
    pub(crate) max_lag: u64,
}

impl AuditConfig {
    /// None when it names no witnesses.
    pub fn witnesses(&self) -> Result<Option<Witnesses>, String> {
        self.witnesses_in("audit")
    }

    /// [`Self::witnesses`], for the node.yaml section `section` (`audit`, `key_log`), named in what's wrong.
    pub fn witnesses_in(&self, section: &str) -> Result<Option<Witnesses>, String> {
        if self.witnesses.is_empty() {
            return Ok(None);
        }
        let keys = self
            .witnesses
            .iter()
            .map(|k| Cosigner::parse(k).map_err(|e| format!("{section}.witnesses: {k}: {e}")))
            .collect::<Result<Vec<_>, _>>()?;
        for (i, k) in keys.iter().enumerate() {
            if keys[..i].iter().any(|o| o.key == k.key || (o.name == k.name && o.id == k.id)) {
                return Err(format!("{section}.witnesses lists {} twice", k.name));
            }
        }
        let quorum = self.quorum.unwrap_or(keys.len());
        if quorum == 0 || quorum > keys.len() {
            return Err(format!("{section}.quorum is 1 to {} (the witnesses listed)", keys.len()));
        }
        let max_lag = self.max_lag.unwrap_or(MAX_LAG);
        if !(60..=MAX_LAG_LIMIT).contains(&max_lag) {
            return Err(format!("{section}.max_lag is 60 to {MAX_LAG_LIMIT} seconds"));
        }
        Ok(Some(Witnesses { keys, quorum, max_lag }))
    }
}

impl Witnesses {
    /// How many of them cosigned `note`.
    fn count(&self, note: &Note) -> usize {
        self.keys.iter().filter(|k| k.cosigned(note).is_some()).count()
    }
}

/// The decision of a statement's entry (`node_statements::DECISION`).
const DECISION: &str = "statement";

/// What's kept between runs: the last seq used (taken before it's sent, so it's never signed twice), the log's key
/// (pinned by the first receipt that holds), and the last checkpoint checked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    log_key: Option<String>,
    #[serde(default)]
    size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<String>,
    /// With witnesses: each receipt's tree size and when it came (Unix seconds), until a cosigned checkpoint
    /// contains it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending: Vec<(u64, i64)>,
}

pub struct NodeAudit {
    key: Option<NodeKey>,
    dir: PathBuf,
    /// Held across a statement's round trip, so seqs go out in order.
    lock: tokio::sync::Mutex<()>,
    /// Why statements aren't sent (no key, an older control plane): cleared once one is.
    notice: std::sync::Mutex<Option<String>>,
    /// A log that didn't hold up: kept until the node restarts.
    evidence: std::sync::Mutex<Option<String>>,
    /// The witnesses it holds the log to (`audit:` in node.yaml).
    witnesses: Option<Witnesses>,
    /// A receipt the witnesses haven't covered in time: cleared once they do.
    late: std::sync::Mutex<Option<String>>,
    /// Held while a line is added to the journal or the journal is taken to be sent.
    journal: std::sync::Mutex<()>,
    /// Held by the one flush at a time.
    flushing: tokio::sync::Mutex<()>,
    /// Journaled actions the log hasn't taken in time: cleared once they're recorded.
    backlog: std::sync::Mutex<Option<String>>,
    /// Actions that couldn't be journaled: kept until a statement in the log says so.
    dropped: std::sync::Mutex<Option<Dropped>>,
    /// The key for [`NodeAudit::args_hash`], read or made at the first use; None when it can't be.
    args_key: std::sync::OnceLock<Option<[u8; 32]>>,
}

/// Actions that couldn't be journaled (a full journal, a disk error).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Dropped {
    count: u64,
    first: i64,
    last: i64,
    why: String,
}

/// An action noted for the next batch statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub at: i64,
    pub verb: String,
    pub target: String,
    pub detail: String,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// `detail` cut to what the control plane takes, ending with the SHA-256 of the whole when it's cut.
fn fit_detail(detail: &str) -> String {
    if detail.len() <= MAX_DETAIL {
        return detail.to_string();
    }
    let tail = format!("… (sha256 {})", hex::encode(Sha256::digest(detail.as_bytes())));
    let mut end = MAX_DETAIL - tail.len();
    while !detail.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{tail}", &detail[..end])
}

/// The seq to sign next after the control plane said its last is `last`, when this node had taken `taken`: a plane
/// that claims less than the node already used is lying, or lost entries.
fn after_stale(taken: u64, last: Option<u64>) -> Result<u64, String> {
    let last = last.ok_or("the control plane refused the statement's seq without saying its last")?;
    if last < taken {
        return Err(format!(
            "the audit log says this node's last statement is {last}, and this node has already signed {taken}"
        ));
    }
    last.checked_add(1).ok_or_else(|| "the audit log's last seq for this node is out of range".into())
}

/// The node's sign key, signing envelopes only.
pub struct EnvelopeSigner<'a> {
    key: &'a NodeKey,
    admin: fleetlayer_plane::root::Admin,
}

impl fleetlayer_plane::envelope::Signer for EnvelopeSigner<'_> {
    fn admin(&self) -> &fleetlayer_plane::root::Admin {
        &self.admin
    }
    fn sign(&self, msg: &[u8]) -> Vec<u8> {
        // `seal` signs only its own letter, which starts with the header: never empty in practice.
        self.key.sign_envelope(msg).map(|s| s.to_vec()).unwrap_or_default()
    }
}

impl NodeAudit {
    /// `dir` keeps the state and the receipts (`~/.local/state/fleetlayer/audit`). Without a key, statements aren't
    /// sent (`record` answers `Ok(None)`): `notice` says why.
    pub fn new(key: Option<NodeKey>, dir: PathBuf, notice: Option<String>) -> NodeAudit {
        // Kept across restarts, so dropped actions are always told to the log.
        let dropped = std::fs::read(dir.join(DROPPED)).ok().and_then(|b| serde_json::from_slice(&b).ok());
        NodeAudit {
            key,
            dir,
            lock: Default::default(),
            notice: std::sync::Mutex::new(notice),
            evidence: Default::default(),
            witnesses: None,
            late: Default::default(),
            journal: Default::default(),
            flushing: Default::default(),
            backlog: Default::default(),
            dropped: std::sync::Mutex::new(dropped),
            args_key: Default::default(),
        }
    }

    /// The sign key as an envelope signer (`crate::sealed`), when there is one.
    pub fn envelope_signer(&self) -> Option<EnvelopeSigner<'_>> {
        let key = self.key.as_ref()?;
        let admin = fleetlayer_plane::root::Admin::new(fleetlayer_plane::root::Alg::EdDSA, &key.public_bytes()).ok()?;
        Some(EnvelopeSigner { key, admin })
    }

    /// Hold the log to these witnesses.
    pub fn with_witnesses(mut self, w: Option<Witnesses>) -> NodeAudit {
        self.witnesses = w;
        self
    }

    /// The sign key's public half for the hello (base64url).
    pub fn sign_key(&self) -> Option<String> {
        self.key.as_ref().map(NodeKey::public)
    }

    /// The hello's proof that this node holds its sign key (sc-10343), over its link's challenge and its age keys.
    pub fn sign_hello(&self, challenge: &str, public_key: &str, pq_public_key: &str) -> Option<String> {
        self.key.as_ref().map(|k| k.sign_hello(challenge, public_key, pq_public_key))
    }

    /// The sign key's proof of a device-chain link that adds this node (only device-chain bytes); None without a key.
    pub fn sign_chain_link(&self, draft: &[u8]) -> Option<[u8; 64]> {
        self.key.as_ref().and_then(|k| k.sign_chain_link(draft))
    }

    /// The sign key's public half, raw.
    pub fn sign_key_bytes(&self) -> Option<[u8; 32]> {
        self.key.as_ref().map(NodeKey::public_bytes)
    }

    pub fn problems(&self) -> Vec<String> {
        let get = |m: &std::sync::Mutex<Option<String>>| m.lock().unwrap_or_else(|e| e.into_inner()).clone();
        get(&self.evidence)
            .into_iter()
            .chain(get(&self.late))
            .chain(get(&self.backlog))
            .chain(self.dropped.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|d| {
                format!(
                    "{} actions this node took for others couldn't be journaled for the audit log ({}); the log will \
                     be told once it takes statements",
                    d.count, d.why
                )
            }))
            .chain(get(&self.notice))
            .collect()
    }

    /// Note an action this node took for someone, for the next batch statement (`flush`). It never waits on the
    /// network; a journal that can't be written, or is full, is a problem in the node's health.
    pub fn note(&self, verb: &str, target: &str, detail: &str) {
        if self.key.is_none() {
            return;
        }
        let action = Action {
            at: jiff::Timestamp::now().as_second(),
            verb: verb.into(),
            target: target.into(),
            detail: detail.into(),
        };
        let path = self.dir.join(JOURNAL);
        let _j = self.journal.lock().unwrap_or_else(|e| e.into_inner());
        let why = if std::fs::metadata(&path).is_ok_and(|m| m.len() >= JOURNAL_MAX) {
            format!("the journal is full, {} MiB", JOURNAL_MAX / 1024 / 1024)
        } else {
            // One write per line, so a crash can't leave half a line before the next one.
            let line = format!("{}\n", serde_json::to_string(&action).unwrap_or_default());
            match std::fs::create_dir_all(&self.dir)
                .and_then(|()| std::fs::OpenOptions::new().create(true).append(true).open(&path))
                .and_then(|mut f| f.write_all(line.as_bytes()))
            {
                Ok(()) => return,
                Err(e) => format!("{}: {e}", path.display()),
            }
        };
        tracing::error!("audit: an action wasn't journaled: {why}");
        let mut d = self.dropped.lock().unwrap_or_else(|e| e.into_inner());
        match d.as_mut() {
            Some(d) => {
                d.count += 1;
                d.last = action.at;
                d.why = why;
            }
            None => *d = Some(Dropped { count: 1, first: action.at, last: action.at, why }),
        }
        if let Some(d) = d.as_ref() {
            let _ = write_atomic(&self.dir.join(DROPPED), &serde_json::to_vec(d).unwrap_or_default());
        }
    }

    /// A tool call's arguments as the statement names them: keyed with this node's own key, so the plane, which sees
    /// the statement, can't test guesses (a password typed through a tool) against it. Those holding the node's
    /// files can.
    pub fn args_hash(&self, name: &str, args: &serde_json::Value) -> String {
        let key = self.args_key.get_or_init(|| {
            let path = self.dir.join(ARGS_KEY);
            match std::fs::read(&path) {
                Ok(b) => <[u8; 32]>::try_from(b.as_slice()).ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let mut k = [0u8; 32];
                    getrandom::fill(&mut k).ok()?;
                    std::fs::create_dir_all(&self.dir).ok()?;
                    write_private(&path, &k).ok()?;
                    Some(k)
                }
                // Never replaced when it can't be read: earlier hashes are checked with it.
                Err(_) => None,
            }
        });
        // Without the node's key, no hash at all: a known key would let the plane test guesses.
        let Some(key) = key else { return "unhashed (the node's args-key isn't readable)".into() };
        let text = crate::gate::sorted(&serde_json::json!({"name": name, "arguments": args})).to_string();
        let mut h = Sha256::new();
        h.update(b"fleetlayer audit args v1\0");
        h.update(key);
        h.update(text.as_bytes());
        hex::encode(&h.finalize()[..16])
    }

    fn set_backlog(&self, why: Option<String>) {
        if let Some(why) = &why {
            tracing::error!("audit: {why}");
        }
        *self.backlog.lock().unwrap_or_else(|e| e.into_inner()) = why;
    }

    fn set_notice(&self, p: Option<String>) {
        *self.notice.lock().unwrap_or_else(|e| e.into_inner()) = p;
    }

    /// A problem when the oldest receipt has waited longer than `max_lag` for a cosigned tree; cleared otherwise.
    fn set_late(&self, pending: &[(u64, i64)]) {
        let Some(w) = &self.witnesses else { return };
        let now = jiff::Timestamp::now().as_second();
        let late = pending.first().filter(|(_, at)| now - at > w.max_lag as i64).map(|(size, at)| {
            format!(
                "the audit log's witnesses haven't cosigned a tree containing this node's statement of {} minutes ago \
                 (tree size {size}): the log may be showing this node a tree others don't see, or a witness is down",
                (now - at) / 60
            )
        });
        if let Some(why) = &late {
            tracing::error!("audit: {why}");
        }
        *self.late.lock().unwrap_or_else(|e| e.into_inner()) = late;
    }

    fn set_evidence(&self, why: &str) {
        tracing::error!("audit: {why}");
        *self.evidence.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("{why}. {RECOVER}"));
    }

    fn load(&self) -> Result<State, String> {
        match std::fs::read(self.dir.join("state.json")) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("the audit state: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(format!("reading the audit state: {e}")),
        }
    }

    fn save(&self, s: &State) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let tmp = self.dir.join(format!("state.json.{}", std::process::id()));
        let path = self.dir.join("state.json");
        let mut f = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&serde_json::to_vec_pretty(s).unwrap_or_default())
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Keep a receipt; with `whole`, the detail the statement cut (its SHA-256 is at the statement's end).
    fn keep_receipt(&self, statement: &Statement, r: &l::AuditReceipt, whole: Option<&str>) -> Result<(), String> {
        let path = self.dir.join("receipts.jsonl");
        let mut line = serde_json::json!({"statement": statement, "receipt": r});
        if let Some(w) = whole {
            line["detail"] = w.into();
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        writeln!(f, "{line}").and_then(|()| f.sync_all()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The log's key from an answer: the pinned one, or (in a copy of the state the caller keeps only if everything
    /// else holds) pinned now.
    fn log_key(state: &mut State, given: &str) -> Result<NoteVerifier, String> {
        let log = NoteVerifier::parse(given).map_err(|e| format!("the audit log's key: {e}"))?;
        match &state.log_key {
            Some(k) if k != given => Err(format!(
                "the audit log's key changed from {k} to {given}: its entries can't be checked against the receipts \
                 this node kept"
            )),
            Some(_) => Ok(log),
            None => {
                state.log_key = Some(given.to_string());
                Ok(log)
            }
        }
    }

    /// Check `cp` contains the last checkpoint checked (with `proof`), then remember it.
    fn advance(state: &mut State, cp: &Checkpoint, proof: &[String]) -> Result<(), String> {
        if cp.size < state.size {
            return Err(format!(
                "the audit log's tree has {} entries, fewer than the {} this node saw",
                cp.size, state.size
            ));
        }
        if state.size > 0 {
            let old = state
                .root
                .as_deref()
                .and_then(|r| b64().decode(r).ok())
                .and_then(|b| tree::Hash::try_from(b).ok())
                .ok_or("the audit state's root isn't readable")?;
            let proof = Receipt { index: 0, checkpoint: String::new(), proof: proof.to_vec() }.proof_hashes()?;
            tree::verify_consistency(state.size, cp.size, &old, &cp.root, &proof).map_err(|e| {
                format!(
                    "the audit log's tree of {} doesn't contain the tree of {} this node saw: {e}",
                    cp.size, state.size
                )
            })?;
        }
        state.size = cp.size;
        state.root = Some(b64().encode(cp.root));
        Ok(())
    }

    /// Check a receipt for `statement` (signed as `signed`) and the log it came from. Returns the state to keep: the
    /// caller's `state` isn't changed, so a receipt that doesn't hold pins nothing.
    fn check_receipt(
        &self,
        state: &State,
        statement: &Statement,
        signed: &[u8],
        r: &l::AuditReceipt,
    ) -> Result<State, String> {
        let mut next = state.clone();
        let log = Self::log_key(&mut next, &r.log_key)?;
        let entry = b64().decode(&r.entry).map_err(|_| "the receipt's entry isn't base64")?;
        let e = AuditEntry::decode(&entry)?;
        let kid = self.key.as_ref().map(|k| fleetlayer_plane::kid(&k.public_bytes()));
        let actor_ok =
            e.actor.as_ref().is_some_and(|a| a.alg == "EdDSA" && Some(&a.kid) == kid.as_ref() && a.signed == signed);
        if !actor_ok {
            return Err("the audit log's entry doesn't carry this node's statement as it signed it".into());
        }
        if e.decision != DECISION
            || e.subject != statement.node
            || e.verb != statement.verb
            || e.target != statement.target
            || e.reason != statement.detail
        {
            return Err("the audit log's entry doesn't say what this node's statement says".into());
        }
        if log.name != statement.log {
            return Err(format!("the receipt is from the audit log {}, not {}", log.name, statement.log));
        }
        let receipt = Receipt { index: r.index, checkpoint: r.checkpoint.clone(), proof: r.proof.clone() };
        let cp = receipt.verify(&entry, &log)?;
        if cp.size != r.index + 1 {
            return Err(format!("the receipt's checkpoint ({}) isn't the tree its entry {} ended", cp.size, r.index));
        }
        Self::advance(&mut next, &cp, &r.consistency)?;
        Ok(next)
    }
}

/// The audit log's key name, for a statement: the pinned key's, or asked for (`link/audit_checkpoint`) before the
/// first statement. `Ok(None)` when the control plane doesn't take statements (an older one).
async fn log_name(node: &Node, state: &State) -> Result<Option<String>, String> {
    let key = match &state.log_key {
        Some(k) => k.clone(),
        None => {
            let r: Result<l::AuditCheckpointReply, _> = node
                .link
                .ask_through_restart(l::method::AUDIT_CHECKPOINT, &l::AuditCheckpoint::default(), ANSWER_WITHIN, true)
                .await;
            match r {
                Ok(r) => r.log_key,
                Err(e) if e.code == code::METHOD_NOT_FOUND => return Ok(None),
                Err(e) => return Err(format!("the audit log's key: {}", e.message)),
            }
        }
    };
    Ok(Some(NoteVerifier::parse(&key).map_err(|e| format!("the audit log's key: {e}"))?.name))
}

/// Sign and send a statement that this node did `verb` to `target`, and check its receipt. `Ok(None)` when it wasn't
/// sent because the node has no sign key, or its control plane doesn't take statements and never has (an older
/// one), each a problem in the node's health; `Err` when the log refused it or its receipt doesn't hold, and the
/// caller doesn't go ahead.
pub async fn record(node: &Node, verb: &str, target: &str, detail: &str) -> Result<Option<u64>, String> {
    let a = &node.audit;
    let Some(key) = &a.key else { return Ok(None) };
    let _order = a.lock.lock().await;
    let mut state = a.load()?;
    let Some(log) = log_name(node, &state).await? else {
        a.set_notice(Some("the control plane doesn't take audit statements yet (update it)".into()));
        return Ok(None);
    };
    let mut statement = Statement {
        log,
        node: node.name.clone(),
        seq: state.seq + 1,
        at: jiff::Timestamp::now().as_second(),
        verb: verb.into(),
        target: target.into(),
        detail: fit_detail(detail),
    };
    for attempt in 0..2 {
        // Taken before it's sent: whatever happens next, no other statement is signed under this seq.
        state.seq = statement.seq;
        a.save(&state)?;
        let signed = key.sign_statement(&statement);
        let req = l::AuditAppend { statement: b64().encode(&signed), since: (state.size > 0).then_some(state.size) };
        let r: Result<l::AuditReceipt, _> =
            node.link.ask_through_restart(l::method::AUDIT_APPEND, &req, ANSWER_WITHIN, true).await;
        match r {
            Ok(r) => {
                let mut next = a
                    .check_receipt(&state, &statement, &signed, &r)
                    .inspect_err(|why| a.set_evidence(why))
                    .map_err(|why| format!("{why}. {RECOVER}"))?;
                if a.witnesses.is_some() {
                    wait_for_witnesses(&mut next.pending, r.index + 1, jiff::Timestamp::now().as_second());
                }
                a.save(&next)?;
                a.keep_receipt(&statement, &r, (statement.detail != detail).then_some(detail))?;
                a.set_notice(None);
                return Ok(Some(r.index));
            }
            Err(e) if e.code == code::METHOD_NOT_FOUND && state.log_key.is_some() => {
                let why = "the control plane stopped taking audit statements after giving receipts";
                a.set_evidence(why);
                return Err(format!("{why}. {RECOVER}"));
            }
            Err(e) if e.code == code::METHOD_NOT_FOUND => {
                a.set_notice(Some("the control plane doesn't take audit statements yet (update it)".into()));
                return Ok(None);
            }
            Err(e) if e.code == STALE_SEQ && attempt == 0 => {
                // The control plane has later statements than this node remembers (its state was lost): carry on
                // after them.
                let last = e.data.as_ref().and_then(|d| d.get("lastSeq")).and_then(serde_json::Value::as_u64);
                statement.seq = after_stale(state.seq, last).inspect_err(|why| {
                    // A last below what this node already signed is the log forgetting it; a missing one is only a
                    // malformed answer.
                    if last.is_some() {
                        a.set_evidence(why)
                    }
                })?;
            }
            Err(e) => return Err(format!("the audit log didn't take this node's statement: {}", e.message)),
        }
    }
    Err("the audit log refused this node's statement twice".into())
}

/// Sign the journaled actions into the log, a batch at a time: each batch is one statement (`actions`, on
/// `actions:<count>`) whose detail is the batch as JSON lines. A batch leaves the journal only once it has a receipt;
/// one the log doesn't take waits for the next flush, and a backlog older than [`BACKLOG_LAG`] is a problem in the
/// node's health. Without a log to record into (no key, an older control plane), the journal is dropped.
pub async fn flush(node: &Node) -> Result<(), String> {
    flush_with(&node.audit, |target, detail| async move {
        let verb = target.split(':').next().unwrap_or("actions").to_string();
        record(node, &verb, &target, &detail).await
    })
    .await
}

/// [`flush`], with `send(target, detail)` recording one statement.
async fn flush_with<F, Fut>(a: &NodeAudit, mut send: F) -> Result<(), String>
where
    F: FnMut(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<Option<u64>, String>>,
{
    if a.key.is_none() {
        return Ok(());
    }
    let _one = a.flushing.lock().await;
    let (journal, sending, offset_file) = (a.dir.join(JOURNAL), a.dir.join(SENDING), a.dir.join(SENT));
    {
        let _j = a.journal.lock().unwrap_or_else(|e| e.into_inner());
        if !sending.exists() && journal.exists() {
            std::fs::rename(&journal, &sending).map_err(|e| format!("{}: {e}", journal.display()))?;
            let _ = std::fs::remove_file(&offset_file);
        }
    }
    let now = jiff::Timestamp::now().as_second();
    let done = match std::fs::read(&sending) {
        Ok(bytes) => {
            // How far earlier batches of this file got: the file isn't rewritten as it drains.
            let from = std::fs::read_to_string(&offset_file)
                .ok()
                .and_then(|t| t.trim().parse::<usize>().ok())
                .filter(|o| *o <= bytes.len())
                .unwrap_or(0);
            // Counted in the file's bytes; a line that doesn't read (a crash mid-write, a torn block) is recorded as
            // it is, made valid text, never dropped.
            let mut lines: Vec<String> = vec![];
            let mut end = from;
            for raw in bytes[from..].split_inclusive(|b| *b == b'\n') {
                if lines.len() == BATCH_MAX {
                    break;
                }
                end += raw.len();
                let line = String::from_utf8_lossy(raw);
                let line = line.trim_end_matches('\n');
                if !line.trim().is_empty() {
                    lines.push(line.to_string());
                }
            }
            if lines.is_empty() {
                true
            } else {
                let n = lines.len();
                match send(format!("actions:{n}"), lines.join("\n")).await {
                    Ok(Some(_)) => {
                        let finished = end >= bytes.len();
                        if !finished {
                            write_atomic(&offset_file, end.to_string().as_bytes())?;
                        }
                        // Still behind after this batch: the oldest left says how far.
                        if let Some(at) = oldest(&bytes[end..]).filter(|at| now - at > BACKLOG_LAG) {
                            a.set_backlog(Some(format!(
                                "actions this node took for others are waiting {} minutes for the audit log",
                                (now - at) / 60
                            )));
                        } else {
                            a.set_backlog(None);
                        }
                        finished
                    }
                    // No log to record into yet (no receipt has pinned one): as with commands before the first
                    // receipt, there's nothing to hold a plane to, so they go.
                    Ok(None) => true,
                    Err(why) => {
                        if let Some(at) = oldest(&bytes[from..]).filter(|at| now - at > BACKLOG_LAG) {
                            a.set_backlog(Some(format!(
                                "actions this node took for others haven't been recorded in the audit log for {} \
                                 minutes: {why}",
                                (now - at) / 60
                            )));
                        }
                        return Err(why);
                    }
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            a.set_backlog(None);
            false
        }
        Err(e) => return Err(format!("{}: {e}", sending.display())),
    };
    if done {
        for f in [&sending, &offset_file] {
            match std::fs::remove_file(f) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", f.display())),
            }
        }
    }
    // Actions that couldn't be journaled are said in the log too, once it takes statements, so they leave a trace.
    let dropped = a.dropped.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(d) = dropped {
        let detail = serde_json::json!({"count": d.count, "first": d.first, "last": d.last, "why": d.why}).to_string();
        if let Ok(Some(_)) = send(format!("dropped:{}", d.count), detail).await {
            let mut now_dropped = a.dropped.lock().unwrap_or_else(|e| e.into_inner());
            // Only the ones said: any dropped meanwhile stay.
            if let Some(n) = now_dropped.as_mut() {
                n.count -= d.count.min(n.count);
                // Those left were dropped after the ones said.
                n.first = d.last;
                if n.count == 0 {
                    *now_dropped = None;
                }
            }
            let path = a.dir.join(DROPPED);
            match now_dropped.as_ref() {
                Some(n) => write_atomic(&path, &serde_json::to_vec(n).unwrap_or_default())?,
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    Ok(())
}

/// The time of the first action that reads in `lines`: the journal is in the order actions were taken.
fn oldest(lines: &[u8]) -> Option<i64> {
    lines.split(|b| *b == b'\n').find_map(|l| serde_json::from_slice::<Action>(l).ok()).map(|x| x.at)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut f = std::fs::File::create(&tmp).map_err(err)?;
    f.write_all(bytes).and_then(|()| f.sync_all()).map_err(err)?;
    std::fs::rename(&tmp, path).map_err(err)?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

/// Flush the journal every [`FLUSH_EVERY`].
pub async fn flusher(node: std::sync::Arc<Node>) {
    loop {
        tokio::time::sleep(FLUSH_EVERY).await;
        if let Err(why) = flush(&node).await {
            tracing::warn!("audit: the journal of actions wasn't recorded: {why}");
        }
    }
}

/// Check the log's latest checkpoint contains the last one this node saw. A check that couldn't run is only logged.
pub async fn check(node: &Node) -> Result<(), String> {
    let a = &node.audit;
    if a.key.is_none() {
        return Ok(());
    }
    let _order = a.lock.lock().await;
    let mut state = a.load()?;
    if a.witnesses.is_none() && !state.pending.is_empty() {
        // Witnesses taken out of node.yaml: nothing to wait for (and nothing late if they come back).
        state.pending.clear();
        a.save(&state)?;
    }
    if state.log_key.is_none() {
        // No receipt yet: nothing to hold the log to.
        return Ok(());
    }
    // Late receipts are late whether or not the plane answers below: a plane that stops answering can't hide them.
    a.set_late(&state.pending);
    let req = l::AuditCheckpoint { since: Some(state.size), cosigned: a.witnesses.as_ref().map(|w| w.quorum as u64) };
    let r: l::AuditCheckpointReply =
        match node.link.ask_through_restart(l::method::AUDIT_CHECKPOINT, &req, ANSWER_WITHIN, true).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("audit: couldn't check the log's checkpoint: {}", e.message);
                return Ok(());
            }
        };
    let mut next = state.clone();
    let held = NodeAudit::log_key(&mut next, &r.log_key).and_then(|log| {
        let signed = r.checkpoint.as_deref().ok_or("the audit log has no checkpoint now, after giving receipts")?;
        let (cp, _) = Checkpoint::open(signed, &log).map_err(|e| format!("the audit log's checkpoint: {e}"))?;
        NodeAudit::advance(&mut next, &cp, &r.proof)?;
        Ok((log, cp))
    });
    let (log, cp) = match held {
        Ok(v) => v,
        Err(why) => {
            a.set_evidence(&why);
            return Err(why);
        }
    };
    if let Some(w) = &a.witnesses {
        match witnessed(w, &log, &cp, &r) {
            Ok(size) => next.pending.retain(|(s, _)| *s > size),
            Err(why) => {
                a.set_evidence(&why);
                return Err(why);
            }
        }
        a.set_late(&next.pending);
    }
    a.save(&next)
}

/// Add a receipt for a tree of `size` to those waiting for the witnesses.
fn wait_for_witnesses(pending: &mut Vec<(u64, i64)>, size: u64, now: i64) {
    if pending.len() >= MAX_PENDING
        && let Some(last) = pending.last_mut()
    {
        last.0 = last.0.max(size);
    } else {
        pending.push((size, now));
    }
}

/// The largest tree size the witnesses vouch for in `r`: its witnessed checkpoint, when it's signed by the log, cosigned
/// by a quorum, and contained in `latest` (with `r.witnessed_proof`). 0 when there's none yet; `Err` when one is there
/// and contradicts the latest tree.
fn witnessed(
    w: &Witnesses,
    log: &NoteVerifier,
    latest: &Checkpoint,
    r: &l::AuditCheckpointReply,
) -> Result<u64, String> {
    let Some(text) = &r.witnessed else { return Ok(0) };
    let Ok((wcp, note)) = Checkpoint::open(text, log) else { return Ok(0) };
    if w.count(&note) < w.quorum {
        return Ok(0);
    }
    if wcp.size > latest.size {
        return Err(format!(
            "the audit log's witnesses cosigned a tree of {} entries, and it shows this node one of {}",
            wcp.size, latest.size
        ));
    }
    let proof = Receipt { index: 0, checkpoint: String::new(), proof: r.witnessed_proof.clone() }.proof_hashes()?;
    tree::verify_consistency(wcp.size, latest.size, &wcp.root, &latest.root, &proof).map_err(|e| {
        format!(
            "the tree of {} the audit log shows this node doesn't contain the tree of {} its witnesses cosigned: {e}",
            latest.size, wcp.size
        )
    })?;
    Ok(wcp.size)
}

/// Check every [`CHECK_EVERY`].
pub async fn run(node: std::sync::Arc<Node>) {
    // Receipts that were already late before a restart are a problem from the start, not after the first check.
    if node.audit.witnesses.is_some()
        && let Ok(state) = node.audit.load()
    {
        node.audit.set_late(&state.pending);
    }
    loop {
        tokio::time::sleep(CHECK_EVERY).await;
        if let Err(why) = check(&node).await {
            tracing::warn!("audit: {why}");
        }
    }
}

/// Where the state and receipts are kept.
pub fn dir(home: &Path) -> PathBuf {
    home.join(".local/state/fleetlayer/audit")
}

/// Write a file only this user can read.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_tlog::tree::MemoryTree;
    use fleetlayer_tlog::{Actor, NoteSigner};

    const SEED: [u8; 32] = [5; 32];

    /// A log the test plays: entries in a tree, checkpoints signed by its key.
    struct Log {
        tree: MemoryTree,
        signer: NoteSigner,
    }

    impl Log {
        fn new(seed: u8) -> Log {
            Log { tree: MemoryTree::new(), signer: NoteSigner::from_seed("test-log", &[seed; 32]).unwrap() }
        }

        fn checkpoint(&self, size: u64) -> String {
            let cp =
                Checkpoint { origin: "test-log".into(), size, root: self.tree.root(size).unwrap(), extensions: vec![] };
            cp.sign(&self.signer).unwrap().to_string()
        }

        /// Append `entry` and answer as the control plane does, with a consistency proof from `since`.
        fn append(&mut self, entry: &AuditEntry, since: u64) -> l::AuditReceipt {
            let entry = entry.encode();
            let index = self.tree.push(&entry);
            let size = index + 1;
            let enc = |v: Vec<tree::Hash>| v.iter().map(|h| b64().encode(h)).collect();
            l::AuditReceipt {
                entry: b64().encode(&entry),
                index,
                checkpoint: self.checkpoint(size),
                proof: enc(self.tree.inclusion(index, size).unwrap()),
                consistency: if since > 0 { enc(self.tree.consistency(since, size).unwrap()) } else { vec![] },
                log_key: self.signer.verifier().to_string(),
            }
        }
    }

    fn statement(seq: u64, detail: &str) -> Statement {
        Statement {
            log: "test-log".into(),
            node: "n".into(),
            seq,
            at: 1,
            verb: "run".into(),
            target: "command:x".into(),
            detail: detail.into(),
        }
    }

    /// The entry the control plane writes for `s`, signed as `signed`.
    fn entry_for(s: &Statement, signed: &[u8]) -> AuditEntry {
        AuditEntry {
            tenant: "default".into(),
            at: 1,
            decision: DECISION.into(),
            subject: s.node.clone(),
            verb: s.verb.clone(),
            target: s.target.clone(),
            reason: s.detail.clone(),
            count: 1,
            actor: Some(Actor {
                alg: "EdDSA".into(),
                kid: fleetlayer_plane::kid(&NodeKey::from_seed(SEED).public_bytes()),
                signed: signed.to_vec(),
            }),
        }
    }

    fn audit(home: &Path) -> NodeAudit {
        NodeAudit::new(Some(NodeKey::from_seed(SEED)), dir(home), None)
    }

    #[test]
    fn a_receipt_holds_only_for_its_statement_as_signed_in_a_tree_that_contains_the_last_one() {
        let home = tempfile::tempdir().unwrap();
        let a = audit(home.path());
        let key = NodeKey::from_seed(SEED);
        let mut log = Log::new(1);
        log.tree.push(b"someone else's entry");

        let s1 = statement(1, "for agent@laptop");
        let b1 = key.sign_statement(&s1);
        let r = log.append(&entry_for(&s1, &b1), 0);
        let state = a.check_receipt(&State::default(), &s1, &b1, &r).unwrap();
        assert_eq!((state.size, state.log_key.clone()), (2, Some(log.signer.verifier().to_string())));

        // The entry must carry this statement byte for byte, under this node's kid, and say what it says.
        let s2 = statement(2, "next");
        let b2 = key.sign_statement(&s2);
        let tampered: [fn(&mut AuditEntry); 7] = [
            |e| e.subject = "other".into(),
            |e| e.decision = "allowed".into(),
            |e| e.target = "command:other".into(),
            |e| e.reason = "something else".into(),
            |e| e.actor.as_mut().unwrap().kid = "someone".into(),
            |e| e.actor.as_mut().unwrap().signed = b"not mine".to_vec(),
            |e| e.actor = None,
        ];
        for change in &tampered {
            let mut e = entry_for(&s2, &b2);
            change(&mut e);
            let r = log.append(&e, 2);
            assert!(a.check_receipt(&state, &s2, &b2, &r).is_err());
        }

        // A later statement, consistent with the last tree.
        let r = log.append(&entry_for(&s2, &b2), 2);
        let state = a.check_receipt(&state, &s2, &b2, &r).unwrap();
        assert_eq!(state.size, 10);

        // A proof that's missing, or a log that was rebuilt without the entries this node saw.
        let s3 = statement(3, "third");
        let b3 = key.sign_statement(&s3);
        let mut r = log.append(&entry_for(&s3, &b3), 10);
        r.consistency.clear();
        assert!(a.check_receipt(&state, &s3, &b3, &r).is_err());
        let mut forked = Log::new(1);
        for i in 0..10 {
            forked.tree.push(format!("rewritten {i}").as_bytes());
        }
        let r = forked.append(&entry_for(&s3, &b3), 10);
        let e = a.check_receipt(&state, &s3, &b3, &r).unwrap_err();
        assert!(e.contains("doesn't contain the tree of 10"), "{e}");

        // A checkpoint signed by another key, and a smaller tree.
        let mut other = Log::new(2);
        let r = other.append(&entry_for(&s3, &b3), 0);
        assert!(a.check_receipt(&state, &s3, &b3, &r).unwrap_err().contains("key changed"));
        let mut small = Log::new(1);
        let r = small.append(&entry_for(&s3, &b3), 0);
        assert!(a.check_receipt(&state, &s3, &b3, &r).unwrap_err().contains("fewer than"));
    }

    #[test]
    fn a_first_receipt_that_doesn_t_hold_pins_nothing() {
        let home = tempfile::tempdir().unwrap();
        let a = audit(home.path());
        let key = NodeKey::from_seed(SEED);
        let s = statement(1, "d");
        let b = key.sign_statement(&s);
        let mut e = entry_for(&s, &b);
        e.reason = "words of the control plane's own".into();
        let r = Log::new(9).append(&e, 0);
        let fresh = State::default();
        assert!(a.check_receipt(&fresh, &s, &b, &r).is_err());
        assert_eq!(fresh.log_key, None);
        // A statement for another log isn't proved by this one's receipt.
        let mut s = statement(1, "d");
        s.log = "another-log".into();
        let b = key.sign_statement(&s);
        let r = Log::new(1).append(&entry_for(&s, &b), 0);
        assert!(a.check_receipt(&fresh, &s, &b, &r).unwrap_err().contains("another-log"));
    }

    #[test]
    fn a_quorum_of_witnesses_vouches_only_for_a_tree_the_latest_contains() {
        use fleetlayer_tlog::CosignerKey;
        let w1 = CosignerKey::from_seed("w1", &[1; 32]).unwrap();
        let w2 = CosignerKey::from_seed("w2", &[2; 32]).unwrap();
        let cfg = AuditConfig {
            witnesses: vec![w1.cosigner().to_string(), w2.cosigner().to_string()],
            quorum: Some(1),
            max_lag: None,
        };
        let w = cfg.witnesses().unwrap().unwrap();
        assert_eq!((w.quorum, w.max_lag), (1, MAX_LAG));
        assert!(AuditConfig { quorum: Some(3), ..cfg.clone() }.witnesses().is_err());
        assert!(AuditConfig { witnesses: vec!["nope".into()], ..cfg.clone() }.witnesses().is_err());
        assert!(AuditConfig::default().witnesses().unwrap().is_none());
        let twice = vec![w1.cosigner().to_string(), w1.cosigner().to_string()];
        assert!(AuditConfig { witnesses: twice, ..cfg.clone() }.witnesses().unwrap_err().contains("twice"));
        let same_key = CosignerKey::from_seed("w3", &[1; 32]).unwrap().cosigner().to_string();
        let both_names = vec![w1.cosigner().to_string(), same_key];
        assert!(AuditConfig { witnesses: both_names, ..cfg.clone() }.witnesses().is_err());
        for lag in [0, 59, MAX_LAG_LIMIT + 1, u64::MAX] {
            assert!(AuditConfig { max_lag: Some(lag), ..cfg.clone() }.witnesses().is_err(), "{lag}");
        }

        // Receipts past the limit fold into the newest entry: it keeps its time and covers the largest size.
        let mut pending = vec![];
        for i in 0..MAX_PENDING as u64 + 5 {
            wait_for_witnesses(&mut pending, i + 1, i as i64);
        }
        assert_eq!(pending.len(), MAX_PENDING);
        assert_eq!(pending.last(), Some(&(MAX_PENDING as u64 + 5, MAX_PENDING as i64 - 1)));

        // A receipt waiting longer than max_lag is a problem in the node's health, and clears once covered.
        let dir = tempfile::tempdir().unwrap();
        let a = NodeAudit::new(None, dir.path().into(), None).with_witnesses(Some(w.clone()));
        let now = jiff::Timestamp::now().as_second();
        a.set_late(&[(5, now - 60)]);
        assert!(a.problems().is_empty());
        a.set_late(&[(5, now - MAX_LAG as i64 - 1), (6, now)]);
        assert!(a.problems()[0].contains("haven't cosigned a tree containing"), "{:?}", a.problems());
        a.set_late(&[]);
        assert!(a.problems().is_empty());

        let mut log = Log::new(1);
        for i in 0..5 {
            log.tree.push(format!("e{i}").as_bytes());
        }
        let verifier = log.signer.verifier();
        let cosigned = |log: &Log, size: u64, by: &[&CosignerKey]| {
            let mut note = Note::parse(&log.checkpoint(size)).unwrap();
            for k in by {
                note.sigs.push(k.cosign(&note.text, 1));
            }
            note.to_string()
        };
        let enc = |v: Vec<tree::Hash>| v.iter().map(|h| b64().encode(h)).collect::<Vec<_>>();
        for _ in 0..3 {
            log.tree.push(b"more");
        }
        let latest = Checkpoint::open(&log.checkpoint(8), &verifier).unwrap().0;
        let reply = |witnessed: Option<String>, proof: Vec<String>| l::AuditCheckpointReply {
            checkpoint: Some(log.checkpoint(8)),
            proof: vec![],
            log_key: verifier.to_string(),
            witnessed,
            witnessed_proof: proof,
        };
        // Cosigned by one of two, quorum 1, and contained in the latest tree: it vouches for 5.
        let r = reply(Some(cosigned(&log, 5, &[&w1])), enc(log.tree.consistency(5, 8).unwrap()));
        assert_eq!(witnessed(&w, &verifier, &latest, &r), Ok(5));
        // Quorum 2 needs both.
        let both = AuditConfig { quorum: Some(2), ..cfg.clone() }.witnesses().unwrap().unwrap();
        assert_eq!(witnessed(&both, &verifier, &latest, &r), Ok(0));
        // A cosignature by someone else, or none at all, vouches for nothing.
        let other = CosignerKey::from_seed("w1", &[9; 32]).unwrap();
        let r2 = reply(Some(cosigned(&log, 5, &[&other])), enc(log.tree.consistency(5, 8).unwrap()));
        assert_eq!(witnessed(&w, &verifier, &latest, &r2), Ok(0));
        assert_eq!(witnessed(&w, &verifier, &latest, &reply(None, vec![])), Ok(0));
        // A witnessed tree the latest doesn't contain (another history), or a larger one, is evidence.
        let mut fork = Log::new(1);
        for i in 0..5 {
            fork.tree.push(format!("other {i}").as_bytes());
        }
        let r3 = reply(Some(cosigned(&fork, 5, &[&w1])), enc(log.tree.consistency(5, 8).unwrap()));
        assert!(witnessed(&w, &verifier, &latest, &r3).unwrap_err().contains("doesn't contain"));
        for _ in 0..4 {
            fork.tree.push(b"x");
        }
        let r4 = reply(Some(cosigned(&fork, 9, &[&w1])), vec![]);
        assert!(witnessed(&w, &verifier, &latest, &r4).unwrap_err().contains("cosigned a tree of 9"));
    }

    #[test]
    fn a_stale_seq_carries_on_after_the_plane_s_last_but_never_reuses_one() {
        assert_eq!(after_stale(3, Some(7)), Ok(8));
        assert_eq!(after_stale(3, Some(3)), Ok(4));
        assert!(after_stale(3, Some(2)).is_err());
        assert!(after_stale(3, None).is_err());
        assert!(after_stale(3, Some(u64::MAX)).is_err());
    }

    #[tokio::test]
    async fn journaled_actions_leave_the_journal_only_once_a_batch_statement_has_a_receipt() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let a = NodeAudit::new(Some(NodeKey::from_seed(SEED)), dir.path().into(), None);
        for i in 0..(BATCH_MAX + 5) {
            a.note("call", &format!("tool:t/{i}"), "caller a@b; arguments 00");
        }
        // The log refuses: nothing leaves, and it isn't a problem until the oldest has waited too long.
        let sent = std::sync::Mutex::new(Vec::<(String, String)>::new());
        let refuse = |t: String, d: String| {
            sent.lock().unwrap().push((t, d));
            async { Err::<Option<u64>, String>("down".into()) }
        };
        assert_eq!(flush_with(&a, refuse).await, Err("down".into()));
        assert!(a.problems().is_empty());
        assert!(dir.path().join(SENDING).exists());
        // New actions go to a new journal while a batch is being sent.
        a.note("apply", "sync:x", "from n; version 1");
        // It takes them a batch per flush, BATCH_MAX at a time and in order, each its own statement; the file isn't
        // rewritten as it drains, only how far it got.
        sent.lock().unwrap().clear();
        let take = |t: String, d: String| {
            sent.lock().unwrap().push((t, d));
            async { Ok::<Option<u64>, String>(Some(1)) }
        };
        flush_with(&a, take).await.unwrap();
        let got = sent.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, format!("actions:{BATCH_MAX}"));
        let first: Action = serde_json::from_str(got[0].1.lines().next().unwrap()).unwrap();
        assert_eq!((first.verb.as_str(), first.target.as_str()), ("call", "tool:t/0"));
        assert!(dir.path().join(SENT).exists());
        sent.lock().unwrap().clear();
        flush_with(&a, take).await.unwrap();
        assert_eq!(sent.lock().unwrap()[0].0, "actions:5");
        assert!(sent.lock().unwrap()[0].1.contains(&format!("tool:t/{}", BATCH_MAX + 4)));
        assert!(!dir.path().join(SENDING).exists() && !dir.path().join(SENT).exists());
        // The next flush sends what came in meanwhile.
        sent.lock().unwrap().clear();
        flush_with(&a, take).await.unwrap();
        assert_eq!(sent.lock().unwrap()[0].0, "actions:1");
        assert!(sent.lock().unwrap()[0].1.contains("sync:x"));
        // Nothing left: nothing sent.
        sent.lock().unwrap().clear();
        flush_with(&a, take).await.unwrap();
        assert!(sent.lock().unwrap().is_empty());

        // A torn line is sent as it is, never dropped, and doesn't stop the journal.
        std::fs::write(dir.path().join(JOURNAL), b"{\"at\":1,\xff\n").unwrap();
        flush_with(&a, take).await.unwrap();
        assert_eq!(sent.lock().unwrap()[0].0, "actions:1");

        // Actions that couldn't be journaled are a problem until a statement says so.
        *a.dropped.lock().unwrap() = Some(Dropped { count: 3, first: 1, last: 2, why: "disk".into() });
        assert!(
            a.problems()[0].contains("3 actions this node took for others couldn't be journaled"),
            "{:?}",
            a.problems()
        );
        sent.lock().unwrap().clear();
        flush_with(&a, take).await.unwrap();
        assert_eq!(sent.lock().unwrap()[0].0, "dropped:3");
        assert!(a.problems().is_empty());

        // A backlog older than BACKLOG_LAG is a problem, cleared once it's recorded.
        let old = Action { at: jiff::Timestamp::now().as_second() - BACKLOG_LAG - 1, ..first };
        std::fs::write(dir.path().join(JOURNAL), format!("{}\n", serde_json::to_string(&old).unwrap())).unwrap();
        assert!(flush_with(&a, refuse).await.is_err());
        assert!(a.problems()[0].contains("haven't been recorded in the audit log"), "{:?}", a.problems());
        flush_with(&a, take).await.unwrap();
        assert!(a.problems().is_empty());

        // Without a log to record into, the journal is dropped.
        a.note("call", "tool:t/x", "");
        flush_with(&a, |_, _| async { Ok::<Option<u64>, String>(None) }).await.unwrap();
        assert!(!dir.path().join(SENDING).exists() && !dir.path().join(JOURNAL).exists());
        // Argument hashes are keyed with the node's own key: stable for the node, unlike the plain hash.
        let h = a.args_hash("type", &serde_json::json!({"text": "hunter2"}));
        assert_eq!(h, a.args_hash("type", &serde_json::json!({"text": "hunter2"})));
        assert_ne!(h, crate::gate::args_hash("type", &serde_json::json!({"text": "hunter2"})));
        let again = NodeAudit::new(Some(NodeKey::from_seed(SEED)), dir.path().into(), None);
        assert_eq!(again.args_hash("type", &serde_json::json!({"text": "hunter2"})), h);
        // Without a key, nothing is journaled.
        let keyless = NodeAudit::new(None, dir.path().into(), None);
        keyless.note("call", "tool:t/y", "");
        assert!(!dir.path().join(JOURNAL).exists());
    }

    #[test]
    fn a_long_detail_is_cut_with_a_hash_of_the_whole() {
        assert_eq!(fit_detail("short"), "short");
        let long = "é".repeat(5000);
        let cut = fit_detail(&long);
        assert!(cut.len() <= MAX_DETAIL, "{}", cut.len());
        assert!(cut.ends_with(&format!("(sha256 {})", hex::encode(Sha256::digest(long.as_bytes())))));
    }

    #[test]
    fn the_state_and_receipts_are_kept() {
        let home = tempfile::tempdir().unwrap();
        let a = audit(home.path());
        let s = State { seq: 4, log_key: Some("k".into()), size: 9, root: Some("r".into()), pending: vec![] };
        a.save(&s).unwrap();
        assert_eq!(audit(home.path()).load().unwrap(), s);
        let st = statement(1, "d");
        let r = Log::new(1).append(&entry_for(&st, b"s"), 0);
        a.keep_receipt(&st, &r, None).unwrap();
        a.keep_receipt(&st, &r, None).unwrap();
        let kept = std::fs::read_to_string(dir(home.path()).join("receipts.jsonl")).unwrap();
        assert_eq!(kept.lines().count(), 2);
        assert!(audit(home.path()).sign_key().is_some());
        // Evidence stays; a notice clears.
        a.set_notice(Some("older control plane".into()));
        a.set_evidence("the log shrank");
        a.set_notice(None);
        assert_eq!(a.problems(), vec![format!("the log shrank. {RECOVER}")]);
    }
}
