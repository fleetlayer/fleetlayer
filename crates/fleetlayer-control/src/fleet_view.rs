//! `link/fleet`: the fleet as a node sees it, its own sessions and those its policy lets it see. With `forms: true`
//! only the sessions with a question waiting for a person (`meta.forms`, sc-10149) come back, and with
//! `unless: <etag>` and `wait: <seconds>` the answer waits until that view differs from the one the etag named
//! (sc-10596: a terminal shows every question waiting, live, without polling).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::forms::Unreadable;
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};

use crate::App;

/// The longest a node's `link/fleet` waits for a change: well inside the link's 30-second request timeout.
pub const MAX_WAIT_S: u64 = 20;
/// How long changes are gathered before the view is made again: sessions change in bursts.
const SETTLE: Duration = Duration::from_millis(200);

/// `link/fleet` for `node`: `{summaries?, forms?, unless?, wait?}`.
pub async fn for_node(app: &App, tenant: &str, node: &str, p: Value) -> Result<Value, RpcError> {
    let forms = p.get("forms").and_then(Value::as_bool).unwrap_or(false);
    // `{"summaries": false}` leaves them out: a plugin polling for status changes needs only the sessions.
    let summaries = !forms && p.get("summaries").and_then(Value::as_bool).unwrap_or(true);
    let unless = p.get("unless").and_then(Value::as_str).map(str::to_string);
    let wait = Duration::from_secs(p.get("wait").and_then(Value::as_u64).unwrap_or(0).min(MAX_WAIT_S));
    // Waiting requests share a view; so does one asked once, outside this crate's unit tests (`Cache::sharing`).
    let share = !wait.is_zero() || app.links.fleet_views.sharing();
    when_changed(app, unless.as_deref(), wait, || view(app, tenant, node, summaries, forms, share)).await
}

/// `GET /v1/fleet` for a reader that isn't a device (the dashboard, as a person; a read token): the fleet they may
/// read, with `unless` and `wait` as a device's, and with `forms=true` only what waits on a person ([`forms_only`]),
/// so the dashboard's live Questions wake only when a question does (sc-10659). The reader is checked at every read.
pub async fn for_reader(
    app: &App,
    headers: &axum::http::HeaderMap,
    q: &crate::api::FleetQuery,
) -> Result<Value, (axum::http::StatusCode, String)> {
    let forms = q.forms == Some(true);
    if q.unless.is_none() && q.wait.is_none() && !forms {
        return crate::devices::fleet_of(app, headers).await;
    }
    let wait = Duration::from_secs(q.wait.unwrap_or(0).min(crate::api::MAX_EVENTS_WAIT_S));
    let make = || async {
        let fleet = crate::devices::fleet_of(app, headers).await?;
        if !forms {
            return Ok(View::new(fleet));
        }
        let trouble = questions_trouble(app, crate::db::DEFAULT_TENANT).await;
        Ok(View::new(forms_only(fleet, &trouble)))
    };
    when_changed(app, q.unless.as_deref(), wait, make).await
}

/// The view `make` reads, with its `etag`; with `unless` naming the etag of the view the caller holds, it waits up to
/// `wait` for a view that differs (on the plane's `fleet_changed` signal, each burst gathered for [`SETTLE`]), and
/// answers with the same view once the wait is over. `GET /v1/fleet?unless=&wait=` uses it for readers that aren't a
/// device, `link/fleet` for nodes.
pub async fn when_changed<E, F, Fut>(app: &App, unless: Option<&str>, wait: Duration, make: F) -> Result<Value, E>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<Arc<View>, E>>,
{
    // Subscribed before the first read, so a change in between still wakes the wait.
    let mut changed = app.links.fleet_changed.subscribe();
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        changed.borrow_and_update();
        let view = make().await?;
        let now = tokio::time::Instant::now();
        // Compared by its etag, made once with the view: a wake that changes nothing this caller sees copies nothing.
        if unless != Some(view.etag.as_str()) || now >= deadline {
            return Ok(view.answer());
        }
        if tokio::time::timeout_at(deadline, changed.changed()).await.is_err() {
            return Ok(view.answer());
        }
        tokio::time::sleep(SETTLE.min(deadline.saturating_duration_since(tokio::time::Instant::now()))).await;
    }
}

/// A view and its [`etag`], made once and shared by every request that reads it (sc-13078: each request copied the
/// shared view, copied it again to make its etag, and once more to answer).
#[derive(Clone)]
pub struct View {
    fleet: Value,
    etag: String,
}

impl View {
    pub fn new(fleet: Value) -> Arc<Self> {
        let etag = etag(&fleet);
        Arc::new(Self { fleet, etag })
    }

    /// The view with its `etag`, as a caller gets it: the only copy a request makes, and none when nothing shares it.
    fn answer(self: Arc<Self>) -> Value {
        let View { mut fleet, etag } = Arc::unwrap_or_clone(self);
        fleet["etag"] = json!(etag);
        fleet
    }
}

