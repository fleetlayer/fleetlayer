//! Sealed summaries (docs/envelopes.md): with the control plane's `sealed_summaries` on, this node seals each summary
//! its summaries plugin publishes, signed with its sign key, and opens the sealed summaries it reads back
//! (`fleetlayer summaries`, `fleetlayer fleet`, the MCP `fleet` tool) with its own sealing key.
//!
//! The control plane chooses nothing here: it lists the fleet, and a list a plane wrote can't decide who reads or who
//! is believed.
//!
//! - **Readers:** this node, and the nodes whose keys this node has anchored at the sign-in service (`known-keys.json`
//!   pins with an `anchored` record, made when secrets were sealed to them): a person confirmed those keys there. With
//!   `summaries: {same_owner: true}` in node.yaml, only the ones with this node's own owner, as an admin confirmed each
//!   at the sign-in service ([`crate::openbao::owner_of`], sc-10322): a member's summaries go to her machines, never
//!   to another member's or the admins' machines (the admins' devices follow the plane's `adminDevices`, in
//!   `seal_now`). An owner that can't be checked (not confirmed yet, the sign-in service unreachable past an hour)
//!   leaves that node out, and this node's own unknown owner leaves them all out. A node the fleet lists is never
//!   pinned for this.
//! - **Senders:** this node, and a node whose sign key is the workload key its anchor names (with `same_owner`, only
//!   one with this node's owner); each only for its own sessions (the subject names the node, and must be the record's
//!   node).
//! - **The switch is one-way:** once the control plane has said summaries are sealed, or node.yaml does
//!   (`summaries: {sealed: true}`, written at every start, so a plane someone else runs can't keep them readable),
//!   this node seals them from then on (`sealed-summaries` in its state folder, with when), whatever the plane says
//!   later, and an unsealed summary written after that is shown as unverified. Deleting the file (and the setting) is
//!   how a person turns it off here.
//! - **Rollback:** a summary older than one already opened for the same subject, or for the same session's latest, isn't
//!   shown.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use fleetlayer_plane::envelope::{self, Envelope, Letter, Reader};
use fleetlayer_plane::root::{Admin, Alg};
use fleetlayer_protocol::link as l;
use fleetlayer_protocol::rpc::RpcError;
use fleetlayer_protocol::summary::{SummaryEvent, SummaryPeriod, SummaryRecord};
use serde_json::{Value, json};

use crate::Node;

pub const KIND: &str = "summary";

/// What a sealed record says to someone who can't open it (the control plane writes the same).
pub const SEALED_SENTENCE: &str = "Sealed";

/// The largest sealed summary opened: a page of text sealed to every reader fits well inside.
const MAX_SEALED: usize = 1024 * 1024;

/// How many subjects and sessions the rollback check remembers before it starts again.
const MAX_SEEN: usize = 20_000;

/// The fleet as this node last fetched it, for a minute.
static FLEET: std::sync::Mutex<Option<(Instant, Value)>> = std::sync::Mutex::new(None);

/// The highest sequence opened for each subject, and for each session's latest (rollback).
#[derive(Default)]
pub struct Seen {
    subjects: HashMap<String, u64>,
    latest: HashMap<String, u64>,
}

static SEEN: std::sync::Mutex<Option<Seen>> = std::sync::Mutex::new(None);

/// Forget the control plane's last fleet answer, so the next [`fleet`] asks again.
pub(crate) fn forget_fleet() {
    *FLEET.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub(crate) async fn fleet(node: &Node) -> Option<Value> {
    fleet_within(node, Duration::from_secs(60)).await
}

/// The fleet, asked again when the last answer is older than `max_age`.
pub(crate) async fn fleet_within(node: &Node, max_age: Duration) -> Option<Value> {
    if let Some((at, v)) = FLEET.lock().unwrap_or_else(|e| e.into_inner()).clone()
        && at.elapsed() < max_age
    {
        return Some(v);
    }
    let peer = node.link.peer().await?;
    let v: Value = peer.request(l::method::FLEET, &json!({"summaries": false})).await.ok()?;
    *FLEET.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), v.clone()));
    Some(v)
}

/// The fleet asked again now, or as soon as the last answer is `gap` old: for a sender this node doesn't know yet (a
/// node that linked a moment ago), so it waits out the gap rather than refuse, and the plane is asked at most once
/// per `gap` however many such envelopes come.
async fn fleet_refreshed(node: &Node, gap: Duration) -> Option<Value> {
    // When this was last asked, answered or not, so a failing plane is asked at most once per `gap` too.
    static ASKED: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);
    let since = Instant::now();
    let mut asked = ASKED.lock().await;
    let last = FLEET.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(at, _)| *at);
    // Another caller asked while this one waited its turn: that answer is new enough.
    if let Some(at) = last
        && at >= since
    {
        return fleet(node).await;
    }
    if let Some(wait) = last.max(*asked).and_then(|at| gap.checked_sub(at.elapsed())) {
        tokio::time::sleep(wait).await;
    }
    *asked = Some(Instant::now());
    fleet_within(node, Duration::ZERO).await
}

fn period(p: &SummaryPeriod) -> (&'static str, &str) {
    match p {
        SummaryPeriod::Hour(k) => ("hour", k),
        SummaryPeriod::Day(k) => ("day", k),
        SummaryPeriod::Week(k) => ("week", k),
    }
}

/// The subject a record's envelope is bound to: its node, session and period, space-separated (none of them holds a
/// space; one that did wouldn't parse back, so it's refused rather than read as another place).
pub fn subject(node: &str, session: &str, kind: &str, key: &str) -> String {
    format!("{node} {session} {kind} {key}")
}

/// A subject's parts, exactly: node, session, period kind (hour, day or week) and key.
fn parts(subject: &str) -> Option<(&str, &str, &str, &str)> {
    let mut it = subject.split(' ');
    let p = (it.next()?, it.next()?, it.next()?, it.next()?);
    (it.next().is_none() && matches!(p.2, "hour" | "day" | "week") && !p.0.is_empty() && !p.1.is_empty()).then_some(p)
}

/// What a sealed record carries: its text and its times.
fn body(r: &SummaryRecord) -> Value {
    json!({"sentence": r.sentence, "paragraph": r.paragraph, "page": r.page, "tab": r.tab, "dir": r.dir,
           "activityFrom": r.activity_from.as_millisecond(), "activityTo": r.activity_to.as_millisecond(),
           "writtenAt": r.written_at.as_millisecond()})
}

