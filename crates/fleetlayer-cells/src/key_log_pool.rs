//! The key log pool (`docs/cells.md`, "Listing the key logs with witnesses"): key-log keys made before the cells that
//! will use them, so the witnesses can be told about every cell's key log ahead of time without the list telling anyone
//! how many cells there are.
//!
//! The provisioner keeps the unused keys' secrets in a file of its own on its volume and publishes every key it ever
//! made, as a C2SP `logs/v0` list that witnesses read. The list holds only verifier keys, each named by its log's
//! origin (`fleetlayer-keys-v2/<16 hex of its key's SHA-256>`): never a cell or a plane. It's sorted by origin, never
//! loses a key, and grows only in whole blocks, to at least `floor` keys and always `headroom` unused ones, so its size
//! says only how many cells there could be, to within a block.
//!
//! A new cell takes an unused key that's already listed, preferring keys listed for at least `settle_secs` so the
//! witnesses have read the list. Before it's handed out, each witness is asked to cosign the key's empty tree: one that
//! already holds a bigger tree for it means the key was used outside any cell, so the pool's secrets have leaked. The
//! whole pool is then burnt (every unused key is dropped, never handed out, and a new block made), and the provisioner's
//! heartbeat fails until someone looks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::provision::Server;

/// The provisioner's `key_log_pool:` settings.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// The fewest keys the list ever holds.
    #[serde(default = "default_floor")]
    pub floor: usize,
    /// The list grows by whole blocks of this many keys.
    #[serde(default = "default_block")]
    pub block: usize,
    /// The fewest unused keys kept ready.
    #[serde(default = "default_headroom")]
    pub headroom: usize,
    /// How long a new key waits before it's handed out, so the witnesses have read the list (in seconds).
    #[serde(default = "default_settle")]
    pub settle_secs: u64,
    /// Each log's daily add-checkpoint allowance in the list: a control plane asks for a cosignature at most once a
    /// minute.
    #[serde(default = "default_qpd")]
    pub qpd: u32,
    /// How the witnesses' operators reach whoever runs this provisioner.
    pub contact: String,
}

fn default_floor() -> usize {
    1000
}
fn default_block() -> usize {
    100
}
fn default_headroom() -> usize {
    100
}
fn default_settle() -> u64 {
    3600
}
fn default_qpd() -> u32 {
    1440
}

impl Settings {
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.block > 0, "provisioner.key_log_pool.block is 0");
        anyhow::ensure!(
            self.headroom > 0 && self.headroom <= self.floor,
            "provisioner.key_log_pool.headroom must be between 1 and floor"
        );
        anyhow::ensure!(self.qpd > 0, "provisioner.key_log_pool.qpd is 0");
        anyhow::ensure!(
            !self.contact.trim().is_empty() && !self.contact.contains('\n'),
            "provisioner.key_log_pool.contact must be one line"
        );
        Ok(())
    }
}

/// One key the provisioner made.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
struct Unused {
    secret: String,
    /// When it was made (unix seconds).
    made: i64,
    /// The cell it's being handed to, until that cell's Secret holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cell: Option<String>,
}

/// What's kept on the volume: the unused keys' secrets (private), and every key's verifier line (public).
#[derive(Debug, Default, Deserialize, Serialize)]
struct State {
    /// By origin.
    unused: BTreeMap<String, Unused>,
    /// Every verifier line ever listed, by origin.
    listed: BTreeMap<String, String>,
    /// The last time the pool was burnt, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    burnt: Option<Burnt>,
    /// How many unused keys past `headroom` the next growth waits for, drawn afresh after each: so the moment the list
    /// grows doesn't give away exactly how many keys are in use.
    #[serde(default)]
    jitter: usize,
    /// A second used key within a day of a burn: the leak goes on, so no key is handed out until someone unfreezes
    /// the pool (`fleetlayer-cells key-log-pool-unfreeze`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frozen: Option<Burnt>,
    /// Keys a burn withdrew while they were being handed to a cell, by origin: the renewal pass checks that cell's
    /// Secret didn't get one anyway.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    withdrawn: BTreeMap<String, String>,
    /// Cells holding a key the pool burnt, by origin: named by the heartbeat until their Secret holds another key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    exposed: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Burnt {
    pub at: i64,
    pub origin: String,
    pub witness: String,
}

/// The pool's file, beside the provisioner's log.
pub const FILE: &str = "key-log-pool.json";

/// Made beside the pool file at its first growth and never removed: a missing pool file then means a lost one.
pub const MARKER: &str = "key-log-pool.made";