/// `GET /v1/fleet?forms=true`: only the sessions with something waiting on a person, a question (`meta.forms`, on a
/// session that has ended too: a question outlives its session, and answering resumes it) or a live session's harness
/// prompt (`meta.prompt`), each as [`questions_only`] with its prompt, and each node only as `{name, online}`. Its
/// etag moves only when one of those does.
pub fn forms_only(mut fleet: Value, trouble: &HashMap<String, Unreadable>) -> Value {
    let waiting = |s: &Value| {
        let live = s["ended"].is_null() && s["meta"]["running"] != json!(false);
        let forms = s["meta"]["forms"].as_array().is_some_and(|f| !f.is_empty());
        forms || (live && s["meta"]["prompt"].is_object())
    };
    if let Some(list) = fleet["sessions"].as_array_mut() {
        let all = std::mem::take(list);
        list.extend(all.into_iter().filter(waiting).map(|s| {
            let prompt = s["meta"]["prompt"].clone();
            let mut q = questions_only(&s);
            if prompt.is_object() {
                q["meta"]["prompt"] = prompt;
            }
            q
        }));
    }
    // Each node only by name, whether it's linked and why its questions can't be read, so an empty list from a linked
    // node can't be mistaken for a silent one (sc-11938, sc-12174).
    if let Some(nodes) = fleet["nodes"].as_array_mut() {
        for n in nodes.iter_mut() {
            *n = node_entry(n, trouble);
        }
    }
    fleet
}

/// A node as the questions' view shows it: `{name, online}`, and when it's linked but its questions can't be read,
/// `questionsError` (why, in words, times in UTC) and `questionsState` ([`Unreadable::key`]).
fn node_entry(n: &Value, trouble: &HashMap<String, Unreadable>) -> Value {
    let online = n["online"] == json!(true);
    let name = n["name"].as_str().unwrap_or_default();
    let mut v = json!({"name": name, "online": online});
    if let Some(u) = trouble.get(name).filter(|_| online) {
        let since = match u {
            Unreadable::Silent { since_ms } => jiff::Timestamp::from_millisecond(*since_ms)
                .map(|t| t.strftime("at %H:%M UTC").to_string())
                .unwrap_or_else(|_| "a while ago".into()),
            _ => String::new(),
        };
        let fix = "from Machines on the dashboard, or restart its service";
        v["questionsError"] = json!(u.words(name, &since, fix));
        v["questionsState"] = json!(u.key());
        if let Some(r) = u.reason() {
            v["questionsReason"] = json!(r);
        }
    }
    v
}

/// Each node whose questions can't be read now, with why ([`fleetlayer_protocol::forms::questions_unreadable`]), from
/// its latest `node.status` (sc-12174).
pub(crate) async fn questions_trouble(app: &App, tenant: &str) -> HashMap<String, Unreadable> {
    let readings = crate::readings::latest(&app.db, tenant, &["node.status".to_string()]).await.unwrap_or_default();
    trouble_from(&readings, jiff::Timestamp::now().as_millisecond())
}

fn trouble_from(readings: &[Value], now_ms: i64) -> HashMap<String, Unreadable> {
    readings
        .iter()
        .filter_map(|r| {
            let why = fleetlayer_protocol::forms::questions_unreadable(r["at"].as_str()?, &r["data"], now_ms)?;
            Some((r["key"].as_str()?.to_string(), why))
        })
        .collect()
}

/// A short digest of what the view shows, without what changes every few seconds (a node's `lastSeenAt`).
pub(crate) fn etag(fleet: &Value) -> String {
    use sha2::{Digest, Sha256};
    // Written straight into the digest, without copying the view or making its text (sc-13078).
    struct Hashing(Sha256);
    impl std::io::Write for Hashing {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.update(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut h = Hashing(Sha256::new());
    serde_json::to_writer(&mut h, &Shown(fleet)).expect("a Value always serialises");
    hex::encode(&h.0.finalize()[..8])
}

/// The view as its [`etag`] reads it: each node without `lastSeenAt`.
struct Shown<'a>(&'a Value);

impl serde::Serialize for Shown<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let Value::Object(top) = self.0 else { return self.0.serialize(s) };
        let mut m = s.serialize_map(Some(top.len()))?;
        for (k, v) in top {
            match v {
                Value::Array(nodes) if k == "nodes" => m.serialize_entry(k, &Each(nodes))?,
                _ => m.serialize_entry(k, v)?,
            }
        }
        m.end()
    }
}

struct Each<'a>(&'a [Value]);

impl serde::Serialize for Each<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(self.0.len()))?;
        for n in self.0 {
            match n {
                Value::Object(o) => seq.serialize_element(&Unseen(o))?,
                _ => seq.serialize_element(n)?,
            }
        }
        seq.end()
    }
}

struct Unseen<'a>(&'a serde_json::Map<String, Value>);

impl serde::Serialize for Unseen<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        for (k, v) in self.0.iter().filter(|(k, _)| *k != "lastSeenAt") {
            m.serialize_entry(k, v)?;
        }
        m.end()
    }
}

/// How long a node's view is shared: long enough for every request woken by one change (they wake within [`SETTLE`]
/// of each other, and each asks again at once), short enough that what changes without a signal stays fresh.
const SHARED_FOR: Duration = Duration::from_secs(1);

