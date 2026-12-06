//! Approving from a deck, with a passkey for role windows (`docs/access-control.md`, "Windows in a deck or an inbox").
//!
//! A deck holds an API token with the `approve` scope: it reads approvals and windows, approves and refuses requests and
//! closes windows, and nothing else. The token has an owner, a person of its tenant, recorded as the approver of what
//! it decides; the owner must be one of the tenant's admins when it's used.
//!
//! Opening a role window (approving a request with verb `activate` on `window:<role>`) with such a token also needs a
//! step-up: the owner confirmed that one approval with their passkey at the sign-in service within the last few minutes.
//! The sign-in service reports it over its own token (`POST /v1/signin/stepup`), the channel the control plane already
//! trusts to say who someone is; each step-up is for one approval, used once. The admin token needs no step-up: it's
//! the operator's.

use sqlx::Row;

use crate::db::{Db, now_ms};

/// How long a step-up holds.
pub const STEPUP_MS: i64 = 5 * 60_000;

/// One approval as the sign-in page shows it, or None when there's none by that ID in the tenant.
pub async fn view(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<serde_json::Value>> {
    let row = sqlx::query(
        "SELECT id, subject, verb, target, status, hold_ms, created_at, detail, strong, detail_by, decision_key, decision_sig,
         decided_at FROM approvals WHERE tenant = ? AND id = ?",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|r| {
        serde_json::json!({"id": r.get::<String, _>(0), "from": r.get::<String, _>(1), "verb": r.get::<String, _>(2),
            "to": r.get::<String, _>(3), "status": r.get::<String, _>(4), "holdMs": r.get::<i64, _>(5),
            "createdAt": r.get::<i64, _>(6), "detail": r.get::<Option<String>, _>(7), "strong": r.get::<i64, _>(8) != 0,
            "detailBy": r.get::<Option<String>, _>(9), "decisionKey": r.get::<Option<String>, _>(10),
            "decisionSig": r.get::<Option<String>, _>(11), "decidedAt": r.get::<Option<i64>, _>(12)})
    }))
}

/// Whether approving a request needs the person's passkey on it: opening a role window, enrolling an approver key, or a
/// request marked strong (a call a tool always asks about), which a signed device decision also approves.
pub fn needs_stepup(verb: &str, target: &str, strong: bool) -> bool {
    strong || verb == "activate" && target.starts_with("window:") || crate::approvers::enrols(verb, target).is_some()
}

/// Why a step-up for `id` by `person` (`person:<handle>`, of `role`) can't be recorded, or None when it can. A
/// sensitive tool's request is also its owner's to approve (`owns`: the person is or belongs to it).
pub async fn refusal(
    db: &Db,
    tenant: &str,
    id: &str,
    role: &str,
    owns: impl Fn(&str) -> bool,
) -> anyhow::Result<Option<String>> {
    let route = route_of_request(db, tenant, id).await?;
    if !route.decided_by(role == "admin", &owns) {
        return Ok(Some(route.refusal("you")));
    }
    let row = sqlx::query("SELECT status, verb, target, strong FROM approvals WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(id)
        .fetch_optional(db)
        .await?;
    let Some(r) = row else { return Ok(Some(format!("there's no request {id}"))) };
    let (status, verb, target, strong): (String, String, String, i64) = (r.get(0), r.get(1), r.get(2), r.get(3));
    if !needs_stepup(&verb, &target, strong != 0) {
        return Ok(Some(format!("request {id} needs no passkey")));
    }
    if status != "pending" {
        return Ok(Some(format!("request {id} isn't waiting any more (it's {status})")));
    }
    Ok(None)
}

/// Record that `person` (a person ID) just confirmed approval `id` with their passkey, for a window of at most
/// `hold_ms` (what the page showed); returns when it stops holding.
pub async fn record(db: &Db, tenant: &str, id: &str, person: &str, signin: &str, hold_ms: i64) -> anyhow::Result<i64> {
    let now = now_ms();
    sqlx::query(
        "INSERT INTO approval_stepups (tenant, approval_id, person, at, expires_at, signin, hold_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(id)
    .bind(person)
    .bind(now)
    .bind(now + STEPUP_MS)
    .bind(signin)
    .bind(hold_ms)
    .execute(db)
    .await?;
    Ok(now + STEPUP_MS)
}

/// Use `person`'s step-up for approval `id`, if one still holds and covers a window of `hold_ms`. In one statement, so
/// two approves can't share one.
pub async fn consume(db: &Db, tenant: &str, id: &str, person: &str, hold_ms: i64) -> anyhow::Result<bool> {
    let now = now_ms();
    let r = sqlx::query(
        "UPDATE approval_stepups SET used_at = ? WHERE rowid = (SELECT rowid FROM approval_stepups
         WHERE tenant = ? AND approval_id = ? AND person = ? AND used_at IS NULL AND expires_at > ?
         AND hold_ms IS NOT NULL AND ? <= hold_ms ORDER BY at DESC LIMIT 1)",
    )
    .bind(now)
    .bind(tenant)
    .bind(id)
    .bind(person)
    .bind(now)
    .bind(hold_ms)
    .execute(db)
    .await?;
    Ok(r.rows_affected() == 1)
}

/// How long an approval made with an approve token holds: what was asked for (`for`), never longer than the request's
/// own hold, and a `for: once` request stays once. A stolen deck token can't turn a short ask into a long grant.
pub fn capped_hold(asked: Option<i64>, request: i64) -> i64 {
    if request == crate::policy::ONCE {
        return crate::policy::ONCE;
    }
    asked.map_or(request, |a| a.min(request))
}

/// Whether the member `handle` is, or belongs to, the owner `owner` (`person:<handle>`, or `team:<name>` they're in,
/// with its sub-teams): a sensitive tool's owner, who may approve requests for it (sc-9039).
pub fn owns(t: &crate::directory::Tenant, handle: &str, owner: &str) -> bool {
    owner.strip_prefix("person:") == Some(handle)
        || owner.strip_prefix("team:").is_some_and(|tm| t.teams_of(handle).contains(tm))
}

/// Whose a request is to decide (sc-10116): the person or team it goes to (`goes_to`, set when it was filed), or the
/// tenant's admins when it goes to nobody in particular; and a sensitive tool's owner (sc-9039), who may decide it too.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Route {
    pub owner: Option<String>,
    pub goes_to: Option<String>,
}

