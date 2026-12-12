use super::*;
use crate::chatgpt::{Held, SIGNIN_WITHIN, SignedIn};

/// A sign-in started on the page.
pub(super) struct Signin {
    at: Instant,
    state: State_,
}

enum State_ {
    /// Waiting for the person to enter `code` at `url`.
    Waiting {
        url: String,
        code: String,
    },
    Done(u32),
    Failed(String),
}

/// How many sign-ins may wait for their code at once.
const WAITING_MAX: usize = 3;
/// How long a finished sign-in's outcome is kept for the page to read.
const KEPT: Duration = Duration::from_secs(3600);

impl Hub {
    /// Start a ChatGPT sign-in: Codex, in a new folder of the hub's, asks OpenAI for a device code. Answers the
    /// sign-in's ID, the page to open and the code to enter there; the sign-in becomes a Codex account once Codex says
    /// it completed (within [`SIGNIN_WITHIN`]).
    pub async fn start_chatgpt(self: &Arc<Self>, label: Option<String>) -> Result<Value, String> {
        // Each waits with a Codex running for up to SIGNIN_WITHIN: a few at once is plenty. Its place is taken now,
        // before anything is awaited, so requests at once can't all slip under the limit.
        let id = new_id();
        let mut pending = self.chatgpt_logins.lock().await;
        pending.retain(|_, s| s.at.elapsed() < KEPT);
        if pending.values().filter(|s| matches!(s.state, State_::Waiting { .. })).count() >= WAITING_MAX {
            return Err(
                "Several ChatGPT sign-ins are already waiting for their code: finish one, or wait a quarter of an hour."
                    .into(),
            );
        }
        let starting = State_::Waiting { url: String::new(), code: String::new() };
        pending.insert(id.clone(), Signin { at: Instant::now(), state: starting });
        drop(pending);
        let started = self.begin_chatgpt(&id, label).await;
        if started.is_err() {
            self.chatgpt_logins.lock().await.remove(&id);
        }
        started
    }

    async fn begin_chatgpt(self: &Arc<Self>, id: &str, label: Option<String>) -> Result<Value, String> {
        let name = crate::chatgpt::new_home(&self.cfg.dir).map_err(|e| format!("making the sign-in's folder: {e}"))?;
        let home = crate::chatgpt::root(&self.cfg.dir).join(&name);
        let started = async {
            let mut s = crate::chatgpt::start(&self.cfg.codex, &home).await?;
            let code = s.begin().await?;
            Ok::<_, String>((s, code))
        }
        .await;
        let (mut server, (url, code, login_id)) = match started {
            Ok(x) => x,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&home);
                return Err(e);
            }
        };
        let waiting = State_::Waiting { url: url.clone(), code: code.clone() };
        self.chatgpt_logins.lock().await.insert(id.to_string(), Signin { at: Instant::now(), state: waiting });
        let hub = self.clone();
        let key = id.to_string();
        tokio::spawn(async move {
            let done = async {
                server.finish(&login_id, SIGNIN_WITHIN).await?;
                let (plan, email) = server.account(false).await?;
                drop(server);
                let signed = crate::chatgpt::signed_in(&home, plan, email)?;
                hub.add_chatgpt(name.clone(), signed, label).await
            }
            .await;
            if let Err(e) = &done {
                // Signed out at OpenAI too, so a sign-in refused as a duplicate leaves no grant without a holder.
                tracing::warn!("a ChatGPT sign-in for Codex didn't complete: {e}");
                crate::chatgpt::forget(&hub.cfg.codex, &hub.cfg.dir, &name).await;
            }
            let state = match done {
                Ok(n) => State_::Done(n),
                Err(e) => State_::Failed(e),
            };
            hub.chatgpt_logins.lock().await.insert(key, Signin { at: Instant::now(), state });
        });
        Ok(json!({"id": id, "url": url, "code": code}))
    }

    /// Where a sign-in started on the page is: waiting (with its code), done (with its account's number) or failed.
    pub async fn chatgpt_signin(&self, id: &str) -> Option<Value> {
        let pending = self.chatgpt_logins.lock().await;
        Some(match &pending.get(id)?.state {
            State_::Waiting { url, code } => json!({"state": "waiting", "url": url, "code": code}),
            State_::Done(n) => json!({"state": "done", "number": n}),
            State_::Failed(e) => json!({"state": "failed", "error": crate::codex::clean(e)}),
        })
    }

    /// A completed sign-in becomes a Codex account: the lowest free number, named after its email unless the person
    /// gave a name. Refused when that ChatGPT account is here already.
    pub(super) async fn add_chatgpt(&self, home: String, s: SignedIn, label: Option<String>) -> Result<u32, String> {
        let now = Timestamp::now();
        let mut store = self.store.lock().await;
        let account = s.tokens["account_id"].as_str().filter(|a| !a.is_empty());
        let same = |a: &crate::codex::Account| {
            a.secret == s.access
                || a.chatgpt.as_ref().is_some_and(|c| account.is_some_and(|x| c.tokens["account_id"] == x))
        };
        if store.codex.values().any(same) {
            return Err("That ChatGPT account is already here.".into());
        }
        let label = label
            .map(|l| l.trim().chars().take(80).collect::<String>())
            .filter(|l| !l.is_empty())
            .or_else(|| s.email.clone());
        let number = (1..).find(|n| !store.codex.contains_key(n)).unwrap_or(1);
        let held = Held {
            tokens: s.tokens,
            home,
            plan: s.plan,
            email: s.email,
            refreshed_at: Some(now),
            refresh_error: None,
            tried_at: None,
        };
        let account = crate::codex::Account {
            kind: crate::codex::Kind::Chatgpt,
            secret: s.access,
            label,
            added_at: now,
            expires_at: s.expires_at,
            chatgpt: Some(held),
        };
        store.codex.insert(number, account);
        let snapshot = store.clone();
        drop(store);
        self.save(&snapshot).await.map_err(|e| e.to_string())?;
        tracing::info!(number, "Codex account added: a ChatGPT sign-in");
        Ok(number)
    }

    /// Renew each ChatGPT sign-in that's due (`chatgpt::due`): a week before its token ends, or after a machine's
    /// check failed with it. The machines get the new token with their next bundle.
    pub async fn renew_chatgpt(&self) {
        let now = Timestamp::now();
        let health = self.codex_health.lock().await.clone();
        let due: Vec<(u32, String)> = {
            let store = self.store.lock().await;
            store
                .codex
                .iter()
                .filter_map(|(n, a)| {
                    let held = a.chatgpt.as_ref()?;
                    let failed = machine_failed(*n, &health);
                    crate::chatgpt::due(held, a.expires_at, failed, now).then(|| (*n, held.home.clone()))
                })
                .collect()
        };
        for (n, home) in due {
            let renewed =
                crate::chatgpt::renew(&self.cfg.codex, &crate::chatgpt::root(&self.cfg.dir).join(&home)).await;
            let mut store = self.store.lock().await;
            // The same account still: a number taken again by a new sign-in while this one renewed has another folder.
            let Some(a) = store.codex.get_mut(&n).filter(|a| same_sign_in(a, &home)) else { continue };
            let Some(held) = a.chatgpt.as_mut() else { continue };
            held.tried_at = Some(Timestamp::now());
            match renewed {
                Ok(s) => {
                    took(a, s);
                    tracing::info!(number = n, "renewed a ChatGPT sign-in for Codex");
                }
                Err(e) => {
                    tracing::warn!(number = n, "renewing a ChatGPT sign-in for Codex: {e}");
                    held.refresh_error = Some(e);
                }
            }
            let snapshot = store.clone();
            drop(store);
            if let Err(e) = self.save(&snapshot).await {
                tracing::error!("saving the hub after renewing a ChatGPT sign-in: {e}");
            }
        }
    }
}

