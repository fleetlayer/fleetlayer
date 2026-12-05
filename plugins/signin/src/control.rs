//! The control plane, as the sign-in service reaches it: `/v1/signin/*` with the sign-in token (`docs/sso.md`).

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Membership {
    pub tenant: String,
    pub slug: String,
    pub name: String,
    pub handle: String,
    pub role: String,
    #[serde(default)]
    pub teams: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
}

/// The control plane's answer about a node's workload token.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkloadCheck {
    /// It doesn't refuse: the tenant's slug, and which enrolment of the node this is.
    Allowed { slug: String, enrolment: String },
    /// The node isn't enrolled (removed): its pin goes.
    NotEnrolled(String),
    /// The policy refuses it.
    Refused(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Person {
    pub id: String,
    pub display_name: String,
    /// Set by an operator on the control plane: verified, as far as services are concerned.
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub tenants: Vec<Membership>,
}

/// A request that didn't get an answer, in words for the person: nothing happened, so they can try again.
fn unreachable(e: &reqwest::Error) -> String {
    tracing::warn!("the control plane didn't answer: {e}");
    "sign-in can't reach the rest of Fleetlayer right now, so nothing was saved. Try again in a minute.".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Redeemed {
    pub tenant: String,
    pub person: String,
    pub handle: String,
    pub recovery: bool,
    /// The tenant's first person: the nodes that had no owner, theirs now.
    #[serde(default)]
    pub machines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Decision {
    pub allowed: bool,
    #[serde(default)]
    pub rules: Vec<String>,
    pub reason: String,
}

pub struct Control {
    base: String,
    token: String,
    http: reqwest::Client,
}

impl Control {
    pub fn new(base: &str, token: &str) -> Control {
        Control {
            base: base.trim_end_matches('/').to_string(),
            token: token.trim().to_string(),
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap_or_default(),
        }
    }

    async fn post(&self, path: &str, body: Value) -> anyhow::Result<Option<Value>> {
        let r = self.http.post(format!("{}{path}", self.base)).bearer_auth(&self.token).json(&body).send().await?;
        let status = r.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let text = r.text().await?;
        anyhow::ensure!(status.is_success(), "the control plane answered {status}: {text}");
        Ok(Some(serde_json::from_str(&text)?))
    }

    pub async fn person(&self, id: &str) -> anyhow::Result<Option<Person>> {
        match self.post("/v1/signin/person", json!({"person": id})).await? {
            Some(v) => {
                let p: Person = serde_json::from_value(v)?;
                // Whoever is signed in here is this service's own record: an answer about someone else (who may be
                // on this service's admin list) is never taken for them (sc-9080).
                anyhow::ensure!(p.id == id, "the control plane answered for another person than the one asked about");
                Ok(Some(p))
            }
            None => Ok(None),
        }
    }

    /// Redeem an invite: a new account (`display_name`) or someone signed in already (`person`).
    pub async fn redeem(
        &self,
        code: &str,
        display_name: Option<&str>,
        person: Option<&str>,
    ) -> anyhow::Result<Redeemed> {
        let body = match (display_name, person) {
            (_, Some(p)) => json!({"code": code, "person": p}),
            (n, None) => json!({"code": code, "display_name": n.unwrap_or("")}),
        };
        // Tried again only when the request never reached the control plane (it couldn't connect): once it has,
        // the invite may be spent, and a second try would fail or, worse, do it twice.
        let mut wait = Duration::from_millis(500);
        let mut tries = 0;
        let resp = loop {
            tries += 1;
            match self
                .http
                .post(format!("{}/v1/signin/invite_redeem", self.base))
                .bearer_auth(&self.token)
                .json(&body)
                .send()
                .await
            {
                Ok(r) => break r,
                Err(e) if e.is_connect() && tries < 4 => {
                    tracing::warn!("redeeming an invite: can't connect to the control plane (try {tries}): {e}");
                    tokio::time::sleep(wait).await;
                    wait *= 3;
                }
                Err(e) => anyhow::bail!("{}", unreachable(&e)),
            }
        };
        let status = resp.status();
        let text = resp.text().await?;
        anyhow::ensure!(status.is_success(), "{}", text.trim());
        Ok(serde_json::from_str(&text)?)
    }

    /// Whether an invite can still be used (`{tenant, tenant_name, handle, role, for_person}`), before anyone makes a
    /// passkey for it. `Err` is the reason, in words for the person.
    pub async fn invite_check(&self, code: &str) -> Result<Value, String> {
        let r = self
            .http
            .post(format!("{}/v1/signin/invite_check", self.base))
            .bearer_auth(&self.token)
            .json(&json!({"code": code}))
            .send()
            .await
            .map_err(|e| unreachable(&e))?;
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        if status.is_success() {
            return serde_json::from_str(&text).map_err(|e| format!("the control plane's answer: {e}"));
        }
        Err(if text.trim().is_empty() {
            format!("the control plane answered {status}")
        } else {
            text.trim().to_string()
        })
    }

    /// Someone an upstream provider vouches for joins its tenant as a member.
    pub async fn join(&self, tenant: &str, display_name: &str, hint: &str, via: &str) -> anyhow::Result<Redeemed> {
        let body = json!({"tenant": tenant, "display_name": display_name, "hint": hint, "via": via});
        let v = self.post("/v1/signin/join", body).await?.ok_or_else(|| anyhow::anyhow!("not found"))?;
        Ok(serde_json::from_value(v)?)
    }

    /// `person`'s teams from `upstream`'s groups (it replaces that upstream's, and keeps an admin's).
    pub async fn teams_sync(
        &self,
        tenant: &str,
        person: &str,
        upstream: &str,
        teams: &[String],
    ) -> anyhow::Result<Value> {
        let body = json!({"tenant": tenant, "person": person, "upstream": upstream, "teams": teams});
        self.post("/v1/signin/teams_sync", body).await?.ok_or_else(|| anyhow::anyhow!("not found"))
    }

    pub async fn check(&self, tenant: &str, who: &str, can: &str, to: &str) -> anyhow::Result<Decision> {
        let v = self
            .post("/v1/signin/check", json!({"tenant": tenant, "who": who, "can": can, "to": to}))
            .await?
            .ok_or_else(|| anyhow::anyhow!("not found"))?;
        Ok(serde_json::from_value(v)?)
    }

    /// Whether the control plane says no to a workload token for `node` (or to pinning its key, with no `aud`): the
    /// node isn't enrolled, or the policy refuses it. `Ok(Err(reason))` is its no; an error (it can't be asked) is
    /// treated as no by the caller, too.
    pub async fn workload_check(&self, tenant: &str, node: &str, aud: Option<&str>) -> anyhow::Result<WorkloadCheck> {
        let v = self
            .post("/v1/signin/workload_check", json!({"tenant": tenant, "node": node, "aud": aud}))
            .await?
            .ok_or_else(|| anyhow::anyhow!("the control plane has no /v1/signin/workload_check"))?;
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Ok(if v["allowed"] == true {
            WorkloadCheck::Allowed { slug: s("tenantSlug"), enrolment: s("enrolment") }
        } else if v["enrolled"] == false {
            WorkloadCheck::NotEnrolled(s("reason"))
        } else {
            WorkloadCheck::Refused(s("reason"))
        })
    }

    /// Record a sign-in event in the tenant's audit log. Best effort: a sign-in doesn't fail for want of its record.
    pub async fn event(&self, tenant: &str, person: &str, kind: &str, client: Option<&str>, detail: &str) {
        self.event_from(tenant, person, kind, client, detail, &Seen::default()).await
    }

    /// [`Self::event`], with where the browser was (its address and device), for the person's security email.
    pub async fn event_from(
        &self,
        tenant: &str,
        person: &str,
        kind: &str,
        client: Option<&str>,
        detail: &str,
        seen: &Seen,
    ) {
        let body = json!({"tenant": tenant, "person": person, "kind": kind, "client": client, "detail": detail,
            "ip": seen.ip, "device": seen.device});
        if let Err(e) = self.post("/v1/signin/event", body).await {
            tracing::warn!("recording {kind} for {person} in {tenant}: {e}");
        }
    }

    /// They signed out everywhere at `before` (milliseconds): the control plane removes every device of theirs added
    /// by then. How many it removed.
    /// And every device added from one of the sign-in sessions `sids`, whenever.
    pub async fn signed_out(&self, person: &str, before: i64, sids: &[String]) -> anyhow::Result<u64> {
        let v = self
            .post("/v1/signin/signed_out", json!({"person": person, "before": before, "sids": sids}))
            .await?
            .ok_or_else(|| anyhow::anyhow!("the control plane has no /v1/signin/signed_out"))?;
        Ok(v["removed"].as_u64().unwrap_or(0))
    }

    /// Add a device for someone who has just signed in: its ID and its token, which acts as them at the control
    /// plane and is passed on to the device once.
    /// `sid`: the browser's sign-in session that said yes with its passkey (as its ID tokens' `sid` claim): the control
    /// plane keeps it on the device, so the device's passkey freshness is that session's (sc-9087).
    pub async fn device(&self, tenant: &str, person: &str, label: &str, sid: &str) -> anyhow::Result<(String, String)> {
        let body = json!({"tenant": tenant, "person": person, "label": label, "sid": sid});
        let v = self
            .post("/v1/signin/device", body)
            .await?
            .ok_or_else(|| anyhow::anyhow!("the control plane has no /v1/signin/device"))?;
        match (v["id"].as_str(), v["token"].as_str()) {
            (Some(id), Some(token)) => Ok((id.to_string(), token.to_string())),
            _ => anyhow::bail!("the control plane's answer has no device"),
        }
    }

    /// Whether a device could be added for them now, for the tenant they're signing in for: `Err` says why not.
    pub async fn device_addable(&self, tenant: &str, person: &str) -> anyhow::Result<()> {
        let body = json!({"tenant": tenant, "person": person, "label": "Phone", "dry": true});
        self.post("/v1/signin/device", body)
            .await?
            .map(|_| ())
            .ok_or_else(|| anyhow::anyhow!("the control plane has no /v1/signin/device"))
    }

    /// `held`: the passkey doesn't vouch here (`People::vouches`: added through an invite and not approved by the
    /// operator yet), so the control plane mustn't count this use as a fresh passkey for changes that need one
    /// (sc-9087). `passkey` (`passkeys::id_of`) and `sid` (the session's, as its ID tokens carry it) say which passkey
    /// and which sign-in session the use was, so freshness can belong to that session, not to the person.
    pub async fn passkey_used(&self, person: &str, held: bool, passkey: &str, sid: &str) {
        let body = json!({"person": person, "held": held, "passkey": passkey, "sid": sid});
        if let Err(e) = self.post("/v1/signin/passkey", body).await {
            tracing::warn!("recording a passkey use for {person}: {e}");
        }
    }

    /// What an approval asks (`{id, from, verb, to, detail, status, holdMs, createdAt}`); none if there's no such
    /// approval in that tenant.
    pub async fn approval_view(&self, tenant: &str, approval: &str) -> anyhow::Result<Option<Value>> {
        self.post("/v1/signin/approval_view", json!({"tenant": tenant, "approval": approval})).await
    }

    /// An approver key as the control plane holds it now: `{status, person}` (`status: none` when it has no such key).
    /// Anything but a 200 with that shape is an error, never "gone": a 404 from a proxy, or a control plane without
    /// this route, mustn't make the sign-in service forget its pins.
    pub async fn approver_key(&self, tenant: &str, key: &str) -> anyhow::Result<Value> {
        let r = self
            .http
            .post(format!("{}/v1/signin/approver_key", self.base))
            .bearer_auth(&self.token)
            .json(&json!({"tenant": tenant, "key": key}))
            .send()
            .await?;
        let status = r.status();
        let text = r.text().await?;
        anyhow::ensure!(status.is_success(), "the control plane answered {status}: {text}");
        let v: Value = serde_json::from_str(&text)?;
        anyhow::ensure!(v["status"].is_string(), "the control plane's answer has no status: {text}");
        Ok(v)
    }

    /// Enrol an approver key as the person's device, with the device token the control plane just gave it
    /// (`POST /v1/approver_keys`, as the device itself would): `{id, request, fleet, …}`.
    pub async fn enrol_as_device(
        &self,
        device_token: &str,
        name: &str,
        sign: &str,
        read: &str,
    ) -> anyhow::Result<Value> {
        let r = self
            .http
            .post(format!("{}/v1/approver_keys", self.base))
            .bearer_auth(device_token)
            .json(&json!({"name": name, "signKey": sign, "readKey": read}))
            .send()
            .await?;
        let status = r.status();
        let text = r.text().await?;
        anyhow::ensure!(status.is_success(), "the control plane answered {status}: {text}");
        Ok(serde_json::from_str(&text)?)
    }

    pub async fn stepup(&self, tenant: &str, person: &str, approval: &str) -> Result<Value, String> {
        let body = json!({"tenant": tenant, "person": person, "approval": approval});
        let r = self
            .http
            .post(format!("{}/v1/signin/stepup", self.base))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("the control plane didn't answer: {e}"))?;
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        if status.is_success() {
            return serde_json::from_str(&text).map_err(|e| format!("the control plane's answer: {e}"));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err("there's no such request".into());
        }
        Err(if text.trim().is_empty() {
            format!("the control plane answered {status}")
        } else {
            text.trim().to_string()
        })
    }

    /// Tell the control plane whether the fingerprints of an approver key matched the person's device
    /// (`/v1/signin/enrol_confirm`). `Err` carries its reason.
    pub async fn enrol_confirm(
        &self,
        tenant: &str,
        person: &str,
        approval: &str,
        matches: bool,
    ) -> Result<Value, String> {
        let body = json!({"tenant": tenant, "person": person, "approval": approval, "matches": matches});
        let r = self
            .http
            .post(format!("{}/v1/signin/enrol_confirm", self.base))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("the control plane didn't answer: {e}"))?;
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        if status.is_success() {
            return serde_json::from_str(&text).map_err(|e| format!("the control plane's answer: {e}"));
        }
        Err(if text.trim().is_empty() {
            format!("the control plane answered {status}")
        } else {
            text.trim().to_string()
        })
    }

    /// Whether the control plane answers (`/healthz`).
    pub async fn reachable(&self) -> bool {
        matches!(self.http.get(format!("{}/healthz", self.base)).send().await, Ok(r) if r.status().is_success())
    }
}

/// Where a request came from, as a security email names it: the browser's address (the one the trusted proxy appended
/// to X-Forwarded-For) and a short label for its device from the User-Agent ("Safari on macOS"), never the whole string.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Seen {
    pub ip: Option<String>,
    pub device: Option<String>,
}

