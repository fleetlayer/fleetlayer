//! Workload tokens: short-lived JWTs about a node, for OpenBao's JWT login (or a cloud's workload federation), so no
//! long-lived token for those sits on an agent's machine (`docs/guides/openbao.md`). Off unless `workload:` is set.
//!
//! - **The node's key.** A node signs every request with its own Ed25519 key (`fleetlayer_secrets::workload`). The
//!   key is pinned here only after a person confirms it with their passkey on `/workload/confirm`, seeing the node's
//!   name and the key's fingerprint, as an admin of the tenant it's pinned in (the token's subject names that tenant's
//!   ID). A new key for a node, or the same node name again, needs that confirmation again; the old pin goes.
//! - **A token.** `POST /workload/token` (a form: `request`, `signature`) with a request signed by a pinned key,
//!   fresh for a minute and never seen before (its nonce), for one of the configured audiences. The control plane is
//!   asked only whether it says no (the node was removed, or the policy refuses `read` on `service:workload/<aud>`);
//!   it can't make this sign anything it wouldn't.
//! - **Keys.** Workload tokens are signed with keys of their own (`workload/keys/`, rotated like the ID-token keys),
//!   published at `/workload/jwks`, with `typ: workload+jwt`, so the key behind people's ID tokens can't make one, nor
//!   an ID token pass for one. An audience may not be a people client's name.
//!
//! Tokens never appear in logs or errors.

use fleetlayer_web::MESSAGE_SLOT;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use fleetlayer_secrets::workload as wl;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::keys::Keys;
use crate::store::now_ms;
use crate::web::{App, Mark, bad, esc, page, page_with, random};

pub mod devices;
pub mod messages_keys;
pub mod owners;
pub mod puts;
pub mod waiting;

/// A pending enrolment waits this long for a person after the node last asked. A node whose key isn't confirmed asks
/// again every ten minutes (the node's `anchoring` pass), so it stays listed at `/workload/confirm` while it runs.
const ENROL_MS: i64 = 30 * 60_000;
/// However often a node asks again, its request lapses this long after it first asked: one source can't hold the
/// waiting slots for ever (hosted audit, sc-11713). The node's next ask starts a new one.
const ENROL_LIFE_MS: i64 = 24 * 60 * 60_000;
/// Confirming needs a passkey used this recently.
const CONFIRM_FRESH_MS: i64 = 10 * 60_000;
/// At most this many enrolments wait at once.
pub(crate) const PENDING_MAX: usize = 200;
/// Signed enrolments a minute: from one address, for one node name, and from anywhere (a backstop). Only requests
/// whose signature checks out count, so junk can't use them up.
const ENROL_PER_SOURCE: usize = 10;
const ENROL_PER_NODE: usize = 5;
const ENROL_PER_MINUTE: usize = 600;
/// At most this many enrolments wait for one node name.
const PENDING_PER_NODE: usize = 3;
/// At most this many nonces are remembered per key (two minutes' worth of its requests): one node can't crowd out
/// another.
const NONCES_PER_KID: usize = 1_000;
/// The longest a token may be asked to live.
pub const MAX_LIFETIME_SECS: i64 = 900;
/// How long a token for approved ask-each-time items lives: OpenBao doesn't check `jti`, so it can log in again until
/// it expires, and an approval lets the node read those paths for this long.
pub const APPROVED_SECS: i64 = 30;
/// How long this service's record of a person's passkey on an approval, and of the approvals used, is kept.
const STEPUP_KEPT_MS: i64 = 86_400_000;
/// An approval makes a token only this soon after the person's yes: their passkey here, or (for a device's
/// signature, whose time the device doesn't sign) the control plane's record of the decision.
const APPROVAL_FRESH_MS: i64 = 5 * 60_000;
/// A device's signature covers when the request was made: a request waits at most ten minutes for the person
/// (`fleetlayer secrets run --wait`), and its approval holds five more.
const DEVICE_REQUEST_FRESH_MS: i64 = 15 * 60_000;
/// How far ahead of this service's clock a request's time may be.
const CLOCK_SKEW_MS: i64 = 2 * 60_000;

/// One audience tokens may be made for, and how long they live.
#[derive(Debug, Clone, PartialEq)]
pub struct Audience {
    pub name: String,
    pub lifetime_secs: i64,
}

/// A node's key a person confirmed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pinned {
    pub node: String,
    pub public_key: String,
    /// The tenant's ID (what tokens name: a slug can change).
    pub tenant: String,
    pub confirmed_by: String,
    pub confirmed_at: i64,
    /// Which enrolment of the node the person confirmed (the control plane's, `workload_check`): a node enrolled
    /// again, or removed and added, needs a new confirmation.
    #[serde(default)]
    pub enrolment: String,
    /// The node's owner (a person by ID, `p_…`, never a handle someone else may take later; `team:<name>`; `tenant`) as
    /// the confirming admin saw it on the page
    /// and confirmed it with their passkey; None: nobody's, so the admins'. Never `confirmed_by`: an admin sets up
    /// other people's machines (sc-10322). Served only to signed requests from nodes of the same tenant (`owner`).
    #[serde(default)]
    pub owner: Option<String>,
    /// When that owner was confirmed (ms): nodes refuse an answer older than one they've seen.
    #[serde(default)]
    pub owner_at: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Pins {
    /// By the key's fingerprint.
    #[serde(default)]
    keys: BTreeMap<String, Pinned>,
    /// Each pinned node's newest binding of its sealing keys (`wl::Binding`), by its workload key's fingerprint: served
    /// only beside a current pin for that key.
    #[serde(default)]
    bindings: BTreeMap<String, StoredBinding>,
}

/// A node's sealing-key binding as it sent it: the encoded binding and its signature.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredBinding {
    pub binding: String,
    pub signature: String,
    pub at: i64,
}

/// An enrolment waiting for a person, kept in `enrolling.json` by the SHA-256 of its code (the link holds the code,
/// the file never does), so a restart (an update, a crash) doesn't drop a link someone is about to open (sc-9402).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Enrolling {
    node: String,
    public_key: String,
    kid: String,
    /// When the node asked: the person's passkey must be used after this.
    pub(crate) created: i64,
    expires: i64,
}