/// Whether account `a` is still the sign-in kept in folder `home`: its number may have been removed and taken by a new
/// sign-in while the hub talked to Codex.
fn same_sign_in(a: &crate::codex::Account, home: &str) -> bool {
    a.chatgpt.as_ref().is_some_and(|h| h.home == home)
}

/// A renewed sign-in into its account: the machines get its new token with their next bundle.
fn took(a: &mut crate::codex::Account, s: SignedIn) {
    let Some(held) = a.chatgpt.as_mut() else { return };
    a.secret = s.access;
    a.expires_at = s.expires_at;
    held.tokens = s.tokens;
    held.plan = s.plan.or(held.plan.take());
    held.email = s.email.or(held.email.take());
    held.refreshed_at = Some(Timestamp::now());
    held.tried_at = held.refreshed_at;
    held.refresh_error = None;
}

impl Hub {
    /// Each ChatGPT sign-in's usage, read through Codex as a `codex.usage` reading with source `poll`, so the usage
    /// screens show Codex's limits when no Codex session runs (sc-12682). A sign-in Codex renewed while answering is
    /// saved like any renewal. A sign-in that can't be read is left out: its renewal and its machines' checks report
    /// a broken sign-in.
    pub async fn chatgpt_usage(&self) -> Vec<ext::Reading> {
        let homes: Vec<(u32, String)> = {
            let store = self.store.lock().await;
            store.codex.iter().filter_map(|(n, a)| Some((*n, a.chatgpt.as_ref()?.home.clone()))).collect()
        };
        let mut readings = vec![];
        for (n, home) in homes {
            let read = crate::chatgpt::usage(&self.cfg.codex, &crate::chatgpt::root(&self.cfg.dir).join(&home)).await;
            let (account, limits, renewed) = match read {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(number = n, "reading a ChatGPT sign-in's Codex usage: {e}");
                    continue;
                }
            };
            readings.extend(fleetlayer_plugin::codex_usage::reading(&account, &limits, "poll"));
            let Some(s) = renewed else { continue };
            let mut store = self.store.lock().await;
            let Some(a) = store.codex.get_mut(&n).filter(|a| same_sign_in(a, &home)) else { continue };
            took(a, s);
            tracing::info!(number = n, "Codex renewed a ChatGPT sign-in while reading its usage");
            let snapshot = store.clone();
            drop(store);
            if let Err(e) = self.save(&snapshot).await {
                tracing::error!("saving the hub after Codex renewed a ChatGPT sign-in: {e}");
            }
        }
        readings
    }
}

