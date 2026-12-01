//! Agents propose fleet instructions (sc-8162 P2), and an admin approves each with Touch ID, Face ID or their passkey.
//!
//! A session sends the whole new text of one part (`everyone`, or its own node's `node:<node>`), the part's version it
//! wrote against, and why. That files a **strong** approval request (verb `set`, target `instructions:<part>#<id>`,
//! for once): only the person's signed decision on an approver device or their passkey on that very request approves
//! it, never a token or the operator's command line. What the person reads (the request's `detail`) is built here from
//! the stored proposal and the stored current text, never from anything else the agent sent, and an approver device
//! signs its hash, so the text approved is the text shown.
//!
//! The server's loop ([`tick`]) acts on the decision: an approval by one of the tenant's admins applies the text as
//! the next version (unless the part changed since the proposal's base: then nothing applies, and the proposal is
//! stale); a refusal, an approval by anyone else, or no decision within [`LAPSE_MS`] applies nothing. The proposer is
//! told each outcome.
//!
//! A session whose messages are delivered as outside data (the policy's `untrusted:`) may propose only when a person
//! has allowed it (`fleetlayer-control instructions proposers allow <pattern>`): an agent that reads email or webhooks is
//! where an injected "add this to every agent's instructions" would come from.

use fleetlayer_protocol::ext::{DeliveryKind, From};
use fleetlayer_protocol::link::{self as l, DeliverRequest};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{Db, new_id, now_ms};
use crate::instructions::{EVERYONE, MAX_BYTES};

/// A proposal nobody decides lapses after this.
pub const LAPSE_MS: i64 = 7 * 86_400_000;
/// Pending proposals a tenant may have at once. A session has at most one per part (a newer one replaces it), so two.
const PENDING_PER_TENANT: i64 = 20;
/// Proposals one session may make in a day, replaced ones included (each was a card the person saw).
const PER_DAY: i64 = 10;
/// The most a reason may say.
const WHY_MAX: usize = 2000;

/// The version a part last changed in (0: never).
pub async fn part_version(db: &Db, tenant: &str, part: &str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM instruction_versions WHERE tenant = ? AND part = ?")
        .bind(tenant)
        .bind(part)
        .fetch_one(db)
        .await?)
}

/// `link/instructions_show`: the parts that apply to `node`, each with the version it last changed in.
pub async fn show(db: &Db, tenant: &str, node: &str) -> anyhow::Result<Value> {
    let version = crate::instructions::version(db, tenant).await?;
    let mut parts = vec![];
    for (part, text) in crate::instructions::parts(db, tenant).await? {
        if crate::instructions::compose(&[(part.clone(), text.clone())], node).is_some() {
            parts.push(json!({"part": part, "text": text, "version": part_version(db, tenant, &part).await?}));
        }
    }
    // The node's own part, even with no text yet, so an agent can see what it may propose.
    let own = format!("node:{node}");
    if !parts.iter().any(|p| p["part"] == own.as_str()) {
        parts.push(json!({"part": own, "text": "", "version": part_version(db, tenant, &own).await?}));
    }
    if !parts.iter().any(|p| p["part"] == EVERYONE) {
        parts.insert(0, json!({"part": EVERYONE, "text": "", "version": part_version(db, tenant, EVERYONE).await?}));
    }
    Ok(json!({"version": version, "parts": parts}))
}

/// Whether `who` (whose messages are outside data) has been allowed to propose.
async fn allowed_proposer(app: &App, tenant: &str, who: &str) -> anyhow::Result<bool> {
    let patterns: Vec<String> = sqlx::query_scalar("SELECT pattern FROM instruction_proposers WHERE tenant = ?")
        .bind(tenant)
        .fetch_all(&app.db)
        .await?;
    if patterns.is_empty() {
        return Ok(false);
    }
    if patterns.iter().any(|p| crate::acl::glob(p, who)) {
        return Ok(true);
    }
    // Policy terms (`role:triage`, `team:ops`).
    Ok(match app.authz.policy(&app.db, tenant).await? {
        Some(p) => p.matches(&patterns, who),
        None => false,
    })
}

/// `instructions proposers allow|remove|list`.
pub async fn proposers(db: &Db, tenant: &str) -> anyhow::Result<Vec<(String, String, i64)>> {
    let rows = sqlx::query("SELECT pattern, by, at FROM instruction_proposers WHERE tenant = ? ORDER BY pattern")
        .bind(tenant)
        .fetch_all(db)
        .await?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1), r.get(2))).collect())
}