pub struct Workload {
    pub keys: Keys,
    pub audiences: Vec<Audience>,
    /// Proxies in front that append to X-Forwarded-For (`source`): none unless the config says, since with none in front
    /// the header is the client's own words (sc-11826).
    pub trusted_proxies: usize,
    /// Workload admins from the config (`workload: admins:`), `(tenant, person)`: beside `admins.json` (`admins.rs`).
    pub admins: Vec<(String, String)>,
    /// The control plane isn't trusted to vouch for nodes' keys (`workload: untrusted_control_plane:`, a hosted one):
    /// the list of nodes waiting ticks none by its word (sc-11680).
    pub untrusted_control_plane: bool,
    pins_file: PathBuf,
    pins: Mutex<Pins>,
    enrolling: Mutex<BTreeMap<String, Enrolling>>,
    enrolling_file: PathBuf,
    /// Nonces seen, per key, with when they can be forgotten.
    nonces: Mutex<HashMap<String, HashMap<String, i64>>>,
    /// When the last signed enrolments came: overall, per source address, per node name (the rate limits).
    enrolments: Mutex<Windows>,
    /// When the last sealing-key bindings came, overall and per source address.
    bindings_posted: Mutex<Windows>,
    /// When nodes last asked for a passkey's key (`puts::passkey_key`), overall and per source address.
    passkeys_asked: Mutex<Windows>,
    /// When the last phones' messages keys came (`messages_keys::post`), overall and per source address.
    messages_keys_posted: Mutex<Windows>,
    /// Approver devices' public keys, pinned when their person confirmed the fingerprints with their passkey here
    /// (`/stepup`), by the key's ID: what an approval's device signature is checked with, never the control plane's
    /// copy.
    approvers: Mutex<BTreeMap<String, ApproverPin>>,
    approvers_file: PathBuf,
    /// Approvals a person confirmed with their passkey here (`/stepup`), with the SHA-256 of the detail they saw.
    stepups: Mutex<BTreeMap<String, StepupRecord>>,
    stepups_file: PathBuf,
    /// Approvals a token was made for already, kept across restarts: each makes one.
    used: Mutex<BTreeMap<String, i64>>,
    used_file: PathBuf,
    /// A person's devices as readers of what her machines seal for her (`devices`, sc-10321).
    pub(crate) devices: devices::Store,
    /// The app schemes a device's add may send her back to (`workload: device_callbacks:`).
    pub device_callbacks: Vec<String>,
    /// Phones' messages keys, vouched for by their approver keys (`messages_keys`, sc-10486 stage 3).
    pub(crate) messages_keys: messages_keys::Store,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproverPin {
    pub tenant: String,
    pub person: String,
    /// The P-256 public key (uncompressed point), base64.
    pub sign_key: String,
    pub pinned_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepupRecord {
    pub tenant: String,
    pub person: String,
    /// What the step-up page showed (`stepup::view_sha`): who asked, to do what, on what, and the detail.
    pub shown_sha: String,
    pub at: i64,
}

/// Times of recent events, by key, for limits per minute.
#[derive(Default)]
struct Windows {
    all: std::collections::VecDeque<i64>,
    by: HashMap<String, std::collections::VecDeque<i64>>,
}

impl Windows {
    /// Count one event for each of `keys` (with its limit) and overall, if none is over; false (counting nothing) if
    /// one is.
    fn allow(&mut self, now: i64, keys: &[(String, usize)], overall: usize) -> bool {
        let fresh = |q: &mut std::collections::VecDeque<i64>| {
            while q.front().is_some_and(|t| *t <= now - 60_000) {
                q.pop_front();
            }
        };
        fresh(&mut self.all);
        self.by.retain(|_, q| {
            fresh(q);
            !q.is_empty()
        });
        if self.all.len() >= overall || keys.iter().any(|(k, max)| self.by.get(k).is_some_and(|q| q.len() >= *max)) {
            return false;
        }
        self.all.push_back(now);
        for (k, _) in keys {
            self.by.entry(k.clone()).or_default().push_back(now);
        }
        true
    }
}

impl Workload {
    /// The workload keys and pins under `<dir>/workload/`.
    pub fn open(dir: &std::path::Path, audiences: Vec<Audience>) -> anyhow::Result<Workload> {
        let wdir = dir.join("workload");
        let keys = Keys::load_or_make(&wdir)?;
        let pins_file = wdir.join("nodes.json");
        let pins = match std::fs::read(&pins_file) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", pins_file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Pins::default(),
            Err(e) => anyhow::bail!("{}: {e}", pins_file.display()),
        };
        let read = |f: &std::path::Path| -> anyhow::Result<Option<Vec<u8>>> {
            match std::fs::read(f) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => anyhow::bail!("{}: {e}", f.display()),
            }
        };
        let approvers_file = wdir.join("approvers.json");
        let stepups_file = wdir.join("stepups.json");
        let used_file = wdir.join("used-approvals.json");
        let approvers = match read(&approvers_file)? {
            Some(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", approvers_file.display()))?,
            None => BTreeMap::new(),
        };
        let stepups = match read(&stepups_file)? {
            Some(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", stepups_file.display()))?,
            None => BTreeMap::new(),
        };
        let enrolling_file = wdir.join("enrolling.json");
        // Only requests that lapse within 30 minutes: one that can't be read (an older format) is set aside and the
        // service starts without them, never stopping it from starting the way a bad pins file does.
        let mut enrolling: BTreeMap<String, Enrolling> = match read(&enrolling_file)? {
            Some(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                let aside = enrolling_file.with_extension("json.unreadable");
                tracing::warn!(
                    "{}: {e}; moved to {} and starting with no waiting enrolments",
                    enrolling_file.display(),
                    aside.display()
                );
                let _ = std::fs::rename(&enrolling_file, &aside);
                BTreeMap::new()
            }),
            None => BTreeMap::new(),
        };
        let now = now_ms();
        enrolling.retain(|_, x| x.expires > now);
        let used = match read(&used_file)? {
            Some(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", used_file.display()))?,
            None => BTreeMap::new(),
        };
        let devices = devices::Store::open(&wdir.join("devices.json"))?;
        let messages_keys = messages_keys::Store::open(&wdir.join("messages-keys.json"))?;
        Ok(Workload {
            devices,
            messages_keys,
            device_callbacks: vec!["ai.fleetlayer.mobile".into()],
            keys,
            audiences,
            approvers: Mutex::new(approvers),
            approvers_file,
            stepups: Mutex::new(stepups),
            stepups_file,
            used: Mutex::new(used),
            used_file,
            trusted_proxies: 0,
            admins: vec![],
            untrusted_control_plane: false,
            pins_file,
            pins: Mutex::new(pins),
            enrolling: Mutex::new(enrolling),
            enrolling_file,
            nonces: Mutex::new(HashMap::new()),
            enrolments: Mutex::new(Default::default()),
            bindings_posted: Mutex::new(Default::default()),
            passkeys_asked: Mutex::new(Default::default()),
            messages_keys_posted: Mutex::new(Default::default()),
        })
    }

    /// Whether an approver key may be pinned: an ID pinned already keeps its key and tenant.
    pub async fn can_pin_approver(&self, id: &str, tenant: &str, sign_key: &str) -> Result<(), String> {
        match self.approvers.lock().await.get(id) {
            Some(p) if p.sign_key != sign_key || p.tenant != tenant => Err(format!(
                "approver key {id} was confirmed here already with another key: remove the device and enrol it again"
            )),
            _ => Ok(()),
        }
    }

    /// Pin an approver device's key, as its person confirmed it here; never over another key with the same ID.
    pub async fn pin_approver(&self, id: &str, tenant: &str, person: &str, sign_key: &str) -> Result<(), String> {
        let mut a = self.approvers.lock().await;
        if let Some(p) = a.get(id) {
            if p.sign_key == sign_key && p.tenant == tenant {
                return Ok(());
            }
            return Err(format!("approver key {id} is pinned here already with another key"));
        }
        a.insert(
            id.to_string(),
            ApproverPin {
                tenant: tenant.into(),
                person: person.into(),
                sign_key: sign_key.into(),
                pinned_at: now_ms(),
            },
        );
        if let Err(e) = serde_json::to_vec_pretty(&*a)
            .map_err(anyhow::Error::from)
            .and_then(|b| crate::store::write_private(&self.approvers_file, &b))
        {
            tracing::error!("saving the approver keys: {e:#}");
            return Err("the approver key couldn't be saved".into());
        }
        Ok(())
    }

    /// Forget an approver key: its device was removed (or its person left), so it signs nothing here any more.
    pub async fn unpin_approver(&self, id: &str) {
        let mut a = self.approvers.lock().await;
        if a.remove(id).is_none() {
            return;
        }
        if let Err(e) = serde_json::to_vec_pretty(&*a)
            .map_err(anyhow::Error::from)
            .and_then(|b| crate::store::write_private(&self.approvers_file, &b))
        {
            tracing::error!("saving the approver keys: {e:#}");
        }
        tracing::info!(key = id, "approver key unpinned: its device was removed at the control plane");
    }

    /// Record that a person confirmed an approval with their passkey here, and what the page showed them.
    pub async fn record_stepup(&self, approval: &str, tenant: &str, person: &str, shown_sha: &str) {
        let mut s = self.stepups.lock().await;
        let now = now_ms();
        s.retain(|_, r| r.at > now - STEPUP_KEPT_MS);
        s.insert(
            approval.to_string(),
            StepupRecord { tenant: tenant.into(), person: person.into(), shown_sha: shown_sha.into(), at: now },
        );
        if let Err(e) = serde_json::to_vec_pretty(&*s)
            .map_err(anyhow::Error::from)
            .and_then(|b| crate::store::write_private(&self.stepups_file, &b))
        {
            tracing::error!("saving the step-ups: {e:#}");
        }
    }

    /// Take an approval for a token: false if one was made for it already. Kept on disk before the token is made, so a
    /// restart can't make a second.
    async fn take(&self, id: &str) -> Result<bool, String> {
        let mut used = self.used.lock().await;
        let now = now_ms();
        used.retain(|_, at| *at > now - STEPUP_KEPT_MS);
        if used.contains_key(id) {
            return Ok(false);
        }
        used.insert(id.to_string(), now);
        serde_json::to_vec(&*used)
            .map_err(anyhow::Error::from)
            .and_then(|b| crate::store::write_private(&self.used_file, &b))
            .map_err(|e| {
                tracing::error!("saving the used approvals: {e:#}");
                used.remove(id);
                "the approval couldn't be recorded as used".to_string()
            })?;
        Ok(true)
    }

    #[cfg(test)]
    pub async fn take_for_test(&self, id: &str) -> bool {
        self.take(id).await.unwrap_or(false)
    }

    fn save_enrolling(&self, e: &BTreeMap<String, Enrolling>) -> anyhow::Result<()> {
        crate::store::write_private(&self.enrolling_file, &serde_json::to_vec(e)?)
    }

    /// Keep a new enrolment and give its code, or, when this node's key waits already, keep that one waiting longer
    /// (None: its first link still works, and the list shows it). It keeps when it was first asked, so a passkey used
    /// since still vouches for it. An error says why it can't wait (too many waiting, or not saved).
    pub(crate) async fn start_enrolment(
        &self,
        node: &str,
        public_key: String,
        kid: &str,
        now: i64,
    ) -> Result<Option<String>, (StatusCode, &'static str)> {
        let mut e = self.enrolling.lock().await;
        e.retain(|_, x| x.expires > now);
        if let Some(x) = e.values_mut().find(|x| x.node == node && x.kid == kid && x.created + ENROL_LIFE_MS > now) {
            x.expires = (now + ENROL_MS).min(x.created + ENROL_LIFE_MS);
            if let Err(err) = self.save_enrolling(&e) {
                tracing::error!("saving the waiting enrolments: {err:#}");
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "the enrolment couldn't be saved: try again"));
            }
            return Ok(None);
        }
        if e.len() >= PENDING_MAX || e.values().filter(|x| x.node == node).count() >= PENDING_PER_NODE {
            return Err((StatusCode::TOO_MANY_REQUESTS, "too many enrolments are waiting: try again later"));
        }
        let code = random(24);
        let hash = crate::store::sha256_hex(&code);
        let x = Enrolling { node: node.into(), public_key, kid: kid.into(), created: now, expires: now + ENROL_MS };
        e.insert(hash.clone(), x);
        if let Err(err) = self.save_enrolling(&e) {
            e.remove(&hash);
            tracing::error!("saving the waiting enrolments: {err:#}");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "the enrolment couldn't be saved: try again"));
        }
        Ok(Some(code))
    }

    /// Every enrolment waiting now, oldest first.
    pub(crate) async fn waiting_enrolments(&self, now: i64) -> Vec<Enrolling> {
        let mut v: Vec<Enrolling> = self.enrolling.lock().await.values().filter(|x| x.expires > now).cloned().collect();
        v.sort_by(|a, b| (a.created, &a.node).cmp(&(b.created, &b.node)));
        v
    }

    /// Take the enrolment waiting for `node` with the key `kid`, once.
    pub(crate) async fn take_enrolment_of(&self, node: &str, kid: &str, now: i64) -> Option<Enrolling> {
        let mut e = self.enrolling.lock().await;
        let hash = e.iter().find(|(_, x)| x.node == node && x.kid == kid).map(|(h, _)| h.clone())?;
        let x = e.remove(&hash)?;
        if let Err(err) = self.save_enrolling(&e) {
            tracing::error!("saving the waiting enrolments: {err:#}");
            return None;
        }
        (x.expires > now).then_some(x)
    }

    /// The enrolment a code names, while it waits.
    pub(crate) async fn enrolment(&self, code: &str, now: i64) -> Option<Enrolling> {
        self.enrolling.lock().await.get(&crate::store::sha256_hex(code)).filter(|x| x.expires > now).cloned()
    }

    /// Take the enrolment a code names, once.
    pub(crate) async fn take_enrolment(&self, code: &str, now: i64) -> Option<Enrolling> {
        let mut e = self.enrolling.lock().await;
        let x = e.remove(&crate::store::sha256_hex(code))?;
        if let Err(err) = self.save_enrolling(&e) {
            // Not confirmed: the file would bring it back after a restart (a key since revoked, confirmed again).
            tracing::error!("saving the waiting enrolments: {err:#}");
            return None;
        }
        (x.expires > now).then_some(x)
    }

    fn save(&self, pins: &Pins) -> anyhow::Result<()> {
        crate::store::write_private(&self.pins_file, &serde_json::to_vec_pretty(pins)?)
    }

    /// Remember a nonce for as long as its request could be fresh; false if it was seen, or too many are.
    async fn fresh_nonce(&self, kid: &str, nonce: &str, now: i64) -> bool {
        let mut all = self.nonces.lock().await;
        all.retain(|_, n| {
            n.retain(|_, until| *until > now);
            !n.is_empty()
        });
        let n = all.entry(kid.to_string()).or_default();
        if n.len() >= NONCES_PER_KID {
            return false;
        }
        n.insert(nonce.to_string(), now + 2 * wl::FRESH_SECS * 1000 + 1000).is_none()
    }

    /// Pin a waiting enrolment's key for `tenant`, as `person` confirmed it with `owner`: one key per node name in a
    /// tenant (the old one stops working), and one tenant per key.
    pub(crate) async fn pin(
        &self,
        e: &Enrolling,
        tenant: &str,
        person: &str,
        enrolment: String,
        owner: Option<String>,
        now: i64,
    ) -> Result<(), (StatusCode, &'static str)> {
        let mut pins = self.pins.lock().await;
        // One tenant per key: a key pinned in another tenant isn't confirmed into this one over it.
        if pins.keys.get(&e.kid).is_some_and(|p| p.tenant != tenant) {
            return Err((
                StatusCode::CONFLICT,
                "this key is confirmed for a node in another tenant: give this node its own key",
            ));
        }
        // Each owner confirmed later than the one before it, whatever the clock did: nodes refuse an older one.
        let before = pins.keys.values().filter(|p| p.node == e.node && p.tenant == tenant).map(|p| p.owner_at).max();
        let owner_at = now.max(before.unwrap_or(0) + 1);
        pins.keys.retain(|_, p| !(p.node == e.node && p.tenant == tenant));
        pins.keys.insert(
            e.kid.clone(),
            Pinned {
                node: e.node.clone(),
                public_key: e.public_key.clone(),
                tenant: tenant.to_string(),
                confirmed_by: person.to_string(),
                confirmed_at: now,
                enrolment,
                owner,
                owner_at,
            },
        );
        if let Err(err) = self.save(&pins) {
            tracing::error!("saving the pinned node keys: {err:#}");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "the key couldn't be saved"));
        }
        Ok(())
    }

    /// Drop a node's pin (it was removed, or enrolled again), but only the one checked: a pin confirmed again since
    /// (another enrolment) stays.
    async fn unpin(&self, kid: &str, enrolment: Option<&str>, why: &str) {
        let mut pins = self.pins.lock().await;
        if enrolment.is_some_and(|e| pins.keys.get(kid).is_some_and(|p| p.enrolment != e)) {
            return;
        }
        if let Some(p) = pins.keys.remove(kid) {
            tracing::info!(node = %p.node, kid, "dropped a node's workload key: {why}");
            if let Err(e) = self.save(&pins) {
                tracing::error!("saving the pinned node keys: {e:#}");
            }
        }
    }

    /// Pin a node's key as if a person had confirmed it.
    #[cfg(test)]
    pub async fn pin_for_test(&self, kid: &str, p: Pinned) {
        self.pins.lock().await.keys.insert(kid.to_string(), p);
    }

    /// The pinned keys.
    #[cfg(test)]
    pub async fn pinned(&self) -> Vec<Pinned> {
        self.pins.lock().await.keys.values().cloned().collect()
    }

    /// Keep a node's binding of its sealing keys: signed by a key pinned here for that node, and newer than the one
    /// kept (an older or equal one is refused, so a replay can't roll it back).
    pub async fn keep_binding(&self, body: &str, signature: &str, now: i64) -> Result<(), (StatusCode, String)> {
        let b = wl::read_binding(body).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        if b.at > now + 300 {
            return Err((StatusCode::BAD_REQUEST, "the binding is dated in the future: check the node's clock".into()));
        }
        let mut pins = self.pins.lock().await;
        let pin = pins.keys.get(&b.kid).cloned().ok_or((
            StatusCode::NOT_FOUND,
            "no key pinned here with that fingerprint: enrol the node first".to_string(),
        ))?;
        let public = wl::public_key(&pin.public_key).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let b = wl::verify_binding(body, signature, &public).map_err(|e| (StatusCode::UNAUTHORIZED, e))?;
        if b.node != pin.node || b.tenant != pin.tenant {
            return Err((StatusCode::BAD_REQUEST, "the binding names another node or tenant than the key's".into()));
        }
        if !b.x25519.starts_with("age1") || !b.pq.starts_with("age1pq1") || b.pq.len() > 4096 || b.x25519.len() > 128 {
            return Err((StatusCode::BAD_REQUEST, "the binding's keys aren't age recipients".into()));
        }
        if pins.bindings.get(&b.kid).is_some_and(|old| old.at >= b.at) {
            return Err((StatusCode::CONFLICT, "a binding as new or newer is kept already".into()));
        }
        pins.bindings.insert(
            b.kid.clone(),
            StoredBinding { binding: body.to_string(), signature: signature.to_string(), at: b.at },
        );
        self.save(&pins).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(())
    }

    /// The binding of the key pinned here for `node` in `tenant` (one key per node name in a tenant), with that key.
    pub async fn binding_for(&self, tenant: &str, node: &str) -> Option<serde_json::Value> {
        let pins = self.pins.lock().await;
        pins.keys.iter().filter(|(_, p)| p.node == node && p.tenant == tenant).find_map(|(kid, p)| {
            let b = pins.bindings.get(kid)?;
            Some(serde_json::json!({"tenant": p.tenant, "node": p.node, "kid": kid, "publicKey": p.public_key,
                "binding": b.binding, "signature": b.signature}))
        })
    }
}

