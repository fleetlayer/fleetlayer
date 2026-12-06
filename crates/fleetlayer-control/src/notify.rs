//! People's notification settings (sc-10142): which events notify a person and on which of their devices, as their
//! defaults and per session, kept on the plane so the phone, the web chat and the desktop all follow one set. A
//! session's mute stays its `mark` (`devices.rs`); everything else is in `notify_settings`.
//!
//! Who may change them (`docs/notifications.md`):
//! - the person, from a device of theirs or through a delegate token naming them (`GET`/`PUT /v1/me/notify`);
//! - an agent for its node's owner, for their defaults and any session both may read (`link/notify`);
//! - an agent for someone else, only for a session it started, or one on its own node that was shared with them, and
//!   only while they let agents (`agentsMay`, on unless they turn it off). Never their defaults.
//!
//! Who set each part is kept per part (`events_by`, `devices_by`, `muted_by`), so a person's later change to one part
//! never makes an agent's choice of another theirs. Each write changes only the columns it names, in one statement.
//!
//! Every agent's change is audited. A permission prompt the person may answer still reaches their phone when it was
//! an agent that muted the session or left `needs-you` out: only the person can silence those.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row as _;

use crate::App;
use crate::api::internal;
use crate::db::{DEFAULT_TENANT, Db, now_ms};

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

/// What can notify: a session waiting for its person (a permission, a plan, its start-up screen), one asking a
/// question, one finished, and every message.
pub const EVENTS: &[&str] = &["needs-you", "question", "done", "message"];
/// Where: the phone app, the web chat, the desktop app, Slack, email.
pub const DEVICES: &[&str] = &["phone", "web", "desktop", "slack", "email"];
/// What notifies when nobody chose.
const DEFAULT_EVENTS: &[&str] = &["needs-you", "question"];
/// Who set a row: the person themselves.
const PERSON: &str = "person";

/// One row: the defaults (scope "") or one session's (`<id>@<node>`). None: as the defaults say.
#[derive(Debug, Clone, Default)]
struct Row {
    events: Option<Vec<String>>,
    events_by: Option<String>,
    devices: Option<Vec<String>>,
    devices_by: Option<String>,
    muted_by: Option<String>,
    agents_may: Option<bool>,
    set_by: String,
}

/// Everything one person set.
#[derive(Debug, Default)]
pub struct Settings {
    defaults: Row,
    sessions: HashMap<String, Row>,
}

/// What reaches a person from one session, all settings applied.
#[derive(Debug, Clone, PartialEq)]
pub struct Effective {
    pub events: Vec<String>,
    pub devices: Vec<String>,
    pub muted: bool,
    /// An agent set something here (the mute, or what notifies): a permission prompt they may answer still reaches
    /// them.
    pub by_agent: bool,
}

impl Effective {
    pub fn delivers(&self, event: &str, device: &str) -> bool {
        !self.muted && self.events.iter().any(|e| e == event) && self.devices.iter().any(|d| d == device)
    }

    pub fn json(&self) -> Value {
        json!({"events": self.events, "devices": self.devices, "muted": self.muted, "byAgent": self.by_agent})
    }
}

fn list(v: Option<String>) -> Option<Vec<String>> {
    v.and_then(|t| serde_json::from_str(&t).ok())
}

fn owned(l: &[&str]) -> Vec<String> {
    l.iter().map(|s| (*s).to_string()).collect()
}

impl Settings {
    pub async fn of(db: &Db, tenant: &str, person: &str) -> anyhow::Result<Settings> {
        let rows = sqlx::query(
            "SELECT scope, events, events_by, devices, devices_by, muted_by, agents_may, set_by FROM notify_settings
             WHERE tenant = ? AND person = ?",
        )
        .bind(tenant)
        .bind(person)
        .fetch_all(db)
        .await?;
        let mut s = Settings::default();
        for r in rows {
            let row = Row {
                events: list(r.get(1)),
                events_by: r.get(2),
                devices: list(r.get(3)),
                devices_by: r.get(4),
                muted_by: r.get(5),
                agents_may: r.get::<Option<i64>, _>(6).map(|a| a != 0),
                set_by: r.get(7),
            };
            match r.get::<String, _>(0) {
                scope if scope.is_empty() => s.defaults = row,
                scope => drop(s.sessions.insert(scope, row)),
            }
        }
        Ok(s)
    }