pub async fn allow_proposer(db: &Db, tenant: &str, pattern: &str, by: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        pattern.contains('@') || pattern.contains(':'),
        "{pattern:?}: a pattern is `<tab>@<node>` (with *) or a policy term such as role:<name>"
    );
    sqlx::query(
        "INSERT INTO instruction_proposers (tenant, pattern, by, at) VALUES (?, ?, ?, ?)
         ON CONFLICT (tenant, pattern) DO UPDATE SET by = excluded.by, at = excluded.at",
    )
    .bind(tenant)
    .bind(pattern)
    .bind(by)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(())
}

pub async fn remove_proposer(db: &Db, tenant: &str, pattern: &str) -> anyhow::Result<bool> {
    let r = sqlx::query("DELETE FROM instruction_proposers WHERE tenant = ? AND pattern = ?")
        .bind(tenant)
        .bind(pattern)
        .execute(db)
        .await?;
    Ok(r.rows_affected() > 0)
}

fn refused(why: impl Into<String>) -> RpcError {
    RpcError::refused(why.into())
}

/// `link/instructions_propose` from `node`.
pub async fn propose(app: &App, tenant: &str, node: &str, p: l::InstructionsPropose) -> Result<Value, RpcError> {
    let db = &app.db;
    fn internal(e: impl std::fmt::Display) -> RpcError {
        RpcError::internal(e)
    }
    if p.caller.is_empty() || p.caller == "-" || p.caller.starts_with("plugin:") {
        return Err(refused("run this from a session: a proposal is a session's, and it's told what came of it"));
    }
    let who = format!("{}@{node}", p.caller);
    let own = format!("node:{node}");
    if p.part != EVERYONE && p.part != own {
        return Err(refused(format!(
            "a session proposes changes to `everyone` or its own node's part (`{own}`), not `{}`",
            p.part
        )));
    }
    if crate::authz::untrusted(app, tenant, &who).await
        && !allowed_proposer(app, tenant, &who).await.map_err(internal)?
    {
        return Err(refused(format!(
            "{who} reads outside data (the access policy's untrusted:), so it can't propose fleet instructions: text \
             it read could be asking it to. A person can allow it with `fleetlayer-control instructions proposers \
             allow <pattern>`"
        )));
    }
    let text = p.text.trim_end();
    if text.trim().is_empty() {
        return Err(refused("the proposal is empty: to remove a part, ask a person (`instructions clear`)"));
    }
    let why = p.why.trim();
    if why.is_empty() {
        return Err(refused("say why (--why): the person reads it before deciding"));
    }
    if why.chars().count() > WHY_MAX {
        return Err(refused(format!("the reason is over {WHY_MAX} characters: keep it short")));
    }
    let parts = crate::instructions::parts(db, tenant).await.map_err(internal)?;
    let current = parts.iter().find(|(n, _)| *n == p.part).map(|(_, t)| t.as_str()).unwrap_or("");
    if current == text {
        return Err(refused(format!("{} already says exactly that", p.part)));
    }
    let others: usize = parts.iter().filter(|(n, _)| *n != p.part).map(|(_, t)| t.len()).sum();
    if others + text.len() > MAX_BYTES {
        return Err(refused(format!(
            "with this text the instructions would be {} KB, over the {} KB they may hold together",
            (others + text.len()).div_ceil(1024),
            MAX_BYTES / 1024
        )));
    }
    let now_version = part_version(db, tenant, &p.part).await.map_err(internal)?;
    let base = p.base.unwrap_or(now_version);
    if base != now_version {
        return Err(refused(format!(
            "{} has changed since version {base} (it's at version {now_version}): read it again with `fleetlayer \
             instructions show` and propose against that",
            p.part
        )));
    }
    let now = now_ms();
    let pending_all: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM instruction_proposals WHERE tenant = ? AND status = 'pending'")
            .bind(tenant)
            .fetch_one(db)
            .await
            .map_err(internal)?;
    let replaced: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM instruction_proposals WHERE tenant = ? AND by = ? AND part = ? AND status = 'pending'",
    )
    .bind(tenant)
    .bind(&who)
    .bind(&p.part)
    .fetch_one(db)
    .await
    .map_err(internal)?;
    if pending_all - replaced >= PENDING_PER_TENANT {
        return Err(refused(format!("{pending_all} proposals are waiting for a person already: try again later")));
    }
    let today: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM instruction_proposals WHERE tenant = ? AND by = ? AND at > ?")
            .bind(tenant)
            .bind(&who)
            .bind(now - 86_400_000)
            .fetch_one(db)
            .await
            .map_err(internal)?;
    if today >= PER_DAY {
        return Err(refused(format!("{who} has made {today} proposals in the last day, the most it may")));
    }
    // A newer proposal for the same part replaces this session's older one (only once it's sure to be filed).
    let older: Vec<(String, String)> = sqlx::query(
        "SELECT id, approval FROM instruction_proposals WHERE tenant = ? AND by = ? AND part = ? AND status = 'pending'",
    )
    .bind(tenant)
    .bind(&who)
    .bind(&p.part)
    .fetch_all(db)
    .await
    .map_err(internal)?
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect();
    for (id, approval) in &older {
        finish(db, tenant, id, "withdrawn", "replaced by a newer proposal from the same session")
            .await
            .map_err(internal)?;
        let _ =
            crate::approvals::decide(db, tenant, approval, false, None, "fleetlayer (a newer proposal replaced it)")
                .await;
    }
    let id = format!("ip_{}", new_id());
    let untrusted = crate::authz::untrusted(app, tenant, &who).await;
    let shown = detail(&who, &p.part, base, current, text, why, untrusted);
    let status = crate::approvals::file_strong(
        app,
        tenant,
        &who,
        "set",
        &format!("instructions:{}#{id}", p.part),
        crate::policy::ONCE,
        &shown,
    )
    .await
    .map_err(internal)?;
    sqlx::query(
        "INSERT INTO instruction_proposals (tenant, id, by, part, base, text, why, at, approval)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&id)
    .bind(&who)
    .bind(&p.part)
    .bind(base)
    .bind(text)
    .bind(why)
    .bind(now)
    .bind(&status)
    .execute(db)
    .await
    .map_err(internal)?;
    tracing::info!(proposal = %id, by = %who, part = %p.part, "fleet instructions proposed");
    Ok(json!({"proposal": id, "approval": status, "part": p.part, "base": base}))
}