/// Written (by `fleetlayer-cells key-log-pool-unfreeze`) to unfreeze the pool at the next renewal pass.
pub const UNFREEZE: &str = "key-log-pool.unfreeze";

/// What the provisioner's log calls a growth of the pool.
pub const MADE_EVENT: &str = "key-log-pool";

/// The pool, kept in one file (mode 0600) beside the provisioner's log.
pub struct Pool {
    path: PathBuf,
    settings: Settings,
    state: State,
}

/// With a pool, every witness is reached over https (or on loopback): a witness's "409 0" is unsigned, so over plain
/// HTTP anyone on the path could hide a used key.
pub fn check_witnesses(witnesses: &[crate::witnesses::Witness]) -> anyhow::Result<()> {
    for w in witnesses {
        let loopback = ["http://127.0.0.1", "http://localhost", "http://[::1]"]
            .iter()
            .any(|l| w.url.strip_prefix(l).is_some_and(|r| r.is_empty() || r.starts_with([':', '/'])));
        anyhow::ensure!(
            w.url.starts_with("https://") || loopback,
            "provisioner.key_log_witnesses {:?}: with key_log_pool every witness is https:// (or on loopback)",
            w.url
        );
    }
    Ok(())
}

/// A key handed to a cell.
#[derive(Debug, Clone, PartialEq)]
pub struct Taken {
    pub origin: String,
    pub secret: String,
    /// Listed for `settle_secs` already: every witness should know its log by now.
    pub settled: bool,
}

/// A random number below `n` (0 when n is 0).
fn random_below(n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    (u64::from_le_bytes(crate::provision::random_bytes(8).try_into().expect("8 bytes")) % n as u64) as usize
}

/// A key's origin and verifier line, from its secret: what the cell's control plane will sign with.
pub fn verifier(secret: &str) -> (String, String) {
    let signer = fleetlayer_tlog::key_leaf::log_signer(secret.trim().as_bytes());
    let v = signer.verifier();
    (v.name.clone(), v.to_string())
}