    /// Whether agents may set their notifications for sessions shared with them.
    pub fn agents_may(&self) -> bool {
        self.defaults.agents_may.unwrap_or(true)
    }

    /// What reaches them from the session `<id>@<node>`, `muted` being its mark.
    pub fn effective(&self, node: &str, id: &str, muted: bool) -> Effective {
        let d = &self.defaults;
        let s = self.sessions.get(&format!("{id}@{node}"));
        // Each part by whoever set the value in force: a person's later change to another part makes nothing theirs.
        let agent = |by: &Option<String>| by.as_deref().is_some_and(|b| b != PERSON);
        let (events, ev_agent) = match (s.and_then(|s| s.events.clone()), &d.events) {
            (Some(e), _) => (e, s.is_some_and(|s| agent(&s.events_by))),
            (None, Some(e)) => (e.clone(), agent(&d.events_by)),
            (None, None) => (owned(DEFAULT_EVENTS), false),
        };
        let (devices, dev_agent) = match (s.and_then(|s| s.devices.clone()), &d.devices) {
            (Some(v), _) => (v, s.is_some_and(|s| agent(&s.devices_by))),
            (None, Some(v)) => (v.clone(), agent(&d.devices_by)),
            (None, None) => (owned(DEVICES), false),
        };
        let muted_by_agent = muted && s.is_some_and(|s| s.muted_by.is_some());
        Effective { events, devices, muted, by_agent: ev_agent || dev_agent || muted_by_agent }
    }

    fn json(&self) -> Value {
        let row = |r: &Row| json!({"events": r.events, "devices": r.devices, "setBy": r.set_by});
        let mut sessions: Vec<Value> = self
            .sessions
            .iter()
            .map(|(k, r)| {
                let mut v = row(r);
                v["session"] = json!(k);
                v
            })
            .collect();
        sessions.sort_by(|a, b| a["session"].as_str().cmp(&b["session"].as_str()));
        json!({
            "defaults": {
                "events": self.defaults.events.clone().unwrap_or_else(|| owned(DEFAULT_EVENTS)),
                "devices": self.defaults.devices.clone().unwrap_or_else(|| owned(DEVICES)),
                "setBy": (!self.defaults.set_by.is_empty()).then_some(&self.defaults.set_by),
            },
            "agentsMay": self.agents_may(),
            "sessions": sessions,
        })
    }
}

/// Whether the person muted the session `<id>@<node>` (its mark).
pub async fn muted(db: &Db, tenant: &str, person: &str, node: &str, id: &str) -> bool {
    let m: Option<i64> = sqlx::query_scalar(
        "SELECT muted FROM session_marks WHERE tenant = ? AND person = ? AND node = ? AND session_id = ?",
    )
    .bind(tenant)
    .bind(person)
    .bind(node)
    .bind(id)
    .fetch_optional(db)
    .await
    .unwrap_or(None);
    m == Some(1)
}

/// What reaches `person` from the session `<id>@<node>`.
pub async fn effective(db: &Db, tenant: &str, person: &str, node: &str, id: &str) -> anyhow::Result<Effective> {
    let s = Settings::of(db, tenant, person).await?;
    Ok(s.effective(node, id, muted(db, tenant, person, node, id).await))
}

/// A change to one scope: the defaults (`session` None) or one session (`(node, id)`).
#[derive(Debug, Default, Clone)]
pub struct Change {
    pub events: Option<Vec<String>>,
    pub devices: Option<Vec<String>>,
    pub muted: Option<bool>,
    pub reset: bool,
    pub agents_may: Option<bool>,
}

impl Change {
    fn is_empty(&self) -> bool {
        self.events.is_none()
            && self.devices.is_none()
            && self.muted.is_none()
            && !self.reset
            && self.agents_may.is_none()
    }

