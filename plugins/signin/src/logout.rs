//! Signing out of every service (`docs/sso.md`, "Sessions and signing out", step 2c): OpenID Connect Back-Channel
//! Logout 1.0. Each sign-in session remembers which services it signed in to; when it ends (the person signs out, or
//! is signed out everywhere), each of those with a `backchannel_logout_uri` is sent a logout token naming the
//! session (`sid`) and the person (`sub`), and ends its own session for them.
//!
//! A service that's down when that happens would otherwise carry on honouring the session when it comes back, so
//! the logouts wait in `logouts.json` and are retried, backing off to once an hour, until each is delivered or the
//! session would have expired anyway. One undelivered for more than an hour is a problem in `/healthz`: a sign-out
//! that doesn't arrive is a hole, not noise.
//!
//! **Signing out everywhere** ends every session a person has, sends their logouts, drops their access tokens, and
//! has the control plane remove every device of theirs (the phone and Mac apps) added by then. That last step waits
//! in the same outbox and is retried the same way until the control plane confirms it: a control plane that's down
//! when someone signs out everywhere must not leave a lost phone signed in when it comes back.
//! The person does it from the sign-in page; an operator, for an account that may be in someone else's hands, with
//! `fleetlayer-signin signout --dir <folder> --person <id>`, which writes `revocations.json` for the running service
//! to act on within seconds.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::store::{Session, now_ms, sha256_hex};
use crate::web::App;

/// The `events` member a logout token must carry.
pub const EVENT: &str = "http://schemas.openid.net/event/backchannel-logout";
/// Retries back off from this to [`MAX_BACKOFF_MS`].
const FIRST_BACKOFF_MS: i64 = 30_000;
const MAX_BACKOFF_MS: i64 = 3_600_000;
/// Undelivered for longer than this, it's a problem.
pub const LATE_MS: i64 = 3_600_000;

/// A session's ID as services see it (the `sid` claim): derived from the key it's kept under, itself the SHA-256 of
/// the cookie, so it says nothing about the cookie and needs no field of its own.
pub fn sid(key: &str) -> String {
    sha256_hex(&format!("{key}:sid"))[..32].to_string()
}

/// One logout to send.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Logout {
    pub client: String,
    pub sub: String,
    pub sid: String,
    pub queued_at: i64,
    /// When the session would have ended anyway: after this there's nothing left to sign out of.
    pub give_up_at: i64,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub next_at: i64,
    #[serde(default)]
    pub last_error: Option<String>,
}

/// A person's devices for the control plane to remove: they signed out everywhere at `before`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSignout {
    pub person: String,
    pub before: i64,
    /// The sign-in sessions that ended: devices added from them go whenever they were added.
    #[serde(default)]
    pub sids: Vec<String>,
    /// Bumped whenever it's asked for again: a send in flight leaves it in the outbox unless it's still the same.
    #[serde(default)]
    pub generation: u64,
    pub queued_at: i64,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub next_at: i64,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Outbox {
    #[serde(default)]
    pub logouts: Vec<Logout>,
    /// Devices to sign out at the control plane, until it confirms.
    #[serde(default)]
    pub devices: Vec<DeviceSignout>,
    /// The latest sign-out everywhere the control plane has confirmed for each person, so a revocation that's acted
    /// on again (`revocations.json`, read every few seconds) isn't sent again.
    #[serde(default)]
    pub devices_sent: BTreeMap<String, i64>,
}

/// People signed out everywhere by the operator: person ID to when. Sessions started before then end.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Revocations {
    #[serde(default)]
    pub people: BTreeMap<String, i64>,
}

/// `fleetlayer-signin signout --dir <folder> --person <id>`: sign someone out everywhere from the command line.
pub fn revoke(dir: &Path, person: &str, now: i64) -> anyhow::Result<()> {
    let path = dir.join("revocations.json");
    let mut r: Revocations = match std::fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Revocations::default(),
        Err(e) => anyhow::bail!("{}: {e}", path.display()),
    };
    r.people.insert(person.to_string(), now);
    crate::store::write_private(&path, &serde_json::to_vec_pretty(&r)?)
}

fn backoff(attempts: u32) -> i64 {
    FIRST_BACKOFF_MS.saturating_mul(1i64 << attempts.min(20)).min(MAX_BACKOFF_MS)
}

