//! Promoting a guest from the person's approver device (sc-9359): the control plane's half. The plane signer decides.
//!
//! **Promote** on the Guests page asks the signer for a challenge (`promote_challenge`). The signer answers with the
//! text the person is to approve, built from its own records, and refuses when the route isn't set up there (then the
//! page shows the signer's command, as before). The control plane files a strong approval request (verb `promote`,
//! target `plane-signer:promote/<plane>#<challenge>`) whose detail is exactly the signer's text: nothing of the control
//! plane's is shown on the device. Once one of the tenant's admins approves it on an approver device (a passkey or a
//! click isn't enough: the signer checks a device signature), the approval record goes to the signer
//! (`promote_approved`), which checks it against the device keys pinned in its own config and promotes. The peers loop
//! then takes the promotion from the signer's list, as it does a promotion made with the signer's command.
//!
//! The control plane can't promote by itself: it holds no device key, and the signer checks the text, the challenge
//! and the signature on its own.

use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{Db, new_id, now_ms};
use crate::plane::PlaneKeys;

/// The signer's challenge lasts ten minutes: a request nobody approved by then lapses.
pub const LAPSE_MS: i64 = 10 * 60_000;

/// The signer's command, for when this route can't be used.
pub fn command(plane: &str) -> String {
    format!("fleetlayer-plane-signer promote {plane}")
}

/// What asking came to.
#[derive(Debug, PartialEq)]
pub enum Asked {
    /// Filed: the person approves it on their device.
    Filed { approval: String },
    /// One is waiting for the person already.
    Waiting { approval: String },
    /// The signer can't take it (not set up there, the guest too new, the cap): why, and the command to run instead.
    Refused { why: String, command: String },
}