impl Pool {
    /// Opens the pool in `dir`. `made_before`: the provisioner's log shows it made keys before. Then, or with the
    /// marker file there, a missing pool file is lost, not new: starting afresh would list fewer keys than before,
    /// leaving out the running cells' ones.
    pub fn open(dir: &Path, settings: Settings, made_before: bool) -> anyhow::Result<Pool> {
        let path = dir.join(FILE);
        let made_before = made_before || dir.join(MARKER).exists();
        let state = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("reading {}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                anyhow::ensure!(
                    !made_before,
                    "{} is missing, but key log keys were made here before: restore it from the volume's backup \
                     rather than start a new, shorter list",
                    path.display()
                );
                State::default()
            }
            Err(e) => anyhow::bail!("reading {}: {e}", path.display()),
        };
        Ok(Pool { path, settings, state })
    }

    fn save(&self) -> anyhow::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = self.path.with_extension("json.tmp");
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(&serde_json::to_vec(&self.state)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &self.path)?;
        if let Some(dir) = self.path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }

    /// Makes keys until the list holds at least `floor` and there are `headroom` unused ones (plus a random part of a
    /// block, drawn after each growth), rounded up to a whole block. Answers how many it made.
    pub fn top_up(&mut self, now: i64) -> anyhow::Result<usize> {
        let s = &self.settings;
        let listed = self.state.listed.len();
        let free = self.state.unused.values().filter(|u| u.cell.is_none()).count();
        let want = s.floor.saturating_sub(listed).max((s.headroom + self.state.jitter).saturating_sub(free));
        if want == 0 {
            return Ok(0);
        }
        self.state.jitter = random_below(s.block);
        if let Some(dir) = self.path.parent() {
            let marker = dir.join(MARKER);
            if !marker.exists() {
                std::fs::write(&marker, b"")?;
                std::fs::File::open(dir)?.sync_all()?;
            }
        }
        let target = (listed + want).div_ceil(s.block) * s.block;
        let mut made = 0;
        while self.state.listed.len() < target {
            let secret = crate::provision::random(48);
            let (origin, vkey) = verifier(&secret);
            if self.state.listed.contains_key(&origin) {
                continue;
            }
            self.state.unused.insert(origin.clone(), Unused { secret, made: now, cell: None });
            self.state.listed.insert(origin, vkey);
            made += 1;
        }
        self.save()?;
        Ok(made)
    }

    /// The list witnesses read: `logs/v0`, then each key sorted by origin.
    pub fn list(&self) -> String {
        let mut out = String::from("logs/v0\n");
        for vkey in self.state.listed.values() {
            out.push_str(&format!(
                "vkey {vkey}\nqpd {}\ncontact {}\n",
                self.settings.qpd,
                self.settings.contact.trim()
            ));
        }
        out
    }

    /// The key `cell` is being given: the one it was given before (a retried create), or an unused one, settled if
    /// any is. Kept marked as that cell's until [`Pool::given`].
    pub fn take(&mut self, cell: &str, now: i64) -> anyhow::Result<Option<Taken>> {
        let settled_at = now - self.settings.settle_secs as i64;
        let settled = |u: &Unused| self.settings.settle_secs > 0 && u.made <= settled_at;
        if let Some((o, u)) = self.state.unused.iter().find(|(_, u)| u.cell.as_deref() == Some(cell)) {
            return Ok(Some(Taken { origin: o.clone(), secret: u.secret.clone(), settled: settled(u) }));
        }
        let free: Vec<&String> = self.state.unused.iter().filter(|(_, u)| u.cell.is_none()).map(|(o, _)| o).collect();
        let old: Vec<&String> = free.iter().copied().filter(|o| self.state.unused[*o].made <= settled_at).collect();
        let from = if old.is_empty() { &free } else { &old };
        if from.is_empty() {
            return Ok(None);
        }
        let origin = from[random_below(from.len())].clone();
        let u = self.state.unused.get(&origin).expect("listed");
        let taken = Taken { origin: origin.clone(), secret: u.secret.clone(), settled: settled(u) };
        self.state.unused.get_mut(&origin).expect("listed").cell = Some(cell.to_string());
        self.save()?;
        Ok(Some(taken))
    }

    /// Whether `origin` is still unused and marked for `cell`: false once the pool was burnt (or the key was given).
    pub fn still_marked(&self, origin: &str, cell: &str) -> bool {
        self.state.unused.get(origin).is_some_and(|u| u.cell.as_deref() == Some(cell))
    }

    /// The cell's Secret now holds its key: the pool forgets the secret.
    pub fn given(&mut self, origin: &str) -> anyhow::Result<()> {
        if self.state.unused.remove(origin).is_some() {
            self.save()?;
        }
        Ok(())
    }

    /// A key was found used outside any cell: drop every unused key (none is ever handed out again), and make new
    /// ones. Keys already being handed to a cell are dropped too: that cell's create fails and takes a new one when
    /// retried.
    pub fn burn(&mut self, origin: &str, witness: &str, now: i64) -> anyhow::Result<usize> {
        for (o, u) in &self.state.unused {
            if let Some(cell) = &u.cell {
                self.state.withdrawn.insert(o.clone(), cell.clone());
            }
        }
        self.state.unused.clear();
        self.state.burnt = Some(Burnt { at: now, origin: origin.into(), witness: witness.into() });
        self.save()?;
        self.top_up(now)
    }

    pub fn burnt(&self) -> Option<&Burnt> {
        self.state.burnt.as_ref()
    }

    /// A second leak: burn what's left and hand nothing out until [`Pool::unfreeze`].
    pub fn freeze(&mut self, origin: &str, witness: &str, now: i64) -> anyhow::Result<()> {
        let burnt = self.state.burnt.clone();
        self.burn(origin, witness, now)?;
        self.state.burnt = burnt;
        self.state.frozen = Some(Burnt { at: now, origin: origin.into(), witness: witness.into() });
        self.save()
    }

    pub fn frozen(&self) -> Option<&Burnt> {
        self.state.frozen.as_ref()
    }

    /// Someone dealt with the leak: start a fresh set of keys (the old ones are never handed out) and hand out again.
    pub fn unfreeze(&mut self, now: i64) -> anyhow::Result<usize> {
        let Some(f) = self.state.frozen.take() else { return Ok(0) };
        self.burn(&f.origin, "unfreeze", now)
    }

    /// The burnt keys whose cell's Secret is to be checked, as (origin, cell): withdrawn ones, and exposed ones
    /// until they're replaced.
    pub fn withdrawn(&self) -> Vec<(String, String)> {
        let both = self.state.withdrawn.iter().chain(&self.state.exposed);
        both.map(|(o, c)| (o.clone(), c.clone())).collect()
    }

    /// The cell's Secret was checked: it still holds the burnt key `origin`, or not.
    pub fn checked_withdrawn(&mut self, origin: &str, cell: &str, holds: bool) -> anyhow::Result<()> {
        self.state.withdrawn.remove(origin);
        if holds {
            self.state.exposed.insert(origin.to_string(), cell.to_string());
        } else {
            self.state.exposed.remove(origin);
        }
        self.save()
    }

    /// Keys marked for a cell, for the renewal pass to finish handing over.
    pub fn being_given(&self) -> Vec<(String, String, String)> {
        let unused = self.state.unused.iter();
        unused.filter_map(|(o, u)| u.cell.clone().map(|c| (o.clone(), c, u.secret.clone()))).collect()
    }

    /// The cell already had a key of its own (a retried create of a cell made before): the key goes back to unused.
    pub fn release(&mut self, origin: &str) -> anyhow::Result<()> {
        if let Some(u) = self.state.unused.get_mut(origin) {
            u.cell = None;
            self.save()?;
        }
        Ok(())
    }

    pub fn listed(&self) -> usize {
        self.state.listed.len()
    }

    #[cfg(test)]
    fn is_listed(&self, origin: &str) -> bool {
        self.state.listed.contains_key(origin)
    }
}