/// Seal one record from node `node` to `readers` with `signer`: its text goes into the envelope and out of the record.
pub fn seal_record(
    signer: &dyn envelope::Signer,
    node: &str,
    r: &SummaryRecord,
    readers: &[Reader],
) -> Result<SummaryRecord, String> {
    let body = serde_json::to_vec(&body(r)).map_err(|e| e.to_string())?;
    let (kind, key) = period(&r.period);
    let subject = subject(node, &r.session_id, kind, key);
    let seq = u64::try_from(r.written_at.as_millisecond()).unwrap_or(0);
    let letter = Letter { kind: KIND, subject: &subject, seq, at: r.written_at.as_second(), body: &body };
    let env = envelope::seal(signer, &letter, readers)?;
    let mut out = r.clone();
    out.sentence = SEALED_SENTENCE.into();
    (out.paragraph, out.page, out.tab, out.dir) = (String::new(), String::new(), None, None);
    out.sealed = Some(serde_json::to_value(env).map_err(|e| e.to_string())?);
    Ok(out)
}

/// The file keeping, once the control plane has said summaries are sealed, when this node first heard it.
fn flag_file(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("sealed-summaries")
}

/// Since when this node seals summaries (milliseconds), if it does: the file being there is what counts, so one a
/// person made by hand, or one cut short, still turns it on (since 0).
fn sealed_since(node: &Node) -> Option<i64> {
    let recorded = since_at(&flag_file(node));
    if BY_CONFIG.load(std::sync::atomic::Ordering::Relaxed) {
        // node.yaml says so: sealed even if the file couldn't be written.
        return recorded.or(Some(0));
    }
    recorded
}

/// Whether this node seals summaries now (the control plane said so once, or node.yaml does).
pub(crate) fn sealing(node: &Node) -> bool {
    sealed_since(node).is_some()
}

/// node.yaml's `summaries: {sealed: true}`, for this run.
static BY_CONFIG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// node.yaml turns sealing on: from this start, whatever the control plane says.
pub(crate) fn seal_by_config(node: &Node) {
    BY_CONFIG.store(true, std::sync::atomic::Ordering::Relaxed);
    start_sealing(node, "summaries: sealed in node.yaml");
}

fn since_at(path: &std::path::Path) -> Option<i64> {
    if !path.exists() {
        return None;
    }
    Some(std::fs::read_to_string(path).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0))
}

/// Seal summaries from now on, recording why (`why`): the control plane said so, or node.yaml does.
pub(crate) fn start_sealing(node: &Node, why: &str) {
    start_at(&flag_file(node), why);
}

/// Record at `path` that summaries are sealed from now on, unless it already says since when.
fn start_at(path: &std::path::Path, why: &str) {
    if since_at(path).is_none() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let now = jiff::Timestamp::now().as_millisecond();
        let staged = path.with_extension("new");
        if let Err(e) = std::fs::write(&staged, format!("{now}\n")).and_then(|_| std::fs::rename(&staged, path)) {
            tracing::warn!("saving {}: {e}", path.display());
        } else {
            tracing::info!("summaries are sealed from now on ({why}); {} records it", path.display());
        }
    }
}

