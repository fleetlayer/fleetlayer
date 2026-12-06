//! Events nobody hears (sc-9602): which events signal trouble, the fleet's fallback for trouble that reaches no
//! subscriber, and the subjects whose events reached no subscriber lately (`fleetlayer endpoints`, `GET /v1/endpoints`).
//!
//! A build queue waited three hours with nobody told: its `lease.queue` events went to a subject no session
//! subscribed to, on a channel without a fallback. Now trouble nobody subscribes to goes to the fleet's trouble
//! fallback (`trouble_fallback: <tab>@<node>` in control.yaml) when its channel has no fallback of its own, and so
//! does the all-clear that follows it, each with a line saying nobody subscribes.

use crate::db::{self, Db, now_ms};
use fleetlayer_protocol::ext::Event;
use serde_json::Value;
use sqlx::Row;

/// The `channels` row that holds the fleet's trouble fallback: no channel can be named `*` (a read token's pattern
/// ending in `*` matches channels, it never names one).
pub const TROUBLE_FALLBACK: &str = "*";

/// How far back `fleetlayer endpoints` lists unheard subjects.
pub const LISTED_FOR_MS: i64 = 24 * 3600 * 1000;

/// How long a subject's record is kept after its last unheard event: long enough that an all-clear days after its
/// trouble still follows it to the fallback.
const KEEP_MS: i64 = 7 * 24 * 3600 * 1000;

/// The `severity` values a sender marks trouble with, in its event's body.
pub const TROUBLE_SEVERITIES: &[&str] = &["warning", "error", "critical"];

/// Whether `e` signals trouble: its sender says so with a `severity` of warning, error or critical at the top of
/// its body (Fleetlayer's plugins do, on a tripped `lease.queue`), or, from a webhook, an Alertmanager alert that's
/// firing (unless its `severity` label is `info` or `none`), a Sentry issue alert, or CI that failed on a default
/// branch. A `severity` the sender sets always wins: `info` says it's no trouble.
pub fn trouble(e: &Event) -> bool {
    let b = &e.body;
    if let Some(s) = b.get("severity").and_then(Value::as_str) {
        return TROUBLE_SEVERITIES.contains(&s.to_ascii_lowercase().as_str());
    }
    match e.kind.as_str() {
        "alertmanager.alert" => {
            let label = b.pointer("/labels/severity").and_then(Value::as_str).map(str::to_ascii_lowercase);
            b.get("status").and_then(Value::as_str) != Some("resolved")
                && !matches!(label.as_deref(), Some("info" | "none"))
        }
        "sentry.alert" => true,
        "github.workflow_run" => crate::hooks::fallback_takes(e),
        k if k.starts_with("circleci.") => crate::hooks::fallback_takes(e),
        _ => false,
    }
}

/// Whether an event that reaches no subscriber is recorded as unheard: not a session's status (a session nobody
/// watches is normal), nor what GitHub's and CircleCI's webhooks send that no fallback takes either (green runs,
/// pushes to branches nobody works on).
pub fn counts(e: &Event) -> bool {
    e.channel != crate::status::CHANNEL && crate::hooks::fallback_takes(e)
}

/// Where an event nobody subscribes to goes when its channel has no fallback, and the line its delivery carries.
pub enum Fallback {
    /// The channel's own fallback.
    Channel(String),
    /// A channel's fallback for the subjects a pattern matches (`visualcihq/*`), set by the fleet's admins.
    Subject { target: String, pattern: String },
    /// The fleet's trouble fallback, for trouble (or its all-clear: `clears`).
    Trouble { target: String, clears: bool },
}

impl Fallback {
    pub fn target(&self) -> &str {
        match self {
            Fallback::Channel(t) | Fallback::Subject { target: t, .. } | Fallback::Trouble { target: t, .. } => t,
        }
    }