/// What a witness knows of a key's log.
#[derive(Debug, PartialEq)]
pub enum Seen {
    /// Nothing, or only its empty tree.
    Empty,
    /// A tree of this size: someone holding the secret used it.
    Used(u64),
}

/// The most of a witness's answer that's read.
const ANSWER_MAX: usize = 4096;

/// Asks a witness to cosign the key's empty tree. A 409 with a bigger size means the key was used. A cosignature
/// (checked against the witness's key) or a 409 with size 0 means it wasn't. A 404, an unknown log, counts as unused
/// only for a key too new for the witness to have read: for a settled key it's an error, since it may be a wrong
/// address that would quietly turn the check off.
pub async fn ask_witness(
    http: &reqwest::Client,
    w: &crate::witnesses::Witness,
    secret: &str,
    settled: bool,
) -> anyhow::Result<Seen> {
    let url = w.url.trim_end_matches('/');
    let witness = fleetlayer_tlog::Cosigner::parse(&w.key).map_err(|e| anyhow::anyhow!("{url}'s key: {e}"))?;
    let signer = fleetlayer_tlog::key_leaf::log_signer(secret.trim().as_bytes());
    let checkpoint = fleetlayer_tlog::Checkpoint {
        origin: signer.name.clone(),
        size: 0,
        root: fleetlayer_tlog::tree::empty_root(),
        extensions: vec![],
    };
    let note = checkpoint.sign(&signer).map_err(|e| anyhow::anyhow!("{e}"))?;
    let body = fleetlayer_tlog::cosign::add_checkpoint_body(0, &[], &note).map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut r = http.post(format!("{url}/add-checkpoint")).body(body).send().await?;
    let status = r.status();
    let mut bytes = vec![];
    while let Some(chunk) = r.chunk().await? {
        bytes.extend_from_slice(&chunk[..chunk.len().min(ANSWER_MAX - bytes.len())]);
        if bytes.len() >= ANSWER_MAX {
            break;
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    match status.as_u16() {
        200 => {
            let sigs = fleetlayer_tlog::cosign::read_cosignatures(&text).map_err(|e| anyhow::anyhow!("{url}: {e}"))?;
            anyhow::ensure!(
                sigs.iter().any(|sig| witness.check(&checkpoint.text(), sig).is_some()),
                "{url} answered 200 without its own cosignature of the empty tree"
            );
            Ok(Seen::Empty)
        }
        404 if !settled => Ok(Seen::Empty),
        404 => anyhow::bail!("{url} doesn't know a log listed long enough ago that it should (is the list read?)"),
        409 => {
            let size: u64 = text
                .lines()
                .next()
                .and_then(|l| l.trim().parse().ok())
                .ok_or_else(|| anyhow::anyhow!("{url} answered 409 without a size"))?;
            Ok(if size == 0 { Seen::Empty } else { Seen::Used(size) })
        }
        s => anyhow::bail!("{url} answered {s}"),
    }
}

/// How long the provisioner's heartbeat fails after the pool was burnt.
const BURNT_ALERT_SECS: i64 = 24 * 3600;

fn locked(server: &Server) -> Option<std::sync::MutexGuard<'_, Pool>> {
    server.pool.as_ref().map(|p| p.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The key-log secret a new cell gets, checked unused at every witness: None without a pool, or when the cell's
/// Secret already exists (a retried create: it keeps the key it has). Err is the reason to refuse the create for now.
pub async fn key_for(server: &Server, cell: &str) -> Result<Option<(String, String)>, String> {
    let now = jiff::Timestamp::now().as_second();
    let taken = match locked(server) {
        None => return Ok(None),
        Some(p) if p.frozen().is_some() => {
            return Err(
                "the key log pool is frozen after a second leak: it hands out no key until it's unfrozen".into()
            );
        }
        Some(mut p) => p.take(cell, now).map_err(|e| format!("the key log pool: {e:#}"))?,
    };
    let Some(Taken { origin, secret, settled }) = taken else {
        return Err("the key log pool has no unused key".into());
    };
    // A cell made before keeps its key: never ask the witnesses about a key its control plane already uses.
    let secrets: kube::Api<k8s_openapi::api::core::v1::Secret> =
        kube::Api::namespaced(server.client.clone(), &crate::config::namespace(cell));
    match secrets.get_opt(crate::render::SECRETS).await {
        Ok(Some(s)) => {
            handed_over(server, &origin, key_held(&s).as_deref(), &secret);
            return Ok(None);
        }
        Ok(None) => {}
        Err(e) => return Err(format!("reading the cell's Secret: {e}")),
    }
    for w in &server.settings.key_log_witnesses {
        match ask_witness(&server.http, w, &secret, settled).await {
            Ok(Seen::Empty) => {}
            Ok(Seen::Used(size)) => {
                used(server, &origin, &w.url, size, now);
                return Err("a key in the key log pool was used outside any cell: ask again".into());
            }
            Err(e) => return Err(format!("couldn't check a key with a witness: {e:#}")),
        }
    }
    // A burn while the witnesses were asked withdrew the key.
    match locked(server) {
        Some(p) if p.still_marked(&origin, cell) => Ok(Some((origin, secret))),
        _ => Err("the key log pool was burnt while the key was checked: ask again".into()),
    }
}

/// Whether `origin` is still marked for `cell`: checked again just before the cell's Secret is written.
pub fn still_marked(pool: &std::sync::Mutex<Pool>, origin: &str, cell: &str) -> bool {
    pool.lock().unwrap_or_else(|e| e.into_inner()).still_marked(origin, cell)
}

/// A key a witness holds a tree for: the pool's secrets leaked. Burn the pool; if it was burnt within the day already,
/// the leak goes on, so freeze it too until someone acts.
fn used(server: &Server, origin: &str, witness: &str, size: u64, now: i64) {
    tracing::error!(origin, witness, size, "a key log pool key was used outside any cell");
    let Some(mut p) = locked(server) else { return };
    let again = p.burnt().is_some_and(|b| now - b.at < BURNT_ALERT_SECS);
    let _ = server.log.append(serde_json::json!({
        "event": "key-log-pool-burnt", "origin": origin, "witness": witness, "size": size, "burnt_again": again,
    }));
    let r = if again { p.freeze(origin, witness, now) } else { p.burn(origin, witness, now).map(|_| ()) };
    if let Err(e) = r {
        tracing::error!("the key log pool: {e:#}");
    }
}

fn key_held(s: &k8s_openapi::api::core::v1::Secret) -> Option<String> {
    s.data.as_ref().and_then(|d| d.get(crate::render::KEY_LOG_KEY)).map(|b| String::from_utf8_lossy(&b.0).to_string())
}

/// The cell's Secret holds its key now, or another one it already had: either way the pool forgets this one's cell.
pub fn handed_over(server: &Server, origin: &str, holds: Option<&str>, secret: &str) {
    if let Some(mut p) = locked(server) {
        let r = if holds.map(str::trim) == Some(secret.trim()) { p.given(origin) } else { p.release(origin) };
        if let Err(e) = r {
            tracing::error!("the key log pool: {e:#}");
        }
    }
}

/// At each renewal pass: top the list up, and finish handing over keys a crash left marked for a cell.
pub async fn renew(server: &Server) -> anyhow::Result<()> {
    let now = jiff::Timestamp::now().as_second();
    let pending = match locked(server) {
        None => return Ok(()),
        Some(mut p) => {
            let unfreeze = p.path.with_file_name(UNFREEZE);
            if unfreeze.exists() {
                let made = p.unfreeze(now)?;
                server.log.append(serde_json::json!({ "event": "key-log-pool-unfrozen", "made": made }))?;
                std::fs::remove_file(&unfreeze)?;
            }
            let made = p.top_up(now)?;
            if made > 0 {
                server.log.append(serde_json::json!({ "event": MADE_EVENT, "made": made, "listed": p.listed() }))?;
            }
            (p.being_given(), p.withdrawn())
        }
    };
    let (pending, withdrawn) = pending;
    let mut failed = vec![];
    // A burn between create_cell's last check and its write can still leave a burnt key in a cell's Secret.
    for (origin, cell) in withdrawn {
        let secrets: kube::Api<k8s_openapi::api::core::v1::Secret> =
            kube::Api::namespaced(server.client.clone(), &crate::config::namespace(&cell));
        match secrets.get_opt(crate::render::SECRETS).await {
            Ok(s) => {
                let holds = s.as_ref().and_then(key_held).is_some_and(|k| verifier(&k).0 == origin);
                if holds {
                    tracing::error!(cell, origin, "a cell holds a key log key the pool burnt: replace its key");
                }
                if let Some(mut p) = locked(server) {
                    p.checked_withdrawn(&origin, &cell, holds)?;
                }
            }
            Err(e) => failed.push(format!("{cell}: {e}")),
        }
    }
    for (origin, cell, secret) in pending {
        let secrets: kube::Api<k8s_openapi::api::core::v1::Secret> =
            kube::Api::namespaced(server.client.clone(), &crate::config::namespace(&cell));
        match secrets.get_opt(crate::render::SECRETS).await {
            Ok(Some(s)) => handed_over(server, &origin, key_held(&s).as_deref(), &secret),
            Ok(None) => {}
            Err(e) => failed.push(format!("{cell}: {e}")),
        }
    }
    anyhow::ensure!(failed.is_empty(), "handing over key log keys failed for {}", failed.join("; "));
    Ok(())
}

/// What the heartbeat reports: a freeze until it's lifted, a burn for a day, and each cell holding a burnt key until it
/// holds another.
pub fn problem(server: &Server) -> Option<String> {
    let p = locked(server)?;
    let now = jiff::Timestamp::now().as_second();
    let mut out = vec![];
    if let Some(f) = p.frozen() {
        out.push(format!(
            "the key log pool is frozen: {} held a tree for {} within a day of a burn, so the leak goes on; no cell \
             can be made until it's dealt with and `fleetlayer-cells key-log-pool-unfreeze` is run",
            f.witness, f.origin
        ));
    } else if let Some(b) = p.burnt().filter(|b| now - b.at < BURNT_ALERT_SECS) {
        out.push(format!(
            "the key log pool was burnt: {} already held a tree for {}, so the pool's secrets leaked; every unused key \
             was dropped",
            b.witness, b.origin
        ));
    }
    for cell in p.state.exposed.values() {
        out.push(format!("the cell {cell} holds a key log key the pool burnt: replace its key log key"));
    }
    (!out.is_empty()).then(|| out.join("; "))
}

/// `fleetlayer-cells key-log-pool-unfreeze`: asks the running provisioner to unfreeze its pool at its next pass.
pub fn ask_unfreeze(dir: &Path) -> anyhow::Result<()> {
    std::fs::write(dir.join(UNFREEZE), b"")?;
    Ok(())
}

/// `GET /v1/key-logs`: the list, for anyone (it's public data); 404 without a pool.
pub fn answer(server: &Server) -> axum::response::Response {
    use axum::response::IntoResponse;
    match locked(server) {
        Some(p) => ([(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], p.list()).into_response(),
        None => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings { floor: 10, block: 4, headroom: 3, settle_secs: 60, qpd: 1440, contact: "ops@example.com".into() }
    }

    fn open(d: &Path, s: Settings) -> Pool {
        Pool::open(d, s, false).unwrap()
    }

    #[test]
    fn the_list_is_padded_to_whole_blocks_and_never_shrinks() {
        let d = tempfile::tempdir().unwrap();
        let mut p = open(d.path(), settings());
        assert_eq!(p.top_up(0).unwrap(), 12, "the floor of 10, rounded up to blocks of 4");
        let mut given = 0;
        // Growth comes once unused keys fall below headroom plus a random part of a block: always in whole blocks.
        for i in 0..40 {
            let t = p.take(&format!("acme-{i}"), 100).unwrap().unwrap();
            p.given(&t.origin).unwrap();
            given += 1;
            let before = p.listed();
            p.top_up(100).unwrap();
            assert!(p.listed().is_multiple_of(4));
            assert!(p.listed() - given >= 3, "headroom kept");
            assert!(p.listed() >= before, "never shrinks");
        }
        let list = p.list();
        assert!(list.starts_with("logs/v0\nvkey fleetlayer-keys-v2/"), "{list}");
        assert_eq!(list.matches("\nqpd 1440\ncontact ops@example.com\n").count(), p.listed());
        let origins: Vec<&str> = list.lines().filter_map(|l| l.strip_prefix("vkey ")).collect();
        let mut sorted = origins.clone();
        sorted.sort();
        assert_eq!(origins, sorted, "sorted by origin, so the order says nothing about when a key was made or used");
        assert!(!list.contains("acme-") && !list.contains(&p.state.unused.values().next().unwrap().secret));
    }

    #[test]
    fn the_growth_trigger_moves() {
        let d = tempfile::tempdir().unwrap();
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..40 {
            let mut p = open(d.path(), Settings { block: 50, ..settings() });
            p.state = State::default();
            p.top_up(0).unwrap();
            seen.insert(p.state.jitter);
        }
        assert!(seen.len() > 1, "drawn afresh after each growth: {seen:?}");
        assert!(seen.iter().all(|j| *j < 50));
    }

    #[test]
    fn a_key_is_its_control_planes_and_goes_to_one_cell() {
        let d = tempfile::tempdir().unwrap();
        let mut p = open(d.path(), settings());
        p.top_up(0).unwrap();
        let t = p.take("acme", 100).unwrap().unwrap();
        assert!(t.settled);
        assert_eq!(verifier(&t.secret).0, t.origin);
        assert_eq!(fleetlayer_tlog::key_leaf::log_signer(t.secret.as_bytes()).name, t.origin);
        assert_eq!(p.take("acme", 100).unwrap().unwrap(), t, "a retried create gets the same key");
        assert!(p.still_marked(&t.origin, "acme") && !p.still_marked(&t.origin, "other"));
        let again = open(d.path(), settings());
        assert_eq!(again.being_given(), [(t.origin.clone(), "acme".to_string(), t.secret.clone())], "kept on restart");
        assert_ne!(p.take("other", 100).unwrap().unwrap().origin, t.origin);
        p.given(&t.origin).unwrap();
        assert!(p.is_listed(&t.origin) && !p.still_marked(&t.origin, "acme"));
        let mode =
            std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(d.path().join(FILE)).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_lost_pool_file_stops_the_provisioner_rather_than_shorten_the_list() {
        let d = tempfile::tempdir().unwrap();
        let e = Pool::open(d.path(), settings(), true).err().unwrap().to_string();
        assert!(e.contains("restore it"), "{e}");
        let mut p = open(d.path(), settings());
        p.top_up(0).unwrap();
        assert_eq!(Pool::open(d.path(), settings(), true).unwrap().listed(), 12);
        std::fs::remove_file(d.path().join(FILE)).unwrap();
        let e = Pool::open(d.path(), settings(), false).err().unwrap().to_string();
        assert!(e.contains("restore it"), "the marker remembers it even when the log was rotated: {e}");
    }

    #[test]
    fn settled_keys_go_first() {
        let d = tempfile::tempdir().unwrap();
        let mut p = open(d.path(), settings());
        p.top_up(0).unwrap();
        let mut fresh = open(d.path(), Settings { floor: 13, ..settings() });
        fresh.top_up(1000).unwrap();
        for i in 0..12 {
            let t = fresh.take(&format!("c{i}"), 1030).unwrap().unwrap();
            assert!(t.settled && fresh.state.unused[&t.origin].made == 0, "an old key while any is left");
        }
        let t = fresh.take("c12", 1030).unwrap().unwrap();
        assert!(!t.settled && fresh.state.unused[&t.origin].made == 1000, "then a fresh one rather than none");
    }

    #[test]
    fn a_burnt_pool_never_hands_out_an_old_key() {
        let d = tempfile::tempdir().unwrap();
        let mut p = open(d.path(), settings());
        p.top_up(0).unwrap();
        let old: Vec<String> = p.state.unused.keys().cloned().collect();
        let marked = p.take("acme", 100).unwrap().unwrap();
        let made = p.burn(&old[0], "https://w.example", 50).unwrap();
        assert!(made >= 4 && made.is_multiple_of(4), "whole blocks more: every old key stays listed but unusable");
        assert!(!p.still_marked(&marked.origin, "acme"), "a key being handed over is withdrawn too");
        assert_eq!(p.burnt().unwrap().origin, old[0]);
        for i in 0..4 {
            let t = p.take(&format!("c{i}"), 5000).unwrap().unwrap();
            assert!(!old.contains(&t.origin));
        }
        assert_eq!(p.withdrawn(), [(marked.origin.clone(), "acme".to_string())], "its cell is checked later");
        p.checked_withdrawn(&marked.origin, "acme", true).unwrap();
        assert!(p.state.withdrawn.is_empty() && p.state.exposed[&marked.origin] == "acme");
        assert_eq!(p.withdrawn(), [(marked.origin.clone(), "acme".to_string())], "checked again until replaced");
        p.checked_withdrawn(&marked.origin, "acme", false).unwrap();
        assert!(p.withdrawn().is_empty() && p.state.exposed.is_empty());
    }

    #[test]
    fn the_pools_witnesses_are_reached_over_https() {
        let w = |url: &str| crate::witnesses::Witness { url: url.into(), key: String::new() };
        for ok in ["https://w.example", "http://127.0.0.1:8080", "http://localhost/w", "http://[::1]"] {
            check_witnesses(&[w(ok)]).unwrap();
        }
        for bad in ["http://w.example", "http://localhost.example", "http://127.0.0.10"] {
            assert!(check_witnesses(&[w(bad)]).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_second_leak_freezes_the_pool_until_someone_unfreezes_it() {
        let d = tempfile::tempdir().unwrap();
        let mut p = open(d.path(), settings());
        p.top_up(0).unwrap();
        let first = p.state.unused.keys().next().unwrap().clone();
        p.burn(&first, "https://w.example", 50).unwrap();
        let second = p.state.unused.keys().next().unwrap().clone();
        let before = p.listed();
        p.freeze(&second, "https://w.example", 60).unwrap();
        assert_eq!(p.frozen().unwrap().origin, second);
        assert_eq!(p.burnt().unwrap().origin, first, "the first burn stays on record");
        assert!(p.listed() > before, "what was left is burnt too");
        let reopened = open(d.path(), settings());
        assert!(reopened.frozen().is_some(), "kept across a restart");
        let left: Vec<String> = p.state.unused.keys().cloned().collect();
        let made = p.unfreeze(5000).unwrap();
        assert!(made > 0 && p.frozen().is_none());
        assert!(p.state.unused.keys().all(|o| !left.contains(o)), "a fresh set, nothing from the frozen pool");
    }

    #[tokio::test]
    async fn a_witness_that_holds_a_tree_for_a_key_shows_it_was_used() {
        use axum::http::StatusCode;
        let witness = fleetlayer_tlog::CosignerKey::from_seed("w.example", &[7; 32]).unwrap();
        // A witness answering with the cosignature of the key made from `seed`.
        let cosign = |seed: u8| {
            move |body: String| async move {
                let k = fleetlayer_tlog::CosignerKey::from_seed("w.example", &[seed; 32]).unwrap();
                let (_, _, note, _) = fleetlayer_tlog::cosign::read_add_checkpoint(&body).unwrap();
                (StatusCode::OK, format!("{}\n", k.cosign(&note.text, 1).line()))
            }
        };
        let app = axum::Router::new()
            .route("/fresh/add-checkpoint", axum::routing::post(cosign(7)))
            .route("/forged/add-checkpoint", axum::routing::post(cosign(8)))
            .route("/unknown/add-checkpoint", axum::routing::post(|| async { StatusCode::NOT_FOUND }))
            .route("/zero/add-checkpoint", axum::routing::post(|| async { (StatusCode::CONFLICT, "0\n") }))
            .route("/used/add-checkpoint", axum::routing::post(|| async { (StatusCode::CONFLICT, "7\n") }))
            .route("/long/add-checkpoint", axum::routing::post(|| async { (StatusCode::CONFLICT, "é".repeat(5000)) }))
            .route("/down/add-checkpoint", axum::routing::post(|| async { StatusCode::BAD_GATEWAY }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let http = reqwest::Client::new();
        let secret = crate::provision::random(48);
        let w =
            |path: &str| crate::witnesses::Witness { url: format!("{at}/{path}"), key: witness.cosigner().to_string() };
        for (path, settled, want) in [
            ("fresh", true, Seen::Empty),
            ("unknown", false, Seen::Empty),
            ("zero/", true, Seen::Empty),
            ("used", true, Seen::Used(7)),
        ] {
            assert_eq!(ask_witness(&http, &w(path), &secret, settled).await.unwrap(), want, "{path}");
        }
        for (path, why) in [
            ("forged", "without its own cosignature"),
            ("unknown", "doesn't know a log"),
            ("long", "without a size"),
            ("down", "answered 502"),
        ] {
            let e = ask_witness(&http, &w(path), &secret, true).await.unwrap_err().to_string();
            assert!(e.contains(why), "{path}: {e}");
        }
    }
}