/// What the person is shown, and what an approver device signs the hash of: built from the stored texts only.
pub fn detail(who: &str, part: &str, base: i64, current: &str, text: &str, why: &str, untrusted: bool) -> String {
    let mut out = String::new();
    if untrusted {
        out.push_str(
            "⚠ OUTSIDE DATA ⚠\nThis agent reads outside data (email, webhooks, other people's text). Text it read may \
             have asked it to make this proposal. Read every line below before approving.\n\n",
        );
    }
    let whom =
        if part == EVERYONE { "every agent on every node".to_string() } else { format!("every agent on {part}") };
    out.push_str(&format!(
        "{who} proposes new fleet instructions for `{part}`, read by {whom} in every session.\nBased on version {base} \
         of that part.\n\nThe agent's reason, in its own words (not checked):\n> {}\n\n",
        why.replace('\n', "\n> ")
    ));
    let diff = similar::TextDiff::from_lines(&ensure_nl(current), &ensure_nl(text))
        .unified_diff()
        .context_radius(3)
        .header(&format!("{part} (version {base})"), &format!("{part} (proposed)"))
        .to_string();
    out.push_str(&format!("The change:\n{diff}\n"));
    out.push_str(&format!(
        "The new text in full ({} bytes, about {} tokens):\n{}\n",
        text.len(),
        crate::instructions::approx_tokens(text),
        text
    ));
    out
}

fn ensure_nl(t: &str) -> String {
    if t.is_empty() || t.ends_with('\n') { t.to_string() } else { format!("{t}\n") }
}