/// The form a node sends its binding in.
#[derive(Deserialize)]
pub struct BindingForm {
    binding: String,
    signature: String,
}

/// `POST /workload/node_keys` (form `binding`, `signature`): a node's binding of its sealing keys, signed with its
/// pinned workload key; kept, the newest per key.
pub async fn post_node_keys(
    State(app): State<Arc<App>>,
    peer: Peer,
    headers: HeaderMap,
    Form(f): Form<BindingForm>,
) -> Response {
    let Some(w) = &app.workload else { return off() };
    let now = now_ms();
    let from = source(&headers, peer.0, w.trusted_proxies);
    if !w.bindings_posted.lock().await.allow(now, &[(from, 10)], 120) {
        return bad(StatusCode::TOO_MANY_REQUESTS, "too many bindings sent: try again in a minute");
    }
    match w.keep_binding(&f.binding, &f.signature, now / 1000).await {
        Ok(()) => Json(serde_json::json!({"kept": true})).into_response(),
        Err((status, e)) => bad(status, e),
    }
}

/// `GET /workload/node_keys/<tenant>/<node>`: the node's sealing-key binding in that tenant, with the workload key a
/// person confirmed here, for sources in the same tenant to check once when they pin its sealing keys (never through the
/// control plane): `{binding: {…} | null}`.
pub async fn get_node_keys(State(app): State<Arc<App>>, Path((tenant, node)): Path<(String, String)>) -> Response {
    let Some(w) = &app.workload else { return off() };
    if !valid_node(&node) || tenant.is_empty() || tenant.len() > 64 {
        return bad(StatusCode::BAD_REQUEST, "not a tenant ID and a node's name");
    }
    Json(serde_json::json!({"binding": w.binding_for(&tenant, &node).await})).into_response()
}

/// `POST /workload/whoami` (form `request`, `signature`, purpose `whoami`): which tenant and node this node's workload
/// key is pinned for here, so it can sign its bindings for that tenant and look other nodes' up in it, never taking
/// the control plane's word for its tenant.
pub async fn whoami(State(app): State<Arc<App>>, Form(f): Form<Signed>) -> Response {
    let Some(w) = &app.workload else { return off() };
    match asker(w, &f, "whoami").await {
        Ok((_, pin)) => Json(serde_json::json!({"tenant": pin.tenant, "node": pin.node})).into_response(),
        Err((status, why)) => bad(status, why),
    }
}