/// The last view per tenant, node and kind (`summaries`, `forms`), with the `fleet_changed` count it was made at.
///
/// Every session's terminal waits on its questions' view (`fleetlayer ask pending --follow`), so each change woke
/// dozens of requests that each made the same view again: the whole fleet, an access decision per session, a digest.
/// That kept a core busy on a fleet of 40 sessions (sc-13078). Now the first makes it and the rest share it.
///
/// Requests asked once share it too, and every caller of [`crate::api::fleet_with`] shares the whole fleet it's made
/// from ([`whole`]): after #632 the plane still spent half a core making it, for plugins, key lookups and each node's
/// view in turn, parsing every session, reading and room from the database each time (sc-13078, profiled on the
/// fleet). A change that matters moves `fleet_changed`; anything else is at most [`SHARED_FOR`] old.
pub struct Cache {
    views: Slots<ViewKey, View>,
    /// Each node's decisions on what it may see ([`Decisions`]), by tenant: node names and markers can be the same in
    /// two tenants, never their decisions (hosted audit, #642).
    decisions: std::sync::Mutex<HashMap<String, Kept>>,
    wholes: Slots<(String, bool), Value>,
    /// Off in this crate's unit tests, which write to the database directly and read the fleet straight after
    /// without a `fleet_touched`; on everywhere else, the end-to-end tests included. Waiting requests share either way.
    sharing: std::sync::atomic::AtomicBool,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            views: Default::default(),
            wholes: Default::default(),
            decisions: Default::default(),
            sharing: (!cfg!(test)).into(),
        }
    }
}