    /// The line after the event, in Fleetlayer's own words, for the trouble fallback and a subject's fallback: a
    /// channel's own fallback gets its events as it always has. Nothing the sender chose (the channel, the subject) is
    /// in it, since it reads as Fleetlayer's: the event above names both, framed or on its header line. A subject
    /// fallback's pattern is the fleet's admins' own.
    pub fn line(&self) -> Option<String> {
        let why = match self {
            Fallback::Channel(_) => return None,
            Fallback::Subject { pattern, .. } => {
                return Some(format!(
                    "Nobody subscribes to this event's subject on its channel: it came to you as the fallback for the \
                     subjects matching `{pattern}` there. Subscribe to them yourself (`fleetlayer subscribe <channel> \
                     --subject <subject>`, both named above) to hear the rest of their events too."
                ));
            }
            Fallback::Trouble { clears: false, .. } => {
                "it signals trouble, so it came to you as the fleet's fallback for trouble nobody hears"
            }
            Fallback::Trouble { clears: true, .. } => {
                "it clears trouble that came to you as the fleet's fallback, so it came to you too"
            }
        };
        Some(format!(
            "Nobody subscribes to this event's subject on its channel: {why}. The session that owns it can hear these \
             itself with `fleetlayer subscribe <channel> --subject <subject>` (both are named above); `fleetlayer \
             endpoints` lists the subjects nobody hears."
        ))
    }
}

/// Whether `e` is the all-clear for trouble that went to the trouble fallback `to`: the trouble still open on its
/// channel and subject is of its kind (a drained node's notice on a build kind's subject clears nothing, nor takes the
/// place of the queue's own all-clear), and went to `to`.
pub async fn clears(db: &Db, tenant: &str, e: &Event, to: &str) -> anyhow::Result<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM unheard WHERE tenant = ? AND channel = ? AND subject = ? AND open_kind = ? AND open_fallback = ?",
    )
    .bind(tenant)
    .bind(&e.channel)
    .bind(e.subject.as_deref().unwrap_or_default())
    .bind(&e.kind)
    .bind(to)
    .fetch_optional(db)
    .await?;
    Ok(found.is_some())
}

/// Record an event that reached no subscriber. The counts start again when the subject's last one is over a day old,
/// so they're always about the last day. Trouble opens (or moves) the subject's open trouble; an event of the open
/// trouble's kind that isn't trouble closes it; any other event leaves it.
pub async fn note(db: &Db, tenant: &str, e: &Event, is_trouble: bool, fallback: Option<&str>) -> anyhow::Result<()> {
    let now = now_ms();
    let open_kind = is_trouble.then_some(e.kind.as_str());
    let open_fallback = if is_trouble { fallback } else { None };
    sqlx::query(
        "INSERT INTO unheard (tenant, channel, subject, events, troubles, last_kind, fallback, open_kind, open_fallback,
           first_at, last_at)
         VALUES (?, ?, ?, 1, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (tenant, channel, subject) DO UPDATE SET
           events = CASE WHEN unheard.last_at < ? THEN 1 ELSE unheard.events + 1 END,
           troubles = CASE WHEN unheard.last_at < ? THEN excluded.troubles
             ELSE unheard.troubles + excluded.troubles END,
           first_at = CASE WHEN unheard.last_at < ? THEN excluded.first_at ELSE unheard.first_at END,
           open_kind = CASE WHEN excluded.open_kind IS NOT NULL OR unheard.open_kind = excluded.last_kind
             THEN excluded.open_kind ELSE unheard.open_kind END,
           open_fallback = CASE WHEN excluded.open_kind IS NOT NULL OR unheard.open_kind = excluded.last_kind
             THEN excluded.open_fallback ELSE unheard.open_fallback END,
           last_kind = excluded.last_kind, fallback = excluded.fallback, last_at = excluded.last_at",
    )
    .bind(tenant)
    .bind(&e.channel)
    .bind(e.subject.as_deref().unwrap_or_default())
    .bind(i64::from(is_trouble))
    .bind(&e.kind)
    .bind(fallback)
    .bind(open_kind)
    .bind(open_fallback)
    .bind(now)
    .bind(now)
    .bind(now - LISTED_FOR_MS)
    .bind(now - LISTED_FOR_MS)
    .bind(now - LISTED_FOR_MS)
    .execute(db)
    .await?;
    Ok(())
}