/// `POST /workload/owner` (a signed form, purpose `owner`, `aud` the node asked about): that node's owner as an admin
/// confirmed it here, for a node of the same tenant only (sc-10322). The only place a node takes another's owner
/// from: never the control plane, never a copy relayed by it.
pub async fn owner(State(app): State<Arc<App>>, Form(f): Form<Signed>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let (req, me) = match asker(w, &f, "owner").await {
        Ok(a) => a,
        Err((status, why)) => return bad(status, why),
    };
    let target = req.aud;
    if target.is_empty() || target.len() > 64 {
        return bad(StatusCode::BAD_REQUEST, "name the node asked about");
    }
    let pins = w.pins.lock().await;
    // Asked about itself, a node gets its own key's pin, never another key pinned under the same name.
    let found = if target == me.node {
        Some((&req.kid, &me))
    } else {
        pins.keys.iter().filter(|(_, p)| p.node == target && p.tenant == me.tenant).max_by_key(|(_, p)| p.owner_at)
    };
    let kid = found.map(|(kid, _)| kid.clone());
    let found = found.map(|(_, p)| p);
    Json(serde_json::json!({
        "node": target,
        "kid": kid,
        "pinned": found.is_some(),
        "owner": found.and_then(|p| p.owner.clone()),
        "ownerAt": found.map_or(0, |p| p.owner_at),
    }))
    .into_response()
}

/// A signed request for `purpose` from a node whose key is pinned here, checked (signature, age, node, nonce): the
/// request and that node's pin.
async fn asker(w: &Workload, f: &Signed, purpose: &str) -> Result<(wl::Request, Pinned), (StatusCode, String)> {
    let now = now_ms();
    let req = match wl::read(&f.request) {
        Ok(r) if r.purpose == purpose => r,
        Ok(_) => return Err((StatusCode::BAD_REQUEST, format!("not a {purpose} request"))),
        Err(e) => return Err((StatusCode::BAD_REQUEST, e.to_string())),
    };
    let Some(pin) = w.pins.lock().await.keys.get(&req.kid).cloned() else {
        return Err((StatusCode::NOT_FOUND, "this node's key isn't confirmed here".to_string()));
    };
    let raw = match wl::public_key(&pin.public_key) {
        Ok(k) => k,
        Err(e) => return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    };
    if let Err(e) = wl::verify(&f.request, &f.signature, &raw, now / 1000) {
        return Err((StatusCode::UNAUTHORIZED, e.to_string()));
    }
    if req.node != pin.node {
        return Err((StatusCode::UNAUTHORIZED, "this key was confirmed for another node".to_string()));
    }
    if !w.fresh_nonce(&req.kid, &req.nonce, now).await {
        return Err((StatusCode::UNAUTHORIZED, "this request was used already".to_string()));
    }
    Ok((req, pin))
}

/// Where a request came from, for the per-address limit: the address the trusted proxy appended to
/// X-Forwarded-For (`trusted` from the right; whatever is left of it the client wrote, so it's ignored), or the
/// connection's own address with no proxy in front (`trusted` 0), else `unknown`.
pub fn source(headers: &HeaderMap, peer: Option<std::net::SocketAddr>, trusted: usize) -> String {
    if trusted == 0 {
        return peer.map(|p| p.ip().to_string()).unwrap_or_else(|| "unknown".into());
    }
    let hops: Vec<String> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|s| s.trim().chars().take(64).collect::<String>())
        .filter(|s| !s.is_empty())
        .collect();
    hops.len()
        .checked_sub(trusted)
        .and_then(|i| hops.get(i).cloned())
        .or_else(|| peer.map(|p| p.ip().to_string()))
        .unwrap_or_else(|| "unknown".into())
}

/// The connection's address, when the server keeps it (`into_make_service_with_connect_info`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Peer(pub Option<std::net::SocketAddr>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut axum::http::request::Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Peer(parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0)))
    }
}

/// A node's name as nodes have them: lower-case letters, digits, `-`, `_`, `.`.
fn valid_node(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 64
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

/// An approver key pinned here that still counts: its person confirmed it on this service's page, and the control
/// plane still has it active, for that person, who is still in the tenant. The control plane can only take a key away
/// this way: a key it reports removed (or doesn't have) is unpinned here for good. Err when it can't be asked.
pub(crate) async fn current_pin(app: &App, w: &Workload, key: &str) -> Result<Option<ApproverPin>, String> {
    let Some(pin) = w.approvers.lock().await.get(key).cloned() else { return Ok(None) };
    let unreachable = || "sign-in can't reach Fleetlayer to check the approver key".to_string();
    let k = app.control.approver_key(&pin.tenant, key).await.map_err(|_| unreachable())?;
    match k["status"].as_str() {
        Some("active") if k["person"].as_str() == Some(pin.person.as_str()) => {}
        // Only a positive answer that it's gone unpins it for good.
        Some("removed" | "none") => {
            w.unpin_approver(key).await;
            return Ok(None);
        }
        // Anything else (not active yet, someone else's, a status this doesn't know): not counted now, kept.
        _ => return Ok(None),
    }
    match app.control.person(&pin.person).await {
        Ok(Some(p)) if p.tenants.iter().any(|m| m.tenant == pin.tenant) => Ok(Some(pin)),
        Ok(_) => Ok(None),
        Err(_) => Err(unreachable()),
    }
}

/// `GET /workload/approver_keys/<key>`: an approver key its person confirmed here (`/stepup`) that still counts
/// ([`current_pin`]): `{key, tenant, person, signKey}`, or 404 (never pinned, removed, or its person gone). A node
/// checks a change to its person's own instruction file against this, never against the control plane's copy
/// (sc-8682). Public keys only; the IDs are random.
pub async fn approver_key(
    State(app): State<Arc<App>>,
    axum::extract::Path(key): axum::extract::Path<String>,
) -> Response {
    let Some(w) = app.workload.as_ref() else { return off() };
    match current_pin(&app, w, &key).await {
        Ok(Some(p)) => {
            Json(json!({"key": key, "tenant": p.tenant, "person": p.person, "signKey": p.sign_key})).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "no approver key by that ID counts here").into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e).into_response(),
    }
}

fn off() -> Response {
    bad(StatusCode::NOT_FOUND, "workload tokens aren't set up on this sign-in service")
}

/// `GET /workload/jwks`: the keys workload tokens are signed with (none of the ID-token keys).
pub async fn jwks(State(app): State<Arc<App>>) -> Response {
    match &app.workload {
        Some(w) => Json(w.keys.jwks()).into_response(),
        None => off(),
    }
}

#[derive(Deserialize)]
pub struct Signed {
    request: String,
    signature: String,
}

/// `POST /workload/enrol` (form `request`, `signature`): a node asks for its key to be pinned. The request carries the
/// key and is signed by it (it holds the key); a person confirms it on the page the answer names.
pub async fn enrol(State(app): State<Arc<App>>, peer: Peer, headers: HeaderMap, Form(f): Form<Signed>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let now = now_ms();
    let req = match wl::read(&f.request) {
        Ok(r) => r,
        Err(e) => return bad(StatusCode::BAD_REQUEST, e),
    };
    let Some(public) = req.public_key.clone() else {
        return bad(StatusCode::BAD_REQUEST, "an enrolment carries its key");
    };
    let raw = match wl::public_key(&public) {
        Ok(k) => k,
        Err(e) => return bad(StatusCode::BAD_REQUEST, e),
    };
    if req.purpose != "enrol" || req.kid != wl::fingerprint(&raw) || !valid_node(&req.node) {
        return bad(StatusCode::BAD_REQUEST, "not an enrolment for this key, or not a node's name");
    }
    if let Err(e) = wl::verify(&f.request, &f.signature, &raw, now / 1000) {
        return bad(StatusCode::UNAUTHORIZED, e);
    }
    // Only signed requests count against the limits.
    let limits = [
        (format!("source:{}", source(&headers, peer.0, w.trusted_proxies)), ENROL_PER_SOURCE),
        (format!("node:{}", req.node), ENROL_PER_NODE),
    ];
    if !w.enrolments.lock().await.allow(now, &limits, ENROL_PER_MINUTE) {
        return bad(StatusCode::TOO_MANY_REQUESTS, "too many enrolments this minute: try again shortly");
    }
    if !w.fresh_nonce(&req.kid, &req.nonce, now).await {
        return bad(StatusCode::UNAUTHORIZED, "this request was used already");
    }
    let pinned = w.pins.lock().await.keys.get(&req.kid).filter(|p| p.node == req.node).cloned();
    // Trusted already: nothing to confirm, unless the control plane now names another owner than an admin confirmed
    // here (a handover). Then the same key is confirmed again, so an admin's passkey records the new owner.
    let mut owner_change = false;
    if let Some(p) = pinned {
        let now_owner = match app.control.workload_check(&p.tenant, &p.node, None).await {
            Ok(crate::control::WorkloadCheck::Allowed { owner_id, .. }) => Some(owner_id).filter(|o| !o.is_empty()),
            _ => p.owner.clone(),
        };
        // A pin from before owners were recorded (owner_at 0) is confirmed again even with nobody named, so it gets one.
        if now_owner == p.owner && p.owner_at > 0 {
            return Json(json!({"pinned": true, "tenant": p.tenant, "fingerprint": req.kid})).into_response();
        }
        owner_change = true;
    }
    let code = match w.start_enrolment(&req.node, public, &req.kid, now).await {
        Ok(code) => code,
        Err((status, why)) => return bad(status, why),
    };
    // A new request gets its own link; one waiting already is on the list of every node waiting, as it always is.
    let list = format!("{}/workload/confirm", app.settings.issuer);
    let url = code.map_or_else(|| list.clone(), |c| format!("{list}?code={c}"));
    Json(json!({"confirmUrl": url, "waitingUrl": list, "fingerprint": req.kid, "expiresIn": ENROL_MS / 1000,
                "ownerChange": owner_change}))
    .into_response()
}

#[derive(Deserialize)]
pub struct ConfirmQuery {
    code: Option<String>,
}

