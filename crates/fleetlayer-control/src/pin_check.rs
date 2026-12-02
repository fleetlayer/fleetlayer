//! A node that trusts the wrong key for a signed bundle (sc-8849): each target node publishes a `sync.pin` reading
//! when a bundle's trusted source changes, and a source that signs publishes its key as `bundle.signing_key` (the Claude
//! hub's). When a node's newest pin for a bundle names a key its source doesn't sign with, the control plane says so
//! on the `secrets` channel (`secrets.pin_mismatch`), once, and again when they agree (`secrets.pin_ok`).
//!
//! sc-7968's rule (a target trusts only the key its own config names) prevents a forged pin from now on; this notices
//! one made before it, or a mistake. A control plane that's been taken over could keep quiet about it, which is why
//! the rule is the prevention and this is only the alarm.
//!
//! - A pin to a node (an unsigned source) is never compared.
//! - During a rotation's 30-day overlap the source's reading names the key it's moving from too (`rotatingFrom`): a
//!   target still pinned to it, waiting for its next bundle, is right.
//! - Which bundles a key signs: its reading's `bundles` (the Claude hub's tokens and Codex bundles), else its key.

use std::collections::{BTreeMap, BTreeSet};

use fleetlayer_protocol::ext::Event;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;

/// The channel of `secrets.pin_mismatch` and `secrets.pin_ok`. Only the control plane publishes on it.
pub const CHANNEL: &str = "secrets";

/// A key as both readings name it.
const KEY_PREFIX: &str = "ed25519:";

/// One node trusting a key its source doesn't sign with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub bundle: String,
    pub node: String,
    /// The source node.
    pub from: String,
    pub pinned: String,
    pub published: String,
}

/// The mismatches in the newest readings: `keys` are `bundle.signing_key` readings, `pins` are `sync.pin` ones (as
/// [`crate::readings::latest`] answers them).
pub fn mismatches(keys: &[Value], pins: &[Value]) -> Vec<Mismatch> {
    // (source node, bundle) → (the key it signs with, every key a pin may name now).
    let mut signs: BTreeMap<(String, String), (String, BTreeSet<String>)> = BTreeMap::new();
    for k in keys {
        let (Some(node), Some(key)) = (k["node"].as_str(), k["data"]["key"].as_str()) else { continue };
        let mut accepted = BTreeSet::from([key.to_string()]);
        if let Some(old) = k["data"]["rotatingFrom"].as_str() {
            accepted.insert(old.to_string());
        }
        let bundles: Vec<String> = match k["data"]["bundles"].as_array() {
            Some(b) => b.iter().filter_map(|b| b.as_str().map(str::to_string)).collect(),
            None => k["key"].as_str().map(str::to_string).into_iter().collect(),
        };
        for b in bundles {
            signs.insert((node.to_string(), b), (key.to_string(), accepted.clone()));
        }
    }
    let mut out = vec![];
    for p in pins {
        let d = &p["data"];
        let (Some(node), Some(bundle), Some(from), Some(now)) =
            (p["node"].as_str(), d["bundle"].as_str(), d["from"].as_str(), d["now"].as_str())
        else {
            continue;
        };
        if !now.starts_with(KEY_PREFIX) {
            continue;
        }
        let Some((published, accepted)) = signs.get(&(from.to_string(), bundle.to_string())) else { continue };
        if !accepted.contains(now) {
            out.push(Mismatch {
                bundle: bundle.into(),
                node: node.into(),
                from: from.into(),
                pinned: now.into(),
                published: published.clone(),
            });
        }
    }
    out
}

/// Compares the newest pins with the newest published keys, and says what changed: a new mismatch (or a different
/// one) once, and its end once.
pub async fn check(app: &App, tenant: &str) -> anyhow::Result<()> {
    let keys = crate::readings::latest(&app.db, tenant, &["bundle.signing_key".to_string()]).await?;
    let pins = crate::readings::latest(&app.db, tenant, &["sync.pin".to_string()]).await?;
    let now: BTreeMap<(String, String), Mismatch> =
        mismatches(&keys, &pins).into_iter().map(|m| ((m.bundle.clone(), m.node.clone()), m)).collect();
    let rows = sqlx::query("SELECT bundle, node, pinned, published FROM pin_alerts WHERE tenant = ?")
        .bind(tenant)
        .fetch_all(&app.db)
        .await?;
    let known: BTreeMap<(String, String), (String, String)> =
        rows.iter().map(|r| ((r.get(0), r.get(1)), (r.get(2), r.get(3)))).collect();
    for (k, m) in &now {
        if known.get(k) == Some(&(m.pinned.clone(), m.published.clone())) {
            continue;
        }
        sqlx::query(
            "INSERT INTO pin_alerts (tenant, bundle, node, pinned, published, at) VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT (tenant, bundle, node) DO UPDATE SET pinned = excluded.pinned, published = excluded.published,
             at = excluded.at",
        )
        .bind(tenant)
        .bind(&m.bundle)
        .bind(&m.node)
        .bind(&m.pinned)
        .bind(&m.published)
        .bind(crate::db::now_ms())
        .execute(&app.db)
        .await?;
        let summary = format!(
            "{} trusts {} for {}, but {} signs it with {}: set the plugin's key: on {} to the key {} prints, and see \
             docs/plugins/claude-auth-manager.md",
            m.node, m.pinned, m.bundle, m.from, m.published, m.node, m.from
        );
        publish(app, tenant, "secrets.pin_mismatch", m, summary).await;
    }
    for ((bundle, node), (pinned, published)) in &known {
        if now.contains_key(&(bundle.clone(), node.clone())) {
            continue;
        }
        sqlx::query("DELETE FROM pin_alerts WHERE tenant = ? AND bundle = ? AND node = ?")
            .bind(tenant)
            .bind(bundle)
            .bind(node)
            .execute(&app.db)
            .await?;
        let m = Mismatch {
            bundle: bundle.clone(),
            node: node.clone(),
            from: String::new(),
            pinned: pinned.clone(),
            published: published.clone(),
        };
        publish(app, tenant, "secrets.pin_ok", &m, format!("{node} no longer trusts the wrong key for {bundle}")).await;
    }
    Ok(())
}