    /// Checks the names, each once.
    fn clean(mut self, session: bool) -> Result<Change, String> {
        fn names(v: &mut Option<Vec<String>>, allowed: &[&str], what: &str) -> Result<(), String> {
            let Some(l) = v else { return Ok(()) };
            let mut out: Vec<String> = Vec::new();
            for n in l.iter().map(|n| n.trim().to_ascii_lowercase()).filter(|n| !n.is_empty()) {
                if !allowed.contains(&n.as_str()) {
                    return Err(format!("{n} isn't {what}: one of {}", allowed.join(", ")));
                }
                if !out.contains(&n) {
                    out.push(n);
                }
            }
            *v = Some(out);
            Ok(())
        }
        names(&mut self.events, EVENTS, "an event")?;
        names(&mut self.devices, DEVICES, "a device")?;
        if !session && self.muted.is_some() {
            return Err("a mute is for one session: name it".into());
        }
        if session && self.agents_may.is_some() {
            return Err("whether agents may set them is one of the defaults, not a session's".into());
        }
        Ok(self)
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.reset {
            parts.push("reset".to_string());
        }
        if let Some(e) = &self.events {
            parts.push(format!("events {}", e.join(",")));
        }
        if let Some(d) = &self.devices {
            parts.push(format!("devices {}", d.join(",")));
        }
        if let Some(m) = self.muted {
            parts.push(if m { "muted" } else { "unmuted" }.to_string());
        }
        if let Some(a) = self.agents_may {
            parts.push(format!("agents may: {a}"));
        }
        parts.join("; ")
    }
}