impl Cache {
    pub fn sharing(&self) -> bool {
        self.sharing.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn share_for_test(&self) {
        self.sharing.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The whole fleet for `tenant` ([`crate::api::fleet_shared`]), shared until `fleet_changed` moves or it's
/// [`SHARED_FOR`] old. Handed out as it's kept: a node's view reads it without copying it (sc-13078).
pub async fn whole<F, Fut>(app: &App, tenant: &str, summaries: bool, make: F) -> anyhow::Result<Arc<Value>>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Value>>,
{
    let cache = &app.links.fleet_views;
    if !cache.sharing() {
        return Ok(Arc::new(make().await?));
    }
    let generation = *app.links.fleet_changed.borrow();
    once(&cache.wholes, (tenant.to_string(), summaries), generation, || async { Ok(Arc::new(make().await?)) }).await
}

/// The value kept under `key` for `generation`, made by the first request that asks and awaited by every other that
/// asks while it's made. Without it, every node woke on one change at the same moment (they all wait [`SETTLE`]),
/// found nothing kept, and each made the whole fleet itself: a node's view and the fleet were made once per node
/// waiting, not once (sc-13078, profiled on the fleet after #646). A failed make keeps nothing: the next request
/// that waits on it tries again.
async fn once<K, T, E, F, Fut>(slots: &Slots<K, T>, key: K, generation: u64, make: F) -> Result<Arc<T>, E>
where
    K: std::hash::Hash + Eq,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Arc<T>, E>>,
{
    let cell = {
        let mut m = slots.lock().unwrap_or_else(|e| e.into_inner());
        let kept = m
            .get(&key)
            .filter(|(g, at, cell)| *g == generation && (!cell.initialized() || at.elapsed() < SHARED_FOR))
            .map(|(_, _, cell)| cell.clone());
        match kept {
            Some(cell) => cell,
            None => {
                // Values for keys nobody asks for now go once they're stale. One still being made stays, unless it's
                // been empty for [`EMPTY_FOR`]: its make failed or its request went, under a key nobody may ask for
                // again (an old access marker, a node that left), and it would stay for good (hosted audit, #650).
                m.retain(|_, (_, at, cell)| {
                    at.elapsed() < SHARED_FOR || (!cell.initialized() && at.elapsed() < EMPTY_FOR)
                });
                let cell = Arc::new(tokio::sync::OnceCell::new());
                m.insert(key, (generation, tokio::time::Instant::now(), cell.clone()));
                cell
            }
        }
    };
    cell.get_or_try_init(make).await.cloned()
}

/// Tenant, node, `summaries`, `forms`, and who may see what when it was made ([`access_marker`]).
type ViewKey = (String, String, bool, bool, String);
/// How long a value nobody has made yet is kept for the requests waiting on it: far longer than any make takes.
const EMPTY_FOR: Duration = Duration::from_secs(60);

/// The `fleet_changed` count a view was asked for at, when, and the view, once it's made ([`once`]).
type Shared<T> = (u64, tokio::time::Instant, Arc<tokio::sync::OnceCell<Arc<T>>>);
/// Kept values by key.
type Slots<K, T> = std::sync::Mutex<HashMap<K, Shared<T>>>;

async fn view(
    app: &App,
    tenant: &str,
    node: &str,
    summaries: bool,
    forms: bool,
    share: bool,
) -> Result<Arc<View>, RpcError> {
    if !share {
        // A decision per session, on one view of the policy and directory (sc-11652).
        return crate::authz::consistently(view_now(app, tenant, node, (summaries, forms), None)).await.map(View::new);
    }
    // A node's view is filtered by the policy and the directory: one made before either changed is never shared, so a
    // session someone just lost access to doesn't stay in their view for the second a view is shared (hosted audit,
    // #637). Those changes don't move `fleet_changed`; this marker moves with each.
    let access = access_marker(app, tenant).await.map_err(RpcError::internal)?;
    let key = (tenant.to_string(), node.to_string(), summaries, forms, access);
    let generation = *app.links.fleet_changed.borrow();
    let marker = key.4.clone();
    once(&app.links.fleet_views.views, key, generation, || async move {
        // A decision per session, on one view of the policy and directory (sc-11652).
        crate::authz::consistently(view_now(app, tenant, node, (summaries, forms), Some(marker))).await.map(View::new)
    })
    .await
}

/// What decides who sees what in `tenant`, as a marker that moves whenever it changes: the directory's change marker
/// (people, teams, nodes and their owners, machines, endpoints: [`crate::directory::Fleet::version`]) and the stored
/// policy, signed or not.
async fn access_marker(app: &App, tenant: &str) -> anyhow::Result<String> {
    let directory = crate::directory::Fleet::version(&app.db).await?;
    let policy: String = sqlx::query_scalar(
        "SELECT COALESCE((SELECT applied_at || ':' || length(text) FROM policy_files WHERE tenant = ?1), '-') || '/' ||
                COALESCE((SELECT MAX(version) FROM signed_policies WHERE tenant = ?1), 0)",
    )
    .bind(tenant)
    .fetch_one(&app.db)
    .await?;
    Ok(format!("{directory}|{policy}"))
}

/// How long a node's decision to see a session (or a node) is kept for its listings. Who may see what is decided by
/// the policy and the directory (the access marker: kept decisions go when it moves), by the session's names (its tab
/// and ID, in the key) and by the clock: an `until:` rule, a share's `until` or a role window's end. Only the clock can
/// change a decision without changing the marker or the key, so a listing can show a session up to this long after
/// such a time passes (hosted audit accepted 5 s on sc-13078). Acting on a session (a message, its transcript, an
/// approval) is always decided afresh.
const DECIDED_FOR: Duration = Duration::from_secs(5);

/// The most decisions kept in one tenant: about three per session for each node that asks.
const DECISIONS_KEPT: usize = 8192;

/// Kept decisions, all made under one access marker: `-@node` and what it decided on (a session as
/// `<tab>@<node>`, its ID and its parent's subject; a parent's subject; a node as `-@<node>`) to when and the answer.
///
/// What a node's listing asks Cedar is only `(-@node, read, <tab>@<node>)` with the session's names (its tab and ID:
/// `authz::session_names`) and, for `children` rules, who started it (never a node, so always false here; its parent
/// is in the key all the same). Nothing else about the session (status, harness, labels, usage) reaches the decision,
/// which is why a change to those keeps it.
#[derive(Default)]
pub(crate) struct Kept {
    marker: String,
    decided: HashMap<(String, String), (tokio::time::Instant, bool)>,
}

/// Each node's decisions on what it may see, kept [`DECIDED_FOR`] (sc-13078: with the fleet shared, a node's view still
/// ran a policy decision for every session on every change, and sessions change several times a second: half of the
/// plane's CPU on a fleet of 24 nodes and 40 sessions). Without a marker (this crate's unit tests), decided each time.
struct Decisions<'a> {
    cache: &'a Cache,
    tenant: &'a str,
    marker: Option<String>,
}

impl Decisions<'_> {
    fn get(&self, key: &(String, String)) -> Option<bool> {
        let marker = self.marker.as_ref()?;
        let m = self.cache.decisions.lock().unwrap_or_else(|e| e.into_inner());
        let k = m.get(self.tenant)?;
        if &k.marker != marker {
            return None;
        }
        k.decided.get(key).filter(|(at, _)| at.elapsed() < DECIDED_FOR).map(|(_, ok)| *ok)
    }

    fn put(&self, key: (String, String), ok: bool) {
        let Some(marker) = &self.marker else { return };
        let mut m = self.cache.decisions.lock().unwrap_or_else(|e| e.into_inner());
        if !m.contains_key(self.tenant) {
            // Tenants whose nodes stopped asking go once their decisions are stale.
            m.retain(|_, k| k.decided.values().any(|(at, _)| at.elapsed() < DECIDED_FOR));
        }
        let k = m.entry(self.tenant.to_string()).or_default();
        if &k.marker != marker {
            // Who may see what changed: nothing decided before stays.
            k.marker = marker.clone();
            k.decided.clear();
        }
        if k.decided.len() >= DECISIONS_KEPT {
            k.decided.retain(|_, (at, _)| at.elapsed() < DECIDED_FOR);
            if k.decided.len() >= DECISIONS_KEPT {
                k.decided.clear();
            }
        }
        k.decided.insert(key, (tokio::time::Instant::now(), ok));
    }

    /// `decide` once per node and thing while it's kept.
    async fn decide<F: std::future::Future<Output = bool>>(&self, me: &str, what: String, decide: F) -> bool {
        let key = (me.to_string(), what);
        if let Some(ok) = self.get(&key) {
            return ok;
        }
        let ok = decide.await;
        self.put(key, ok);
        ok
    }
}

/// `marker`: the access marker the view is shared under, which its decisions are kept under too; none, decided each
/// time.
async fn view_now(
    app: &App,
    tenant: &str,
    node: &str,
    (summaries, forms): (bool, bool),
    marker: Option<String>,
) -> Result<Value, RpcError> {
    let whole = crate::api::fleet_shared(app, tenant, summaries).await.map_err(RpcError::internal)?;
    let me = format!("-@{node}");
    let decided = Decisions { cache: &app.links.fleet_views, tenant, marker };
    // Read from the shared fleet: only what this node keeps is copied (sc-13078: copying the whole fleet for each node,
    // then dropping what it may not see, was most of what was left of the plane's CPU).
    let mut fleet = serde_json::Map::new();
    for (k, v) in whole.as_object().into_iter().flatten() {
        let v = match (k.as_str(), v) {
            ("sessions", Value::Array(all)) => {
                Value::Array(sessions_seen(app, tenant, node, &decided, all, forms).await)
            }
            ("nodes", Value::Array(all)) => {
                let mut nodes = Vec::new();
                for n in all {
                    // A node this node may read nothing of (not even `-@<node>`) isn't shown at all.
                    let name = n["name"].as_str().unwrap_or_default();
                    let target = format!("-@{name}");
                    if name == node
                        || decided
                            .decide(
                                &me,
                                format!("node\u{0}{target}"),
                                crate::authz::may_read(app, tenant, &me, &target),
                            )
                            .await
                    {
                        nodes.push(n.clone());
                    }
                }
                Value::Array(nodes)
            }
            _ => v.clone(),
        };
        fleet.insert(k.clone(), v);
    }
    let mut fleet = Value::Object(fleet);
    if forms {
        // Each node only by name, whether it's linked and why its questions can't be read, as the dashboard's
        // questions view shows them, so a node with no questions is told apart from one that's offline (sc-11938) or
        // one whose questions can't be read (sc-12174).
        let trouble = questions_trouble(app, tenant).await;
        for n in fleet["nodes"].as_array_mut().into_iter().flatten() {
            *n = node_entry(n, &trouble);
        }
        return Ok(fleet);
    }
    // Whether this node may seal its summaries to the admins' devices (sc-9683): only a machine that's
    // the admins'. A member's own sessions stay hers.
    fleet["adminDevices"] = json!(crate::authz::admins_node(app, tenant, node).await);
    Ok(fleet)
}

/// The sessions `node` may see, each copied once: with `forms`, only those with a question, as [`questions_only`].
async fn sessions_seen(
    app: &App,
    tenant: &str,
    node: &str,
    decided: &Decisions<'_>,
    all: &[Value],
    forms: bool,
) -> Vec<Value> {
    let me = format!("-@{node}");
    let mut list = Vec::new();
    for s in all {
        if forms && s["meta"]["forms"].as_array().is_none_or(Vec::is_empty) {
            continue;
        }
        let at = s["node"].as_str().unwrap_or_default();
        let name = s["meta"]["tab"].as_str().or(s["sessionId"].as_str()).unwrap_or_default();
        let target = format!("{name}@{at}");
        let id = s["sessionId"].as_str().unwrap_or_default();
        // Who started it decides `children` rules: its parent is part of what's decided on.
        let what = format!("{target}\u{0}{id}\u{0}{}", s["parent"]["subject"].as_str().unwrap_or_default());
        if at != node && !decided.decide(&me, what, crate::authz::may_see_session(app, tenant, &me, &target, id)).await
        {
            continue;
        }
        if forms {
            // Built from the session as it's shared (no parent in it), never a copy of all of it.
            list.push(questions_only(s));
            continue;
        }
        let mut s = s.clone();
        // Its parent's name only to a caller that may see the parent too.
        if let Some(parent) = s["parent"]["subject"].as_str().map(str::to_string) {
            let theirs = crate::route::split_target(&parent).is_some_and(|(_, n)| n == node);
            let see = || crate::authz::may_see(app, tenant, &me, &parent);
            if !theirs && !decided.decide(&me, format!("parent\u{0}{parent}"), see()).await {
                s.as_object_mut().map(|o| o.remove("parent"));
            }
        }
        list.push(s);
    }
    list
}

/// A session as the questions' view shows it: who it is and its questions, nothing that changes with its work (its
/// status, last activity, usage), so the view's etag changes only when a question does. A session that has ended keeps
/// its `ended`, so a screen can say answering resumes it.
fn questions_only(s: &Value) -> Value {
    let meta = &s["meta"];
    let mut m = serde_json::Map::new();
    for k in ["tab", "title", "forms", "cwd"] {
        if let Some(v) = meta.get(k) {
            m.insert(k.into(), v.clone());
        }
    }
    let mut q = json!({"sessionId": s["sessionId"], "node": s["node"], "meta": m});
    if !s["ended"].is_null() {
        q["ended"] = s["ended"].clone();
    }
    // Its names sealed to the reading nodes (sc-9581), which the node opens (`sealed_directory`).
    if let Some(d) = s.get("directory") {
        q["directory"] = d.clone();
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_questions_view_keeps_only_who_and_what_is_asked() {
        let s = json!({"sessionId": "s1", "node": "laptop", "status": "working", "lastActiveAt": "x",
            "directory": {"sealed": 1},
            "meta": {"tab": "api", "forms": [{"id": "q_1"}], "usage": {"tokens": 5}, "cwd": "/w"}});
        let q = questions_only(&s);
        let want = json!({"sessionId": "s1", "node": "laptop", "directory": {"sealed": 1},
            "meta": {"tab": "api", "forms": [{"id": "q_1"}], "cwd": "/w"}});
        assert_eq!(q, want);
    }

    #[test]
    fn the_http_questions_view_keeps_sessions_with_a_question_and_live_ones_with_a_prompt() {
        let fleet = json!({"nodes": [{"name": "laptop", "online": true, "publicKey": "k", "lastSeenAt": 1}], "sessions": [
            {"sessionId": "a", "node": "laptop", "status": "working", "meta": {"tab": "api", "forms": [{"id": "q_1"}]}},
            {"sessionId": "b", "node": "laptop", "meta": {"tab": "web", "prompt": {"id": "p1", "kind": "permission"}}},
            {"sessionId": "c", "node": "laptop", "meta": {"tab": "idle", "forms": []}},
            {"sessionId": "d", "node": "laptop", "ended": "2026-12-07T00:00:00Z", "meta": {"forms": [{"id": "q_2"}]}},
            {"sessionId": "e", "node": "laptop", "meta": {"running": false, "prompt": {"id": "p2"}}},
        ]});
        let v = forms_only(fleet, &HashMap::new());
        assert_eq!(v["nodes"], json!([{"name": "laptop", "online": true}]));
        let want = json!([
            {"sessionId": "a", "node": "laptop", "meta": {"tab": "api", "forms": [{"id": "q_1"}]}},
            {"sessionId": "b", "node": "laptop", "meta": {"tab": "web", "prompt": {"id": "p1", "kind": "permission"}}},
            // A question outlives its session, marked ended: answering resumes it.
            {"sessionId": "d", "node": "laptop", "ended": "2026-12-07T00:00:00Z", "meta": {"forms": [{"id": "q_2"}]}},
        ]);
        assert_eq!(v["sessions"], want);
    }

    #[test]
    fn the_etag_ignores_when_a_node_was_last_seen() {
        let a = json!({"nodes": [{"name": "n", "lastSeenAt": "1"}], "sessions": []});
        let b = json!({"nodes": [{"name": "n", "lastSeenAt": "2"}], "sessions": []});
        assert_eq!(etag(&a), etag(&b));
        let c = json!({"nodes": [{"name": "m", "lastSeenAt": "2"}], "sessions": []});
        assert_ne!(etag(&a), etag(&c));
    }

    /// Only a linked node carries why its questions can't be read into the questions' view (sc-12174).
    #[test]
    fn a_node_whose_questions_cant_be_read_says_why() {
        let now: i64 = 1_796_299_200_000;
        let at = jiff::Timestamp::from_millisecond(now - 30_000).unwrap().to_string();
        let broken = json!({"name": "questions", "state": "broken", "reason": "exit code 1"});
        let readings = vec![
            json!({"kind": "node.status", "key": "broken", "at": at, "data": {"plugins": [broken]}}),
            json!({"kind": "node.status", "key": "stale", "at": "2026-01-01T00:00:00Z", "data": {"plugins": []}}),
        ];
        let t = trouble_from(&readings, now);
        assert_eq!(t.len(), 1, "{t:?}");
        // Only a linked node carries it into the view.
        let fleet = json!({"nodes": [{"name": "broken", "online": true}, {"name": "stale", "online": false}],
            "sessions": []});
        let v = forms_only(fleet, &t);
        assert_eq!(v["nodes"][0]["questionsState"], "stopped");
        assert_eq!(
            v["nodes"][0]["questionsError"],
            "its questions plugin stopped and won't start again by itself. Restart Fleetlayer on broken from Machines \
             on the dashboard, or restart its service"
        );
        assert_eq!(v["nodes"][0]["questionsReason"], "exit code 1", "the plugin's own reason, apart");
        assert_eq!(v["nodes"][1], json!({"name": "stale", "online": false}));
    }

    /// Requests waiting on the same node's view share one until the fleet changes; one asked once is made fresh
    /// (sc-13078).
    #[tokio::test]
    async fn waiting_requests_share_a_view_until_the_fleet_changes() {
        let app = crate::notifications::tests::app().await;
        let t = crate::db::DEFAULT_TENANT;
        let put = |id: &'static str| {
            let app = app.clone();
            async move {
                let s = json!({"sessionId": id, "status": "working", "meta": {"tab": id}});
                crate::db::upsert_session(&app.db, t, "laptop", &s).await.unwrap();
            }
        };
        let ids = |v: &View| v.fleet["sessions"].as_array().unwrap().len();
        put("a").await;
        let first = view(&app, t, "laptop", false, false, true).await.unwrap();
        assert_eq!(ids(&first), 1);
        // Written without a signal: a waiting request still gets the shared view, one asked once sees it.
        put("b").await;
        let again = view(&app, t, "laptop", false, false, true).await.unwrap();
        assert!(Arc::ptr_eq(&first, &again), "the same view, not a copy of it");
        assert_eq!(again.etag, etag(&again.fleet), "its etag made with it");
        assert_eq!(ids(&view(&app, t, "laptop", false, false, false).await.unwrap()), 2);
        // Another node, or the questions' kind, is its own view.
        assert_eq!(ids(&view(&app, t, "laptop", true, false, true).await.unwrap()), 2);
        // The fleet changed: made again.
        app.links.fleet_touched();
        assert_eq!(ids(&view(&app, t, "laptop", false, false, true).await.unwrap()), 2);
    }

    /// On the plane, every caller shares the whole fleet until it changes, and nodes asking once share their view
    /// (sc-13078: half a core went on making it again for each).
    #[tokio::test]
    async fn every_caller_shares_the_whole_fleet_until_it_changes() {
        let app = crate::notifications::tests::app().await;
        app.links.fleet_views.share_for_test();
        let t = crate::db::DEFAULT_TENANT;
        let put = |id: &'static str| {
            let app = app.clone();
            async move {
                let s = json!({"sessionId": id, "status": "working", "meta": {"tab": id}});
                crate::db::upsert_session(&app.db, t, "laptop", &s).await.unwrap();
            }
        };
        let ids = |v: &Value| v["sessions"].as_array().unwrap().len();
        put("a").await;
        assert_eq!(ids(&crate::api::fleet_with(&app, t, true).await.unwrap()), 1);
        put("b").await;
        assert_eq!(ids(&crate::api::fleet_with(&app, t, true).await.unwrap()), 1, "shared");
        let (one, two) = (crate::api::fleet_shared(&app, t, true).await, crate::api::fleet_shared(&app, t, true).await);
        assert!(Arc::ptr_eq(&one.unwrap(), &two.unwrap()), "read where it's kept, not copied");
        assert_eq!(ids(&crate::api::fleet_with(&app, t, false).await.unwrap()), 2, "without summaries: its own");
        let once = for_node(&app, t, "laptop", json!({"summaries": true})).await.unwrap();
        assert_eq!(ids(&once), 1, "a node asking once is made from the shared fleet");
        app.links.fleet_touched();
        assert_eq!(ids(&crate::api::fleet_with(&app, t, true).await.unwrap()), 2, "changed: made again");
        // And at most a second old without a signal.
        put("c").await;
        tokio::time::sleep(SHARED_FOR + Duration::from_millis(50)).await;
        assert_eq!(ids(&crate::api::fleet_with(&app, t, true).await.unwrap()), 3);
    }