/// `Promote` for the guest `name`, asked by `by`.
pub async fn ask(app: &App, keys: &dyn PlaneKeys, tenant: &str, name: &str, by: &str) -> Result<Asked, String> {
    let db = &app.db;
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT plane_id, trust, state FROM peers WHERE tenant = ? AND name = ? ORDER BY id DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(name)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    let Some((plane, trust, state)) = row else { return Err(format!("no guest {name} here")) };
    if (state.as_str(), trust.as_str()) != ("active", "guest") {
        return Err(format!("{name} isn't an active guest ({state}, {trust}): only a guest is promoted"));
    }
    let waiting: Option<String> = sqlx::query_scalar(
        "SELECT p.approval FROM guest_promotions p JOIN approvals a ON a.tenant = p.tenant AND a.id = p.approval
         WHERE p.tenant = ? AND p.plane = ? AND p.status = 'pending' AND a.status = 'pending' AND p.at > ?",
    )
    .bind(tenant)
    .bind(&plane)
    .bind(now_ms() - LAPSE_MS)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    if let Some(approval) = waiting {
        return Ok(Asked::Waiting { approval });
    }
    let answer = match keys.promote_challenge(&plane).await {
        Ok(v) => v,
        Err(why) => return Ok(Asked::Refused { why, command: command(&plane) }),
    };
    let (challenge, text, target) = (
        answer["challenge"].as_str().unwrap_or_default().to_string(),
        answer["text"].as_str().unwrap_or_default().to_string(),
        answer["target"].as_str().unwrap_or_default().to_string(),
    );
    if challenge.is_empty() || text.is_empty() || target != format!("plane-signer:promote/{plane}#{challenge}") {
        return Err("the control plane signer's challenge isn't one".into());
    }
    let (id, approval) = (format!("gp_{}", new_id()), format!("ap_{}", new_id()));
    let at = now_ms();
    sqlx::query(
        "INSERT INTO guest_promotions (tenant, id, name, plane, challenge, approval, by, at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&id)
    .bind(name)
    .bind(&plane)
    .bind(&challenge)
    .bind(&approval)
    .bind(by)
    .bind(at)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    // The device shows exactly the signer's text: the control plane adds nothing to it.
    if let Err(e) =
        crate::approvals::file_strong(app, tenant, &approval, by, "promote", &target, crate::policy::ONCE, &text, None)
            .await
    {
        let _ = sqlx::query("DELETE FROM guest_promotions WHERE tenant = ? AND id = ?")
            .bind(tenant)
            .bind(&id)
            .execute(db)
            .await;
        return Err(e.to_string());
    }
    crate::peers::log(
        db,
        tenant,
        by,
        "asked",
        "peer.promote_asked",
        &format!("peer:{name}"),
        &format!("approval {approval}"),
    )
    .await;
    Ok(Asked::Filed { approval })
}

async fn finish(db: &Db, tenant: &str, id: &str, status: &str, outcome: &str) -> bool {
    sqlx::query(
        "UPDATE guest_promotions SET status = ?, outcome = ? WHERE tenant = ? AND id = ? AND status = 'pending'",
    )
    .bind(status)
    .bind(outcome)
    .bind(tenant)
    .bind(id)
    .execute(db)
    .await
    .is_ok_and(|r| r.rows_affected() == 1)
}

/// Whether a refusal from the signer may pass by itself: its node or the sign-in service out of reach. Tried again
/// until the challenge lapses.
fn passing(why: &str) -> bool {
    why.contains("isn't linked") || why.contains("can't be reached") || why.contains("timed out")
}

/// One pass: hand approved requests to the signer, and close refused and lapsed ones.
pub async fn tick(app: &App, keys: &dyn PlaneKeys) {
    let db = &app.db;
    let rows = sqlx::query(
        "SELECT p.tenant, p.id, p.name, p.plane, p.challenge, p.approval, p.at, a.status, a.decided_by
         FROM guest_promotions p JOIN approvals a ON a.tenant = p.tenant AND a.id = p.approval WHERE p.status = 'pending'",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let now = now_ms();
    for r in rows {
        let (tenant, id, name, plane, challenge, approval, at): (String, String, String, String, String, String, i64) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5), r.get(6));
        let (status, decided_by): (String, Option<String>) = (r.get(7), r.get(8));
        let decided_by = decided_by.unwrap_or_default();
        let lapsed = at < now - LAPSE_MS;
        let (state, outcome) = match status.as_str() {
            "pending" if lapsed => {
                let _ = crate::approvals::decide(db, &tenant, &approval, false, None, "fleetlayer (lapsed)").await;
                ("lapsed", "nobody approved it within the control plane signer's ten minutes: ask again".to_string())
            }
            "pending" => continue,
            "approved" => {
                let Ok(Some(view)) = crate::stepup::view(db, &tenant, &approval).await else { continue };
                if view["decisionKey"].as_str().is_none_or(str::is_empty) {
                    (
                        "refused",
                        "approved without an approver device: promoting a guest needs Touch ID or Face ID".into(),
                    )
                } else if !crate::proposals::by_admin(app, &tenant, &decided_by).await {
                    ("refused", format!("approved by {decided_by}, who isn't one of the tenant's admins"))
                } else {
                    match keys.promote_approved(&plane, &challenge, view).await {
                        Ok(v) => (
                            "promoted",
                            format!(
                                "promoted on the control plane signer by {}",
                                v["by"].as_str().unwrap_or("the device")
                            ),
                        ),
                        Err(why) if passing(&why) && !lapsed => {
                            tracing::info!(promotion = %id, "handing a promotion to the control plane signer: {why}");
                            continue;
                        }
                        Err(why) => ("refused", format!("the control plane signer refused it: {why}")),
                    }
                }
            }
            _ => ("refused", format!("refused by {}", decided_by.split_whitespace().next().unwrap_or("the person"))),
        };
        if finish(db, &tenant, &id, state, &outcome).await {
            tracing::info!(promotion = %id, guest = %name, state, "a guest's promotion from a device: {outcome}");
            crate::peers::log(
                db,
                &tenant,
                "fleetlayer",
                state,
                "peer.promote_approved",
                &format!("peer:{name}"),
                &outcome,
            )
            .await;
        }
    }
}