impl Route {
    /// Whether someone decides it: `admin` if they're one of the tenant's admins, `owns` whether they are, or belong to,
    /// an owner (`person:<handle>`, `team:<name>`).
    pub fn decided_by(&self, admin: bool, owns: impl Fn(&str) -> bool) -> bool {
        self.goes_to.as_deref().is_some_and(&owns)
            || self.owner.as_deref().is_some_and(&owns)
            || admin && self.goes_to.is_none()
    }

    /// Why `who` doesn't decide it.
    pub fn refusal(&self, who: &str) -> String {
        match (&self.goes_to, &self.owner) {
            (Some(g), _) => format!("{who} may not decide this request: it's {g}'s to decide"),
            (None, Some(o)) => format!("{who} is neither one of the tenant's admins nor the tool's owner ({o})"),
            (None, None) => format!("{who} isn't one of the tenant's admins"),
        }
    }
}

/// Whether the person a delegate token or an approver key acts for (a person ID) may decide a request (`route`, None
/// for reading the list, which any member may: it shows each only what's theirs): the person or team it goes to, a
/// sensitive tool's owner (sc-9039), or one of the tenant's admins when it goes to nobody in particular (sc-10116).
/// Ok is the person ID, `person:<handle>`, and whether they decide as an admin rather than as the owner (only ever true
/// for a request with an owner).
pub fn person_may_decide(
    fleet: &crate::directory::Fleet,
    tenant: &str,
    person: &str,
    route: Option<&Route>,
) -> Result<(String, String, bool), String> {
    let t = fleet.tenant(tenant).ok_or("no such tenant")?;
    let Some(handle) = t.handles.get(person) else {
        return Err(format!("{person} isn't a member of the tenant"));
    };
    let Some(p) = t.people.get(handle).filter(|p| p.id == person) else {
        return Err(format!("{person} isn't a member of the tenant"));
    };
    let who = format!("person:{handle}");
    let Some(route) = route else { return Ok((person.to_string(), who, false)) };
    let owner_decides = |o: &str| owns(t, handle, o);
    if !route.decided_by(p.role == "admin", owner_decides) {
        return Err(route.refusal(&who));
    }
    let as_owner = route.goes_to.as_deref().is_some_and(owner_decides) || route.owner.as_deref().is_some_and(owner_decides);
    Ok((person.to_string(), who, !as_owner && route.owner.is_some()))
}