impl Seen {
    pub fn from(headers: &axum::http::HeaderMap, trusted_proxies: usize) -> Seen {
        let ip = crate::workload::source(headers, None, trusted_proxies);
        let ip = ip.parse::<std::net::IpAddr>().ok().map(|a| a.to_string());
        let ua = headers.get(axum::http::header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or_default();
        Seen { ip, device: device_of(ua) }
    }
}

/// "<browser> on <system>" from a User-Agent, or None when neither is recognised.
pub fn device_of(ua: &str) -> Option<String> {
    let system = [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Mac OS X", "macOS"),
        ("Macintosh", "macOS"),
        ("Windows", "Windows"),
        ("CrOS", "ChromeOS"),
        ("Linux", "Linux"),
    ]
    .iter()
    .find(|(k, _)| ua.contains(k))
    .map(|(_, v)| *v);
    // Order matters: Edge and Opera say Chrome too, Chrome says Safari too.
    let browser = [
        ("Edg/", "Edge"),
        ("OPR/", "Opera"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("CriOS/", "Chrome"),
        ("Chrome/", "Chrome"),
        ("Safari/", "Safari"),
        ("Fleetlayer", "the Fleetlayer app"),
    ]
    .iter()
    .find(|(k, _)| ua.contains(k))
    .map(|(_, v)| *v);
    match (browser, system) {
        (Some(b), Some(s)) => Some(format!("{b} on {s}")),
        (Some(b), None) => Some(b.to_string()),
        (None, Some(s)) => Some(s.to_string()),
        (None, None) => None,
    }
}

#[cfg(test)]
mod seen_tests {
    use super::*;

    #[test]
    fn a_device_is_named_from_its_user_agent() {
        let mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15";
        assert_eq!(device_of(mac).as_deref(), Some("Safari on macOS"));
        let chrome = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";
        assert_eq!(device_of(chrome).as_deref(), Some("Chrome on Windows"));
        let iphone = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/131.0 Mobile/15E148 Safari/604.1";
        assert_eq!(device_of(iphone).as_deref(), Some("Chrome on iPhone"));
        assert_eq!(device_of("curl/8.5"), None);
        let mut h = axum::http::HeaderMap::new();
        h.insert("x-forwarded-for", "6.6.6.6, 203.0.113.9".parse().unwrap());
        h.insert(axum::http::header::USER_AGENT, mac.parse().unwrap());
        assert_eq!(
            Seen::from(&h, 1),
            Seen { ip: Some("203.0.113.9".into()), device: Some("Safari on macOS".into()) },
            "the address the trusted proxy added, not what the client wrote"
        );
    }
}
