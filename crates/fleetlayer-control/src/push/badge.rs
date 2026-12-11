//! The app icon's badge on people's phones (sc-12464): it follows Needs you, wherever an item was answered, snoozed or
//! withdrawn (the phone, the dashboard, a terminal, the asking session).
//!
//! A notification carries the person's count when it's sent, but nothing else would tell a phone the count went down.
//! So this pass works out each person's count after anything that may change it (an event, a session's list, a Needs you
//! write: [`nudge`]) and every [`SWEEP`] besides (a snooze running out). Each phone whose app takes badge updates
//! (`push_badges`, set when it turned push on) and was last told another number gets a badge update: a note sealed to the
//! phone like a notification, `{"v": 1, "kind": "badge", "count", "at"}`, sent through the relay's `POST /v1/badge`,
//! which delivers it silently for the app to open in the background.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use sqlx::Row;

use super::{KEY, Sent, Stored, clear_if, from_store, http, relays, seal};
use crate::App;
use crate::db::DEFAULT_TENANT;

/// How long a pass waits after a nudge, so a burst of changes makes one pass.
const SETTLE: Duration = Duration::from_secs(3);
/// The least time between two passes, however often they're nudged (sessions change all the time while agents work).
const GAP: Duration = Duration::from_secs(10);
/// A pass this often even with no nudge: snoozes run out with nothing to say so.
const SWEEP: Duration = Duration::from_secs(300);

static NUDGE: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// When the last pass finished (ms), for `/healthz`: 0 before the first.
static LAST_PASS: AtomicI64 = AtomicI64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Why badge updates aren't reaching phones, from the passes since the last one that got through; none when they are.
static FAILING: Mutex<Option<(u32, String)>> = Mutex::new(None);
/// A relay that answered 404 (from before badge updates) was logged once already.
static OLD_RELAY_SAID: AtomicBool = AtomicBool::new(false);

/// Something a person's Needs you count may depend on changed: a pass follows within seconds.
pub fn nudge() {
    NUDGE.notify_one();
}

/// Start the passes.
pub fn start(app: Arc<App>) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        loop {
            pass(&app).await;
            LAST_PASS.store(crate::db::now_ms(), Ordering::Relaxed);
            tokio::time::sleep(GAP).await;
            tokio::select! {
                _ = NUDGE.notified() => tokio::time::sleep(SETTLE).await,
                _ = tokio::time::sleep(SWEEP) => {}
            }
        }
    });
}

/// What `/healthz` reports degraded: passes that stopped, or badge updates that haven't got through for three passes.
pub fn problems() -> Vec<String> {
    let mut out = vec![];
    let last = LAST_PASS.load(Ordering::Relaxed);
    if STARTED.load(Ordering::Relaxed) && last > 0 && crate::db::now_ms() - last > 3 * SWEEP.as_millis() as i64 {
        out.push("the phones' badge updates stopped: no pass in 15 minutes".to_string());
    }
    if let Some((n, why)) = FAILING.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *n >= 3
    {
        out.push(format!("badge updates aren't reaching phones: {why}"));
    }
    out
}

/// The phones that take badge updates: (device, person, relay, stored handle, recipient, the count last sent).
type Phone = (String, String, String, String, String, Option<i64>);

async fn phones(app: &App) -> anyhow::Result<Vec<Phone>> {
    let rows = sqlx::query(
        "SELECT id, person, push_relay, push_handle, push_recipient, push_badge_sent FROM devices
         WHERE tenant = ? AND push_badges = 1 AND push_handle IS NOT NULL AND COALESCE(last_used_at, created_at) >= ?
         ORDER BY id",
    )
    .bind(DEFAULT_TENANT)
    .bind(crate::db::now_ms() - crate::devices::IDLE_EXPIRY_MS)
    .fetch_all(&app.db)
    .await?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5))).collect())
}

/// One pass: each phone whose count changed is told the new one. Answers how many were told.
pub(crate) async fn pass(app: &App) -> usize {
    let list = match phones(app).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("reading the phones for badge updates: {e}");
            return 0;
        }
    };
    let mut counts: std::collections::HashMap<String, Option<i64>> = Default::default();
    let (mut told, mut failure) = (0, None);
    for (device, person, relay, stored, recipient, sent) in list {
        if !counts.contains_key(&person) {
            counts.insert(person.clone(), crate::todo::count_for(app, &person).await);
        }
        let Some(count) = counts[&person] else { continue };
        if sent == Some(count) {
            continue;
        }
        let Stored::Handle(handle) = from_store(KEY.get(), DEFAULT_TENANT, &device, &stored) else { continue };
        let note = json!({"v": 1, "kind": "badge", "count": count, "at": crate::db::now_ms()});
        let sealed = match seal(&recipient, &serde_json::to_vec(&note).unwrap_or_default()) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(%device, "sealing a badge update: {e}");
                continue;
            }
        };
        match post(&relay, &handle, sealed).await {
            Badge::Sent(Sent::Yes) => {
                told += 1;
                record(app, &device, count).await;
            }
            Badge::Sent(Sent::Gone) => {
                tracing::info!(%device, "the push relay forgot this phone's handle: push is off for it until it registers again");
                if let Err(e) = clear_if(app, DEFAULT_TENANT, &device, &stored).await {
                    tracing::warn!(%device, "forgetting a gone push handle: {e}");
                }
            }
            Badge::OldRelay => {
                if !OLD_RELAY_SAID.swap(true, Ordering::Relaxed) {
                    tracing::warn!(%relay, "this push relay doesn't take badge updates yet (404 on /v1/badge): phones' badges \
                        change only with notifications until it's upgraded");
                }
            }
            Badge::Sent(Sent::No(why)) => {
                tracing::warn!(%device, "a badge update wasn't delivered: {why}");
                failure = Some(why);
            }
        }
    }
    let mut failing = FAILING.lock().unwrap_or_else(|e| e.into_inner());
    *failing = failure.map(|why| (failing.as_ref().map_or(0, |(n, _)| *n) + 1, why));
    told
}

/// The count a device's phone was told, by a badge update or a notification.
pub(crate) async fn record(app: &App, device: &str, count: i64) {
    if let Err(e) = sqlx::query("UPDATE devices SET push_badge_sent = ? WHERE tenant = ? AND id = ?")
        .bind(count)
        .bind(DEFAULT_TENANT)
        .bind(device)
        .execute(&app.db)
        .await
    {
        tracing::warn!(%device, "recording a phone's badge: {e}");
    }
}

enum Badge {
    Sent(Sent),
    /// The relay is from before badge updates.
    OldRelay,
}

async fn post(relay: &str, handle: &str, sealed: String) -> Badge {
    if !relays().iter().any(|r| r == relay) {
        return Badge::Sent(Sent::No(format!("{relay} isn't one of this control plane's push_relays")));
    }
    let body = json!({"handle": handle, "sealed": sealed});
    match http()
        .post(format!("{relay}/v1/badge"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => Badge::Sent(Sent::Yes),
        Ok(r) if r.status() == reqwest::StatusCode::GONE => Badge::Sent(Sent::Gone),
        Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => Badge::OldRelay,
        Ok(r) => Badge::Sent(Sent::No(format!("{relay} answered {}", r.status()))),
        Err(e) => Badge::Sent(Sent::No(format!("reaching {relay}: {}", e.without_url()))),
    }
}