async fn publish(app: &App, tenant: &str, kind: &str, m: &Mismatch, summary: String) {
    let e = Event {
        channel: CHANNEL.into(),
        kind: kind.into(),
        subject: Some(format!("{}@{}", m.bundle, m.node)),
        at: jiff::Timestamp::now(),
        dedupe_key: None,
        summary,
        body: json!({"bundle": m.bundle, "node": m.node, "from": (!m.from.is_empty()).then_some(&m.from),
                     "pinned": m.pinned, "published": m.published}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer pin check").await;
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUB: &str = "ed25519:hubkey";

    fn key(data: Value) -> Value {
        json!({"kind": "bundle.signing_key", "key": "claude-auth-manager/tokens", "node": "hub", "data": data})
    }

    fn pin(node: &str, bundle: &str, now: &str) -> Value {
        json!({"kind": "sync.pin", "key": format!("{bundle}@{node}"), "node": node,
               "data": {"bundle": bundle, "from": "hub", "now": now}})
    }

    #[test]
    fn a_pin_to_another_key_is_a_mismatch_and_a_rotation_or_a_node_pin_is_not() {
        let keys = [key(json!({"key": HUB, "bundles": ["claude-auth-manager/tokens", "claude-auth-manager/codex"]}))];
        let pins = [
            pin("laptop", "claude-auth-manager/tokens", HUB),
            pin("server", "claude-auth-manager/tokens", "ed25519:forged"),
            pin("server", "claude-auth-manager/codex", "ed25519:forged"),
            pin("old", "claude-auth-manager/tokens", "hub"),
            pin("other", "someone/else", "ed25519:whatever"),
        ];
        let m = mismatches(&keys, &pins);
        let got: Vec<(&str, &str)> = m.iter().map(|m| (m.node.as_str(), m.bundle.as_str())).collect();
        assert_eq!(got, [("server", "claude-auth-manager/tokens"), ("server", "claude-auth-manager/codex")]);
        assert_eq!((m[0].pinned.as_str(), m[0].published.as_str()), ("ed25519:forged", HUB));
        // During a rotation's overlap, the old key is still right.
        let keys = [key(json!({"key": "ed25519:new", "rotatingFrom": HUB}))];
        assert!(mismatches(&keys, &[pin("laptop", "claude-auth-manager/tokens", HUB)]).is_empty());
        assert_eq!(mismatches(&keys, &[pin("laptop", "claude-auth-manager/tokens", "ed25519:other")]).len(), 1);
        // Without `bundles`, a key signs the bundle it's keyed by.
        assert!(mismatches(&keys, &[pin("laptop", "claude-auth-manager/codex", "ed25519:other")]).is_empty());
    }

    #[tokio::test]
    async fn a_mismatch_alerts_once_and_its_end_once() {
        let app = crate::App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        };
        let events = |app: &crate::App| {
            let db = app.db.clone();
            async move {
                sqlx::query_scalar::<_, String>("SELECT kind FROM events WHERE channel = 'secrets' ORDER BY id")
                    .fetch_all(&db)
                    .await
                    .unwrap()
            }
        };
        let publish = |node: &str, r: Value| {
            let (app, node) = (&app, node.to_string());
            async move {
                crate::readings::publish(app, "default", &node, vec![r]).await.unwrap();
            }
        };
        let reading = |kind: &str, key: &str, data: Value| json!({"kind": kind, "key": key, "at": jiff::Timestamp::now().to_string(), "data": data});
        publish("hub", reading("bundle.signing_key", "claude-auth-manager/tokens", json!({"key": HUB}))).await;
        let tokens = json!({"bundle": "claude-auth-manager/tokens", "from": "hub", "now": "ed25519:forged"});
        publish("server", reading("sync.pin", "claude-auth-manager/tokens@server", tokens)).await;
        assert_eq!(events(&app).await, ["secrets.pin_mismatch"]);
        // Heard again: no second alert.
        publish("hub", reading("bundle.signing_key", "claude-auth-manager/tokens", json!({"key": HUB}))).await;
        assert_eq!(events(&app).await, ["secrets.pin_mismatch"]);
        // The node moves to the right key: cleared, once.
        let fixed = json!({"bundle": "claude-auth-manager/tokens", "from": "hub", "now": HUB});
        publish("server", reading("sync.pin", "claude-auth-manager/tokens@server", fixed)).await;
        publish("hub", reading("bundle.signing_key", "claude-auth-manager/tokens", json!({"key": HUB}))).await;
        assert_eq!(events(&app).await, ["secrets.pin_mismatch", "secrets.pin_ok"]);
        // Only the control plane publishes on the channel.
        assert!(crate::route::outside_publish_allowed(CHANNEL).is_err());
    }
}