    /// Requests that ask at the same moment, as every node does after a change, wait for one making of the fleet
    /// rather than each making it (sc-13078); a make that fails keeps nothing, so the next one tries again.
    #[tokio::test]
    async fn requests_at_once_make_the_fleet_once() {
        let app = crate::notifications::tests::app().await;
        app.links.fleet_views.share_for_test();
        let made = std::sync::atomic::AtomicUsize::new(0);
        let make = || async {
            made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::task::yield_now().await;
            Ok(json!({"made": true}))
        };
        let asks = (0..24).map(|_| whole(&app, "t", true, make));
        for v in futures::future::join_all(asks).await {
            assert_eq!(v.unwrap()["made"], true);
        }
        assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 1, "made once for 24 requests");
        // A failed make keeps nothing.
        let failed = whole(&app, "u", true, || async { anyhow::bail!("no") }).await;
        assert!(failed.is_err());
        let v = whole(&app, "u", true, || async { Ok(json!({"again": true})) }).await.unwrap();
        assert_eq!(v["again"], true);
        // A change makes it again.
        app.links.fleet_touched();
        whole(&app, "t", true, make).await.unwrap();
        assert_eq!(made.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// A slot whose make failed, under a key nobody asks for again, goes once it's been empty for EMPTY_FOR; a value
    /// goes after SHARED_FOR as before (hosted audit, #650).
    #[tokio::test(start_paused = true)]
    async fn a_slot_left_empty_goes_in_time() {
        let slots: Slots<&str, u8> = Default::default();
        let failed: anyhow::Result<Arc<u8>> = once(&slots, "gone", 0, || async { anyhow::bail!("no") }).await;
        assert!(failed.is_err());
        let ok = || async { anyhow::Ok(Arc::new(1u8)) };
        let kept = |slots: &Slots<&str, u8>| slots.lock().unwrap().contains_key("gone");
        tokio::time::advance(SHARED_FOR * 2).await;
        once(&slots, "other", 0, ok).await.unwrap();
        assert!(kept(&slots), "an empty slot stays while a make could still fill it");
        tokio::time::advance(EMPTY_FOR).await;
        once(&slots, "another", 0, ok).await.unwrap();
        assert!(!kept(&slots), "and goes once it's been empty for EMPTY_FOR");
        assert!(!slots.lock().unwrap().contains_key("other"), "a value goes after SHARED_FOR");
    }

    /// A node's shared view is made again as soon as who may see what changes, with no `fleet_changed` (hosted
    /// audit on #637): a session someone lost access to never lingers in their view.
    #[tokio::test]
    async fn a_change_in_access_makes_a_nodes_view_again() {
        let app = crate::notifications::tests::app().await;
        app.links.fleet_views.share_for_test();
        let t = crate::db::DEFAULT_TENANT;
        let put = |id: &'static str| {
            let app = app.clone();
            async move {
                let s = json!({"sessionId": id, "status": "working", "meta": {"tab": id}});
                crate::db::upsert_session(&app.db, t, "laptop", &s).await.unwrap();
            }
        };
        let ids = |v: &Value| v["sessions"].as_array().unwrap().len();
        let before = access_marker(&app, t).await.unwrap();
        put("a").await;
        assert_eq!(ids(&for_node(&app, t, "laptop", json!({})).await.unwrap()), 1);
        // Written without a signal: still the shared view.
        put("b").await;
        assert_eq!(ids(&for_node(&app, t, "laptop", json!({})).await.unwrap()), 1);
        // The policy changed: the view is made again (its access decisions anew) without fleet_touched. Its contents
        // still come from the shared whole fleet, which may be a second old; who sees them never is.
        crate::authz::store(&app.db, t, "version: 2\ndefault: allow\n").await.unwrap();
        let after = access_marker(&app, t).await.unwrap();
        assert_ne!(before, after);
        for_node(&app, t, "laptop", json!({})).await.unwrap();
        let made = app.links.fleet_views.views.lock().unwrap().keys().filter(|k| k.1 == "laptop").count();
        assert_eq!(made, 2, "one view per access marker");
        // So does a change in the directory (a person invited is audited).
        let i = crate::people::NewInvite { handle: "sam", role: "member", teams: &[], person: None };
        crate::people::invite(&app.db, t, i, "admin").await.unwrap();
        assert_ne!(access_marker(&app, t).await.unwrap(), after, "the directory moved it");
    }