/// A subscription to `channel` (one `subject`, or all of them) was made: what it covers isn't unheard any more.
pub async fn heard(db: &Db, tenant: &str, channel: &str, subject: Option<&str>) -> anyhow::Result<()> {
    // One to a whole repository covers its branches and commits too (sc-9928).
    sqlx::query(
        "DELETE FROM unheard WHERE tenant = ? AND channel = ?
           AND (? IS NULL OR subject = ? OR (? IS NOT NULL AND substr(subject, 1, length(?) + 1) = ? || '@')
             OR (? IS NOT NULL AND substr(subject, 1, length(?)) = ?))",
    )
    .bind(tenant)
    .bind(channel)
    .bind(subject)
    .bind(subject)
    .bind(subject.and_then(crate::db::whole_repo))
    .bind(subject.and_then(crate::db::whole_repo))
    .bind(subject.and_then(crate::db::whole_repo))
    // A `prefix/*` subject covers every subject that starts with `prefix/`.
    .bind(subject.and_then(crate::db::subject_prefix))
    .bind(subject.and_then(crate::db::subject_prefix))
    .bind(subject.and_then(crate::db::subject_prefix))
    .execute(db)
    .await?;
    Ok(())
}

/// Forget the subjects with nothing unheard for a week.
pub async fn prune(db: &Db) -> anyhow::Result<u64> {
    Ok(sqlx::query("DELETE FROM unheard WHERE last_at < ?").bind(now_ms() - KEEP_MS).execute(db).await?.rows_affected())
}

/// A subject whose events reached no subscriber in the last day.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unheard {
    pub channel: String,
    /// None for events without a subject.
    pub subject: Option<String>,
    pub events: i64,
    /// How many of them signalled trouble.
    pub troubles: i64,
    pub last_kind: String,
    /// The kind of trouble still open there (not yet followed by an event of its kind that isn't trouble).
    pub open_trouble: Option<String>,
    /// Where the last one went instead (a channel's or the fleet's fallback), if anywhere.
    pub fallback: Option<String>,
    pub first_at: i64,
    pub last_at: i64,
}

/// How many unheard subjects an answer lists at most.
pub const LISTED: usize = 500;

/// The subjects with events nobody subscribed to in the last day, trouble first, then the newest: all of them, for a
/// caller to filter (`listed_for`) and cut to [`LISTED`].
pub async fn list(db: &Db, tenant: &str) -> anyhow::Result<Vec<Unheard>> {
    let rows = sqlx::query(
        "SELECT channel, subject, events, troubles, last_kind, open_kind, fallback, first_at, last_at FROM unheard
         WHERE tenant = ? AND last_at >= ? ORDER BY troubles > 0 DESC, last_at DESC",
    )
    .bind(tenant)
    .bind(now_ms() - LISTED_FOR_MS)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Unheard {
            channel: r.get(0),
            subject: Some(r.get::<String, _>(1)).filter(|s| !s.is_empty()),
            events: r.get(2),
            troubles: r.get(3),
            last_kind: r.get(4),
            open_trouble: r.get(5),
            fallback: r.get(6),
            first_at: r.get(7),
            last_at: r.get(8),
        })
        .collect())
}

/// The unheard subjects on the channels `who` may subscribe to (a session, or `person:<handle>`), at most [`LISTED`].
pub async fn listed_for(app: &crate::App, tenant: &str, who: &str) -> anyhow::Result<Vec<Unheard>> {
    let mut may = std::collections::HashMap::new();
    let mut out = vec![];
    for u in list(&app.db, tenant).await? {
        if out.len() == LISTED {
            break;
        }
        let ok = match may.get(&u.channel) {
            Some(ok) => *ok,
            None => {
                let ok = matches!(
                    crate::authz::dry(app, tenant, who, "subscribe", &format!("channel:{}", u.channel)).await,
                    crate::authz::Dry::Allowed { .. }
                );
                may.insert(u.channel.clone(), ok);
                ok
            }
        };
        if ok {
            out.push(u);
        }
    }
    Ok(out)
}

/// control.yaml's `trouble_fallback`, the fleet's own (the default tenant's): set when the control plane starts.
static CONFIGURED: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

/// Sets control.yaml's `trouble_fallback`. It wins over a `*` row in the database, so a control plane rebuilt from
/// its settings keeps it.
pub fn configure(target: Option<String>) {
    *CONFIGURED.write().unwrap_or_else(|e| e.into_inner()) = target;
}