/// The latest promotion asked for each guest, for the Guests page: `{status, outcome, approval}`.
pub async fn latest(db: &Db, tenant: &str, plane: &str) -> Option<Value> {
    let r: Option<(String, Option<String>, String, i64)> = sqlx::query_as(
        "SELECT status, outcome, approval, at FROM guest_promotions WHERE tenant = ? AND plane = ? ORDER BY at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(plane)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    r.map(
        |(status, outcome, approval, at)| json!({"status": status, "outcome": outcome, "approval": approval, "at": at}),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A stand-in signer: its challenge text, what it was handed, and what it answers.
    #[derive(Default)]
    struct Keys {
        refuse_challenge: Option<String>,
        answer: Mutex<Option<Result<Value, String>>>,
        handed: Mutex<Vec<Value>>,
    }

    #[async_trait::async_trait]
    impl PlaneKeys for Keys {
        fn card(&self, _: i64) -> Result<(fleetlayer_plane::Signed, fleetlayer_plane::Card), String> {
            Err("none".into())
        }
        async fn join(&self, _: fleetlayer_plane::join::Step) -> Result<Value, String> {
            Err("none".into())
        }
        async fn signer_peers(&self) -> Result<Vec<(String, String, String)>, String> {
            Ok(vec![])
        }
        async fn link_proof(
            &self,
            _: &str,
            _: fleetlayer_plane::link::Role,
            _: &[u8; 32],
        ) -> Result<fleetlayer_plane::Signed, String> {
            Err("none".into())
        }
        async fn promote_challenge(&self, peer: &str) -> Result<Value, String> {
            if let Some(why) = &self.refuse_challenge {
                return Err(why.clone());
            }
            Ok(json!({"challenge": "c1", "target": format!("plane-signer:promote/{peer}#c1"),
                "text": format!("Promote guest control plane {peer} (\"amber\") …"), "expires": 0}))
        }
        async fn promote_approved(&self, peer: &str, challenge: &str, approval: Value) -> Result<Value, String> {
            self.handed.lock().unwrap().push(json!({"peer": peer, "challenge": challenge, "approval": approval}));
            self.answer
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| Ok(json!({"promoted": peer, "by": "p_sam (device key apk_1, approval x)"})))
        }
    }

    async fn app() -> Arc<App> {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let db = &app.db;
        for (handle, role) in [("sam", "admin"), ("kim", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, "default", i, "admin").await.unwrap();
            crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle })
                .await
                .unwrap();
        }
        crate::authz::store(db, "default", "version: 2\ndefault: allow\n").await.unwrap();
        sqlx::query(
            "INSERT INTO peers (tenant, name, plane_id, role, state, history, card, transcript, created_by, created_at,
                                updated_at, trust, door)
             VALUES ('default', 'guest-amber', 'fp_a', 'inviter', 'active', '[]', '{}', '', 'guest', 0, 0, 'guest', 'cigen')",
        )
        .execute(db)
        .await
        .unwrap();
        app
    }

    async fn status(app: &App) -> (String, Option<String>) {
        sqlx::query_as("SELECT status, outcome FROM guest_promotions ORDER BY at DESC LIMIT 1")
            .fetch_one(&app.db)
            .await
            .unwrap()
    }

    async fn approve(app: &App, approval: &str, by: &str, key: Option<&str>) {
        crate::approvals::decide(&app.db, "default", approval, true, None, by).await.unwrap().unwrap();
        if let Some(k) = key {
            sqlx::query("UPDATE approvals SET decision_key = ?, decision_sig = 'c2ln' WHERE id = ?")
                .bind(k)
                .bind(approval)
                .execute(&app.db)
                .await
                .unwrap();
        }
    }

    /// The request carries exactly the signer's text, is strong, and waits while one is open; once a device approves
    /// it, the stored approval goes to the signer and the promotion is recorded as the signer answered.
    #[tokio::test]
    async fn a_device_approval_goes_to_the_signer() {
        let app = app().await;
        let keys = Keys::default();
        let Asked::Filed { approval } = ask(&app, &keys, "default", "guest-amber", "person:sam").await.unwrap() else {
            panic!("not filed")
        };
        let v = crate::stepup::view(&app.db, "default", &approval).await.unwrap().unwrap();
        assert_eq!((v["verb"].as_str(), v["to"].as_str()), (Some("promote"), Some("plane-signer:promote/fp_a#c1")));
        assert_eq!(
            v["detail"].as_str(),
            Some("Promote guest control plane fp_a (\"amber\") …"),
            "only the signer's text"
        );
        assert_eq!((v["strong"].as_bool(), v["holdMs"].as_i64()), (Some(true), Some(0)));
        assert_eq!(
            ask(&app, &keys, "default", "guest-amber", "person:sam").await.unwrap(),
            Asked::Waiting { approval: approval.clone() }
        );
        tick(&app, &keys).await;
        assert!(keys.handed.lock().unwrap().is_empty(), "nothing until it's decided");
        approve(&app, &approval, "person:sam (approver key Mac, apk_1)", Some("apk_1")).await;
        tick(&app, &keys).await;
        let handed = keys.handed.lock().unwrap().clone();
        assert_eq!(handed.len(), 1);
        assert_eq!((handed[0]["peer"].as_str(), handed[0]["challenge"].as_str()), (Some("fp_a"), Some("c1")));
        assert_eq!(handed[0]["approval"]["decisionKey"].as_str(), Some("apk_1"));
        assert_eq!(handed[0]["approval"]["detail"], v["detail"]);
        let (st, outcome) = status(&app).await;
        assert_eq!(st, "promoted");
        assert!(outcome.unwrap().contains("apk_1"));
        // The guest isn't a collaborator until the signer's list says so (the peers loop's reconcile).
        let trust: String =
            sqlx::query_scalar("SELECT trust FROM peers WHERE name = 'guest-amber'").fetch_one(&app.db).await.unwrap();
        assert_eq!(trust, "guest");
        assert_eq!(latest(&app.db, "default", "fp_a").await.unwrap()["status"], "promoted");
    }

    /// A passkey or a click, or someone who isn't an admin: refused here, never handed over. A refusal from the signer
    /// is recorded; one that may pass (its node unlinked) is tried again until the challenge lapses.
    #[tokio::test]
    async fn only_an_admins_device_approval_is_handed_over() {
        let app = app().await;
        let keys = Keys::default();
        let file = async || match ask(&app, &keys, "default", "guest-amber", "person:sam").await.unwrap() {
            Asked::Filed { approval } => approval,
            other => panic!("{other:?}"),
        };
        let a = file().await;
        approve(&app, &a, "person:sam (passkey)", None).await;
        tick(&app, &keys).await;
        assert_eq!(status(&app).await.0, "refused");
        assert!(status(&app).await.1.unwrap().contains("Touch ID"));
        let a = file().await;
        approve(&app, &a, "person:kim (approver key Phone, apk_2)", Some("apk_2")).await;
        tick(&app, &keys).await;
        assert!(status(&app).await.1.unwrap().contains("isn't one of the tenant's admins"));
        assert!(keys.handed.lock().unwrap().is_empty());
        // The signer's node unlinked: tried again, then refused once the challenge has lapsed.
        let a = file().await;
        approve(&app, &a, "person:sam (approver key Mac, apk_1)", Some("apk_1")).await;
        *keys.answer.lock().unwrap() = Some(Err("the control plane signer's node signer isn't linked".into()));
        tick(&app, &keys).await;
        assert_eq!(status(&app).await.0, "pending");
        sqlx::query("UPDATE guest_promotions SET at = at - ?").bind(LAPSE_MS + 1).execute(&app.db).await.unwrap();
        tick(&app, &keys).await;
        assert_eq!(status(&app).await.0, "refused");
        // A refusal by the signer is final, with its reason.
        let a = file().await;
        approve(&app, &a, "person:sam (approver key Mac, apk_1)", Some("apk_1")).await;
        *keys.answer.lock().unwrap() = Some(Err("approval ap_1's text isn't the text this signer gave".into()));
        tick(&app, &keys).await;
        let (st, outcome) = status(&app).await;
        assert_eq!(st, "refused");
        assert!(outcome.unwrap().contains("isn't the text"));
    }

    /// The signer won't take it (not set up, too new): nothing is filed, and the command is given. A request nobody
    /// decides lapses with the challenge. Only an active guest is asked about.
    #[tokio::test]
    async fn without_the_signers_route_the_command_is_given() {
        let app = app().await;
        let keys = Keys { refuse_challenge: Some("promoting from a device isn't set up".into()), ..Default::default() };
        let r = ask(&app, &keys, "default", "guest-amber", "person:sam").await.unwrap();
        assert_eq!(
            r,
            Asked::Refused {
                why: "promoting from a device isn't set up".into(),
                command: "fleetlayer-plane-signer promote fp_a".into()
            }
        );
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approvals").fetch_one(&app.db).await.unwrap();
        assert_eq!(n, 0);
        assert!(ask(&app, &keys, "default", "guest-birch", "person:sam").await.is_err());
        let keys = Keys::default();
        let Asked::Filed { approval } = ask(&app, &keys, "default", "guest-amber", "person:sam").await.unwrap() else {
            panic!()
        };
        sqlx::query("UPDATE guest_promotions SET at = at - ?").bind(LAPSE_MS + 1).execute(&app.db).await.unwrap();
        tick(&app, &keys).await;
        assert_eq!(status(&app).await.0, "lapsed");
        let st: String = sqlx::query_scalar("SELECT status FROM approvals WHERE id = ?")
            .bind(&approval)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_ne!(st, "pending");
    }
}