impl App {
    /// The logouts a session that just ended owes: one per service it signed in to that takes them.
    pub(crate) fn logouts_for(&self, key: &str, s: &Session, now: i64) -> Vec<Logout> {
        s.clients
            .iter()
            .filter(|c| self.client(c).is_some_and(|c| c.backchannel_logout_uri.is_some()))
            .map(|c| Logout {
                client: c.clone(),
                sub: s.person.clone(),
                sid: sid(key),
                queued_at: now,
                give_up_at: s.expires_at,
                attempts: 0,
                next_at: now,
                last_error: None,
            })
            .collect()
    }

    pub(crate) async fn queue(&self, logouts: Vec<Logout>) -> anyhow::Result<()> {
        if logouts.is_empty() {
            return Ok(());
        }
        let mut out = self.store.logouts.lock().await;
        out.logouts.extend(logouts);
        self.store.save_logouts(&out)
    }

    /// End every session `person` started at or before `before`, send their logouts, and drop their access tokens.
    /// Returns how many sessions ended.
    pub async fn sign_out_everywhere(&self, person: &str, before: i64) -> anyhow::Result<usize> {
        let now = now_ms();
        let ended: Vec<(String, Session)> = {
            let mut sessions = self.store.sessions.lock().await;
            let keys: Vec<String> = sessions
                .sessions
                .iter()
                .filter(|(_, s)| s.person == person && s.created_at <= before)
                .map(|(k, _)| k.clone())
                .collect();
            let ended = keys.into_iter().filter_map(|k| sessions.sessions.remove(&k).map(|s| (k, s))).collect();
            self.store.save_sessions(&sessions)?;
            ended
        };
        self.drop_access_tokens(person).await;
        self.forward_cache.forget(person).await;
        let logouts = ended.iter().flat_map(|(k, s)| self.logouts_for(k, s, now)).collect();
        self.queue(logouts).await?;
        self.pending.lock().await.forget_codes_of(person);
        let sids: Vec<String> = ended.iter().map(|(k, _)| sid(k)).collect();
        self.queue_device_signout(person, before, &sids).await?;
        if !ended.is_empty() {
            tracing::info!(person, sessions = ended.len(), "signed out everywhere");
        }
        // Their devices at once when the control plane answers; otherwise the outbox retries.
        self.deliver_device_signouts().await;
        Ok(ended.len())
    }

    /// End every session of `person` last verified by the passkey `passkey` (it was removed), and every session with
    /// no record of its passkey (from before sessions kept one) started since that passkey was added, sending their
    /// logouts; and drop the person's access tokens, as signing out everywhere does. Answers the ended sessions' keys.
    pub async fn end_sessions_verified_by(
        &self,
        person: &str,
        passkey: &str,
        added_at: i64,
    ) -> anyhow::Result<Vec<String>> {
        let ended = self
            .end_sessions_where(person, |s| match s.passkey.as_deref() {
                Some(p) => p == passkey,
                None => s.created_at >= added_at,
            })
            .await?;
        if !ended.is_empty() {
            tracing::info!(person, sessions = ended.len(), "signed out the sessions of a removed passkey");
        }
        Ok(ended)
    }

    /// End every session of `person` that came through an upstream provider for the tenant `tenant`, or through any
    /// provider when it's None (an account there was unlinked, sc-10092), as [`Self::end_sessions_verified_by`] does.
    pub async fn end_sessions_via(&self, person: &str, tenant: Option<&str>) -> anyhow::Result<Vec<String>> {
        let ended = self
            .end_sessions_where(person, |s| {
                s.via_tenant.is_some() && (tenant.is_none() || s.via_tenant.as_deref() == tenant)
            })
            .await?;
        if !ended.is_empty() {
            tracing::info!(person, sessions = ended.len(), "signed out the sessions of an unlinked account");
        }
        Ok(ended)
    }

    /// End `person`'s sessions that `which` picks, sending their logouts and their devices' sign-outs, and drop the
    /// person's access tokens. Answers the ended sessions' keys.
    async fn end_sessions_where(&self, person: &str, which: impl Fn(&Session) -> bool) -> anyhow::Result<Vec<String>> {
        let now = now_ms();
        let ended = {
            let mut sessions = self.store.sessions.lock().await;
            let keys: Vec<String> = sessions
                .sessions
                .iter()
                .filter(|(_, s)| s.person == person && which(s))
                .map(|(k, _)| k.clone())
                .collect();
            let ended: Vec<(String, Session)> =
                keys.into_iter().filter_map(|k| sessions.sessions.remove(&k).map(|s| (k, s))).collect();
            (ended, self.store.save_sessions(&sessions))
        };
        // Its access tokens aren't tied to a session: all of the person's go, and services ask for new ones. Even when
        // saving failed (the sessions are gone here, and come back from the file only on a restart).
        self.drop_access_tokens(person).await;
        let ended = match ended {
            (ended, Ok(())) => ended,
            (_, Err(e)) => return Err(e),
        };
        if ended.is_empty() {
            return Ok(vec![]);
        }
        self.forward_cache.forget(person).await;
        let logouts = ended.iter().flat_map(|(k, s)| self.logouts_for(k, s, now)).collect();
        self.queue(logouts).await?;
        // And the devices those sessions added, which the passkey vouched for.
        let sids: Vec<String> = ended.iter().map(|(k, _)| sid(k)).collect();
        self.queue_device_signout(person, 0, &sids).await?;
        self.deliver_device_signouts().await;
        Ok(ended.into_iter().map(|(k, _)| k).collect())
    }