    /// A node decides once what it may see of each session, across fleet changes, until who may see what changes or
    /// [`DECIDED_FOR`] passes (sc-13078).
    #[tokio::test]
    async fn a_nodes_decisions_are_kept_until_access_changes() {
        let app = crate::notifications::tests::app().await;
        app.links.fleet_views.share_for_test();
        let t = crate::db::DEFAULT_TENANT;
        let s = json!({"sessionId": "a", "status": "working", "meta": {"tab": "api"}});
        crate::db::upsert_session(&app.db, t, "server", &s).await.unwrap();
        let decided = || {
            app.links.fleet_views.decisions.lock().unwrap()[t]
                .decided
                .keys()
                .filter(|k| k.1.starts_with("api@server"))
                .count()
        };
        for_node(&app, t, "laptop", json!({})).await.unwrap();
        assert_eq!(decided(), 1);
        // The session's status changed: the fleet moved, the decision is kept.
        let s = json!({"sessionId": "a", "status": "idle", "meta": {"tab": "api"}});
        crate::db::upsert_session(&app.db, t, "server", &s).await.unwrap();
        app.links.fleet_touched();
        for_node(&app, t, "laptop", json!({})).await.unwrap();
        assert_eq!(decided(), 1, "decided once");
        // Who may see what changed: decided again, under its own key.
        crate::authz::store(&app.db, t, "version: 2\ndefault: allow\n").await.unwrap();
        app.links.fleet_touched();
        for_node(&app, t, "laptop", json!({})).await.unwrap();
        assert_eq!(decided(), 1, "the old policy's decisions are gone, the new one's made");
        let marker = app.links.fleet_views.decisions.lock().unwrap()[t].marker.clone();
        assert_eq!(marker, access_marker(&app, t).await.unwrap());
        // Renamed: another session as far as rules for single sessions go.
        let s = json!({"sessionId": "a", "status": "idle", "meta": {"tab": "web"}});
        crate::db::upsert_session(&app.db, t, "server", &s).await.unwrap();
        app.links.fleet_touched();
        for_node(&app, t, "laptop", json!({})).await.unwrap();
        let web = app.links.fleet_views.decisions.lock().unwrap()[t]
            .decided
            .keys()
            .filter(|k| k.1.starts_with("web@server"))
            .count();
        assert_eq!(web, 1, "renamed: decided at once under its new name");
    }