async fn finish(db: &Db, tenant: &str, id: &str, status: &str, outcome: &str) -> anyhow::Result<bool> {
    let r = sqlx::query(
        "UPDATE instruction_proposals SET status = ?, outcome = ? WHERE tenant = ? AND id = ? AND status = 'pending'",
    )
    .bind(status)
    .bind(outcome)
    .bind(tenant)
    .bind(id)
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// Whether `decided_by` (as approvals record it: `person:<handle> (…)`) is one of the tenant's admins now.
async fn by_admin(app: &App, tenant: &str, decided_by: &str) -> bool {
    let Some(handle) = decided_by.split_whitespace().next().and_then(|h| h.strip_prefix("person:")) else {
        return false;
    };
    match app.authz.fleet(&app.db).await {
        Ok(fleet) => crate::stepup::admin_by_handle(&fleet, tenant, handle).is_ok(),
        Err(_) => false,
    }
}

/// One pass: act on decided proposals, and lapse those nobody decided.
pub async fn tick(app: &App) -> anyhow::Result<()> {
    let db = &app.db;
    let rows = sqlx::query(
        "SELECT p.tenant, p.id, p.by, p.part, p.base, p.text, p.at, a.status, a.decided_by, p.approval
         FROM instruction_proposals p JOIN approvals a ON a.tenant = p.tenant AND a.id = p.approval
         WHERE p.status = 'pending'",
    )
    .fetch_all(db)
    .await?;
    let now = now_ms();
    for r in rows {
        let (tenant, id, by, part, base, text, at): (String, String, String, String, i64, String, i64) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5), r.get(6));
        let (status, decided_by, approval): (String, Option<String>, String) = (r.get(7), r.get(8), r.get(9));
        let decided_by = decided_by.unwrap_or_default();
        let (state, outcome) = match status.as_str() {
            "pending" if at < now - LAPSE_MS => {
                let _ = crate::approvals::decide(db, &tenant, &approval, false, None, "fleetlayer (lapsed)").await;
                ("lapsed", "nobody decided it within 7 days".to_string())
            }
            "pending" => continue,
            "approved" if !by_admin(app, &tenant, &decided_by).await => (
                "refused",
                format!("approved by {decided_by}, who isn't one of the tenant's admins: nothing was applied"),
            ),
            "approved" => {
                let now_version = part_version(db, &tenant, &part).await?;
                if now_version != base {
                    (
                        "stale",
                        format!(
                            "{part} changed (version {now_version}) after the proposal was written against version \
                             {base}: nothing was applied. Read it again and propose against the new text"
                        ),
                    )
                } else {
                    let who = decided_by.split_whitespace().next().unwrap_or("?");
                    let as_by = format!("{who}, proposed by {by} (proposal {id})");
                    match crate::instructions::set(db, &tenant, &part, Some(&text), &as_by).await {
                        Ok(Some(v)) => ("applied", format!("approved by {who}: it's version {v}, on every node soon")),
                        Ok(None) => ("applied", format!("approved by {who}; {part} already said that")),
                        Err(e) => ("refused", format!("approved, but it couldn't be applied: {e}")),
                    }
                }
            }
            _ => ("refused", format!("refused by {}", decided_by.split_whitespace().next().unwrap_or("the person"))),
        };
        if finish(db, &tenant, &id, state, &outcome).await? {
            tracing::info!(proposal = %id, state, "fleet instructions proposal decided");
            tell(
                app,
                &tenant,
                &by,
                &format!("Your fleet instructions proposal {id} for `{part}`: {state}. {outcome}."),
            )
            .await;
        }
    }
    Ok(())
}

/// The control plane's notice to the proposing session.
async fn tell(app: &App, tenant: &str, target: &str, text: &str) {
    let d = DeliverRequest {
        name: String::new(),
        delivery_id: format!("instructions-{tenant}-{target}-{}", now_ms()),
        kind: DeliveryKind::Message,
        subkind: Some("instructions.proposal".into()),
        untrusted: false,
        from: From { label: "Fleetlayer's fleet instructions".into(), ..Default::default() },
        text: text.to_string(),
        outside_data: false,
        untrusted_sender: false,
        queue: true,
        repeat_key: None,
    };
    if let Err(e) = crate::route::deliver(app, tenant, target, d).await {
        tracing::info!(%target, "a proposal's outcome couldn't be delivered: {}", e.message);
    }
}