    /// Act on `revocations.json` (the `signout` command): sign out everyone named, for sessions from before then.
    pub async fn apply_revocations(&self) -> anyhow::Result<()> {
        let path = self.store.dir.join("revocations.json");
        let r: Revocations = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => anyhow::bail!("{}: {e}", path.display()),
        };
        for (person, at) in &r.people {
            let has =
                self.store.sessions.lock().await.sessions.values().any(|s| &s.person == person && s.created_at <= *at);
            if has {
                self.sign_out_everywhere(person, *at).await?;
            } else {
                // Someone with no browser session left may still have devices: those go too, once.
                self.queue_device_signout(person, *at, &[]).await?;
            }
        }
        Ok(())
    }

    /// Send `person`'s sign-out by the session `sid` again, even if one naming it is already waiting or in flight: a
    /// device was just added from it, perhaps after the control plane looked.
    pub(crate) async fn resend_device_signout(&self, person: &str, sid_: &str) -> anyhow::Result<()> {
        {
            let mut out = self.store.logouts.lock().await;
            if let Some(d) = out.devices.iter_mut().find(|d| d.person == person) {
                d.generation += 1;
                if !d.sids.iter().any(|s| s == sid_) {
                    d.sids.push(sid_.to_string());
                }
                d.next_at = now_ms();
                self.store.save_logouts(&out)?;
                return Ok(());
            }
        }
        self.queue_device_signout(person, 0, &[sid_.to_string()]).await
    }

    /// Whether the sign-in session with this `sid` is still there.
    pub(crate) async fn session_alive(&self, sid_: &str) -> bool {
        self.store.sessions.lock().await.sessions.keys().any(|k| sid(k) == sid_)
    }

    /// Have the control plane remove `person`'s devices added by `before` or from one of the sign-in sessions `sids`,
    /// unless it already has (with no sessions named, for that time or a later one). Kept in the outbox until it
    /// confirms; a second one for the same person before then is merged into it.
    pub(crate) async fn queue_device_signout(&self, person: &str, before: i64, sids: &[String]) -> anyhow::Result<()> {
        let mut out = self.store.logouts.lock().await;
        if sids.is_empty() && out.devices_sent.get(person).is_some_and(|at| *at >= before) {
            return Ok(());
        }
        match out.devices.iter_mut().find(|d| d.person == person) {
            Some(d) if d.before >= before && sids.iter().all(|s| d.sids.contains(s)) => return Ok(()),
            Some(d) => {
                d.generation += 1;
                d.before = d.before.max(before);
                for s in sids {
                    if !d.sids.contains(s) {
                        d.sids.push(s.clone());
                    }
                }
                d.next_at = now_ms();
            }
            None => out.devices.push(DeviceSignout {
                person: person.to_string(),
                before,
                sids: sids.to_vec(),
                generation: 0,
                queued_at: now_ms(),
                attempts: 0,
                next_at: now_ms(),
                last_error: None,
            }),
        }
        self.store.save_logouts(&out)
    }

    /// Send the control plane the device sign-outs that are due; failed ones wait longer each time, never given up.
    pub async fn deliver_device_signouts(&self) {
        let now = now_ms();
        let due: Vec<DeviceSignout> = {
            let out = self.store.logouts.lock().await;
            out.devices.iter().filter(|d| d.next_at <= now).cloned().collect()
        };
        for d in due {
            let result = self.control.signed_out(&d.person, d.before, &d.sids).await;
            let mut out = self.store.logouts.lock().await;
            let Some(i) = out.devices.iter().position(|x| x.person == d.person) else { continue };
            match result {
                // Done, unless a later sign-out everywhere came in meanwhile: that one is sent next.
                Ok(removed) => {
                    tracing::info!(person = %d.person, removed, "the control plane signed out their devices");
                    let sent = out.devices_sent.entry(d.person.clone()).or_insert(d.before);
                    *sent = (*sent).max(d.before);
                    if out.devices[i].generation == d.generation {
                        out.devices.remove(i);
                    }
                }
                Err(e) => {
                    let x = &mut out.devices[i];
                    x.attempts += 1;
                    x.next_at = now_ms() + backoff(x.attempts - 1);
                    x.last_error = Some(format!("{e:#}"));
                    tracing::warn!(person = %x.person, attempts = x.attempts, "their devices weren't signed out: {e:#}");
                }
            }
            if let Err(e) = self.store.save_logouts(&out) {
                tracing::warn!("saving the sign-out outbox: {e:#}");
            }
        }
    }

    /// Send the logouts that are due: delivered ones leave the outbox, failed ones wait longer each time. And the
    /// device sign-outs.
    pub async fn deliver_logouts(&self) {
        self.deliver_device_signouts().await;
        let now = now_ms();
        let due: Vec<Logout> = {
            let mut out = self.store.logouts.lock().await;
            let before = out.logouts.len();
            out.logouts.retain(|l| {
                let keep = l.give_up_at > now;
                if !keep {
                    tracing::warn!(client = %l.client, sid = %l.sid, "gave up on a sign-out: its session has expired anyway");
                }
                keep
            });
            if out.logouts.len() != before
                && let Err(e) = self.store.save_logouts(&out)
            {
                tracing::warn!("saving the sign-out outbox: {e:#}");
            }
            out.logouts.iter().filter(|l| l.next_at <= now).cloned().collect()
        };
        for l in due {
            let result = self.send_logout(&l).await;
            let mut out = self.store.logouts.lock().await;
            let Some(i) = out.logouts.iter().position(|x| x.client == l.client && x.sid == l.sid) else { continue };
            match result {
                Ok(()) => {
                    out.logouts.remove(i);
                }
                Err(e) => {
                    let x = &mut out.logouts[i];
                    x.attempts += 1;
                    x.next_at = now_ms() + backoff(x.attempts - 1);
                    x.last_error = Some(format!("{e:#}"));
                    tracing::warn!(client = %x.client, attempts = x.attempts, "a sign-out wasn't delivered: {e:#}");
                }
            }
            if let Err(e) = self.store.save_logouts(&out) {
                tracing::warn!("saving the sign-out outbox: {e:#}");
            }
        }
    }

    async fn send_logout(&self, l: &Logout) -> anyhow::Result<()> {
        let uri = self
            .client(&l.client)
            .and_then(|c| c.backchannel_logout_uri.clone())
            .ok_or_else(|| anyhow::anyhow!("{} no longer takes sign-outs", l.client))?;
        let now = now_ms() / 1000;
        let token = self.keys.sign_typed(
            "logout+jwt",
            &json!({
                "iss": self.settings.issuer, "aud": l.client, "iat": now, "exp": now + 120,
                "jti": fleetlayer_oidc::new_id(), "sub": l.sub, "sid": l.sid, "events": { EVENT: {} },
            }),
        )?;
        let body = form_urlencoded::Serializer::new(String::new()).append_pair("logout_token", &token).finish();
        let http = fleetlayer_oidc::client_for(&uri)?;
        let resp = http
            .post(&uri)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        anyhow::ensure!(resp.status().is_success(), "{uri} answered {}", resp.status());
        Ok(())
    }

    /// Logouts waiting more than an hour, for `/healthz`.
    pub(crate) async fn late_logouts(&self) -> Option<String> {
        let now = now_ms();
        let out = self.store.logouts.lock().await;
        if let Some(d) = out.devices.iter().find(|d| now - d.queued_at > LATE_MS) {
            return Some(format!(
                "a person's devices not signed out at the control plane for more than an hour: {}",
                d.last_error.as_deref().unwrap_or("not tried yet")
            ));
        }
        let late: Vec<&Logout> = out.logouts.iter().filter(|l| now - l.queued_at > LATE_MS).collect();
        let first = late.first()?;
        Some(format!(
            "{} sign-out(s) not delivered for more than an hour (to {}: {})",
            late.len(),
            first.client,
            first.last_error.as_deref().unwrap_or("not tried yet")
        ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn retries_back_off_to_an_hour() {
        assert_eq!(super::backoff(0), 30_000);
        assert_eq!(super::backoff(1), 60_000);
        assert_eq!(super::backoff(7), 3_600_000);
        assert_eq!(super::backoff(1000), 3_600_000);
    }
}
