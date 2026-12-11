//! Phones' messages keys (sc-10486 stage 3, `fleetlayer_protocol::messages_key`): a key of the phone's own that signs
//! what its person says without asking for Face ID each time. Her approver key, pinned here when she confirmed it
//! (`/stepup`), vouches for it once ([`MessagesKeyAdd`]); the phone posts the vouch here and nodes fetch it to check a
//! say signed with that key. They check the vouch's signature themselves, with the approver key this service pins, so
//! this service can withhold a messages key, never make one up. Kept by approver key: a newer vouch from the same one
//! replaces the last (a reinstall), and it goes when the approver key stops counting ([`current_pin`]). Never served
//! where an approver key is asked for: `/workload/approver_keys` and everything that checks approvals don't see it.

use std::path::Path as FsPath;

use base64::Engine as _;
use fleetlayer_protocol::messages_key::{self as mk, MessagesKeyAdd, Vouch};

use super::*;

/// The most messages keys kept in one tenant: one per approver key, and a person has at most ten of those.
const MAX_PER_TENANT: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    tenant: String,
    person: String,
    messages_key: String,
    /// The vouch as the phone sent it, base64url: served as it is, for nodes to check.
    body: String,
    sig: String,
    /// When the phone signed it (ms): a vouch replaces this one only when it's newer.
    at: i64,
}

/// `workload/messages-keys.json`: every phone's messages key, by its approver key's ID.
pub struct Store {
    file: std::path::PathBuf,
    keys: Mutex<BTreeMap<String, Stored>>,
}

impl Store {
    pub fn open(file: &FsPath) -> anyhow::Result<Store> {
        let keys = match std::fs::read(file) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => anyhow::bail!("{}: {e}", file.display()),
        };
        Ok(Store { file: file.to_path_buf(), keys: Mutex::new(keys) })
    }

    /// Change the keys on a copy, save it, and only then take it: a failed save changes nothing.
    async fn change<T>(&self, f: impl FnOnce(&mut BTreeMap<String, Stored>) -> Result<T, String>) -> Result<T, String> {
        let mut keys = self.keys.lock().await;
        let mut next = keys.clone();
        let out = f(&mut next)?;
        crate::store::write_private(&self.file, &serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?)
            .map_err(|e| {
                tracing::error!("saving the messages keys: {e:#}");
                "the messages key couldn't be saved".to_string()
            })?;
        *keys = next;
        Ok(out)
    }

    /// Keep `s` for approver key `kid`: only newer than the one kept, and within the tenant's cap. Whether it replaced
    /// another key.
    async fn set(&self, kid: &str, s: Stored) -> Result<bool, String> {
        self.change(|keys| {
            let replaces = match keys.get(kid) {
                Some(old) if old.at >= s.at => {
                    return Err("a messages key as new or newer is kept for this phone already".into());
                }
                Some(old) => old.messages_key != s.messages_key,
                None if keys.values().filter(|k| k.tenant == s.tenant).count() >= MAX_PER_TENANT => {
                    return Err("this fleet has as many messages keys as it may keep".into());
                }
                None => false,
            };
            keys.insert(kid.to_string(), s);
            Ok(replaces)
        })
        .await
    }

    async fn get(&self, kid: &str) -> Option<Stored> {
        self.keys.lock().await.get(kid).cloned()
    }

    /// Keep a messages key for `kid` as if a vouch had been taken while its approver key counted.
    #[cfg(test)]
    pub(crate) async fn keep_for_test(&self, kid: &str, tenant: &str, person: &str) {
        let s = Stored {
            tenant: tenant.into(),
            person: person.into(),
            messages_key: String::new(),
            body: "e30".into(),
            sig: "AA".into(),
            at: 1,
        };
        self.set(kid, s).await.unwrap();
    }

    #[cfg(test)]
    pub(crate) async fn has(&self, kid: &str) -> bool {
        self.keys.lock().await.contains_key(kid)
    }

    async fn drop_key(&self, kid: &str) {
        if self.keys.lock().await.contains_key(kid) {
            let _ = self.change(|keys| Ok(keys.remove(kid))).await;
        }
    }
}