/// When a machine using account `n` last failed its Codex check, if its latest check failed.
fn machine_failed(n: u32, health: &BTreeMap<String, Value>) -> Option<Timestamp> {
    health
        .values()
        .filter(|h| h["number"] == n && h["ok"] == false)
        .filter_map(|h| h["at"].as_str()?.parse::<Timestamp>().ok())
        .max()
}

#[derive(Deserialize)]
pub(super) struct StartBody {
    #[serde(default)]
    label: Option<String>,
}

pub(super) async fn api_start(State(hub): Ctx, headers: HeaderMap, Json(b): Json<StartBody>) -> Response {
    guard!(hub, headers);
    match hub.start_chatgpt(b.label).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": crate::codex::clean(&e)}))).into_response(),
    }
}

pub(super) async fn api_status(State(hub): Ctx, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    guard!(hub, headers);
    match hub.chatgpt_signin(&id).await {
        Some(v) => Json(v).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({"error": "no such sign-in"}))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_chatgpt_sign_in_becomes_an_account_once_and_its_machines_get_it_without_the_refresh_token() {
        let d = tempfile::tempdir().unwrap();
        let hub = super::super::tests::test_hub(d.path(), "claude".into());
        let signed = |access: &str| SignedIn {
            access: access.into(),
            tokens: json!({"id_token": "id", "access_token": access, "account_id": "acct-1"}),
            expires_at: Some(Timestamp::now() + SignedDuration::from_hours(240)),
            plan: Some("pro".into()),
            email: Some("robin@example.com".into()),
        };
        let n = hub.add_chatgpt("h1".into(), signed("eyJa.eyJb.first"), None).await.unwrap();
        assert!(hub.add_chatgpt("h2".into(), signed("eyJa.eyJb.second"), None).await.unwrap_err().contains("already"));
        let a = hub.store.lock().await.codex[&n].clone();
        assert_eq!(a.label.as_deref(), Some("robin@example.com"), "named after its email");
        assert_eq!(a.kind, crate::codex::Kind::Chatgpt);
        // A machine that may have it and asked for it gets the access token and Codex's tokens, nothing more.
        hub.take_codex_reading(&ext::Reading {
            kind: crate::codex::ACCOUNT_KIND.into(),
            key: "server".into(),
            node: Some("server".into()),
            at: Timestamp::now(),
            data: json!({"optedIn": true, "account": n}),
        })
        .await;
        let given = hub.codex_for("server").await.unwrap();
        assert_eq!(given.len(), 1);
        assert_eq!(given[0].secret, "eyJa.eyJb.first");
        let tokens = given[0].tokens.clone().unwrap();
        assert!(tokens.get("refresh_token").is_none() && tokens["account_id"] == "acct-1", "{tokens}");
        // The page shows its plan, never the token.
        let page = hub.state_json().await;
        let shown = page["codex"][0].clone();
        assert_eq!((shown["kind"].as_str(), shown["plan"].as_str()), (Some("chatgpt"), Some("pro")));
        assert!(!page.to_string().contains("eyJa.eyJb.first"), "{page}");
    }

    #[test]
    fn the_latest_failed_check_of_a_machine_using_the_account_asks_for_a_renewal() {
        let health = BTreeMap::from([
            ("a".to_string(), json!({"number": 1, "ok": false, "at": "2026-12-12T01:00:00Z"})),
            ("b".to_string(), json!({"number": 1, "ok": true, "at": "2026-12-12T02:00:00Z"})),
            ("c".to_string(), json!({"number": 2, "ok": false, "at": "2026-12-12T03:00:00Z"})),
        ]);
        assert_eq!(machine_failed(1, &health), Some("2026-12-12T01:00:00Z".parse().unwrap()));
        assert_eq!(machine_failed(3, &health), None);
    }

    #[test]
    fn a_renewal_lands_only_on_the_account_that_still_has_its_folder() {
        let a: crate::codex::Account = serde_json::from_value(json!({"kind": "chatgpt", "secret": "t",
            "addedAt": "2026-12-12T00:00:00Z", "chatgpt": {"tokens": {}, "home": "a1"}}))
        .unwrap();
        assert!(same_sign_in(&a, "a1"));
        assert!(!same_sign_in(&a, "b2"), "the number was taken by another sign-in meanwhile");
        let key: crate::codex::Account = serde_json::from_value(json!({"kind": "apiKey", "secret": "sk-x",
            "addedAt": "2026-12-12T00:00:00Z"}))
        .unwrap();
        assert!(!same_sign_in(&key, "a1"), "or by an API key");
    }
}