/// control.yaml's `trouble_fallback`, if it names one.
pub fn configured() -> Option<String> {
    CONFIGURED.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The fleet's trouble fallback, if one is set: control.yaml's for the default tenant, otherwise the `*` row that
/// `fleetlayer-control fallback --trouble` sets.
pub async fn trouble_fallback(db: &Db, tenant: &str) -> anyhow::Result<Option<String>> {
    pick(tenant, configured(), db::fallback(db, tenant, TROUBLE_FALLBACK).await?)
}

/// control.yaml's setting is the default tenant's alone; every other tenant has only its row.
fn pick(tenant: &str, configured: Option<String>, row: Option<String>) -> anyhow::Result<Option<String>> {
    Ok(match configured {
        Some(c) if tenant == db::DEFAULT_TENANT => Some(c),
        _ => row,
    })
}

/// Sets (or, with no target, removes) the fallback for the subjects `pattern` matches on `channel` (sc-10217).
pub async fn set_subject_fallback(
    db: &Db,
    tenant: &str,
    channel: &str,
    pattern: &str,
    target: Option<&str>,
) -> anyhow::Result<()> {
    let q = match target {
        Some(_) => {
            "INSERT INTO subject_fallbacks (tenant, channel, pattern, target) VALUES (?, ?, ?, ?)
             ON CONFLICT (tenant, channel, pattern) DO UPDATE SET target = excluded.target"
        }
        None => "DELETE FROM subject_fallbacks WHERE tenant = ? AND channel = ? AND pattern = ? AND ? IS NULL",
    };
    sqlx::query(q).bind(tenant).bind(channel).bind(pattern).bind(target).execute(db).await?;
    Ok(())
}

/// The fallbacks for subjects on `channel`, as `(pattern, target)`, by pattern.
pub async fn subject_fallbacks(db: &Db, tenant: &str, channel: &str) -> anyhow::Result<Vec<(String, String)>> {
    Ok(sqlx::query_as("SELECT pattern, target FROM subject_fallbacks WHERE tenant = ? AND channel = ? ORDER BY pattern")
        .bind(tenant)
        .bind(channel)
        .fetch_all(db)
        .await?)
}

/// The fallback for `subject` on `channel`, as `(pattern, target)`: the pattern that names it most closely (the
/// subject itself, then its whole repository, then the longest prefix), as subscriptions match subjects.
pub async fn subject_fallback(
    db: &Db,
    tenant: &str,
    channel: &str,
    subject: &str,
) -> anyhow::Result<Option<(String, String)>> {
    let rank = |pattern: &str| -> Option<usize> {
        if pattern == subject {
            Some(usize::MAX)
        } else if db::repo_of(subject) == Some(pattern) {
            Some(usize::MAX - 1)
        } else {
            let prefix = pattern.strip_suffix('*').filter(|p| p.ends_with('/'))?;
            subject.starts_with(prefix).then_some(prefix.len())
        }
    };
    Ok(subject_fallbacks(db, tenant, channel)
        .await?
        .into_iter()
        .filter_map(|(p, t)| Some((rank(&p)?, p, t)))
        .max_by_key(|(r, ..)| *r)
        .map(|(_, p, t)| (p, t)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::App;
    use serde_json::json;
    use std::sync::Arc;

    async fn app() -> Arc<App> {
        let app = Arc::new(App {
            db: db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        db::enrol(&app.db, db::DEFAULT_TENANT, "n").await.unwrap();
        crate::people::agent_admit(&app.db, db::DEFAULT_TENANT, "*@n", "admin").await.unwrap();
        app
    }

    fn queue(state: &str) -> Event {
        let severity = if state == "tripped" { "warning" } else { "info" };
        event("capacity", "lease.queue", Some("cigen"), json!({"state": state, "severity": severity}))
    }

    /// Where each delivery went, with the line it carried.
    async fn publish(app: &App, e: Event) -> Vec<(String, Option<String>)> {
        let r = crate::route::publish(app, db::DEFAULT_TENANT, e, "test").await.unwrap();
        r.deliveries.into_iter().map(|d| (d.target, d.watch)).collect()
    }

    #[tokio::test]
    async fn trouble_nobody_hears_goes_to_the_trouble_fallback_with_its_all_clear() {
        let app = app().await;
        let t = db::DEFAULT_TENANT;
        // Without a trouble fallback it goes nowhere, but it's recorded.
        assert!(publish(&app, queue("tripped")).await.is_empty());
        db::set_fallback(&app.db, t, TROUBLE_FALLBACK, Some("lead@n")).await.unwrap();
        let got = publish(&app, queue("tripped")).await;
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "lead@n");
        let line = got[0].1.as_deref().unwrap();
        assert!(
            line.starts_with("Nobody subscribes to this event's subject on its channel: it signals trouble"),
            "{line}"
        );
        // Its all-clear follows it, once; news that isn't trouble doesn't.
        let got = publish(&app, queue("cleared")).await;
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["lead@n"]);
        assert!(got[0].1.as_deref().unwrap().contains("it clears trouble"));
        assert!(publish(&app, queue("cleared")).await.is_empty(), "the trouble was already cleared");
        // Another kind on the same subject clears nothing (a drained node named like the build kind), and the queue's
        // own all-clear still follows.
        publish(&app, queue("tripped")).await;
        let drain = event("capacity", "node.drain", Some("cigen"), json!({}));
        assert!(publish(&app, drain).await.is_empty(), "not the queue's all-clear");
        assert_eq!(publish(&app, queue("cleared")).await.len(), 1, "the queue's own all-clear");
        let idle = event("capacity", "lease.idle", Some("box"), json!({"state": "tripped", "severity": "info"}));
        assert!(publish(&app, idle).await.is_empty());
        // Listed: the queue's subject with its counts, trouble first.
        let l = list(&app.db, t).await.unwrap();
        assert_eq!(l.len(), 2, "{l:?}");
        assert_eq!((l[0].subject.as_deref(), l[0].events, l[0].troubles), (Some("cigen"), 7, 3));
        assert_eq!(
            (l[0].open_trouble.as_deref(), l[0].fallback.as_deref()),
            (None, Some("lead@n")),
            "closed; the all-clear went there"
        );
        assert_eq!((l[1].subject.as_deref(), l[1].troubles), (Some("box"), 0));
    }

    #[tokio::test]
    async fn a_channels_own_fallback_comes_first_as_before() {
        let app = app().await;
        let t = db::DEFAULT_TENANT;
        db::set_fallback(&app.db, t, TROUBLE_FALLBACK, Some("lead@n")).await.unwrap();
        db::set_fallback(&app.db, t, "capacity", Some("ops@n")).await.unwrap();
        let got = publish(&app, queue("tripped")).await;
        assert_eq!(got, [("ops@n".to_string(), None)], "as before, without a line");
        // Not trouble: the channel's fallback takes it all the same, as before.
        let idle = event("capacity", "lease.idle", Some("box"), json!({"state": "tripped"}));
        assert_eq!(publish(&app, idle).await[0].0, "ops@n");
        assert_eq!(list(&app.db, t).await.unwrap()[0].fallback.as_deref(), Some("ops@n"));
    }

    #[tokio::test]
    async fn a_subscriber_hears_it_and_subscribing_clears_the_record() {
        let app = app().await;
        let t = db::DEFAULT_TENANT;
        db::set_fallback(&app.db, t, TROUBLE_FALLBACK, Some("lead@n")).await.unwrap();
        publish(&app, queue("tripped")).await;
        let other = event("capacity", "lease.queue", Some("other"), json!({"severity": "warning"}));
        publish(&app, other).await;
        let sub = db::Subscription {
            channel: "capacity".into(),
            subject: Some("cigen".into()),
            target: "owner@n".into(),
            ..Default::default()
        };
        db::subscribe(&app.db, t, &sub).await.unwrap();
        let l = list(&app.db, t).await.unwrap();
        assert_eq!(l.iter().map(|u| u.subject.as_deref()).collect::<Vec<_>>(), [Some("other")]);
        let got = publish(&app, queue("tripped")).await;
        assert_eq!(got, [("owner@n".to_string(), None)], "the subscriber, and no line");
        // A subscription to the whole channel covers every subject on it.
        db::subscribe(&app.db, t, &db::Subscription { subject: None, ..sub }).await.unwrap();
        assert!(list(&app.db, t).await.unwrap().is_empty());
    }

    #[test]
    fn control_yamls_trouble_fallback_wins_for_the_fleet_and_only_the_fleet() {
        let c = Some("lead@n".to_string());
        let row = Some("old@n".to_string());
        assert_eq!(pick(db::DEFAULT_TENANT, c.clone(), row.clone()).unwrap(), c);
        assert_eq!(pick(db::DEFAULT_TENANT, None, row.clone()).unwrap(), row);
        assert_eq!(pick("other", c, row.clone()).unwrap(), row);
    }

    #[test]
    fn nothing_publishes_on_the_trouble_fallbacks_row() {
        assert!(crate::route::outside_publish_allowed(TROUBLE_FALLBACK).is_err());
    }

    #[tokio::test]
    async fn statuses_and_webhook_noise_are_never_unheard() {
        let app = app().await;
        let t = db::DEFAULT_TENANT;
        let mut status = event(crate::status::CHANNEL, "session.idle", Some("a@n"), json!({"node": "n"}));
        status.dedupe_key = Some("s1".into());
        publish(&app, status).await;
        publish(&app, event("ci", "github.push", Some("o/r@topic"), json!({}))).await;
        assert!(list(&app.db, t).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_endpoints_answer_lists_them_for_who_may_subscribe() {
        let app = app().await;
        let t = db::DEFAULT_TENANT;
        publish(&app, queue("tripped")).await;
        let v = crate::hooks::endpoints_for(&app, t, "me@n").await.unwrap();
        assert_eq!(v["unheard"][0]["subject"], "cigen");
        assert_eq!(v["unheard"][0]["lastKind"], "lease.queue");
        let policy = "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"me@n\", can: subscribe, to: [\"channel:capacity\"] }\n";
        crate::authz::store(&app.db, t, policy).await.unwrap();
        let v = crate::hooks::endpoints_for(&app, t, "me@n").await.unwrap();
        assert_eq!(v["unheard"], json!([]), "{v}");
    }

    fn event(channel: &str, kind: &str, subject: Option<&str>, body: Value) -> Event {
        Event {
            channel: channel.into(),
            kind: kind.into(),
            subject: subject.map(Into::into),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: "s".into(),
            body,
        }
    }

    #[test]
    fn trouble_is_what_the_sender_marks_and_the_alerts_webhooks_bring() {
        let t = |kind: &str, body: Value| trouble(&event("c", kind, None, body));
        assert!(t("lease.queue", json!({"state": "tripped", "severity": "warning"})));
        assert!(t("x", json!({"severity": "CRITICAL"})));
        assert!(!t("lease.queue", json!({"state": "cleared", "severity": "info"})));
        assert!(!t("lease.idle", json!({"state": "tripped"})), "unmarked, it's no trouble");
        assert!(t("alertmanager.alert", json!({"status": "firing", "labels": {"severity": "critical"}})));
        assert!(t("alertmanager.alert", json!({"status": "firing", "labels": {}})));
        assert!(!t("alertmanager.alert", json!({"status": "firing", "labels": {"severity": "info"}})));
        assert!(!t("alertmanager.alert", json!({"status": "resolved", "labels": {"severity": "critical"}})));
        assert!(t("sentry.alert", json!({})));
        assert!(!t("sentry.issue", json!({})));
        let run = |conclusion: &str, branch: &str| json!({"action": "completed", "conclusion": conclusion, "branch": branch, "defaultBranch": "main"});
        assert!(t("github.workflow_run", run("failure", "main")));
        assert!(!t("github.workflow_run", run("failure", "topic")));
        assert!(!t("github.workflow_run", run("success", "main")));
        assert!(!t("github.issues", json!({"action": "opened"})));
    }

    #[test]
    fn what_counts_as_unheard_leaves_out_statuses_and_the_webhooks_noise() {
        assert!(counts(&event("capacity", "lease.queue", Some("box"), json!({}))));
        assert!(!counts(&event(crate::status::CHANNEL, "session.status", Some("a@n"), json!({}))));
        assert!(!counts(&event("ci", "github.push", Some("o/r@main"), json!({}))));
    }

    #[test]
    fn only_the_trouble_fallback_gets_a_line_and_it_holds_nothing_the_sender_chose() {
        let l = Fallback::Trouble { target: "lead@n".into(), clears: false }.line().unwrap();
        assert!(l.starts_with("Nobody subscribes to this event's subject on its channel: it signals trouble"), "{l}");
        assert!(l.contains("`fleetlayer subscribe <channel> --subject <subject>`"));
        let l = Fallback::Trouble { target: "lead@n".into(), clears: true }.line().unwrap();
        assert!(l.contains("it clears trouble"), "{l}");
        assert_eq!(Fallback::Channel("ops@n".into()).line(), None, "a channel's fallback gets events as before");
    }
}