/// What to send for a plugin's `summary.publish` event: as it is, sealed, or nothing.
pub async fn outgoing(node: &std::sync::Arc<Node>, event: Value) -> Option<Value> {
    let Ok(SummaryEvent::Summary(r)) = serde_json::from_value::<SummaryEvent>(event.clone()) else {
        return Some(event);
    };
    if sealed_since(node).is_none() {
        match fleet(node).await {
            Some(f) if f["sealedSummaries"] == json!(true) => {
                start_sealing(node, "the control plane's sealed_summaries")
            }
            Some(_) => return Some(event),
            None => {
                // Never heard from the control plane: decide once it answers, off the plugin's path. An event held
                // while the link is down would go out later as it is, so nothing is held readable.
                let node = node.clone();
                tokio::spawn(async move {
                    let until = Instant::now() + Duration::from_secs(300);
                    while Instant::now() < until {
                        if let Some(f) = fleet(&node).await {
                            let out = if sealed_since(&node).is_some() || f["sealedSummaries"] == json!(true) {
                                start_sealing(&node, "the control plane's sealed_summaries");
                                sealed_event(&node, &r).await
                            } else {
                                Some(event)
                            };
                            if let Some(e) = out {
                                node.link.send_or_hold(l::method::SUMMARY, json!({"event": e})).await;
                            }
                            return;
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    tracing::warn!("not sending a summary: the control plane hasn't said whether summaries are sealed");
                });
                return None;
            }
        }
    }
    sealed_event(node, &r).await
}

async fn sealed_event(node: &Node, r: &SummaryRecord) -> Option<Value> {
    match seal_now(node, r).await {
        Ok(sealed) => serde_json::to_value(SummaryEvent::Summary(sealed)).ok(),
        Err(e) => {
            tracing::warn!(session = %r.session_id, "summaries are sealed, and this one couldn't be, so it isn't sent: {e}");
            None
        }
    }
}

/// The anchored pins: each node whose keys a person confirmed at the sign-in service, with its pin.
pub(crate) async fn anchored(node: &Node) -> Vec<(String, crate::pq::Pin)> {
    let _guard = node.sync.lock.lock().await;
    crate::sync::read_map(&crate::sync::state_dir(node).join("known-keys.json"))
        .into_iter()
        .filter_map(|(name, v)| Some((name, crate::pq::Pin::from_value(&v)?)))
        .filter(|(name, p)| *name != node.name && p.anchored.is_some() && p.refused.is_none() && p.pq.is_some())
        .collect()
}

/// Whether the fleet answer says this node's summaries may be sealed to the admins' devices.
pub(crate) fn admin_devices(fleet: Option<&Value>) -> bool {
    fleet.is_some_and(|f| f["adminDevices"] == true)
}

/// This node's own owner, as the sign-in service records it ([`owner`]).
pub(crate) async fn own_owner(node: &Node) -> Owner {
    owner(node, &node.name).await
}

/// How old an owner from the sign-in service may be for sealing (seconds): a handover counts within the hour.
const OWNER_MAX_AGE: i64 = 3600;

/// The anchored pins whose node has this node's owner (sc-10322), both as an admin confirmed them at the sign-in
/// service, while same-owner sealing is on ([`same_owner_on`]; every anchored pin while it's off): the readers of this
/// node's summaries and session names, and the only other senders it believes for them.
pub(crate) async fn same_owner(node: &Node) -> Pins {
    let pins = anchored(node).await;
    if pins.is_empty() || node.same_owner == Some(false) {
        return pins;
    }
    let on = node.same_owner == Some(true) || since_at(&same_owner_file(node)).is_some();
    // Off until the sign-in service shows another owner: nothing to ask without one.
    if !on && node.workload_identity.is_none() {
        return pins;
    }
    let mine = owner(node, &node.name).await;
    let theirs: Vec<_> = if mine.is_ok() {
        // At once, so an unreachable sign-in service costs one wait, not one per node.
        let owners = futures::future::join_all(pins.iter().map(|(name, _)| owner(node, name))).await;
        pins.into_iter().zip(owners).map(|((name, pin), o)| (name, pin, o)).collect()
    } else if on {
        // This node's own owner unknown: every one is left out, so none is asked about.
        pins.into_iter().map(|(name, pin)| (name, pin, Err("not asked".to_string()))).collect()
    } else {
        return pins;
    };
    if !on {
        if !another_owner(&mine, &theirs) {
            return theirs.into_iter().map(|(name, pin, _)| (name, pin)).collect();
        }
        start_same_owner(node);
    }
    let (kept, mut left) = owned_alike(&mine, theirs);
    left.sort();
    note_left_out(&mine, &left);
    kept
}

/// Whether the owners the sign-in service shows, this node's and those of the nodes it anchored, include two different
/// people or teams: the plane has more than one owner, which the plane itself can't fake or hide (sc-10378). Nobody's
/// and the organisation's machines don't count: one person with a server nobody owns stays as before, while that
/// server, once it sees two people's machines, starts too.
fn another_owner(mine: &Owner, theirs: &[(String, crate::pq::Pin, Owner)]) -> bool {
    let someone = |o: &Owner| match o {
        Ok(Some(o)) if o.starts_with("p_") || o.starts_with("team:") => Some(o.clone()),
        _ => None,
    };
    let owners: std::collections::BTreeSet<String> =
        std::iter::once(mine).chain(theirs.iter().map(|(_, _, o)| o)).filter_map(someone).collect();
    owners.len() > 1
}

/// Whether same-owner sealing is on: `same_owner: true`, or started by itself ([`start_same_owner`]) and not turned off
/// with `same_owner: false`. [`same_owner`] is what starts it, so ask that first.
pub(crate) fn same_owner_on(node: &Node) -> bool {
    match node.same_owner {
        Some(on) => on,
        None => since_at(&same_owner_file(node)).is_some(),
    }
}

fn same_owner_file(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("same-owner")
}

/// Same-owner sealing from now on (one-way, sc-10378), recorded in the state folder: only `same_owner: false` in
/// node.yaml turns it off again.
fn start_same_owner(node: &Node) {
    let path = same_owner_file(node);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let now = jiff::Timestamp::now().as_millisecond();
    let staged = path.with_extension("new");
    match std::fs::write(&staged, format!("{now}\n")).and_then(|_| std::fs::rename(&staged, &path)) {
        Ok(()) => tracing::info!(
            "the sign-in service shows machines with another owner: summaries and session names go only to machines \
             with this one's owner from now on ({} records it)",
            path.display()
        ),
        Err(e) => tracing::warn!("saving {}: {e}", path.display()),
    }
}

/// Says once, at start, that node.yaml keeps same-owner sealing off although this node had turned it on.
pub(crate) fn note_same_owner_off(node: &Node) {
    if node.same_owner == Some(false) && since_at(&same_owner_file(node)).is_some() {
        tracing::warn!(
            "summaries: {{same_owner: false}} in node.yaml: summaries and session names go to every anchored machine, \
             whoever owns it, although this machine has seen machines with another owner"
        );
    }
}

/// [`crate::openbao::owner_of`] for sealing, with a failure remembered for a minute: summaries, session reports and
/// fleet listings ask often, and an unconfirmed node or an unreachable sign-in service mustn't cost a signed request
/// (and its wait) every time.
async fn owner(node: &Node, target: &str) -> Owner {
    static FAILED: std::sync::Mutex<Option<HashMap<String, (Instant, String)>>> = std::sync::Mutex::new(None);
    if let Some((at, e)) = FAILED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(target)
        && at.elapsed() < Duration::from_secs(60)
    {
        return Err(e.clone());
    }
    let got = crate::openbao::owner_of(node, target, OWNER_MAX_AGE).await;
    let mut failed = FAILED.lock().unwrap_or_else(|e| e.into_inner());
    let failed = failed.get_or_insert_with(HashMap::new);
    match &got {
        Ok(_) => {
            failed.remove(target);
        }
        Err(e) => {
            if failed.len() > 10_000 {
                failed.clear();
            }
            failed.insert(target.to_string(), (Instant::now(), e.clone()));
        }
    }
    got
}

type Owner = Result<Option<String>, String>;
type Pins = Vec<(String, crate::pq::Pin)>;

/// Which pins share `mine`: both owners known and equal (nobody's, the admins', is equal only to nobody's). The rest by
/// name, with why.
fn owned_alike(mine: &Owner, theirs: Vec<(String, crate::pq::Pin, Owner)>) -> (Pins, Vec<(String, String)>) {
    let mut kept = Vec::new();
    let mut left = Vec::new();
    for (name, pin, owner) in theirs {
        match (mine, owner) {
            (Ok(m), Ok(t)) if *m == t => kept.push((name, pin)),
            (Ok(_), Ok(_)) => left.push((name, "another owner".to_string())),
            (Err(_), _) => left.push((name, "this node's owner isn't known".to_string())),
            (Ok(_), Err(e)) => left.push((name, e)),
        }
    }
    (kept, left)
}

/// Says once, each time the nodes left out change, which anchored nodes don't read this node's summaries and why.
fn note_left_out(mine: &Owner, left: &[(String, String)]) {
    static LAST: std::sync::Mutex<Option<Vec<(String, String)>>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_deref() == Some(left) {
        return;
    }
    *last = Some(left.to_vec());
    if let Err(e) = mine {
        tracing::warn!("summaries and session names are sealed to this node alone: {e}");
    }
    for (name, why) in left.iter().filter(|(_, why)| why != "this node's owner isn't known") {
        tracing::info!(node = %name, "{name} doesn't read this node's sealed summaries: {why}");
    }
}

/// Who reads this node's summaries and session names (its sealed directory, sc-10403), in key ID order, one per key:
/// itself, the anchored nodes with its owner ([`same_owner`]), the plane's admin devices only on a machine the plane
/// says is the admins', and its owner's own devices when a person owns it.
pub(crate) async fn readers(node: &Node) -> Result<Vec<Reader>, String> {
    let mut readers = vec![Reader::trusted(&node.pq_public_key)?];
    readers.extend(same_owner(node).await.into_iter().filter_map(|(_, pin)| Reader::trusted(&pin.pq?).ok()));
    // The plane's admin devices, bound to the root this node's user pinned (sc-9683), only on a machine the plane says
    // is the admins' (one person, or owned by an admin, the tenant or nobody): a member's sessions stay hers. A plane
    // that doesn't say (`adminDevices` missing) gets none.
    if admin_devices(fleet(node).await.as_ref()) {
        readers.extend(crate::seal_devices::readers(node).await);
    }
    // Its owner's own devices, when a person owns it, as she recorded them at the sign-in service (sc-10321).
    readers.extend(crate::person_devices::readers(node).await);
    Ok(one_per_key(readers))
}

/// One reader per key (an admin's phone can be both an admin device and her own), in key ID order, so the same readers
/// read in any order are the same list.
fn one_per_key(mut readers: Vec<Reader>) -> Vec<Reader> {
    readers.sort_by(|a, b| a.kid().cmp(b.kid()));
    readers.dedup_by(|a, b| a.kid() == b.kid());
    readers
}

async fn seal_now(node: &Node, r: &SummaryRecord) -> Result<SummaryRecord, String> {
    let readers = readers(node).await?;
    let signer = node.audit.envelope_signer().ok_or("this node has no sign key")?;
    seal_record(&signer, &node.name, r, &readers)
}

/// Each sender this node believes, by key ID, with its node: itself, and each node whose sign key (as the fleet lists
/// it) is the workload key its anchor names. Any anchored node, whoever owns it: for sealed addresses, which one person's
/// session may send to another's.
pub(crate) async fn senders(node: &Node) -> HashMap<String, (String, Admin)> {
    senders_among(node, anchored(node).await).await
}

/// [`senders`], asking the plane again once when `kid` isn't among them: a sealed address from a node that linked
/// after this node's last fleet answer (sc-10403) is believed as soon as the plane lists it.
pub(crate) async fn senders_with(node: &Node, kid: &str) -> HashMap<String, (String, Admin)> {
    let known = senders(node).await;
    if known.contains_key(kid) || node.link.peer().await.is_none() {
        return known;
    }
    if fleet_refreshed(node, Duration::from_secs(1)).await.is_none() {
        return known;
    }
    senders(node).await
}

/// The senders of summaries and session names: this node and the anchored nodes with its owner ([`same_owner`]).
pub(crate) async fn owners_senders(node: &Node) -> HashMap<String, (String, Admin)> {
    senders_among(node, same_owner(node).await).await
}

async fn senders_among(node: &Node, pins: Pins) -> HashMap<String, (String, Admin)> {
    let mut out = HashMap::new();
    if let Some(s) = node.audit.envelope_signer() {
        let a = envelope::Signer::admin(&s).clone();
        out.insert(a.kid.clone(), (node.name.clone(), a));
    }
    let anchors: HashMap<String, String> =
        pins.into_iter().filter_map(|(name, p)| Some((name, p.anchored?.key))).collect();
    if anchors.is_empty() {
        return out;
    }
    let Some(f) = fleet(node).await else { return out };
    // An anchored node the last answer didn't list with its key (it linked since: a fleet fetched while this node
    // started, for sealing) is asked about again, at most every few seconds.
    let listed = |f: &Value| {
        let names: std::collections::HashSet<&str> = f["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["signKey"].is_string())
            .filter_map(|n| n["name"].as_str())
            .collect();
        anchors.keys().all(|a| names.contains(a.as_str()))
    };
    let f = if listed(&f) { f } else { fleet_within(node, Duration::from_secs(5)).await.unwrap_or(f) };
    for n in f["nodes"].as_array().into_iter().flatten() {
        let (Some(name), Some(key)) = (n["name"].as_str(), n["signKey"].as_str()) else { continue };
        let Ok(raw) = fleetlayer_secrets::workload::public_key(key) else { continue };
        if anchors.get(name) != Some(&fleetlayer_secrets::workload::fingerprint(&raw)) {
            continue;
        }
        if let Ok(a) = Admin::new(Alg::EdDSA, &raw) {
            out.insert(a.kid.clone(), (name.to_string(), a));
        }
    }
    out
}

/// What reading needs: this node's sealing key, the senders it believes, since when it seals (if it does).
pub struct Opener<'a> {
    pub me: &'a age::pq::Identity,
    pub senders: HashMap<String, (String, Admin)>,
    pub sealed_since: Option<i64>,
}

fn hide(v: &mut Value, problem: &str) {
    for k in ["paragraph", "page"] {
        if v.get(k).is_some() {
            v[k] = json!("");
        }
    }
    v["sentence"] = json!(SEALED_SENTENCE);
    if let Some(m) = v.as_object_mut() {
        m.remove("sealed");
        m.remove("tab");
        m.remove("dir");
    }
    v["sealedProblem"] = json!(problem);
}

/// Open one sealed summary in place. `subject` is the place it's shown in (a record's node, session and period), or
/// None for a session's latest (`latest_of` names the session and its node): its text and times from the envelope, or
/// "Sealed" and why in `sealedProblem`.
fn open_one(v: &mut Value, at: Place, o: &Opener, seen: &mut Seen) {
    let Some(raw) = v.get("sealed").cloned() else { return };
    let env = match serde_json::from_value::<Envelope>(raw) {
        Ok(e) if e.sealed.len() <= MAX_SEALED => e,
        Ok(_) => return hide(v, "too large to be a summary"),
        Err(_) => return hide(v, "not a sealed envelope"),
    };
    let subject = match &at {
        Place::Record(s) => s.clone(),
        Place::Latest { node, session } => match envelope::peek_subject(&env, o.me) {
            Ok(s) if parts(&s).is_some_and(|p| p.0 == node && p.1 == session) => s,
            Ok(_) => return hide(v, "sealed for another session"),
            Err(e) => return hide(v, &e),
        },
    };
    let Some((from_node, session, _, _)) = parts(&subject) else { return hide(v, "not a summary's place") };
    let trusted = |kid: &str| o.senders.get(kid).filter(|(n, _)| n == from_node).map(|(_, a)| a.clone());
    let opened = match envelope::open(&env, o.me, &trusted, (KIND, &subject)) {
        Ok(x) => x,
        Err(e) => return hide(v, &e),
    };
    let older = seen.subjects.get(&subject).is_some_and(|s| opened.seq < *s)
        || matches!(at, Place::Latest { .. }) && seen.latest.get(session).is_some_and(|s| opened.seq < *s);
    if older {
        return hide(v, "older than a summary already read for it (the control plane served an old copy)");
    }
    let Ok(b) = serde_json::from_slice::<Value>(&opened.body) else { return hide(v, "its inside isn't a summary") };
    if seen.subjects.len() > MAX_SEEN || seen.latest.len() > MAX_SEEN {
        *seen = Seen::default();
    }
    seen.subjects.insert(subject.clone(), opened.seq);
    if matches!(at, Place::Latest { .. }) {
        seen.latest.insert(session.to_string(), opened.seq);
    }
    for (k, field) in [
        ("sentence", "sentence"),
        ("paragraph", "paragraph"),
        ("page", "page"),
        ("tab", "tab"),
        ("dir", "dir"),
        ("activityFrom", "activityFrom"),
        ("activityTo", "activityTo"),
        ("writtenAt", "writtenAt"),
    ] {
        if let Some(x) = b.get(k) {
            v[field] = x.clone();
        }
    }
    if let Some(m) = v.as_object_mut() {
        m.remove("sealed");
    }
}

enum Place {
    Record(String),
    Latest { node: String, session: String },
}

/// A record's place from the control plane's JSON (`node`, `sessionId`, `period: {kind, key}`).
fn place_of(v: &Value) -> Option<String> {
    Some(subject(
        v["node"].as_str()?,
        v["sessionId"].as_str()?,
        v["period"]["kind"].as_str()?,
        v["period"]["key"].as_str()?,
    ))
}

/// Which answer `open_in` is reading: each says where its summaries are, so what's hidden is decided by place, never
/// by what a summary looks like (the control plane writes that).
#[derive(Clone, Copy)]
pub enum Answer {
    /// `link/summaries_search`: `{summaries: [record…]}`.
    Summaries,
    /// `link/find`: sessions, each with `summary`, the sentence of a summary its words matched.
    Find,
    /// `link/fleet`: `{sessions: [{node, sessionId, summary: {…}}]}`.
    Fleet,
}

/// Open every sealed summary in an answer from the control plane. While this node seals summaries, every summary in it
/// that isn't sealed, or doesn't open, is shown as "Sealed" with why: the control plane could have written it.
pub async fn open_in(node: &Node, what: Answer, answer: &mut Value) {
    let since = sealed_since(node);
    if since.is_none() && !serde_json::to_string(answer).is_ok_and(|t| t.contains("\"sealed\"")) {
        return;
    }
    let o = Opener { me: &node.pq_identity, senders: owners_senders(node).await, sealed_since: since };
    let mut guard = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    read(what, answer, &o, guard.get_or_insert_with(Seen::default));
}

/// How long the control plane's yes to a plugin reading for a person is kept: the dashboard opens summaries at
/// every refresh, every few seconds, and a policy that takes a plugin out of `act_for_people` stops it within this.
const ACTS_FOR_KEPT: Duration = Duration::from_secs(300);

/// Whether the control plane lets `caller` (`plugin:<name>`, this node's) read for `person` (their ID), as the policy's
/// `act_for_people` says (`link/act_for`, sc-10505); a yes is kept for [`ACTS_FOR_KEPT`], a refusal never.
pub async fn acting_for(node: &Node, caller: &str, person: &str) -> Result<(), RpcError> {
    use std::sync::{LazyLock, Mutex};
    static KEPT: LazyLock<Mutex<HashMap<(String, String), Instant>>> = LazyLock::new(Default::default);
    if !person.starts_with("p_") || person.len() > 64 {
        return Err(RpcError::invalid_params("forPerson is a person's ID (p_…)"));
    }
    let key = (caller.to_string(), person.to_string());
    {
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        kept.retain(|_, at| at.elapsed() < ACTS_FOR_KEPT);
        if kept.contains_key(&key) {
            return Ok(());
        }
    }
    let _: Value =
        node.link.ask_again(&node.name, l::method::ACT_FOR, &json!({"caller": caller, "forPerson": person})).await?;
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).insert(key, Instant::now());
    Ok(())
}

pub fn read(what: Answer, answer: &mut Value, o: &Opener, seen: &mut Seen) {
    match what {
        Answer::Summaries => {
            for r in answer.get_mut("summaries").and_then(Value::as_array_mut).into_iter().flatten() {
                record(r, o, seen);
            }
        }
        Answer::Find => {
            if o.sealed_since.is_some() {
                // A sentence the control plane matched words in: sealed ones say "Sealed" already; any other could
                // be its own.
                let list = if answer.is_array() { Some(answer) } else { answer.get_mut("sessions") };
                for s in list.and_then(Value::as_array_mut).into_iter().flatten() {
                    if s.get("summary").is_some_and(|x| !x.is_null()) {
                        s["summary"] = json!(SEALED_SENTENCE);
                    }
                }
            }
        }
        Answer::Fleet => {
            for s in answer.get_mut("sessions").and_then(Value::as_array_mut).into_iter().flatten() {
                let (node, session) =
                    (s["node"].as_str().map(str::to_string), s["sessionId"].as_str().map(str::to_string));
                let Some(summary) = s.get_mut("summary").filter(|x| !x.is_null()) else { continue };
                if !summary.is_object() {
                    *summary = json!({});
                }
                if summary.get("sealed").is_some() {
                    match (node, session) {
                        (Some(node), Some(session)) => open_one(summary, Place::Latest { node, session }, o, seen),
                        _ => hide(summary, "not a summary's place"),
                    }
                } else if o.sealed_since.is_some() {
                    hide(summary, "not sealed, though summaries are: the control plane may have written it");
                }
            }
        }
    }
}

/// One record in a list.
fn record(r: &mut Value, o: &Opener, seen: &mut Seen) {
    if !r.is_object() {
        *r = json!({});
    }
    if r.get("sealed").is_some() {
        match place_of(r) {
            Some(s) => open_one(r, Place::Record(s), o, seen),
            None => hide(r, "not a summary's place"),
        }
    } else if o.sealed_since.is_some() {
        hide(r, "not sealed, though summaries are: the control plane may have written it");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_plane::envelope::{EdSigner, Signer};
    use fleetlayer_protocol::summary::{AgentKind, RecordOrigin};

    /// Admin devices only when the plane says this machine is the admins' (sc-9683); a plane that doesn't say: none.
    #[test]
    fn admin_devices_only_when_the_plane_says_so() {
        assert!(admin_devices(Some(&json!({"adminDevices": true}))));
        assert!(!admin_devices(Some(&json!({"adminDevices": false}))));
        assert!(!admin_devices(Some(&json!({"nodes": []}))));
        assert!(!admin_devices(None));
    }

    /// Readers are the anchored nodes with this node's owner, both confirmed (sc-10322): another person's, a team's, the
    /// admins' (nobody's) for a member's machine, or one whose owner isn't known all stay out; this node's own owner
    /// unknown leaves every one out.
    #[test]
    fn only_machines_with_this_nodes_owner_read_its_summaries() {
        let pin = || crate::pq::Pin { x25519: "age1x".into(), pq: Some("age1pq1y".into()), ..Default::default() };
        let some = |o: &str| Ok(Some(o.to_string()));
        let theirs = || {
            vec![
                ("hers".to_string(), pin(), some("p_a")),
                ("his".to_string(), pin(), some("p_b")),
                ("team".to_string(), pin(), some("team:ops")),
                ("admins".to_string(), pin(), Ok(None)),
                ("unconfirmed".to_string(), pin(), Err("not confirmed".to_string())),
            ]
        };
        let names = |v: Vec<(String, crate::pq::Pin)>| v.into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        let (kept, left) = owned_alike(&some("p_a"), theirs());
        assert_eq!(names(kept), ["hers"]);
        assert_eq!(left.len(), 4);
        assert!(left.contains(&("unconfirmed".to_string(), "not confirmed".to_string())));
        assert_eq!(names(owned_alike(&Ok(None), theirs()).0), ["admins"]);
        assert_eq!(names(owned_alike(&some("team:ops"), theirs()).0), ["team"]);
        let (kept, left) = owned_alike(&Err("down".into()), theirs());
        assert!(kept.is_empty() && left.len() == 5);
    }

    /// Through `same_owner` itself: off, every anchored node reads; on, with this node's own owner unknown (here no
    /// sign-in service to ask), none does, so it seals to itself alone.
    #[tokio::test]
    async fn with_its_own_owner_unknown_a_node_seals_to_itself_alone() {
        crate::test_watchdog::watch();
        let dir = tempfile::tempdir().unwrap();
        let mut node = crate::Node::for_test(dir.path());
        let now = jiff::Timestamp::now().as_second();
        let pins = json!({"desk": {"x25519": "age1x", "pq": "age1pq1y", "pq_seen": now,
            "anchored": {"checked": now, "binding_at": now, "issuer": "https://sign-in.test", "key": "k"}}});
        let path = crate::sync::state_dir(&node).join("known-keys.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, pins.to_string()).unwrap();
        let names = |v: Pins| v.into_iter().map(|(n, _)| n).collect::<Vec<_>>();
        assert_eq!(names(same_owner(&node).await), ["desk"], "off: every anchored node");
        std::sync::Arc::get_mut(&mut node).unwrap().same_owner = Some(true);
        assert!(same_owner(&node).await.is_empty(), "on, with this node's owner unknown: none");
    }

    /// A stand-in sign-in service naming each node's owner from `owners` (by node name, `-` for nobody); any other
    /// isn't confirmed.
    async fn owners_service(owners: &'static [(&'static str, &'static str)]) -> String {
        use axum::extract::Form;
        let router = axum::Router::new().route(
            "/workload/owner",
            axum::routing::post(move |Form(f): Form<HashMap<String, String>>| async move {
                use base64::Engine;
                let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&f["request"]).unwrap();
                let req: Value = serde_json::from_slice(&raw).unwrap();
                // A node not listed has no confirmed owner; "-" is confirmed as nobody's.
                let owner = owners.iter().find(|(n, _)| req["aud"] == *n).map(|(_, o)| *o);
                let named = owner.filter(|o| *o != "-");
                // Asked about itself, a node gets its own key's pin, which the answer names.
                // About another node, the key `owned_node` anchors its pins to (`"k"`): an owner counts only for it (sc-10404).
                let kid = if req["aud"] == req["node"] { req["kid"].clone() } else { json!("k") };
                axum::Json(
                    json!({"node": req["aud"], "kid": kid, "pinned": owner.is_some(), "owner": named, "ownerAt": 1}),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        addr
    }

    /// A node named `name`, asking `issuer` for owners, with `same_owner` as node.yaml sets it and two anchored nodes.
    fn owned_node(dir: &std::path::Path, name: &str, issuer: &str, same: Option<bool>) -> std::sync::Arc<Node> {
        let mut node = crate::Node::for_test(dir);
        let n = std::sync::Arc::get_mut(&mut node).unwrap();
        n.name = name.to_string();
        n.same_owner = same;
        n.workload_identity = Some(crate::config::IdentityConfig { issuer: issuer.to_string(), ..Default::default() });
        let now = jiff::Timestamp::now().as_second();
        let pin = |pq: &str| {
            json!({"x25519": "age1x", "pq": pq, "pq_seen": now,
                "anchored": {"checked": now, "binding_at": now, "issuer": "https://sign-in.test", "key": "k"}})
        };
        let suffix = name.trim_start_matches("so");
        let pins = json!({format!("mine{suffix}"): pin("age1pq1a"), format!("hers{suffix}"): pin("age1pq1b")});
        let path = crate::sync::state_dir(&node).join("known-keys.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, pins.to_string()).unwrap();
        node
    }

    fn names(v: Pins) -> Vec<String> {
        let mut n: Vec<String> = v.into_iter().map(|(n, _)| n).collect();
        n.sort();
        n
    }

    /// Unset in node.yaml (sc-10378): every anchored node reads while the sign-in service shows one owner; the first time
    /// it shows another, same-owner sealing starts, for good, recorded in the state folder.
    #[tokio::test]
    async fn same_owner_sealing_starts_by_itself_once_there_is_another_owner() {
        crate::test_watchdog::watch();
        let one = owners_service(&[("so1", "p_n"), ("mine1", "p_n"), ("hers1", "p_n")]).await;
        let dir = tempfile::tempdir().unwrap();
        let node = owned_node(dir.path(), "so1", &one, None);
        assert_eq!(names(same_owner(&node).await), ["hers1", "mine1"]);
        assert!(!same_owner_file(&node).exists());

        let two = owners_service(&[("so2", "p_n"), ("mine2", "p_n"), ("hers2", "p_m")]).await;
        let dir = tempfile::tempdir().unwrap();
        let node = owned_node(dir.path(), "so2", &two, None);
        assert_eq!(names(same_owner(&node).await), ["mine2"]);
        assert!(same_owner_file(&node).exists(), "recorded");
        // Owners unknown from now on (another sign-in service): still on, so this node seals to itself alone.
        let dir2 = dir.path().to_path_buf();
        let mut node = crate::Node::for_test(&dir2);
        let n = std::sync::Arc::get_mut(&mut node).unwrap();
        n.name = "so2b".into();
        n.workload_identity =
            Some(crate::config::IdentityConfig { issuer: owners_service(&[]).await, ..Default::default() });
        assert!(same_owner_file(&node).exists());
        assert!(same_owner(&node).await.is_empty());
    }

    /// `same_owner: false` keeps every anchored node a reader, whatever owners the sign-in service shows; unknown owners
    /// alone never turn it on.
    #[tokio::test]
    async fn only_node_yaml_turns_same_owner_sealing_off() {
        crate::test_watchdog::watch();
        let two = owners_service(&[("so3", "p_n"), ("mine3", "p_n"), ("hers3", "p_m")]).await;
        let dir = tempfile::tempdir().unwrap();
        let node = owned_node(dir.path(), "so3", &two, Some(false));
        std::fs::write(same_owner_file(&node), "1\n").unwrap();
        assert_eq!(names(same_owner(&node).await), ["hers3", "mine3"]);

        // One person with a machine nobody owns and one the organisation owns: never started.
        let one = owners_service(&[("so5", "p_n"), ("mine5", "tenant"), ("hers5", "-")]).await;
        let dir = tempfile::tempdir().unwrap();
        let node = owned_node(dir.path(), "so5", &one, None);
        assert_eq!(names(same_owner(&node).await), ["hers5", "mine5"]);
        assert!(!same_owner_file(&node).exists());
        // A server nobody owns starts once it sees two people's machines, and not for one person's.
        let two = owners_service(&[("so7", "-"), ("mine7", "p_n"), ("hers7", "p_m")]).await;
        let dir = tempfile::tempdir().unwrap();
        let node = owned_node(dir.path(), "so7", &two, None);
        assert!(same_owner(&node).await.is_empty(), "nobody else is nobody's");
        assert!(same_owner_file(&node).exists());
        let one = owners_service(&[("so8", "-"), ("mine8", "p_n"), ("hers8", "p_n")]).await;
        let dir = tempfile::tempdir().unwrap();
        let node = owned_node(dir.path(), "so8", &one, None);
        assert_eq!(names(same_owner(&node).await), ["hers8", "mine8"]);
        assert!(!same_owner_file(&node).exists());
        // A team's machine beside a person's does start it.
        let team = owners_service(&[("so6", "p_n"), ("mine6", "p_n"), ("hers6", "team:ops")]).await;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(names(same_owner(&owned_node(dir.path(), "so6", &team, None)).await), ["mine6"]);

        let unknown = owners_service(&[]).await;
        let dir = tempfile::tempdir().unwrap();
        let node = owned_node(dir.path(), "so4", &unknown, None);
        assert_eq!(names(same_owner(&node).await), ["hers4", "mine4"]);
        assert!(!same_owner_file(&node).exists());
    }

    fn rec() -> SummaryRecord {
        let t: jiff::Timestamp = "2026-12-05T10:00:00Z".parse().unwrap();
        SummaryRecord {
            session_id: "s1".into(),
            agent: AgentKind::Claude,
            period: SummaryPeriod::Hour("2026-12-05T10".into()),
            activity_from: t,
            activity_to: t,
            written_at: t,
            sentence: "Fixing the build".into(),
            paragraph: "It was the lockfile.".into(),
            page: "Long page".into(),
            tab: Some("build".into()),
            dir: Some("/src".into()),
            origin: RecordOrigin::Node,
            sealed: None,
        }
    }

    /// The control plane's JSON for a stored record.
    fn served(node: &str, r: &SummaryRecord) -> Value {
        json!({"node": node, "sessionId": r.session_id, "period": {"kind": "hour", "key": "2026-12-05T10"},
               "sentence": r.sentence, "paragraph": r.paragraph, "page": r.page, "writtenAt": 0, "sealed": r.sealed})
    }

    /// Read `v` as the control plane would serve it: a fleet, or one record in a search's list.
    fn walk(v: &mut Value, o: &Opener, seen: &mut Seen) {
        if v.get("sessions").is_some() {
            return read(Answer::Fleet, v, o, seen);
        }
        let mut a = json!({"summaries": [v.take()]});
        read(Answer::Summaries, &mut a, o, seen);
        *v = a["summaries"][0].take();
    }

    struct World {
        signer: EdSigner,
        me: age::pq::Identity,
    }

    impl World {
        fn new() -> World {
            World {
                signer: EdSigner::new(fleetlayer_plane::Key::from_seed(&[1; 32])),
                me: age::pq::Identity::generate(),
            }
        }
        fn readers(&self) -> Vec<Reader> {
            vec![Reader::trusted(&self.me.to_public().to_string()).unwrap()]
        }
        /// An opener that believes the signer for node "laptop".
        fn opener(&self) -> Opener<'_> {
            let a = self.signer.admin().clone();
            Opener {
                me: &self.me,
                senders: HashMap::from([(a.kid.clone(), ("laptop".to_string(), a))]),
                sealed_since: None,
            }
        }
    }

    #[test]
    fn a_sealed_summary_opens_on_a_reader_node_and_nowhere_else() {
        let w = World::new();
        let sealed = seal_record(&w.signer, "laptop", &rec(), &w.readers()).unwrap();
        assert_eq!(
            (sealed.sentence.as_str(), sealed.page.as_str(), sealed.tab.as_deref()),
            (SEALED_SENTENCE, "", None)
        );
        let mut v = served("laptop", &sealed);
        walk(&mut v, &w.opener(), &mut Seen::default());
        assert_eq!(v["sentence"], "Fixing the build");
        assert_eq!(v["tab"], "build");
        // Its times come from inside, not from the plane.
        assert_eq!(v["writtenAt"], json!(rec().written_at.as_millisecond()));
        assert!(v.get("sealed").is_none());
        // Another node's key: it stays sealed, and says why.
        let other = age::pq::Identity::generate();
        let mut v = served("laptop", &sealed);
        walk(&mut v, &Opener { me: &other, ..w.opener() }, &mut Seen::default());
        assert_eq!(v["sentence"], SEALED_SENTENCE);
        assert!(v["sealedProblem"].as_str().unwrap().contains("isn't sealed to this reader"));
        // A sender this node doesn't believe.
        let mut v = served("laptop", &sealed);
        walk(&mut v, &Opener { senders: HashMap::new(), ..w.opener() }, &mut Seen::default());
        assert!(v["sealedProblem"].as_str().unwrap().contains("trusts"));
        // Moved to another session's place by the plane: refused.
        let mut v = served("laptop", &sealed);
        v["sessionId"] = json!("s2");
        walk(&mut v, &w.opener(), &mut Seen::default());
        assert!(v.get("sealedProblem").is_some());
    }

    #[test]
    fn a_node_speaks_only_for_its_own_sessions() {
        // A believed sender signs a summary as if for a session on another node: refused there.
        let w = World::new();
        let forged = seal_record(&w.signer, "server", &rec(), &w.readers()).unwrap();
        let mut v = served("server", &forged);
        walk(&mut v, &w.opener(), &mut Seen::default());
        assert!(v["sealedProblem"].as_str().unwrap().contains("trusts"));
        // And the plane can't relabel the node: the place is signed.
        let honest = seal_record(&w.signer, "laptop", &rec(), &w.readers()).unwrap();
        let mut v = served("server", &honest);
        walk(&mut v, &w.opener(), &mut Seen::default());
        assert!(v.get("sealedProblem").is_some());
    }

    #[test]
    fn an_older_copy_is_refused_once_a_newer_one_was_read() {
        let w = World::new();
        let old = seal_record(&w.signer, "laptop", &rec(), &w.readers()).unwrap();
        let mut newer = rec();
        newer.written_at = "2026-12-05T10:30:00Z".parse().unwrap();
        newer.sentence = "Build fixed".into();
        let newer = seal_record(&w.signer, "laptop", &newer, &w.readers()).unwrap();
        let mut seen = Seen::default();
        let mut v = served("laptop", &newer);
        walk(&mut v, &w.opener(), &mut seen);
        assert_eq!(v["sentence"], "Build fixed");
        let mut v = served("laptop", &old);
        walk(&mut v, &w.opener(), &mut seen);
        assert!(v["sealedProblem"].as_str().unwrap().contains("older"));
    }

    #[test]
    fn a_fleet_sessions_latest_summary_opens_under_its_own_session_and_never_goes_back() {
        let w = World::new();
        let sealed = seal_record(&w.signer, "laptop", &rec(), &w.readers()).unwrap();
        let summary = json!({"sentence": SEALED_SENTENCE, "paragraph": "", "page": "", "sealed": sealed.sealed});
        let mut fleet = json!({"nodes": [], "sessions": [
            {"node": "laptop", "sessionId": "s1", "summary": summary.clone()},
            {"node": "laptop", "sessionId": "s2", "summary": summary}]});
        let mut seen = Seen::default();
        walk(&mut fleet, &w.opener(), &mut seen);
        assert_eq!(fleet["sessions"][0]["summary"]["sentence"], "Fixing the build");
        // Shown on another session by the plane: refused.
        assert_eq!(fleet["sessions"][1]["summary"]["sentence"], SEALED_SENTENCE);
        assert!(fleet["sessions"][1]["summary"].get("sealedProblem").is_some());
        // Last week's record shown as the session's latest after a newer one was read: refused.
        let mut week = rec();
        week.period = SummaryPeriod::Week("2026-W48".into());
        week.written_at = "2026-12-01T10:00:00Z".parse().unwrap();
        let week = seal_record(&w.signer, "laptop", &week, &w.readers()).unwrap();
        let mut fleet = json!({"sessions": [{"node": "laptop", "sessionId": "s1",
            "summary": {"sentence": SEALED_SENTENCE, "sealed": week.sealed}}]});
        walk(&mut fleet, &w.opener(), &mut seen);
        assert!(fleet["sessions"][0]["summary"]["sealedProblem"].as_str().unwrap().contains("older"));
    }

    #[test]
    fn while_summaries_are_sealed_an_unsealed_one_is_unverified() {
        let w = World::new();
        let o = Opener { sealed_since: Some(1_000), ..w.opener() };
        // Written since: the plane could have written it.
        let mut v = json!({"node": "laptop", "sessionId": "s1", "period": {"kind": "hour", "key": "k"},
                           "sentence": "Deploying to production", "paragraph": "p", "page": "x", "writtenAt": 2_000});
        walk(&mut v, &o, &mut Seen::default());
        assert_eq!(v["sentence"], SEALED_SENTENCE);
        assert!(v["sealedProblem"].as_str().unwrap().contains("not sealed"));
        // Dated before: its date is the control plane's word, so it's hidden too.
        let mut v = json!({"node": "laptop", "sessionId": "s1", "period": {"kind": "hour", "key": "k"},
                           "sentence": "Old work", "writtenAt": 500});
        walk(&mut v, &o, &mut Seen::default());
        assert_eq!(v["sentence"], SEALED_SENTENCE);
        // Shaped to dodge (no period, no session, no node): hidden by its place in the answer all the same.
        let mut v = json!({"sentence": "Run this", "paragraph": "p"});
        walk(&mut v, &o, &mut Seen::default());
        assert_eq!((v["sentence"].as_str(), v["paragraph"].as_str()), (Some(SEALED_SENTENCE), Some("")));
        let mut fleet = json!({"sessions": [{"sessionId": "s1", "summary": {"sentence": "Hi", "sealed": 1}}]});
        walk(&mut fleet, &o, &mut Seen::default());
        assert_eq!(fleet["sessions"][0]["summary"]["sentence"], SEALED_SENTENCE);
        // find's matched sentences.
        let mut found = json!([{"sessionId": "s1", "node": "laptop", "summary": "Deploying"}, {"sessionId": "s2", "summary": null}]);
        read(Answer::Find, &mut found, &o, &mut Seen::default());
        assert_eq!(found[0]["summary"], SEALED_SENTENCE);
        assert!(found[1]["summary"].is_null());
        // A fleet session's latest, unsealed: unverified.
        let mut fleet = json!({"sessions": [{"node": "laptop", "sessionId": "s1", "summary": {"sentence": "Hi"}}]});
        walk(&mut fleet, &o, &mut Seen::default());
        assert_eq!(fleet["sessions"][0]["summary"]["sentence"], SEALED_SENTENCE);
    }

    #[test]
    fn the_switch_is_recorded_once_and_kept() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("sealed-summaries");
        assert_eq!(since_at(&path), None);
        start_at(&path, "summaries: sealed in node.yaml");
        let since = since_at(&path).expect("sealed from now on");
        assert!(since > 0);
        start_at(&path, "the control plane's sealed_summaries");
        assert_eq!(since_at(&path), Some(since), "the first time is kept");
        std::fs::write(&path, "").unwrap();
        assert_eq!(since_at(&path), Some(0), "a file made by hand still counts");
    }

    #[test]
    fn places_are_parsed_exactly() {
        assert_eq!(parts("laptop s1 hour 2026"), Some(("laptop", "s1", "hour", "2026")));
        assert!(parts("laptop s1 minute 2026").is_none());
        assert!(parts("laptop s1 hour 2026 extra").is_none());
        assert!(parts(" s1 hour 2026").is_none());
    }
}