/// Whose request `id` is to decide ([`Route`]); the default (the tenant's admins) when there's no such request.
pub async fn route_of_request(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Route> {
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT owner, goes_to FROM approvals WHERE tenant = ? AND id = ?")
            .bind(tenant)
            .bind(id)
            .fetch_optional(db)
            .await?;
    Ok(row.map(|(owner, goes_to)| Route { owner, goes_to }).unwrap_or_default())
}

/// The person ID behind `handle` in the tenant, when they're one of its admins (minting an approve token).
pub fn admin_by_handle(fleet: &crate::directory::Fleet, tenant: &str, handle: &str) -> Result<String, String> {
    let handle = handle.strip_prefix("person:").unwrap_or(handle);
    let t = fleet.tenant(tenant).ok_or("no such tenant")?;
    match t.people.get(handle) {
        Some(p) if p.role == "admin" => Ok(p.id.clone()),
        Some(_) => Err(format!("person:{handle} isn't one of the tenant's admins")),
        None => Err(format!("person:{handle} isn't a member of the tenant")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db_with(status: &str, verb: &str, target: &str) -> Db {
        let db = crate::db::open_memory().await.unwrap();
        sqlx::query(
            "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at)
             VALUES ('default', 'ap_1', 'ops@admin', ?, ?, ?, 3600000, 0)",
        )
        .bind(verb)
        .bind(target)
        .bind(status)
        .execute(&db)
        .await
        .unwrap();
        db
    }

    #[tokio::test]
    async fn a_stepup_is_for_one_pending_window_request_by_an_admin_and_is_used_once() {
        let db = db_with("pending", "activate", "window:admin").await;
        assert!(refusal(&db, "default", "ap_1", "member", |_| false).await.unwrap().unwrap().contains("admins"));
        assert!(refusal(&db, "default", "ap_2", "admin", |_| false).await.unwrap().unwrap().contains("no request"));
        assert!(refusal(&db, "default", "ap_1", "admin", |_| false).await.unwrap().is_none());
        assert!(refusal(&db, "other", "ap_1", "admin", |_| false).await.unwrap().is_some(), "another tenant's request");
        assert!(!consume(&db, "default", "ap_1", "p_sam", 3_600_000).await.unwrap(), "none yet");
        record(&db, "default", "ap_1", "p_sam", "signin", 3_600_000).await.unwrap();
        assert!(!consume(&db, "default", "ap_1", "p_kim", 3_600_000).await.unwrap(), "someone else's");
        assert!(consume(&db, "default", "ap_1", "p_sam", 3_600_000).await.unwrap());
        assert!(!consume(&db, "default", "ap_1", "p_sam", 3_600_000).await.unwrap(), "used once");
        record(&db, "default", "ap_1", "p_sam", "signin", 3_600_000).await.unwrap();
        sqlx::query("UPDATE approval_stepups SET expires_at = 1").execute(&db).await.unwrap();
        assert!(!consume(&db, "default", "ap_1", "p_sam", 3_600_000).await.unwrap(), "expired");
        let other = db_with("pending", "use_tool", "tool:browser@laptop").await;
        assert!(
            refusal(&other, "default", "ap_1", "admin", |_| false).await.unwrap().unwrap().contains("needs no passkey")
        );
        let done = db_with("approved", "activate", "window:admin").await;
        assert!(
            refusal(&done, "default", "ap_1", "admin", |_| false).await.unwrap().unwrap().contains("isn't waiting")
        );
    }

    #[tokio::test]
    async fn a_stepup_covers_no_longer_a_window_than_its_page_showed() {
        let db = db_with("pending", "activate", "window:admin").await;
        record(&db, "default", "ap_1", "p_sam", "signin", 3_600_000).await.unwrap();
        assert!(!consume(&db, "default", "ap_1", "p_sam", 2 * 3_600_000).await.unwrap(), "longer than shown");
        assert!(consume(&db, "default", "ap_1", "p_sam", 1_800_000).await.unwrap(), "shorter is fine");
    }

    #[test]
    fn an_approve_tokens_hold_never_exceeds_the_requests() {
        let once = crate::policy::ONCE;
        assert_eq!(capped_hold(Some(3650 * 86_400_000), once), once, "once stays once");
        assert_eq!(capped_hold(Some(3650 * 86_400_000), 3_600_000), 3_600_000);
        assert_eq!(capped_hold(Some(600_000), 3_600_000), 600_000, "shorter is fine");
        assert_eq!(capped_hold(None, 3_600_000), 3_600_000);
    }
}