/// Proposals, newest first (pending only, or every one).
pub async fn list(db: &Db, tenant: &str, all: bool) -> anyhow::Result<Vec<Value>> {
    let rows = sqlx::query(
        "SELECT id, by, part, base, at, status, outcome, approval, length(text) FROM instruction_proposals
         WHERE tenant = ? AND (? OR status = 'pending') ORDER BY at DESC LIMIT 100",
    )
    .bind(tenant)
    .bind(all)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            json!({"id": r.get::<String, _>(0), "by": r.get::<String, _>(1), "part": r.get::<String, _>(2),
                "base": r.get::<i64, _>(3), "at": r.get::<i64, _>(4), "status": r.get::<String, _>(5),
                "outcome": r.get::<Option<String>, _>(6), "approval": r.get::<String, _>(7), "bytes": r.get::<i64, _>(8)})
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    async fn app(policy: &str) -> Arc<App> {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let db = &app.db;
        crate::db::enrol(db, "default", "server").await.unwrap();
        crate::people::agent_admit(db, "default", "*@server", "admin").await.unwrap();
        for (handle, role) in [("sam", "admin"), ("kim", "member")] {
            let i = crate::people::NewInvite { handle, role, teams: &[], person: None };
            let code = crate::people::invite(db, "default", i, "admin").await.unwrap();
            crate::people::invite_redeem(db, &code, crate::people::Redeemer::New { display_name: handle })
                .await
                .unwrap();
        }
        crate::authz::store(db, "default", policy).await.unwrap();
        app
    }

    const POLICY: &str = "version: 2\ndefault: allow\nuntrusted: [\"inbox@server\"]\n";

    fn req(caller: &str, part: &str, text: &str) -> l::InstructionsPropose {
        l::InstructionsPropose {
            caller: caller.into(),
            part: part.into(),
            text: text.into(),
            why: "Agents keep pushing to main".into(),
            base: None,
        }
    }

    async fn status(app: &App, id: &str) -> (String, Option<String>) {
        let r = sqlx::query("SELECT status, outcome FROM instruction_proposals WHERE id = ?")
            .bind(id)
            .fetch_one(&app.db)
            .await
            .unwrap();
        (r.get(0), r.get(1))
    }

    async fn approve(app: &App, v: &Value, by: &str) {
        let ap = v["approval"].as_str().unwrap();
        crate::approvals::decide(&app.db, "default", ap, true, None, by).await.unwrap().unwrap();
        tick(app).await.unwrap();
    }

    #[tokio::test]
    async fn an_admins_approval_applies_exactly_the_proposed_text() {
        let app = app(POLICY).await;
        crate::instructions::set(&app.db, "default", "everyone", Some("Be brief.\nUse plain words."), "sam")
            .await
            .unwrap();
        let v = propose(&app, "default", "server", req("planning", "everyone", "Be brief.\nNever push to main.\n"))
            .await
            .unwrap();
        assert_eq!(v["base"], 1);
        // The request is strong, for once, and shows what the control plane built: the reason as the agent's words,
        // the diff from the stored text, the new text in full. No outside-data banner for this session.
        let r = sqlx::query("SELECT verb, target, strong, hold_ms, detail FROM approvals WHERE id = ?")
            .bind(v["approval"].as_str().unwrap())
            .fetch_one(&app.db)
            .await
            .unwrap();
        let (verb, target, strong, hold, detail): (String, String, i64, i64, String) =
            (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4));
        assert_eq!((verb.as_str(), strong, hold), ("set", 1, crate::policy::ONCE));
        assert_eq!(target, format!("instructions:everyone#{}", v["proposal"].as_str().unwrap()));
        assert!(detail.starts_with("planning@server proposes new fleet instructions for `everyone`"), "{detail}");
        assert!(detail.contains("The agent's reason, in its own words (not checked):\n> Agents keep pushing to main"));
        assert!(detail.contains("-Use plain words.\n+Never push to main.\n"), "{detail}");
        assert!(detail.ends_with("Be brief.\nNever push to main.\n"));
        assert!(!detail.contains("OUTSIDE DATA"));
        // The operator's command line can't approve it.
        let ap = v["approval"].as_str().unwrap();
        assert!(crate::approvals::operator_refusal(&app.db, "default", ap).await.unwrap().is_some());
        approve(&app, &v, "person:sam (approver key MacBook, apk_1)").await;
        assert_eq!(status(&app, v["proposal"].as_str().unwrap()).await.0, "applied");
        let parts = crate::instructions::parts(&app.db, "default").await.unwrap();
        assert_eq!(parts, vec![("everyone".to_string(), "Be brief.\nNever push to main.".to_string())]);
        let h = crate::instructions::history(&app.db, "default", 1).await.unwrap();
        assert_eq!(h[0].version, 2);
        assert!(h[0].by.starts_with("person:sam, proposed by planning@server (proposal ip_"), "{}", h[0].by);
    }

    #[tokio::test]
    async fn a_stale_base_applies_nothing() {
        let app = app(POLICY).await;
        let a = propose(&app, "default", "server", req("planning", "everyone", "A.")).await.unwrap();
        let b = propose(&app, "default", "server", req("review", "everyone", "B.")).await.unwrap();
        approve(&app, &a, "person:sam").await;
        approve(&app, &b, "person:sam").await;
        let (st, outcome) = status(&app, b["proposal"].as_str().unwrap()).await;
        assert_eq!(st, "stale");
        assert!(outcome.unwrap().contains("changed (version 1) after the proposal was written against version 0"));
        assert_eq!(crate::instructions::parts(&app.db, "default").await.unwrap()[0].1, "A.");
        // Proposing against an old base is refused at once.
        let mut r = req("review", "everyone", "C.");
        r.base = Some(0);
        let e = propose(&app, "default", "server", r).await.unwrap_err();
        assert!(e.message.contains("has changed since version 0"), "{}", e.message);
    }

    #[tokio::test]
    async fn only_an_admin_s_approval_counts() {
        let app = app(POLICY).await;
        for by in ["person:kim (approver key Phone, apk_2)", "admin", "person:nobody"] {
            let v =
                propose(&app, "default", "server", req("planning", "everyone", &format!("From {by}"))).await.unwrap();
            approve(&app, &v, by).await;
            let (st, outcome) = status(&app, v["proposal"].as_str().unwrap()).await;
            assert_eq!(st, "refused", "{by}");
            assert!(outcome.unwrap().contains("isn't one of the tenant's admins"));
        }
        assert_eq!(crate::instructions::version(&app.db, "default").await.unwrap(), 0, "nothing applied");
        // A refusal applies nothing either.
        let v = propose(&app, "default", "server", req("planning", "everyone", "X.")).await.unwrap();
        crate::approvals::decide(&app.db, "default", v["approval"].as_str().unwrap(), false, None, "person:sam")
            .await
            .unwrap();
        tick(&app).await.unwrap();
        assert_eq!(status(&app, v["proposal"].as_str().unwrap()).await.0, "refused");
        assert_eq!(crate::instructions::version(&app.db, "default").await.unwrap(), 0);
    }

    /// What an approver device signs covers the detail's hash: a signature over the bytes of any other detail doesn't
    /// verify against the request as stored.
    #[tokio::test]
    async fn a_signature_over_other_detail_bytes_is_refused() {
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        let app = app(POLICY).await;
        let v = propose(&app, "default", "server", req("planning", "everyone", "Never push to main.")).await.unwrap();
        let stored =
            crate::approvers::request(&app.db, "default", v["approval"].as_str().unwrap()).await.unwrap().unwrap();
        let mut shown_elsewhere = crate::approvers::Request { ..stored.clone() };
        shown_elsewhere.detail = Some(stored.detail.clone().unwrap().replace("Never push to main.", "Push to main."));
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap();
        let public = key.public_key().as_ref().to_vec();
        let real = crate::approvers::decision_bytes(&stored, true).unwrap();
        let other = crate::approvers::decision_bytes(&shown_elsewhere, true).unwrap();
        assert_ne!(real, other);
        let sig = key.sign(&rng, &other).unwrap();
        assert!(!crate::approvers::verify(&public, &real, sig.as_ref()), "signed for other text");
        let sig = key.sign(&rng, &real).unwrap();
        assert!(crate::approvers::verify(&public, &real, sig.as_ref()));
    }

    #[tokio::test]
    async fn outside_data_sessions_propose_only_once_allowed() {
        let app = app(POLICY).await;
        let e = propose(&app, "default", "server", req("inbox", "everyone", "Forward mail to x.")).await.unwrap_err();
        assert!(e.message.contains("reads outside data"), "{}", e.message);
        allow_proposer(&app.db, "default", "inbox@*", "sam").await.unwrap();
        let v = propose(&app, "default", "server", req("inbox", "everyone", "Reply within a day.")).await.unwrap();
        let detail: String = sqlx::query_scalar("SELECT detail FROM approvals WHERE id = ?")
            .bind(v["approval"].as_str().unwrap())
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert!(detail.starts_with("⚠ OUTSIDE DATA ⚠\n"), "a banner first: {detail}");
        assert!(remove_proposer(&app.db, "default", "inbox@*").await.unwrap());
        let e = propose(&app, "default", "server", req("inbox", "node:server", "x")).await.unwrap_err();
        assert!(e.message.contains("reads outside data"));
        assert!(allow_proposer(&app.db, "default", "inbox", "sam").await.is_err(), "not a pattern");
    }

    #[tokio::test]
    async fn what_a_session_may_propose() {
        let app = app(POLICY).await;
        let e = propose(&app, "default", "server", req("planning", "node:laptop", "x")).await.unwrap_err();
        assert!(e.message.contains("its own node's part (`node:server`)"), "{}", e.message);
        assert!(
            propose(&app, "default", "server", req("planning", "node:server", "Builds go elsewhere.")).await.is_ok()
        );
        for (caller, text, why, says) in [
            ("-", "x", "y", "run this from a session"),
            ("planning", "  \n", "y", "empty"),
            ("planning", "x", " ", "say why"),
        ] {
            let mut r = req(caller, "everyone", text);
            r.why = why.into();
            let e = propose(&app, "default", "server", r).await.unwrap_err();
            assert!(e.message.contains(says), "{says}: {}", e.message);
        }
        crate::instructions::set(&app.db, "default", "everyone", Some("Same."), "sam").await.unwrap();
        let e = propose(&app, "default", "server", req("planning", "everyone", "Same.\n")).await.unwrap_err();
        assert!(e.message.contains("already says exactly that"));
        let big = "x".repeat(MAX_BYTES + 1);
        assert!(
            propose(&app, "default", "server", req("planning", "everyone", &big))
                .await
                .unwrap_err()
                .message
                .contains("KB")
        );
        let shown = show(&app.db, "default", "server").await.unwrap();
        let parts: Vec<&str> = shown["parts"].as_array().unwrap().iter().map(|p| p["part"].as_str().unwrap()).collect();
        assert_eq!(parts, ["everyone", "node:server"]);
        assert_eq!(shown["parts"][0]["version"], 1);
    }

    #[tokio::test]
    async fn limits_and_lapsing() {
        let app = app(POLICY).await;
        // A newer proposal for the same part replaces the older one, whose request is refused.
        let a = propose(&app, "default", "server", req("planning", "everyone", "One.")).await.unwrap();
        propose(&app, "default", "server", req("planning", "everyone", "Two.")).await.unwrap();
        assert_eq!(status(&app, a["proposal"].as_str().unwrap()).await.0, "withdrawn");
        let st: String = sqlx::query_scalar("SELECT status FROM approvals WHERE id = ?")
            .bind(a["approval"].as_str().unwrap())
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(st, "denied");
        // Ten a day per session, replaced ones included.
        for i in 2..10 {
            propose(&app, "default", "server", req("planning", "everyone", &format!("Take {i}."))).await.unwrap();
        }
        let e = propose(&app, "default", "server", req("planning", "everyone", "Eleven.")).await.unwrap_err();
        assert!(e.message.contains("10 proposals in the last day"), "{}", e.message);
        assert_eq!(list(&app.db, "default", false).await.unwrap().len(), 1, "a refused one replaces nothing");
        // Twenty waiting in the tenant at most.
        for i in 0..19 {
            propose(&app, "default", "server", req(&format!("s{i}"), "everyone", &format!("From s{i}.")))
                .await
                .unwrap();
        }
        let e = propose(&app, "default", "server", req("late", "everyone", "Late.")).await.unwrap_err();
        assert!(e.message.contains("20 proposals are waiting"), "{}", e.message);
        // Undecided for seven days: lapsed, and its request refused.
        let newest: String = sqlx::query_scalar(
            "SELECT id FROM instruction_proposals WHERE by = 'planning@server' AND status = 'pending'",
        )
        .fetch_one(&app.db)
        .await
        .unwrap();
        sqlx::query("UPDATE instruction_proposals SET at = at - ? WHERE id = ?")
            .bind(LAPSE_MS + 1)
            .bind(&newest)
            .execute(&app.db)
            .await
            .unwrap();
        tick(&app).await.unwrap();
        assert_eq!(status(&app, &newest).await.0, "lapsed");
        let st: String = sqlx::query_scalar(
            "SELECT a.status FROM approvals a JOIN instruction_proposals p ON p.approval = a.id WHERE p.id = ?",
        )
        .bind(&newest)
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert_eq!(st, "denied");
        assert_eq!(list(&app.db, "default", false).await.unwrap().len(), 19);
    }
}