    /// A kept decision is used for [`DECIDED_FOR`] at most, so what the clock decides (an `until:` rule, a share or
    /// a role window running out) shows in a listing within it; and no more than [`DECISIONS_KEPT`] are kept.
    #[tokio::test(start_paused = true)]
    async fn a_kept_decision_lasts_its_time_and_the_cache_stays_bounded() {
        let cache = Cache::default();
        let d = Decisions { cache: &cache, tenant: "home", marker: Some("m1".into()) };
        let key = || ("-@laptop".to_string(), "api@server".to_string());
        d.put(key(), true);
        assert_eq!(d.get(&key()), Some(true));
        tokio::time::advance(DECIDED_FOR + Duration::from_millis(1)).await;
        assert_eq!(d.get(&key()), None, "decided again once its time is up");
        // Another marker: none of the first marker's decisions are used, and they're dropped on the next one kept.
        d.put(key(), true);
        let d2 = Decisions { cache: &cache, tenant: "home", marker: Some("m2".into()) };
        assert_eq!(d2.get(&key()), None);
        d2.put(("-@laptop".into(), "web@server".into()), false);
        assert_eq!(cache.decisions.lock().unwrap()["home"].decided.len(), 1);
        for i in 0..DECISIONS_KEPT + 10 {
            d2.put(("-@laptop".into(), format!("s{i}@server")), true);
        }
        assert!(cache.decisions.lock().unwrap()["home"].decided.len() <= DECISIONS_KEPT);
    }

    /// Two tenants can have the same node names and the same marker (both on the default policy): one's decisions
    /// are never used for the other, and neither clears the other's (hosted audit, #642).
    #[test]
    fn a_tenants_decisions_are_its_own() {
        let cache = Cache::default();
        let a = Decisions { cache: &cache, tenant: "a", marker: Some("1|-/0".into()) };
        let b = Decisions { cache: &cache, tenant: "b", marker: Some("1|-/0".into()) };
        let key = || ("-@laptop".to_string(), "node\u{0}-@server".to_string());
        a.put(key(), true);
        assert_eq!(b.get(&key()), None, "a's answer is never b's");
        b.put(key(), false);
        assert_eq!((a.get(&key()), b.get(&key())), (Some(true), Some(false)));
        // Another marker in b leaves a's decisions alone.
        let b2 = Decisions { cache: &cache, tenant: "b", marker: Some("2|-/0".into()) };
        b2.put(key(), true);
        assert_eq!(a.get(&key()), Some(true));
    }
}