/// `GET /workload/confirm?code=…`: the person sees the node and the key's fingerprint, and confirms it for a tenant
/// they're an admin of.
pub async fn confirm_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<ConfirmQuery>) -> Response {
    let Some(w) = &app.workload else { return off() };
    // No code: every node waiting, to confirm in one go.
    let Some(code) = q.code else { return waiting::page_get(State(app.clone()), headers).await };
    let (node, kid, created) = {
        match w.enrolment(&code, now_ms()).await {
            Some(x) => (x.node, x.kid, x.created),
            None => {
                return page(
                    StatusCode::NOT_FOUND,
                    "Nothing to confirm",
                    "<p>This link was used, or its node stopped asking. Every node waiting is on \
                     <a href=\"/workload/confirm\">the list of nodes to confirm</a>.</p>",
                );
            }
        }
    };
    let here = format!("/workload/confirm?code={code}");
    let fresh = vouching(&app, &headers, created).await;
    if fresh.is_none()
        && let Some(why) = held_note(&app, &headers).await
    {
        return page(StatusCode::FORBIDDEN, "Your passkey isn't approved yet", &format!("<p>{}</p>", esc(&why)));
    }
    let Some((session, _)) = fresh else {
        let login = format!("/login?return={}", form_urlencoded::byte_serialize(here.as_bytes()).collect::<String>());
        return page(
            StatusCode::OK,
            "Sign in to confirm",
            &format!(
                "<p>Confirming a node's key needs your passkey, used now (signing in through another provider doesn't \
                 count).</p>\
                 <a class=\"btn btn-primary btn-block\" href=\"{}\">Sign in with your passkey</a>",
                esc(&login)
            ),
        );
    };
    let person = match app.control.person(&session.person).await {
        Ok(Some(p)) => p,
        _ => {
            return page(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                "<p>Sign-in can't reach Fleetlayer now.</p>",
            );
        }
    };
    let admin_of: Vec<_> = person.tenants.iter().filter(|m| administers(&app, &person, &m.tenant).is_ok()).collect();
    if admin_of.is_empty() {
        // An admin per the control plane who isn't on this service's list is told the way in.
        let why = person
            .tenants
            .iter()
            .filter(|m| m.role == "admin")
            .find_map(|m| administers(&app, &person, &m.tenant).err())
            .unwrap_or_else(|| "only an admin of the fleet the node belongs to can confirm its key".into());
        return page(StatusCode::FORBIDDEN, "Not yours to confirm", &format!("<p>{}</p>", esc(&why)));
    }
    let replaced: Vec<String> = {
        let pins = w.pins.lock().await;
        pins.keys.iter().filter(|(k, p)| p.node == node && **k != kid).map(|(k, _)| k.clone()).collect()
    };
    let elsewhere = w.pins.lock().await.keys.get(&kid).filter(|p| p.node != node).map(|p| p.node.clone());
    let warning = if let Some(other) = elsewhere {
        format!(
            "<p><strong>This key is trusted for the node {} already.</strong> One key belongs to one node: confirming \
             moves it to {}.</p>",
            esc(&other),
            esc(&node)
        )
    } else if replaced.is_empty() {
        String::new()
    } else {
        format!(
            "<p><strong>This replaces the key {node} had</strong> ({}). If the node wasn't set up again or given a new \
             key on purpose, don't confirm: something else is asking to act as it.</p>",
            esc(&replaced.join(", ")),
            node = esc(&node)
        )
    };
    // The node's owner in each tenant, as the control plane proposes it: the admin confirms it with the key, and the
    // confirmation records only the owner shown here (sc-10322).
    let mut owners = vec![];
    for m in &admin_of {
        let (owner, named) = match app.control.workload_check(&m.tenant, &node, None).await {
            Ok(crate::control::WorkloadCheck::Allowed { owner, owner_id, .. }) => {
                (Some(owner_id).filter(|o| !o.is_empty()), owner)
            }
            Ok(_) => (None, String::new()),
            Err(_) => {
                return page(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Try again soon",
                    "<p>Sign-in can't reach Fleetlayer now.</p>",
                );
            }
        };
        let mut label = owner_label(owner.as_deref(), &named);
        // A handover: say what's recorded now, beside what confirming records instead.
        let recorded = w.pins.lock().await.keys.values().find(|p| p.node == node && p.tenant == m.tenant).cloned();
        if let Some(r) = recorded.filter(|r| r.owner_at > 0 && r.owner != owner) {
            label = format!("{label}, handed over from {}", owner_label(r.owner.as_deref(), ""));
        }
        owners.push((owner, label));
    }
    // One tenant isn't named (AGENTS.md: someone with one of each never sees tenants); several get a button each.
    let one = admin_of.len() == 1;
    let owner_line =
        if one { format!("<p>Its owner: <strong>{}</strong>.</p>", esc(&owners[0].1)) } else { String::new() };
    let buttons: String = admin_of
        .iter()
        .zip(&owners)
        .map(|(m, (owner, label))| {
            let text = if one {
                "Confirm".to_string()
            } else {
                format!("Confirm for {} (owner: {})", esc(&m.name), esc(label))
            };
            format!(
                "<button class=\"btn btn-primary btn-block\" data-tenant=\"{}\" data-owner=\"{}\">{text}</button>",
                esc(&m.tenant),
                esc(owner.as_deref().unwrap_or_default())
            )
        })
        .collect();
    let body = json!({"code": code});
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Confirm this node's key?",
        &format!(
            "<p>The node <strong>{}</strong> asks to prove who it is with this key, for short-lived tokens that \
             services such as OpenBao trust:</p><p><code>{}</code></p>\
             <p>Check the node shows the same fingerprint (<code>fleetlayer identity status</code> on it).</p>{owner_line}\
             {warning}\
             {buttons}{MESSAGE_SLOT}\
             <script>const body = {};\
             document.querySelectorAll('[data-tenant]').forEach(b => b.addEventListener('click', async () => {{\
               const r = await fetch('/workload/confirm', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: JSON.stringify({{...body, tenant: b.dataset.tenant, owner: b.dataset.owner}})}});\
               const j = await r.json().catch(() => ({{}}));\
               if (r.ok && j.redirect) {{ location.href = j.redirect; }}\
               else {{ showMessage('error', j.error || 'That didn\\'t work: reload and try again.'); }}\
             }}));</script>",
            esc(&node),
            esc(&kid),
            serde_json::to_string(&body).unwrap_or_default().replace('<', "\\u003c")
        ),
    )
}

#[derive(Deserialize)]
pub struct ConfirmBody {
    code: String,
    tenant: String,
    /// The owner the page showed (empty: none); recorded only if it's still the control plane's.
    #[serde(default)]
    owner: String,
}

/// A node's owner in words for the confirm page: a person (their handle, as the policy names them, and the ID that's
/// recorded), a team, the organisation, or nobody.
fn owner_label(owner: Option<&str>, named: &str) -> String {
    match owner {
        None => "nobody: it's the admins'".into(),
        Some("tenant") => "the whole organisation".into(),
        Some(o) => match (o.split_once(':'), named.strip_prefix("person:")) {
            (Some(("team", team)), _) => format!("the team {team} ({o})"),
            (_, Some(handle)) => format!("{handle} ({o})"),
            _ => o.to_string(),
        },
    }
}

/// `POST /workload/confirm` (JSON, from the page above).
pub async fn confirm(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<ConfirmBody>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let now = now_ms();
    let Some(waiting) = w.enrolment(&b.code, now).await else {
        return bad(StatusCode::NOT_FOUND, "nothing is waiting: run fleetlayer identity enrol on the node again");
    };
    let Some((session, _)) = vouching(&app, &headers, waiting.created).await else {
        if let Some(why) = held_note(&app, &headers).await {
            return bad(StatusCode::FORBIDDEN, why);
        }
        return bad(StatusCode::UNAUTHORIZED, "sign in with your passkey again first (after the node asked)");
    };
    let person = match app.control.person(&session.person).await {
        Ok(Some(p)) => p,
        _ => return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now"),
    };
    if let Err(why) = administers(&app, &person, &b.tenant) {
        return bad(StatusCode::FORBIDDEN, why);
    }
    let Some(m) = person.tenants.iter().find(|m| m.tenant == b.tenant) else {
        return bad(StatusCode::FORBIDDEN, "you're not in that fleet");
    };
    // The node must be one of the tenant's: the control plane can only say no here. Checked before the enrolment is
    // taken, so a refusal (an owner changed since the page loaded) leaves the link to reload.
    let (enrolment, owner) = match app.control.workload_check(&m.tenant, &waiting.node, None).await {
        Ok(crate::control::WorkloadCheck::Allowed { enrolment, owner_id, .. }) if !enrolment.is_empty() => {
            (enrolment, Some(owner_id).filter(|o| !o.is_empty()))
        }
        Ok(crate::control::WorkloadCheck::Allowed { .. }) => {
            return bad(StatusCode::FORBIDDEN, "the control plane named no enrolment for the node");
        }
        Ok(crate::control::WorkloadCheck::NotEnrolled(why) | crate::control::WorkloadCheck::Refused(why)) => {
            return bad(StatusCode::FORBIDDEN, why);
        }
        Err(_) => return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now"),
    };
    if owner.as_deref().unwrap_or_default() != b.owner {
        return bad(
            StatusCode::CONFLICT,
            "the machine's owner changed since this page loaded: reload it and check again",
        );
    }
    let Some(e) = w.take_enrolment(&b.code, now).await.filter(|e| e.node == waiting.node) else {
        return bad(StatusCode::NOT_FOUND, "nothing is waiting: run fleetlayer identity enrol on the node again");
    };
    if let Err((status, why)) = w.pin(&e, &m.tenant, &person.id, enrolment, owner.clone(), now).await {
        return bad(status, why);
    }
    let detail = format!("node {} key {} owner {}", e.node, e.kid, owner.as_deref().unwrap_or("none (the admins')"));
    app.control.event(&m.tenant, &person.id, "workload_key_confirmed", None, &detail).await;
    tracing::info!(node = %e.node, kid = %e.kid, tenant = %m.tenant, "a node's workload key was confirmed");
    // On to a page of its own: the form and its button are done with.
    Json(json!({"confirmed": true, "redirect": format!("/workload/confirmed?kid={}", enc(&e.kid))})).into_response()
}