/// The vouch, read and checked: well formed, for this service, fresh, from an approver key that counts here for the
/// tenant and person it names, signed by it, for a messages key that's a P-256 point and not the approver key itself.
async fn check(
    app: &App,
    w: &Workload,
    v: &Vouch,
    now: i64,
) -> Result<(MessagesKeyAdd, Vec<u8>), (StatusCode, String)> {
    let refuse = |why: &str| (StatusCode::FORBIDDEN, why.to_string());
    let b64 = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok();
    let (Some(body), Some(sig)) = (b64(&v.body), b64(&v.sig)) else {
        return Err((StatusCode::BAD_REQUEST, "body and sig are base64url".into()));
    };
    let a: MessagesKeyAdd = serde_json::from_slice(&body)
        .map_err(|_| (StatusCode::BAD_REQUEST, "body isn't a messages key's vouch".into()))?;
    a.validate().map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if a.issuer != app.settings.issuer {
        return Err(refuse("this vouch is for another fleet's sign-in service"));
    }
    if a.at > now + CLOCK_SKEW_MS || now - a.at > mk::FRESH_MS {
        return Err(refuse("this vouch is too old, or dated ahead: the phone signs a new one"));
    }
    let pin = current_pin(app, w, &a.approver_key).await.map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, e))?;
    let Some(pin) = pin.filter(|p| p.tenant == a.tenant && p.person == a.person) else {
        return Err(refuse("this phone's approver key isn't one its person confirmed here"));
    };
    let std = base64::engine::general_purpose::STANDARD;
    let sign_key = std.decode(&pin.sign_key).unwrap_or_default();
    let messages_key = std.decode(&a.messages_key).map_err(|_| refuse("the messages key isn't base64"))?;
    if messages_key == sign_key || !p256_point(&messages_key) {
        return Err(refuse("the messages key is a P-256 key of its own"));
    }
    if !p256_verify(&sign_key, &mk::message(&body), &sig) {
        return Err(refuse("this vouch wasn't signed by the phone's approver key"));
    }
    Ok((a, messages_key))
}

/// Whether `key` is an uncompressed point on P-256.
fn p256_point(key: &[u8]) -> bool {
    use openssl::{bn::BigNumContext, ec, nid::Nid};
    key.len() == 65
        && key[0] == 4
        && ec::EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).is_ok_and(|group| {
            BigNumContext::new().is_ok_and(|mut ctx| {
                ec::EcPoint::from_bytes(&group, key, &mut ctx)
                    .is_ok_and(|p| p.is_on_curve(&group, &mut ctx).unwrap_or(false))
            })
        })
}

/// A short fingerprint of a messages key, for the person's security channel: the first 8 bytes of its SHA-256.
fn fingerprint(key: &[u8]) -> String {
    use sha2::Digest as _;
    let d = sha2::Sha256::digest(key);
    d[..8].chunks(2).map(|c| format!("{:02x}{:02x}", c[0], c[1])).collect::<Vec<_>>().join(" ")
}

/// `POST /workload/messages_keys` (JSON [`Vouch`]): a phone's messages key, vouched for by its approver key; kept, the
/// newest per approver key, and told on its person's security channel (`messages_key_set`), so a key set without her
/// shows.
pub async fn post(State(app): State<Arc<App>>, peer: Peer, headers: HeaderMap, Json(v): Json<Vouch>) -> Response {
    let Some(w) = &app.workload else { return off() };
    let now = now_ms();
    let from = source(&headers, peer.0, w.trusted_proxies);
    if !w.messages_keys_posted.lock().await.allow(now, &[(from, 10)], 120) {
        return bad(StatusCode::TOO_MANY_REQUESTS, "too many messages keys sent: try again in a minute");
    }
    let (a, key) = match check(&app, w, &v, now).await {
        Ok(checked) => checked,
        Err((status, why)) => return bad(status, why),
    };
    let stored = Stored {
        tenant: a.tenant.clone(),
        person: a.person.clone(),
        messages_key: a.messages_key.clone(),
        body: v.body.clone(),
        sig: v.sig.clone(),
        at: a.at,
    };
    let replaced = match w.messages_keys.set(&a.approver_key, stored).await {
        Ok(replaced) => replaced,
        Err(why) => return bad(StatusCode::CONFLICT, why),
    };
    let what = if replaced { "a new messages key" } else { "a messages key" };
    let detail = format!("{what} {} for approver key {}", fingerprint(&key), a.approver_key);
    app.control.event_from(&a.tenant, &a.person, "messages_key_set", None, &detail, &app.seen(&headers, peer)).await;
    tracing::info!(tenant = %a.tenant, person = %a.person, approver_key = %a.approver_key, replaced, "a messages key was set");
    Json(json!({"kept": true})).into_response()
}

/// `GET /workload/messages_keys/<approver key>`: the phone's messages key while its approver key counts here
/// ([`current_pin`]), with the vouch as the phone signed it, `{key, tenant, person, messagesKey, body, sig}`; 404 when
/// there's none or the approver key doesn't count (dropped for good once the control plane says it's removed). Public
/// keys only, like `/workload/approver_keys`.
pub async fn get(State(app): State<Arc<App>>, axum::extract::Path(kid): axum::extract::Path<String>) -> Response {
    let Some(w) = app.workload.as_ref() else { return off() };
    let none = || (StatusCode::NOT_FOUND, "no messages key for that approver key counts here").into_response();
    match current_pin(&app, w, &kid).await {
        Ok(Some(pin)) => match w.messages_keys.get(&kid).await {
            Some(s) if s.tenant == pin.tenant && s.person == pin.person => Json(json!({
                "key": kid, "tenant": s.tenant, "person": s.person, "messagesKey": s.messages_key,
                "body": s.body, "sig": s.sig,
            }))
            .into_response(),
            _ => none(),
        },
        Ok(None) => {
            // Unpinned for good (the control plane said it's removed): its messages key goes with it.
            if !w.approvers.lock().await.contains_key(&kid) {
                w.messages_keys.drop_key(&kid).await;
            }
            none()
        }
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e).into_response(),
    }
}