/// Write `c` for `person`, `by` being [`PERSON`] or the agent (`<caller>@<node>`). One statement per table, each
/// changing only the columns `c` names, so two writers at once never put back what the other changed.
async fn write(
    db: &Db,
    tenant: &str,
    person: &str,
    session: Option<(&str, &str)>,
    c: &Change,
    by: &str,
) -> anyhow::Result<()> {
    let scope = session.map(|(node, id)| format!("{id}@{node}")).unwrap_or_default();
    let now = now_ms();
    let text = |l: &Option<Vec<String>>| l.as_ref().map(|l| serde_json::to_string(l).unwrap_or_default());
    // A reset clears what notifies (and a session's mute), never whether agents may set them: that's the person's.
    let (set_events, events) = if c.reset { (true, None) } else { (c.events.is_some(), text(&c.events)) };
    let (set_devices, devices) = if c.reset { (true, None) } else { (c.devices.is_some(), text(&c.devices)) };
    let muted = match (session, c.muted, c.reset) {
        (Some(_), Some(m), _) => Some(m),
        (Some(_), None, true) => Some(false),
        _ => None,
    };
    let muted_by = muted.filter(|m| *m && by != PERSON).map(|_| by.to_string());
    let mut tx = db.begin().await?;
    sqlx::query(
        "INSERT INTO notify_settings (tenant, person, scope, events, events_by, devices, devices_by, muted_by,
           agents_may, set_by, updated_at)
         VALUES (?1, ?2, ?3, ?4, CASE WHEN ?5 AND ?4 IS NOT NULL THEN ?11 END, ?6, CASE WHEN ?7 AND ?6 IS NOT NULL
           THEN ?11 END, ?8, ?9, ?11, ?12)
         ON CONFLICT (tenant, person, scope) DO UPDATE SET
           events = CASE WHEN ?5 THEN excluded.events ELSE notify_settings.events END,
           events_by = CASE WHEN ?5 THEN excluded.events_by ELSE notify_settings.events_by END,
           devices = CASE WHEN ?7 THEN excluded.devices ELSE notify_settings.devices END,
           devices_by = CASE WHEN ?7 THEN excluded.devices_by ELSE notify_settings.devices_by END,
           muted_by = CASE WHEN ?10 THEN excluded.muted_by ELSE notify_settings.muted_by END,
           agents_may = COALESCE(excluded.agents_may, notify_settings.agents_may),
           set_by = excluded.set_by, updated_at = excluded.updated_at",
    )
    .bind(tenant)
    .bind(person)
    .bind(&scope)
    .bind(events)
    .bind(set_events)
    .bind(devices)
    .bind(set_devices)
    .bind(&muted_by)
    .bind(c.agents_may.map(i64::from))
    .bind(muted.is_some())
    .bind(by)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    if let (Some(m), Some((node, id))) = (muted, session) {
        sqlx::query(
            "INSERT INTO session_marks (tenant, person, node, session_id, marked_changed, unread, muted, updated_at)
             VALUES (?, ?, ?, ?, -1, 0, ?, ?)
             ON CONFLICT (tenant, person, node, session_id) DO UPDATE SET muted = excluded.muted,
             updated_at = excluded.updated_at",
        )
        .bind(tenant)
        .bind(person)
        .bind(node)
        .bind(id)
        .bind(i64::from(m))
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The person muted or unmuted a session themselves (`POST /v1/sessions/mark`): an agent's mute is theirs now.
pub async fn person_muted(db: &Db, tenant: &str, person: &str, node: &str, id: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE notify_settings SET muted_by = NULL WHERE tenant = ? AND person = ? AND scope = ?")
        .bind(tenant)
        .bind(person)
        .bind(format!("{id}@{node}"))
        .execute(db)
        .await?;
    Ok(())
}

#[path = "notify_agents.rs"]
mod agents;
pub use agents::{from_agent, resolve};

// ---------------------------------------------------------------- the person's routes

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Put {
    /// `<id>@<node>`; absent: their defaults.
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    events: Option<Vec<String>>,
    #[serde(default)]
    devices: Option<Vec<String>>,
    #[serde(default)]
    muted: Option<bool>,
    #[serde(default)]
    reset: bool,
    #[serde(default)]
    agents_may: Option<bool>,
}

/// `GET /v1/me/notify`: the person's settings.
pub async fn get(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult {
    let person = crate::notifications::person(&app, &headers).await?;
    Ok(Json(Settings::of(&app.db, DEFAULT_TENANT, &person).await.map_err(internal)?.json()))
}

/// `PUT /v1/me/notify`: change them, for a session they may read or their defaults. Answers them all.
pub async fn put(State(app): State<Arc<App>>, headers: HeaderMap, Json(p): Json<Put>) -> ApiResult {
    let person = crate::notifications::person(&app, &headers).await?;
    let bad = |e: String| (StatusCode::BAD_REQUEST, e);
    let session = match &p.session {
        None => None,
        Some(s) => {
            let (id, node) = s
                .rsplit_once('@')
                .filter(|(i, n)| !i.is_empty() && !n.is_empty())
                .ok_or_else(|| bad(format!("{s} isn't <sessionId>@<node>")))?;
            let listed = crate::db::node_sessions(&app.db, DEFAULT_TENANT, node).await.map_err(internal)?;
            if !listed.iter().any(|x| x["sessionId"].as_str() == Some(id)) {
                return Err((StatusCode::NOT_FOUND, format!("no session {s}")));
            }
            let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
            let handle = fleet.tenant(DEFAULT_TENANT).and_then(|t| t.handles.get(&person)).cloned().unwrap_or_default();
            let who = format!("person:{handle}");
            // A session they may not read answers like one that isn't there.
            if !crate::route::may_read_session(&app, DEFAULT_TENANT, &who, s, Some(id), node).await {
                return Err((StatusCode::NOT_FOUND, format!("no session {s}")));
            }
            Some((node.to_string(), id.to_string()))
        }
    };
    let c = Change { events: p.events, devices: p.devices, muted: p.muted, reset: p.reset, agents_may: p.agents_may };
    let c = c.clean(session.is_some()).map_err(bad)?;
    if !c.is_empty() {
        let at = session.as_ref().map(|(n, i)| (n.as_str(), i.as_str()));
        write(&app.db, DEFAULT_TENANT, &person, at, &c, PERSON).await.map_err(internal)?;
        // Their devices show it at once.
        app.links.fleet_touched();
    }
    Ok(Json(Settings::of(&app.db, DEFAULT_TENANT, &person).await.map_err(internal)?.json()))
}

#[cfg(test)]
#[path = "notify_tests.rs"]
pub(crate) mod tests;