/// `POST /workload/token` (form `request`, `signature`; never a query string): a token for a node whose key a person
/// confirmed, for one of the configured audiences.
pub async fn token(State(app): State<Arc<App>>, Form(f): Form<Signed>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let now = now_ms();
    let req = match wl::read(&f.request) {
        Ok(r) => r,
        Err(e) => return bad(StatusCode::BAD_REQUEST, e),
    };
    if req.purpose != "token" {
        return bad(StatusCode::BAD_REQUEST, "not a token request");
    }
    let Some(pin) = w.pins.lock().await.keys.get(&req.kid).cloned() else {
        return bad(
            StatusCode::UNAUTHORIZED,
            "this node's key isn't confirmed here: run `fleetlayer identity enrol` and have an admin confirm it",
        );
    };
    let raw = match wl::public_key(&pin.public_key) {
        Ok(k) => k,
        Err(e) => return bad(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    if let Err(e) = wl::verify(&f.request, &f.signature, &raw, now / 1000) {
        return bad(StatusCode::UNAUTHORIZED, e);
    }
    if req.node != pin.node {
        return bad(StatusCode::UNAUTHORIZED, "this key was confirmed for another node");
    }
    let Some(aud) = w.audiences.iter().find(|a| a.name == req.aud) else {
        return bad(StatusCode::BAD_REQUEST, format!("no workload audience {:?} is set up here", req.aud));
    };
    if !w.fresh_nonce(&req.kid, &req.nonce, now).await {
        return bad(StatusCode::UNAUTHORIZED, "this request was used already");
    }
    let slug = match app.control.workload_check(&pin.tenant, &pin.node, Some(&aud.name)).await {
        Ok(crate::control::WorkloadCheck::Allowed { slug, enrolment, .. })
            if !enrolment.is_empty() && enrolment == pin.enrolment =>
        {
            slug
        }
        Ok(crate::control::WorkloadCheck::Allowed { enrolment, .. }) if enrolment.is_empty() => {
            return bad(StatusCode::FORBIDDEN, "the control plane named no enrolment for the node");
        }
        Ok(crate::control::WorkloadCheck::Allowed { .. }) => {
            w.unpin(&req.kid, Some(&pin.enrolment), "the node was enrolled again").await;
            return bad(
                StatusCode::UNAUTHORIZED,
                "this node was enrolled again since its key was confirmed: run `fleetlayer identity enrol` and have an \
                 admin confirm it",
            );
        }
        Ok(crate::control::WorkloadCheck::NotEnrolled(why)) => {
            w.unpin(&req.kid, Some(&pin.enrolment), &why).await;
            return bad(StatusCode::FORBIDDEN, why);
        }
        Ok(crate::control::WorkloadCheck::Refused(why)) => return bad(StatusCode::FORBIDDEN, why),
        // Fail closed: without the control plane's answer, a removed node can't be told from a present one.
        Err(_) => return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer to check the node"),
    };
    let iat = now / 1000;
    let mut claims = claims(&app.settings.issuer, &pin, &slug, &aud.name, iat, aud.lifetime_secs);
    if let Some(approved) = &req.approval {
        if let Err(why) = check_approval(&app, w, &pin, approved).await {
            tracing::info!(node = %pin.node, approval = %approved.id, "refused an approved token: {why}");
            return bad(StatusCode::FORBIDDEN, why);
        }
        let mut paths = approved.ask.paths.clone();
        paths.sort();
        paths.dedup();
        claims["fleetlayer_approved"] = json!(paths);
        claims["exp"] = json!(iat + APPROVED_SECS.min(aud.lifetime_secs));
    }
    let expires_in = claims["exp"].as_i64().unwrap_or(iat) - iat;
    match w.keys.sign_typed("workload+jwt", &claims) {
        Ok(t) => Json(json!({"token": t, "expiresIn": expires_in, "tokenType": "workload+jwt"})).into_response(),
        Err(e) => {
            tracing::error!("signing a workload token: {e:#}");
            bad(StatusCode::INTERNAL_SERVER_ERROR, "the token couldn't be signed")
        }
    }
}

/// The workload admins the config lists (`workload: admins:`).
fn config_admins(app: &App) -> &[(String, String)] {
    app.workload.as_ref().map_or(&[], |w| w.admins.as_slice())
}

/// Whether `person` administers `tenant`'s workload identity here. This service's own records decide (its list,
/// `admins.json` and the config's `workload: admins:`, for the person signed in here, `control.person` refusing an
/// answer about anyone else); the control plane can only narrow that: it must still have them in the fleet, as an
/// admin. `tenant` is the fleet's ID, matched exactly (never a slug, which the control plane names): a membership whose
/// slug is another fleet's ID can't pass the check for one fleet and have the key pinned in the other, and two
/// memberships of one fleet are refused (sc-9080). Err says why not, and the way in.
pub(crate) fn administers(app: &App, person: &crate::control::Person, tenant: &str) -> Result<(), String> {
    let mut of = person.tenants.iter().filter(|m| m.tenant == tenant);
    let Some(m) = of.next() else {
        return Err("you're not in that fleet".into());
    };
    if of.next().is_some() {
        return Err("Fleetlayer named that fleet twice for you: nothing is trusted from that answer".into());
    }
    if m.role != "admin" {
        return Err(format!("only an admin of {} can do this", m.name));
    }
    if crate::admins::listed_with(&app.store.dir, config_admins(app), &m.tenant, &person.id) {
        return Ok(());
    }
    // Never who is listed: a control plane someone has taken over would learn whom to impersonate (sc-9080).
    let listed =
        crate::admins::effective(&app.store.dir, config_admins(app)).map(|a| a.of(&m.tenant)).unwrap_or_default();
    let ask = if listed.is_empty() {
        format!(
            "nobody is listed for it yet: the operator adds the first admin on the sign-in service's machine with \
             `fleetlayer-signin admins add --dir <folder> --tenant {} --person {}`",
            m.tenant, person.id
        )
    } else {
        format!(
            "ask one of this fleet's admins to add you at /workload/admins, or the operator: `fleetlayer-signin \
             admins add --dir <folder> --tenant {} --person {}`",
            m.tenant, person.id
        )
    };
    Err(format!(
        "you're an admin of {}, but this sign-in service doesn't trust you with node keys and secret approvals yet: {ask}",
        m.name
    ))
}

/// A value made safe for a query string.
fn enc(x: &str) -> String {
    form_urlencoded::byte_serialize(x.as_bytes()).collect()
}

/// Whether a session can confirm or revoke a node's key: signed in with this service's own passkey (not through an
/// upstream provider), used within the last ten minutes and after `after` (when the node asked).
fn passkey_for(s: &crate::store::Session, after: i64) -> bool {
    s.via_tenant.is_none() && now_ms() - s.verified_at < CONFIRM_FRESH_MS && s.verified_at >= after
}

/// The browser's session, when it may vouch for an admin action: [`passkey_for`], with a passkey that isn't held
/// (`StoredPasskey::held`: one an invite added waits for the operator's approval).
pub(crate) async fn vouching(app: &App, headers: &HeaderMap, after: i64) -> Option<(crate::store::Session, String)> {
    let (s, value) = app.session(headers).await.filter(|(s, _)| passkey_for(s, after))?;
    app.store.people.lock().await.vouches(&app.store.dir, &s.person, s.passkey.as_deref()).then_some((s, value))
}

/// The session and person behind a batch post from an admin page (`/workload/owners`, `/workload/confirm_many`): a
/// fresh, unheld passkey session of an admin of `tenant`, for at most `max` items. Err: the answer refusing it.
pub(crate) async fn batch_admin(
    app: &App,
    headers: &HeaderMap,
    tenant: &str,
    items: usize,
    max: usize,
) -> Result<(crate::store::Session, crate::control::Person), (StatusCode, String)> {
    if items > max {
        return Err((StatusCode::BAD_REQUEST, format!("at most {max} at once")));
    }
    let Some((session, _)) = vouching(app, headers, 0).await else {
        if let Some(why) = held_note(app, headers).await {
            return Err((StatusCode::FORBIDDEN, why));
        }
        return Err((StatusCode::UNAUTHORIZED, "sign in with your passkey again first".into()));
    };
    let person = match app.control.person(&session.person).await {
        Ok(Some(p)) => p,
        _ => return Err((StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now".into())),
    };
    administers(app, &person, tenant).map_err(|why| (StatusCode::FORBIDDEN, why))?;
    Ok((session, person))
}

/// Why a fresh passkey session can't vouch, when it's because its passkey is held: words for the person.
pub(crate) async fn held_note(app: &App, headers: &HeaderMap) -> Option<String> {
    let (s, _) = app.session(headers).await.filter(|(s, _)| passkey_for(s, 0))?;
    if app.store.people.lock().await.vouches(&app.store.dir, &s.person, s.passkey.as_deref()) {
        return None;
    }
    Some(format!(
        "the passkey you signed in with was added through an invite, and waits for the operator's approval before it \
         can confirm keys or approve requests: ask them to run `fleetlayer-signin passkeys approve --dir <folder> \
         --person {}` on the sign-in service's machine, or use a passkey you had before",
        s.person
    ))
}

/// `GET /workload/nodes`: the node keys trusted in the fleets the person is an admin of, each with a button to stop
/// trusting it.
pub async fn nodes_page(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some(w) = &app.workload else { return off() };
    let Some((session, _)) = vouching(&app, &headers, 0).await else {
        let login =
            format!("/login?return={}", form_urlencoded::byte_serialize(b"/workload/nodes").collect::<String>());
        return page(
            StatusCode::OK,
            "Sign in",
            &format!("<a class=\"btn btn-primary btn-block\" href=\"{}\">Sign in with your passkey</a>", esc(&login)),
        );
    };
    let Ok(Some(person)) = app.control.person(&session.person).await else {
        return page(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", "<p>Sign-in can't reach Fleetlayer now.</p>");
    };
    let admin: Vec<&str> = person
        .tenants
        .iter()
        .filter(|m| administers(&app, &person, &m.tenant).is_ok())
        .map(|m| m.tenant.as_str())
        .collect();
    let pins = w.pins.lock().await;
    let rows: String = pins
        .keys
        .iter()
        .filter(|(_, p)| admin.contains(&p.tenant.as_str()))
        .map(|(kid, p)| {
            format!(
                "<p><strong>{}</strong> <code>{}</code> <button class=\"btn\" data-kid=\"{}\">Stop trusting it</button></p>",
                esc(&p.node),
                esc(kid),
                esc(kid)
            )
        })
        .collect();
    let body = if rows.is_empty() { "<p>No node's key is trusted in your fleets.</p>".to_string() } else { rows };
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Nodes' keys",
        &format!(
            "{body}{MESSAGE_SLOT}<script>\
             document.querySelectorAll('[data-kid]').forEach(b => b.addEventListener('click', async () => {{\
               const r = await fetch('/workload/revoke', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: JSON.stringify({{kid: b.dataset.kid}})}});\
               const j = await r.json().catch(() => ({{}}));\
               if (r.ok && j.redirect) {{ location.href = j.redirect; }} else {{ showMessage('error', j.error || 'That didn\\'t work.'); }}\
             }}));</script>"
        ),
    )
}

#[derive(Deserialize)]
pub struct RevokeBody {
    kid: String,
}

/// `POST /workload/revoke` (JSON): stop trusting a node's key, as an admin of its fleet.
pub async fn revoke(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<RevokeBody>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let Some((session, _)) = vouching(&app, &headers, 0).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in with your passkey again first");
    };
    let Ok(Some(person)) = app.control.person(&session.person).await else {
        return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now");
    };
    let Some(pin) = w.pins.lock().await.keys.get(&b.kid).cloned() else {
        return bad(StatusCode::NOT_FOUND, "no such key is trusted");
    };
    if let Err(why) = administers(&app, &person, &pin.tenant) {
        return bad(StatusCode::FORBIDDEN, why);
    }
    w.unpin(&b.kid, None, "an admin stopped trusting it").await;
    let detail = format!("node {} key {}", pin.node, b.kid);
    app.control.event(&pin.tenant, &person.id, "workload_key_revoked", None, &detail).await;
    let to = format!("/workload/revoked?kid={}&node={}", enc(&b.kid), enc(&pin.node));
    Json(json!({"revoked": true, "redirect": to})).into_response()
}

/// Whether a person approved this run's ask-each-time items, checked here, not on the control plane's word:
/// - the run's request is one a person can read as it is (`Ask::validate`), and the request the control plane holds is
///   this node's, for exactly that run's detail (rebuilt here from what the node signed), and approved;
/// - the person's yes is either a signature over exactly that request by an approver device whose key its person
///   confirmed here, or their passkey on this service's own step-up page, which showed exactly that request;
/// - it's recent (`APPROVAL_FRESH_MS`), its approver is one of the tenant's admins, and no token was made for it before.
async fn check_approval(app: &App, w: &Workload, pin: &Pinned, a: &wl::Approved) -> Result<(), String> {
    a.ask.validate().map_err(|e| format!("this run can't be approved as it is: {e}"))?;
    let view = match app.control.approval_view(&pin.tenant, &a.id).await {
        Ok(Some(v)) => v,
        Ok(None) => return Err(format!("no approval {}", a.id)),
        Err(_) => return Err("sign-in can't reach Fleetlayer to read the approval".into()),
    };
    let detail = a.ask.detail(&pin.tenant, &pin.node);
    let (from, target) = (format!("-@{}", pin.node), a.ask.target(&pin.tenant, &pin.node));
    let s = |k: &str| view[k].as_str().unwrap_or_default().to_string();
    if s("status") != "approved" {
        return Err(format!("approval {} isn't approved ({})", a.id, s("status")));
    }
    if s("from") != from || s("verb") != "read" || s("to") != target {
        return Err(format!("approval {} is for something else", a.id));
    }
    if view["detail"].as_str() != Some(detail.as_str()) {
        return Err(format!("approval {} was for other paths, reason or command", a.id));
    }
    let now = now_ms();
    let created = view["createdAt"].as_i64().unwrap_or(0);
    if created > now + CLOCK_SKEW_MS {
        return Err(format!("approval {} says it was made in the future", a.id));
    }
    // A device's signature over exactly this request, by a key pinned here.
    let device = match (view["decisionKey"].as_str(), view["decisionSig"].as_str()) {
        (Some(key), Some(sig)) if !key.is_empty() => {
            // Pinned here, and still active at the control plane for a person still in the fleet.
            let pinned = current_pin(app, w, key).await?;
            pinned.filter(|p| p.tenant == pin.tenant).filter(|p| {
                let hold = view["holdMs"].as_i64().unwrap_or(0);
                // v2 binds the key's own fleet and this service's issuer (sc-8761).
                let msg = wl::decision_bytes_v2(
                    &p.tenant,
                    Some(&app.settings.issuer),
                    &a.id,
                    true,
                    &from,
                    "read",
                    &target,
                    Some(&detail),
                    hold,
                    created,
                );
                let b64 = |x: &str| base64::Engine::decode(&base64::engine::general_purpose::STANDARD, x).ok();
                match (b64(&p.sign_key), b64(sig), msg) {
                    (Some(k), Some(sg), Some(m)) => p256_verify(&k, &m, &sg),
                    _ => false,
                }
            })
        }
        _ => None,
    };
    let approver = if let Some(p) = device {
        // The device signs when the request was made, not when it was decided: both must be recent. The decision's
        // time is the control plane's word, so it only narrows; what stops a replay is the node's own nonce.
        let decided = view["decidedAt"].as_i64().unwrap_or(0);
        if created < now - DEVICE_REQUEST_FRESH_MS || decided < now - APPROVAL_FRESH_MS {
            return Err(format!("approval {} is too old: ask again", a.id));
        }
        p.person
    } else {
        let unknown = || {
            format!(
                "approval {} isn't one this service can check: approve it with Touch ID or Face ID on a device whose \
                 enrolment was confirmed here, or with your passkey",
                a.id
            )
        };
        let Some(r) = w.stepups.lock().await.get(&a.id).cloned().filter(|r| r.tenant == pin.tenant) else {
            return Err(unknown());
        };
        // The page as it showed this very run: the fleet as the person's membership names it, and the request.
        let fleet = match crate::stepup::fleet(app, &r.person, &pin.tenant).await {
            Ok(Some(f)) => f,
            Ok(None) => return Err(format!("approval {} was given by someone who isn't in the fleet", a.id)),
            Err(()) => return Err("sign-in can't reach Fleetlayer to check who approved".into()),
        };
        let expected = json!({"from": from, "verb": "read", "to": target, "detail": detail,
            "holdMs": view["holdMs"].as_i64().unwrap_or(0)});
        if r.shown_sha != crate::stepup::view_sha(&expected, &fleet) {
            return Err(unknown());
        }
        if r.at < now - APPROVAL_FRESH_MS {
            return Err(format!("approval {} is too old: ask again", a.id));
        }
        r.person
    };
    // Only an admin of the node's tenant approves reading its ask-each-time items: one the control plane calls an
    // admin, and on this service's own list.
    match app.control.person(&approver).await {
        Ok(Some(p)) if administers(app, &p, &pin.tenant).is_ok() => {}
        Ok(Some(p)) if p.tenants.iter().any(|m| m.tenant == pin.tenant && m.role == "admin") => {
            return Err(format!(
                "approval {} was given by an admin this sign-in service doesn't list for the fleet: an admin listed \
                 here approves it, or adds them at /workload/admins",
                a.id
            ));
        }
        Ok(_) => return Err(format!("approval {} was given by someone who isn't an admin of the fleet", a.id)),
        Err(_) => return Err("sign-in can't reach Fleetlayer to check who approved".into()),
    }
    if !w.take(&a.id).await? {
        return Err(format!("approval {} was used for a token already: ask again", a.id));
    }
    Ok(())
}

/// Whether `sig` (ASN.1 DER) is the P-256 key `key` (an uncompressed point)'s ECDSA SHA-256 signature over `msg`.
fn p256_verify(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    use openssl::{bn::BigNumContext, ec, hash::MessageDigest, nid::Nid, pkey::PKey, sign::Verifier};
    let check = || -> Result<bool, openssl::error::ErrorStack> {
        let group = ec::EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
        let mut ctx = BigNumContext::new()?;
        let point = ec::EcPoint::from_bytes(&group, key, &mut ctx)?;
        let pkey = PKey::from_ec_key(ec::EcKey::from_public_key(&group, &point)?)?;
        let mut v = Verifier::new(MessageDigest::sha256(), &pkey)?;
        v.update(msg)?;
        v.verify(sig)
    };
    check().unwrap_or(false)
}

/// A workload token's claims.
pub fn claims(issuer: &str, pin: &Pinned, slug: &str, aud: &str, iat: i64, lifetime: i64) -> Value {
    json!({
        "iss": issuer,
        "sub": format!("{}/node/{}", pin.tenant, pin.node),
        "aud": aud,
        "iat": iat,
        "nbf": iat,
        "exp": iat + lifetime,
        "jti": random(18),
        "token_use": "workload",
        "fleetlayer_tenant": pin.tenant,
        "fleetlayer_tenant_slug": slug,
        "fleetlayer_node": pin.node,
        "groups": [format!("{}/node:{}", pin.tenant, pin.node)],
    })
}

/// `GET /workload/admins`: the people this service trusts with each fleet's workload identity (`admins`), for an admin
/// on the list, signed in with their own passkey: add an admin of the fleet, or take one off (never the last).
pub async fn admins_page(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if app.workload.is_none() {
        return off();
    }
    let Some((session, _)) = vouching(&app, &headers, 0).await else {
        let login =
            format!("/login?return={}", form_urlencoded::byte_serialize(b"/workload/admins").collect::<String>());
        return page(
            StatusCode::OK,
            "Sign in",
            &format!(
                "<p>Changing who may confirm node keys needs your passkey, used now.</p>\
                 <a class=\"btn btn-primary btn-block\" href=\"{}\">Sign in with your passkey</a>",
                esc(&login)
            ),
        );
    };
    let Ok(Some(person)) = app.control.person(&session.person).await else {
        return page(StatusCode::SERVICE_UNAVAILABLE, "Try again soon", "<p>Sign-in can't reach Fleetlayer now.</p>");
    };
    let mine: Vec<_> = person.tenants.iter().filter(|m| administers(&app, &person, &m.tenant).is_ok()).collect();
    if mine.is_empty() {
        let why = person
            .tenants
            .iter()
            .filter(|m| m.role == "admin")
            .find_map(|m| administers(&app, &person, &m.tenant).err())
            .unwrap_or_else(|| "only a fleet's listed admins see this page".into());
        return page(StatusCode::FORBIDDEN, "Not for you", &format!("<p>{}</p>", esc(&why)));
    }
    let list = crate::admins::effective(&app.store.dir, config_admins(&app)).unwrap_or_default();
    let mut body = String::from(
        "<p>These people may confirm a node's key, stop trusting one, and approve OpenBao's ask-each-time reads. Each \
         must also be an admin of the fleet in Fleetlayer.</p>",
    );
    for m in mine {
        let ids = list.of(&m.tenant);
        body.push_str(&format!("<h2>{}</h2>", esc(&m.name)));
        for id in &ids {
            let name = match app.control.person(id).await {
                Ok(Some(p)) => p.display_name,
                _ => id.clone(),
            };
            let from_config = list.tenants[&m.tenant][id].added_by == crate::admins::FROM_CONFIG;
            let remove = if from_config {
                "<span class=\"hint\">set in the sign-in config</span>".to_string()
            } else if ids.len() > 1 {
                format!(
                    "<button class=\"btn\" data-tenant=\"{}\" data-person=\"{}\" data-action=\"remove\">Take off</button>",
                    esc(&m.tenant),
                    esc(id)
                )
            } else {
                String::new()
            };
            body.push_str(&format!("<p><strong>{}</strong> <code>{}</code> {remove}</p>", esc(&name), esc(id)));
        }
        body.push_str(&format!(
            "<p><input id=\"add-{t}\" placeholder=\"Person ID\" autocomplete=\"off\"> \
             <button class=\"btn btn-primary\" data-tenant=\"{t}\" data-action=\"add\">Add</button></p>",
            t = esc(&m.tenant)
        ));
    }
    page_with(
        StatusCode::OK,
        Some(Mark::Key),
        "Who may confirm node keys",
        &format!(
            "{body}{MESSAGE_SLOT}<script>\
             document.querySelectorAll('[data-action]').forEach(b => b.addEventListener('click', async () => {{\
               const person = b.dataset.person || document.getElementById('add-' + b.dataset.tenant).value.trim();\
               const r = await fetch('/workload/admins', {{method: 'POST', headers: {{'content-type': 'application/json'}},\
                 body: JSON.stringify({{tenant: b.dataset.tenant, person, action: b.dataset.action}})}});\
               const j = await r.json().catch(() => ({{}}));\
               if (r.ok && j.redirect) {{ location.href = j.redirect; }} else {{ showMessage('error', j.error || 'That didn\\'t work.'); }}\
             }}));</script>"
        ),
    )
}

#[derive(Deserialize)]
pub struct AdminsBody {
    tenant: String,
    person: String,
    action: String,
}

/// `POST /workload/admins` (JSON, from the page above): add someone to a fleet's list (they must be an admin of it in
/// Fleetlayer too), or take one off (never the last), as a listed admin with a fresh passkey.
pub async fn admins_post(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<AdminsBody>) -> Response {
    if app.workload.is_none() {
        return off();
    }
    let Some((session, _)) = vouching(&app, &headers, 0).await else {
        return bad(StatusCode::UNAUTHORIZED, "sign in with your passkey again first");
    };
    let Ok(Some(me)) = app.control.person(&session.person).await else {
        return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now");
    };
    if let Err(why) = administers(&app, &me, &b.tenant) {
        return bad(StatusCode::FORBIDDEN, why);
    }
    let (kind, done) = match b.action.as_str() {
        "add" => {
            // The control plane must call them an admin too: this list only narrows its word, never widens it.
            match app.control.person(&b.person).await {
                Ok(Some(p)) if p.tenants.iter().any(|m| m.tenant == b.tenant && m.role == "admin") => {}
                Ok(_) => {
                    return bad(
                        StatusCode::FORBIDDEN,
                        "only someone who's an admin of the fleet in Fleetlayer can be added",
                    );
                }
                Err(_) => return bad(StatusCode::SERVICE_UNAVAILABLE, "sign-in can't reach Fleetlayer now"),
            }
            ("workload_admin_added", crate::admins::add(&app.store.dir, &b.tenant, &b.person, &me.id).map(|_| ()))
        }
        "remove" => {
            ("workload_admin_removed", crate::admins::remove(&app.store.dir, config_admins(&app), &b.tenant, &b.person))
        }
        _ => return bad(StatusCode::BAD_REQUEST, "action is add or remove"),
    };
    if let Err(e) = done {
        return bad(StatusCode::CONFLICT, format!("{e:#}"));
    }
    tracing::info!(tenant = %b.tenant, person = %b.person, by = %me.id, "{kind}");
    app.control.event(&b.tenant, &me.id, kind, None, &format!("person {}", b.person)).await;
    let to =
        format!("/workload/admins/done?tenant={}&person={}&action={}", enc(&b.tenant), enc(&b.person), enc(&b.action));
    Json(json!({"done": true, "redirect": to})).into_response()
}

#[derive(Deserialize)]
pub struct DoneQuery {
    #[serde(default)]
    kid: String,
    #[serde(default)]
    node: String,
    #[serde(default)]
    tenant: String,
    #[serde(default)]
    person: String,
    #[serde(default)]
    action: String,
}

/// A page after a one-shot action: what was done, no form, no button but where to go next. Drawn from this service's
/// own state, never from the address alone; a listed admin's own passkey session to read it.
async fn done_page(app: &App, headers: &HeaderMap, title: &str, text: String, next: &str, label: &str) -> Response {
    if vouching(app, headers, 0).await.is_none() {
        return axum::response::Redirect::to("/login").into_response();
    }
    page_with(
        StatusCode::OK,
        Some(Mark::Ok),
        title,
        &format!("{text}<a class=\"btn btn-block\" href=\"{}\">{}</a>", esc(next), esc(label)),
    )
}

/// The page nothing was done on (the state doesn't say what the address does): neutral, never red.
fn nothing_page() -> Response {
    page(
        StatusCode::OK,
        "Nothing to show",
        "<p>There's nothing here to show. <a href=\"/workload/nodes\">Nodes' keys</a></p>",
    )
}

/// `GET /workload/confirmed?kid=…`: after confirming a node's key.
pub async fn confirmed_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<DoneQuery>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let Some(pin) = w.pins.lock().await.keys.get(&q.kid).cloned() else { return nothing_page() };
    let text = format!(
        "<p>The node <strong>{}</strong> may ask for tokens now, with the key <code>{}</code>. It's recorded in the \
         fleet's audit log.</p>",
        esc(&pin.node),
        esc(&q.kid)
    );
    done_page(&app, &headers, "Node key confirmed", text, "/workload/nodes", "See the trusted keys").await
}

/// `GET /workload/revoked?kid=…&node=…`: after stopping trusting a key.
pub async fn revoked_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<DoneQuery>) -> Response {
    let Some(w) = &app.workload else { return off() };
    if q.kid.is_empty() || w.pins.lock().await.keys.contains_key(&q.kid) {
        return nothing_page();
    }
    let text = format!(
        "<p>The key <code>{}</code> of <strong>{}</strong> is no longer trusted: the node gets no more tokens until an \
         admin confirms a key for it again.</p>",
        esc(&q.kid),
        esc(&q.node)
    );
    done_page(&app, &headers, "Key no longer trusted", text, "/workload/nodes", "Back to the trusted keys").await
}

/// `GET /workload/admins/done?tenant=…&person=…&action=add|remove`: after changing the list.
pub async fn admins_done_page(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<DoneQuery>) -> Response {
    if app.workload.is_none() {
        return off();
    }
    let listed = crate::admins::listed_with(&app.store.dir, config_admins(&app), &q.tenant, &q.person);
    let text = match (q.action.as_str(), listed) {
        ("add", true) => format!(
            "<p><code>{}</code> may confirm node keys and approve ask-each-time reads now, while they're an admin of \
             the fleet in Fleetlayer.</p>",
            esc(&q.person)
        ),
        ("remove", false) if !q.person.is_empty() => format!(
            "<p><code>{}</code> may no longer confirm node keys or approve ask-each-time reads.</p>",
            esc(&q.person)
        ),
        _ => return nothing_page(),
    };
    let title = if q.action == "add" { "Admin added" } else { "Admin taken off" };
    done_page(&app, &headers, title, text, "/workload/admins", "Back to the list").await
}
