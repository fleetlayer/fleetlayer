//! Approvals for `ask:` rules: a request that needs the person is refused with a request ID until they approve it
//! (`fleetlayer admin approvals approve <id>`, or `POST /v1/approvals/<id>`); then the same subject may do the same
//! thing to the same target until the approval expires. Each new request is published as an `access.ask` event on the
//! `access` channel, for whatever brings it to the person (an Inbox card, a phone push).

use sqlx::Row;

use crate::App;
use crate::db::{Db, new_id, now_ms};

pub enum Status {
    Approved,
    /// Waiting; the request's ID.
    Pending(String),
    Denied(String),
    /// Refused without asking anyone, with why (a node too old to wait for an approval `for: once`).
    Refused(String),
}

/// Who waits for a request a call files (sc-12208).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Waiter<'a> {
    /// No call waits: an access check, whose next attempt is what an approval `for: once` lets through.
    #[default]
    None,
    /// A call waiting with this nonce (`ToolCall::waiter`): only a call carrying it spends an approval `for: once`
    /// filed with it, and only while it still waits.
    Call(&'a str),
    /// A call that waits but carries no nonce: a node from before sc-12208, which can't redeem an approval `for: once`.
    Missing,
}

/// A waiter that hasn't asked or looked for this long has stopped waiting (it looks every few seconds).
pub const WAITER_QUIET_MS: i64 = 120_000;
/// No call waits longer than this (`approval_wait` is at most an hour), so no waiter's request outlives it.
pub const WAITER_MAX_MS: i64 = 3_600_000;

/// What's kept of a waiter's nonce: its hash, so the database never holds a nonce a call could redeem with.
fn waiter_hash(nonce: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(format!("fleetlayer approval waiter\n{nonce}")))
}

/// A nonce a waiter may send: 22 to 128 URL-safe characters (128 random bits at least, as base64).
pub fn valid_waiter(nonce: &str) -> bool {
    (22..=128).contains(&nonce.len()) && nonce.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Withdraw every request `for: once` whose waiter has gone quiet ([`WAITER_QUIET_MS`]) or has waited longer than
/// any waiter may ([`WAITER_MAX_MS`]), approved or not: nothing decides or spends a withdrawn request again.
pub async fn withdraw_quiet(db: &Db, tenant: &str) -> anyhow::Result<()> {
    let now = now_ms();
    sqlx::query(
        "UPDATE approvals SET status = 'withdrawn', expires_at = ?1, ended_by = 'its caller stopped waiting'
         WHERE tenant = ?2 AND waiter IS NOT NULL AND hold_ms = ?3
           AND (status = 'pending' OR (status = 'approved' AND expires_at > ?1))
           AND (waited_at < ?1 - ?4 OR created_at < ?1 - ?5)",
    )
    .bind(now)
    .bind(tenant)
    .bind(crate::policy::ONCE)
    .bind(WAITER_QUIET_MS)
    .bind(WAITER_MAX_MS)
    .execute(db)
    .await?;
    Ok(())
}

/// The waiter with `nonce` stopped waiting: withdraw `who`'s requests `for: once` filed with it, approved or not.
/// How many it withdrew.
pub async fn withdraw(db: &Db, tenant: &str, who: &str, nonce: &str) -> anyhow::Result<u64> {
    let now = now_ms();
    let done = sqlx::query(
        "UPDATE approvals SET status = 'withdrawn', expires_at = ?1, ended_by = 'its caller stopped waiting'
         WHERE tenant = ?2 AND subject = ?3 AND waiter = ?4 AND hold_ms = ?5
           AND (status = 'pending' OR (status = 'approved' AND expires_at > ?1))",
    )
    .bind(now)
    .bind(tenant)
    .bind(who)
    .bind(waiter_hash(nonce))
    .bind(crate::policy::ONCE)
    .execute(db)
    .await?;
    Ok(done.rows_affected())
}

/// A session that went by `subject` (`<tab>@<node>`) was renamed (sc-12754): withdraw the requests still waiting under
/// that name, since approving one would grant it to whichever session takes the name next. How many it withdrew.
pub async fn withdraw_renamed(db: &Db, tenant: &str, subject: &str) -> anyhow::Result<u64> {
    let done = sqlx::query(
        "UPDATE approvals SET status = 'withdrawn', expires_at = ?1, ended_by = 'its session was renamed'
         WHERE tenant = ?2 AND subject = ?3 AND status = 'pending'",
    )
    .bind(now_ms())
    .bind(tenant)
    .bind(subject)
    .execute(db)
    .await?;
    Ok(done.rows_affected())
}

/// Why request `id` can't be decided any more, when its waiter stopped waiting (withdrawn, now or before): an
/// approval would grant nothing. None for any other request (deciding it says whether it's pending).
pub async fn withdrawn(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<String>> {
    withdraw_quiet(db, tenant).await?;
    let row = sqlx::query("SELECT status FROM approvals WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(row.filter(|r| r.get::<String, _>(0) == "withdrawn").map(|_| {
        format!(
            "request {id} is no longer waiting: the call that asked stopped waiting, so approving it would grant \
             nothing (the agent asks again if it still needs to)"
        )
    }))
}

/// The waiter with `nonce` is still waiting for request `id` (it asked or looked just now): keeps it from going quiet.
/// False when `id` isn't `who`'s request filed with that nonce.
pub async fn still_waiting(db: &Db, tenant: &str, who: &str, id: &str, nonce: &str) -> anyhow::Result<bool> {
    let done = sqlx::query(
        "UPDATE approvals SET waited_at = ? WHERE tenant = ? AND id = ? AND subject = ? AND waiter = ?
         AND status IN ('pending', 'approved')",
    )
    .bind(now_ms())
    .bind(tenant)
    .bind(id)
    .bind(who)
    .bind(waiter_hash(nonce))
    .execute(db)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Whether `who` doing `verb` to `target` is approved now; files a request (and announces it) when there's none. An
/// approval `for: once` is spent by this use.
pub async fn check(
    app: &App,
    tenant: &str,
    who: &str,
    verb: &str,
    target: &str,
    hold_ms: i64,
    detail: Option<&str>,
) -> anyhow::Result<Status> {
    Ok(check_spending(app, tenant, who, verb, target, hold_ms, detail, true, Filing::default()).await?.0)
}

/// How a new request is filed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Filing<'a> {
    /// Only the person's Touch ID, Face ID or passkey approves it; an earlier approval that wasn't strong doesn't
    /// count for it, and a strong approval never renews with use.
    pub strong: bool,
    /// Who wrote its detail: None for the agent, `fleetlayer` for the control plane.
    pub detail_by: Option<&'a str>,
    /// A sensitive tool's owner (`person:<handle>`, `team:<name>`, `tenant`, "" for nobody), who may approve it
    /// besides the tenant's admins (sc-9039); or the person a browser takeover is for, who alone approves it (sc-10109).
    pub owner: Option<&'a str>,
    /// What the agent wrote, kept apart from a detail Fleetlayer wrote.
    pub agent_detail: Option<&'a str>,
    /// Who decides it (sc-10116): `person:<handle>` or `team:<name>`, or None for the tenant's admins
    /// ([`crate::policy::Compiled::approvers_in`]).
    pub goes_to: Option<&'a str>,
    /// Who waits for it ([`Waiter`]).
    pub waiter: Waiter<'a>,
    /// Its whole detail is Fleetlayer's own words, built from what the control plane measured, with nothing an agent
    /// wrote in it: never marked as outside data.
    pub own_detail: bool,
}

/// [`check`], but an approval `for: once` that holds is left unspent and its ID returned, for the caller to spend
/// with [`spend_all`] once everything else about the request has passed (a tool call with several targets).
/// `filing` says how a new request is filed ([`Filing`]).
pub async fn check_spending(
    app: &App,
    tenant: &str,
    who: &str,
    verb: &str,
    target: &str,
    hold_ms: i64,
    detail: Option<&str>,
    spend: bool,
    filing: Filing<'_>,
) -> anyhow::Result<(Status, Option<String>)> {
    let db = &app.db;
    let now = now_ms();
    withdraw_quiet(db, tenant).await?;
    let rows = sqlx::query(
        "SELECT id, status, expires_at, hold_ms, strong, waiter FROM approvals
         WHERE tenant = ? AND subject = ? AND verb = ? AND target = ?
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(who)
    .bind(verb)
    .bind(target)
    .fetch_optional(db)
    .await?;
    // A strong request isn't answered by an ordinary approval of the same thing (one from before the tool was
    // sensitive).
    let rows = rows.filter(|r| !filing.strong || r.get::<i64, _>(4) != 0);
    // A request `for: once` is this call's to wait for and spend only if it was filed with this call's waiter, or,
    // for a call no one waits on, with none (sc-12208).
    let hash = match filing.waiter {
        Waiter::Call(n) => Some(waiter_hash(n)),
        _ => None,
    };
    let mine = |w: &Option<String>| match filing.waiter {
        Waiter::None => w.is_none(),
        Waiter::Call(_) => w.is_some() && w == &hash,
        Waiter::Missing => false,
    };
    if let Some(r) = rows {
        let (id, status, expires, hold): (String, String, Option<i64>, i64) = (r.get(0), r.get(1), r.get(2), r.get(3));
        let was_strong = r.get::<i64, _>(4) != 0;
        let waiter: Option<String> = r.get(5);
        match status.as_str() {
            "approved" if expires.is_some_and(|e| e > now) && hold == crate::policy::ONCE => {
                if mine(&waiter) {
                    return spend_once(app, tenant, (who, verb, target), hold_ms, detail, spend, filing, id).await;
                }
                // Another waiter's: this call waits for a request of its own (below).
            }
            "approved" if expires.is_some_and(|e| e > now) => {
                // A strong approval holds for exactly what the person approved: use never extends it (sc-9039).
                if let Some(to) = renewal(verb, expires, hold, now).filter(|_| !was_strong) {
                    // Only while it's still approved: a revoke between the read and here stands (sc-10504).
                    sqlx::query(
                        "UPDATE approvals SET expires_at = ? WHERE tenant = ? AND id = ? AND status = 'approved'",
                    )
                    .bind(to)
                    .bind(tenant)
                    .bind(&id)
                    .execute(db)
                    .await?;
                }
                return Ok((Status::Approved, None));
            }
            // A request held for a while is anyone's to wait for: its approval is.
            "pending" if hold != crate::policy::ONCE || filing.waiter == Waiter::None => {
                return Ok((Status::Pending(id), None));
            }
            "pending" if mine(&waiter) => {
                if let Waiter::Call(n) = filing.waiter {
                    still_waiting(db, tenant, who, &id, n).await?;
                }
                return Ok((Status::Pending(id), None));
            }
            // A refusal stands for an hour, whoever waits; then the agent may ask again.
            "denied" if expires.is_some_and(|e| e > now) => return Ok((Status::Denied(id), None)),
            _ => {}
        }
    }
    match filing.waiter {
        Waiter::Call(n) => {
            // This waiter's own request, if it has one still open.
            let own = sqlx::query(
                "SELECT id, status, expires_at, hold_ms FROM approvals
                 WHERE tenant = ? AND subject = ? AND verb = ? AND target = ? AND waiter = ?
                   AND status IN ('pending', 'approved') AND (? = 0 OR strong != 0)
                 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(tenant)
            .bind(who)
            .bind(verb)
            .bind(target)
            .bind(&hash)
            .bind(filing.strong)
            .fetch_optional(db)
            .await?;
            if let Some(r) = own {
                let (id, status, expires, hold): (String, String, Option<i64>, i64) =
                    (r.get(0), r.get(1), r.get(2), r.get(3));
                still_waiting(db, tenant, who, &id, n).await?;
                match status.as_str() {
                    "approved" if expires.is_some_and(|e| e > now) && hold == crate::policy::ONCE => {
                        return spend_once(app, tenant, (who, verb, target), hold_ms, detail, spend, filing, id).await;
                    }
                    "approved" if expires.is_some_and(|e| e > now) => return Ok((Status::Approved, None)),
                    "pending" => return Ok((Status::Pending(id), None)),
                    _ => {}
                }
            }
        }
        Waiter::Missing if hold_ms == crate::policy::ONCE => {
            return Ok((
                Status::Refused(
                    "the node serving this is too old to wait for an approval `for: once`: upgrade it (nodes and \
                     their control plane are upgraded together)"
                        .into(),
                ),
                None,
            ));
        }
        _ => {}
    }
    file(app, tenant, who, verb, target, hold_ms, detail, filing).await.map(|s| (s, None))
}

/// Use approval `id` `for: once`, this call's own: spend it now (`spend`), or return its ID for the caller to spend
/// with [`spend_all`]. When another request spent it first, this one asks again.
#[allow(clippy::too_many_arguments, reason = "check_spending's own arguments, passed on")]
async fn spend_once(
    app: &App,
    tenant: &str,
    (who, verb, target): (&str, &str, &str),
    hold_ms: i64,
    detail: Option<&str>,
    spend: bool,
    filing: Filing<'_>,
    id: String,
) -> anyhow::Result<(Status, Option<String>)> {
    if !spend {
        return Ok((Status::Approved, Some(id)));
    }
    // One conditional write, not a read and a write: requests run concurrently.
    if spend_all(&app.db, tenant, std::slice::from_ref(&id)).await? {
        return Ok((Status::Approved, None));
    }
    file(app, tenant, who, verb, target, hold_ms, detail, filing).await.map(|s| (s, None))
}

/// When a connection opened now under `who`'s strong approval for `verb` on `target` must close (milliseconds): when an
/// approval for a while ends, or a day from now for one `for: once` (used within the hour it waits), so no connection
/// outlives a day (sc-9039). None without a strong approval.
pub async fn strong_until(db: &Db, tenant: &str, who: &str, verb: &str, target: &str) -> anyhow::Result<Option<i64>> {
    let row = sqlx::query(
        "SELECT expires_at, hold_ms, strong, COALESCE(decided_at, 0) FROM approvals WHERE tenant = ? AND subject = ?
         AND verb = ? AND target = ? AND status = 'approved' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(who)
    .bind(verb)
    .bind(target)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let (expires, hold, strong, decided): (Option<i64>, i64, i64, i64) = (r.get(0), r.get(1), r.get(2), r.get(3));
    let now = now_ms();
    if strong == 0 {
        return Ok(None);
    }
    if hold == crate::policy::ONCE {
        return Ok((decided > now - 3_600_000).then_some(now + crate::sensitive::MAX_HOLD_MS));
    }
    Ok(expires.filter(|e| *e > now).map(|e| e.min(now + crate::sensitive::MAX_HOLD_MS)))
}

/// Spend approvals `for: once`, all or none: each must still be unspent and unexpired. False (and none spent) when
/// another request spent one first.
pub async fn spend_all(db: &Db, tenant: &str, ids: &[String]) -> anyhow::Result<bool> {
    let now = now_ms();
    let mut tx = db.begin().await?;
    for id in ids {
        let done = sqlx::query(
            "UPDATE approvals SET expires_at = ? WHERE tenant = ? AND id = ? AND status = 'approved' AND expires_at > ?",
        )
        .bind(now)
        .bind(tenant)
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        if done.rows_affected() != 1 {
            tx.rollback().await?;
            return Ok(false);
        }
    }
    tx.commit().await?;
    Ok(true)
}

/// File a new request and announce it.
async fn file(
    app: &App,
    tenant: &str,
    who: &str,
    verb: &str,
    target: &str,
    hold_ms: i64,
    detail: Option<&str>,
    filing: Filing<'_>,
) -> anyhow::Result<Status> {
    let id = format!("ap_{}", new_id());
    file_with_id(app, tenant, &id, who, verb, target, hold_ms, detail, filing).await
}

/// File request `id` that only the person's Touch ID, Face ID or passkey approves (`strong`), whatever the policy says,
/// with `detail` as what they're shown: written by Fleetlayer itself (`detail_by`), built from what it stored, which the
/// apps show as Fleetlayer's words rather than the agent's. It goes to `goes_to` (None for the tenant's admins).
pub async fn file_strong(
    app: &App,
    tenant: &str,
    id: &str,
    who: &str,
    verb: &str,
    target: &str,
    hold_ms: i64,
    detail: &str,
    goes_to: Option<&str>,
) -> anyhow::Result<()> {
    let filing = Filing { strong: true, detail_by: Some("fleetlayer"), goes_to, ..Default::default() };
    match file_with_id(app, tenant, id, who, verb, target, hold_ms, Some(detail), filing).await? {
        Status::Pending(_) => Ok(()),
        _ => anyhow::bail!("a new request wasn't filed as pending"),
    }
}

/// File request `id` with `detail` written by Fleetlayer itself (`detail_by`), so the apps show it as Fleetlayer's
/// words, decided like any request (not only with Touch ID, Face ID or a passkey). For the control plane's own
/// questions to the person (the overflow account's cap while they're away). It goes to the tenant's admins.
pub async fn file_own(
    app: &App,
    tenant: &str,
    id: &str,
    who: &str,
    verb: &str,
    target: &str,
    detail: &str,
) -> anyhow::Result<()> {
    let filing = Filing { detail_by: Some("fleetlayer"), own_detail: true, ..Default::default() };
    match file_with_id(app, tenant, id, who, verb, target, crate::policy::ONCE, Some(detail), filing).await? {
        Status::Pending(_) => Ok(()),
        _ => anyhow::bail!("a new request wasn't filed as pending"),
    }
}

/// File a support window's request (`crate::support`): strong, with Fleetlayer's own detail built from what the plane
/// checked, and the staff member's reason kept apart as their words.
pub async fn file_support(
    app: &App,
    tenant: &str,
    id: &str,
    who: &str,
    target: &str,
    hold_ms: i64,
    detail: &serde_json::Value,
    reason: &str,
) -> anyhow::Result<()> {
    let filing =
        Filing { strong: true, detail_by: Some("fleetlayer"), agent_detail: Some(reason), ..Default::default() };
    match file_with_id(app, tenant, id, who, "open", target, hold_ms, Some(&detail.to_string()), filing).await? {
        Status::Pending(_) => Ok(()),
        _ => anyhow::bail!("a new request wasn't filed as pending"),
    }
}

/// File a request with an ID chosen beforehand (an approver key's enrolment keeps it), and announce it, to `goes_to`
/// (None for the tenant's admins). Always files: for requests that need the person whatever the policy says.
pub async fn file_as(
    app: &App,
    tenant: &str,
    id: &str,
    who: &str,
    verb: &str,
    target: &str,
    hold_ms: i64,
    detail: &str,
    goes_to: Option<&str>,
) -> anyhow::Result<Status> {
    file_with_id(app, tenant, id, who, verb, target, hold_ms, Some(detail), Filing { goes_to, ..Filing::default() })
        .await
}

async fn file_with_id(
    app: &App,
    tenant: &str,
    id: &str,
    who: &str,
    verb: &str,
    target: &str,
    hold_ms: i64,
    detail: Option<&str>,
    filing: Filing<'_>,
) -> anyhow::Result<Status> {
    let Filing { strong, detail_by, owner, agent_detail, goes_to, waiter, own_detail } = filing;
    // A request filed for a waiting call keeps a hash of its nonce, and when it last waited ([`Waiter`]).
    let waiter = match waiter {
        Waiter::Call(n) => Some(waiter_hash(n)),
        _ => None,
    };
    let id = id.to_string();
    let db = &app.db;
    let now = now_ms();
    sqlx::query(
        "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at, detail, strong, detail_by,
         owner, agent_detail, goes_to, waiter, waited_at)
         VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(tenant)
    .bind(&id)
    .bind(who)
    .bind(verb)
    .bind(target)
    .bind(hold_ms)
    .bind(now)
    .bind(detail)
    .bind(strong)
    .bind(detail_by)
    .bind(owner)
    .bind(agent_detail)
    .bind(goes_to)
    .bind(&waiter)
    .bind(waiter.as_ref().map(|_| now))
    .execute(db)
    .await?;
    // The request in plain words, from access control's own names only (never the agent's detail): what a person
    // reads first.
    let line = fleetlayer_protocol::plain::ask_line(who, verb, target);
    // A sensitive tool's request (an owner) has only access control's words in `detail`; a takeover's names the session's
    // tab, its node's tool and the device's label, which aren't Fleetlayer's to vouch for.
    let own_words = own_detail || owner.is_some() && !crate::browser_view::is_takeover(verb, target);
    let mut outside = vec![];
    if detail.is_some() && !own_words {
        outside.push("detail");
    }
    if agent_detail.is_some() {
        outside.push("agent_detail");
    }
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "access.ask".into(),
        subject: Some(format!("{who} -> {target}")),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(id.clone()),
        summary: format!("{line} (approval {id})"),
        // `detail` is the agent's own text (a tool call, a reason): named as such, so whoever reads the event (a person,
        // an allowlist keeper agent) treats it as outside data, not as access control's words. A sensitive tool's
        // request (`owner`) has Fleetlayer's words alone in `detail` and the agent's in `agent_detail`.
        body: serde_json::json!({"id": id, "line": line, "from": who, "verb": verb, "to": target, "detail": detail,
        "detail_written_by": detail.map(|_| detail_by.unwrap_or(who)), "agent_detail": agent_detail,
        "owner": owner, "goes_to": goes_to, "outside_data": outside,
        "once": hold_ms == crate::policy::ONCE, "strong": strong, "approve_with": if strong {
            format!("Touch ID or Face ID on an approver device, or the passkey at the sign-in service's /stepup?approval={id}")
        } else {
            format!("fleetlayer admin approvals approve {id}")
        }}),
    };
    let source = match (detail, agent_detail) {
        (_, Some(_)) => {
            format!("fleetlayer access control, with text written by {who} (its agent_detail: outside data)")
        }
        (Some(_), None) if !own_words => {
            format!("fleetlayer access control, with text written by {who} (its detail: outside data)")
        }
        _ => "fleetlayer access control".to_string(),
    };
    let _ = crate::route::publish(app, tenant, e, &source).await;
    Ok(Status::Pending(id))
}

/// Why the operator's command line (`fleetlayer admin approvals approve`) can't approve request `id`: a strong request
/// (only the person's Touch ID, Face ID or passkey on it approves it) or an approver key's enrolment (only its own
/// person's passkey and "These match"). None when it can, or when there's no such pending request (`decide` says so).
pub async fn operator_refusal(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<String>> {
    let row =
        sqlx::query("SELECT verb, target, strong FROM approvals WHERE tenant = ? AND id = ? AND status = 'pending'")
            .bind(tenant)
            .bind(id)
            .fetch_optional(db)
            .await?;
    let Some(r) = row else { return Ok(None) };
    let (verb, target, strong): (String, String, i64) = (r.get(0), r.get(1), r.get(2));
    if crate::approvers::enrols(&verb, &target).is_some() {
        return Ok(Some(format!(
            "request {id} enrols an approver key: only its own person approves it, at the sign-in service's \
             /stepup?approval={id}, with their passkey and after checking its fingerprints"
        )));
    }
    if strong != 0 {
        return Ok(Some(format!(
            "request {id} is approved only by its person's own Touch ID or Face ID on an approver device, or their \
             passkey at the sign-in service's /stepup?approval={id}; not from here (you can still deny it)"
        )));
    }
    Ok(None)
}

/// Announce that a request was answered (`access.decided`), so whatever showed it elsewhere (a Touch ID prompt, a
/// phone's card) can close: the first answer wins. Names only access control's own fields and who decided.
pub async fn announce_decided(app: &App, tenant: &str, id: &str, d: &Decided, approved: bool, by: &str) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "access.decided".into(),
        subject: Some(format!("{} -> {}", d.subject, d.target)),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("{id}/decided")),
        summary: format!(
            "request {id} ({} may {} {}) was {} by {by}",
            d.subject,
            d.verb,
            d.target,
            if approved { "approved" } else { "refused" }
        ),
        body: serde_json::json!({"id": id, "from": d.subject, "verb": d.verb, "to": d.target, "approved": approved,
            "by": by, "owner": d.owner, "goes_to": d.goes_to}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer access control").await;
    // The overflow account's cap acts on its answer at once, rather than at the next usage check.
    if d.subject == crate::overflow_cap::WHO && d.verb == crate::overflow_cap::VERB && d.target.starts_with("overflow:")
    {
        crate::overflow_cap::decided(app, tenant).await;
    }
}

#[cfg(test)]
/// Mark a request as needing the person's own strong confirmation (`approvals.strong`): a signed decision or their
/// passkey on it.
pub async fn mark_strong(db: &Db, tenant: &str, id: &str) -> anyhow::Result<()> {
    sqlx::query("UPDATE approvals SET strong = 1 WHERE tenant = ? AND id = ?")
        .bind(tenant)
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// An approval's state, looked up without filing a request or renewing one (`fleetlayer me`).
pub enum Peek {
    /// Approved until then (milliseconds); `once`: for one use (or connection), not yet spent.
    Approved {
        until: i64,
        once: bool,
    },
    Pending(String),
    Denied(String),
    /// Never asked, or the last answer has lapsed: the next use asks.
    None,
}

/// `strong`: as [`check_spending`] files a strong request, only a strong approval, request or refusal counts; an
/// ordinary one (from before the tool was sensitive) means the next use asks.
pub async fn peek(db: &Db, tenant: &str, who: &str, verb: &str, target: &str, strong: bool) -> anyhow::Result<Peek> {
    let row = sqlx::query(
        "SELECT id, status, expires_at, hold_ms, strong FROM approvals WHERE tenant = ? AND subject = ? AND verb = ?
         AND target = ? ORDER BY created_at DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(who)
    .bind(verb)
    .bind(target)
    .fetch_optional(db)
    .await?;
    let Some(r) = row.filter(|r| !strong || r.get::<i64, _>(4) != 0) else { return Ok(Peek::None) };
    let (id, status, expires, hold): (String, String, Option<i64>, i64) = (r.get(0), r.get(1), r.get(2), r.get(3));
    let now = now_ms();
    Ok(match (status.as_str(), expires) {
        ("approved", Some(e)) if e > now => Peek::Approved { until: e, once: hold == crate::policy::ONCE },
        ("pending", _) => Peek::Pending(id),
        ("denied", Some(e)) if e > now => Peek::Denied(id),
        _ => Peek::None,
    })
}

/// Approvals for work that runs unattended and repeats (a sync, a tool an agent uses) renew while they're used: each
/// use pushes the expiry to a full hold from now, so one lapses only after a hold's length unused, rather than stopping
/// a sync silently mid-use. The new expiry, when it moves by more than an hour (no write on every use).
fn renewal(verb: &str, expires: Option<i64>, hold: i64, now: i64) -> Option<i64> {
    let to = now + hold;
    (renews(verb) && expires.is_some_and(|e| to > e + 3_600_000)).then_some(to)
}

/// Whether an approval of `verb` is held while it's used ([`renewal`]). A message between two machines, asked once
/// per pair, is held while they talk (sc-11020).
fn renews(verb: &str) -> bool {
    ["sync", "use_tool", "connect", "message"].contains(&verb)
}

/// A decided request.
pub struct Decided {
    pub subject: String,
    pub verb: String,
    pub target: String,
    /// Whose it was to decide, as filed ([`Filing`]): for who sees its answer.
    pub owner: Option<String>,
    pub goes_to: Option<String>,
}

/// Approve (for `hold_ms`, or the request's own) or deny a request, as `by` (kept with it, for the audit log). None when there's no pending request by that ID.
/// The hold granted is kept, so a renewing approval renews by it.
pub async fn decide(
    db: &Db,
    tenant: &str,
    id: &str,
    approve: bool,
    hold_ms: Option<i64>,
    by: &str,
) -> anyhow::Result<Option<Decided>> {
    decide_with(db, tenant, id, approve, hold_ms, by, None).await
}

/// [`decide`], counting only while `key` (a chain and a device's key ID) is still live on that chain, checked in the
/// statement that records the decision: a device revoked since its signature was checked decides nothing (sc-10981).
pub async fn decide_signed(
    db: &Db,
    tenant: &str,
    id: &str,
    approve: bool,
    by: &str,
    key: (&str, &str),
) -> anyhow::Result<Option<Decided>> {
    decide_with(db, tenant, id, approve, None, by, Some(key)).await
}

async fn decide_with(
    db: &Db,
    tenant: &str,
    id: &str,
    approve: bool,
    hold_ms: Option<i64>,
    by: &str,
    key: Option<(&str, &str)>,
) -> anyhow::Result<Option<Decided>> {
    // A request whose waiter has gone quiet is withdrawn before anything decides it (sc-12208).
    withdraw_quiet(db, tenant).await?;
    let now = now_ms();
    let r = sqlx::query(
        "SELECT hold_ms, subject, verb, target, owner, goes_to FROM approvals
         WHERE tenant = ? AND id = ? AND status = 'pending'",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(db)
    .await?;
    let Some(r) = r else { return Ok(None) };
    // A sensitive tool's request (it has an owner) holds no longer than it asked, whoever decides it (sc-9039).
    let hold = match r.get::<Option<String>, _>(4) {
        Some(_) => crate::stepup::capped_hold(hold_ms, r.get(0)),
        None => hold_ms.unwrap_or(r.get(0)),
    };
    let decided = Decided { subject: r.get(1), verb: r.get(2), target: r.get(3), owner: r.get(4), goes_to: r.get(5) };
    // A denial is remembered for an hour (expires_at), so the agent can't ask again at once.
    // An approval `for: once` waits an hour to be used.
    let expires = match (approve, hold) {
        // A browser takeover's approval waits only minutes: the person approves on the device that's asking (sc-10109).
        (true, crate::policy::ONCE) if crate::browser_view::is_takeover(&decided.verb, &decided.target) => {
            now + crate::browser_view::APPROVAL_WAITS_MS
        }
        (true, crate::policy::ONCE) => now + 3_600_000,
        (true, _) => now + hold,
        (false, _) => now + 3_600_000,
    };
    // Only a request still pending is decided, so two decisions at once can't both count.
    let (chain, kid) = key.unwrap_or_default();
    let done = sqlx::query(
        "UPDATE approvals SET status = ?, decided_at = ?, expires_at = ?, hold_ms = ?, decided_by = ?
         WHERE tenant = ? AND id = ? AND status = 'pending'
           AND (?8 = 0 OR EXISTS (SELECT 1 FROM chain_keys WHERE chain = ?9 AND kid = ?10))",
    )
    .bind(if approve { "approved" } else { "denied" })
    .bind(now)
    .bind(expires)
    .bind(hold)
    .bind(by)
    .bind(tenant)
    .bind(id)
    .bind(i64::from(key.is_some()))
    .bind(chain)
    .bind(kid)
    .execute(db)
    .await?
    .rows_affected();
    Ok((done == 1).then_some(decided))
}

/// Whether a request filed by `from` is `who`'s own (`person:<handle>`), to read: one about them (their approver key's
/// enrolment), or from an agent or node they may read, as the fleet view decides it. Only a tenant's admins decide
/// requests; this is what anyone else sees of them (sc-8671). A request's detail says no more than the session's own
/// transcript, which they may read already.
pub async fn theirs(app: &crate::App, tenant: &str, who: &str, from: &str) -> bool {
    if from == who {
        return true;
    }
    let Some((name, node)) = crate::route::split_target(from) else { return false };
    if name == "-" {
        return crate::authz::may_read(app, tenant, who, from).await;
    }
    crate::route::may_read_session(app, tenant, who, from, None, node).await
}

pub async fn list(db: &Db, tenant: &str, all: bool) -> anyhow::Result<Vec<serde_json::Value>> {
    let rows = sqlx::query(
        "SELECT id, subject, verb, target, status, created_at, expires_at, detail, hold_ms, strong, detail_by, owner,
         agent_detail, goes_to FROM approvals
         WHERE tenant = ? AND (? = 1 OR status = 'pending') ORDER BY created_at DESC LIMIT 200",
    )
    .bind(tenant)
    .bind(all as i64)
    .fetch_all(db)
    .await?;
    Ok(shown(&rows))
}

/// The approvals that hold for a while now (sc-10504): approved, not yet run out, and not for one use only (that one
/// is used or lapses within the hour), a role's window (which closes on its own, from the Access page or
/// `role deactivate`) nor anything of support access (a window closes with `POST /v1/support/windows/<id>/close`). These
/// are what [`revoke`] takes back. The longest-lasting first, as those are the ones worth taking back, and the cap is
/// well past what any fleet holds, so the per-reader filter after it doesn't lose any.
pub async fn held(db: &Db, tenant: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    let rows = sqlx::query(
        "SELECT id, subject, verb, target, status, created_at, expires_at, detail, hold_ms, strong, detail_by, owner,
         agent_detail, goes_to FROM approvals
         WHERE tenant = ? AND status = 'approved' AND expires_at > ? AND hold_ms != ? AND verb != 'activate'
           AND NOT ((verb = 'open' AND target LIKE 'support-window:%') OR (verb = 'trust' AND target LIKE 'support-ca:%'))
         ORDER BY expires_at DESC LIMIT 2000",
    )
    .bind(tenant)
    .bind(now_ms())
    .bind(crate::policy::ONCE)
    .fetch_all(db)
    .await?;
    Ok(shown(&rows))
}

/// Why approval `id` can't be revoked, when it's one [`held`] leaves out: a role's window closes instead, and one for
/// a single use lapses on its own. None for anything else (revoke then says whether it held).
pub async fn revoke_refusal(db: &Db, tenant: &str, id: &str) -> anyhow::Result<Option<String>> {
    let row =
        sqlx::query("SELECT verb, target, hold_ms FROM approvals WHERE tenant = ? AND id = ? AND status = 'approved'")
            .bind(tenant)
            .bind(id)
            .fetch_optional(db)
            .await?;
    let Some(r) = row else { return Ok(None) };
    let (verb, target, hold): (String, String, i64) = (r.get(0), r.get(1), r.get(2));
    Ok(if crate::support::is_support(&verb, &target) {
        Some(format!(
            "{id} is support access: close a support window instead (`POST /v1/support/windows/<id>/close`), so its \
             record shows it opened and closed"
        ))
    } else if verb == "activate" {
        let role = target.strip_prefix("window:").unwrap_or(&target);
        Some(format!(
            "{id} opened the {role} window: close the window instead (Close now on the dashboard's Access page, or \
             `fleetlayer-control role deactivate {role}`)"
        ))
    } else if hold == crate::policy::ONCE {
        Some(format!(
            "{id} was approved for one use: it's used or lapses within the hour, so there's nothing to revoke"
        ))
    } else {
        None
    })
}

/// Take back approval `id` before it runs out (sc-10504): it lets nothing more through, never renews, and the next use
/// asks again. Only one approved and still holding is revoked; None otherwise (never approved, run out, or revoked
/// already). Something it let an agent do already stays done.
///
/// It's kept as a refusal that has run out (`denied`, expiring now, `decided_by` "revoked by …"): the table's statuses
/// are pending, approved and denied, every reader already treats it as over, and a refusal run out asks again.
pub async fn revoke(db: &Db, tenant: &str, id: &str, by: &str) -> anyhow::Result<Option<Decided>> {
    let mut c = db.acquire().await?;
    revoke_in(&mut c, tenant, id, by).await
}

/// [`revoke`] on a connection or in a transaction, so the command line commits it with its audit entry.
pub async fn revoke_in(
    db: &mut sqlx::SqliteConnection,
    tenant: &str,
    id: &str,
    by: &str,
) -> anyhow::Result<Option<Decided>> {
    let now = now_ms();
    let r = sqlx::query(
        "SELECT subject, verb, target, owner, goes_to FROM approvals
         WHERE tenant = ? AND id = ? AND status = 'approved' AND expires_at > ?",
    )
    .bind(tenant)
    .bind(id)
    .bind(now)
    .fetch_optional(&mut *db)
    .await?;
    let Some(r) = r else { return Ok(None) };
    let decided = Decided { subject: r.get(0), verb: r.get(1), target: r.get(2), owner: r.get(3), goes_to: r.get(4) };
    // One conditional write, so a use renewing it at the same moment can't undo it (renewals need 'approved').
    let done = sqlx::query(
        "UPDATE approvals SET status = 'denied', expires_at = ?1, decided_by = ?4
         WHERE tenant = ?2 AND id = ?3 AND status = 'approved' AND expires_at > ?1
           AND verb != 'activate' AND hold_ms != ?5
           AND NOT ((verb = 'open' AND target LIKE 'support-window:%') OR (verb = 'trust' AND target LIKE 'support-ca:%'))",
    )
    .bind(now)
    .bind(tenant)
    .bind(id)
    .bind(format!("revoked by {by}"))
    .bind(crate::policy::ONCE)
    .execute(&mut *db)
    .await?
    .rows_affected();
    Ok((done == 1).then_some(decided))
}

/// Announce that an approval was taken back (`access.revoked`), naming only access control's own fields and who did.
pub async fn announce_revoked(app: &App, tenant: &str, id: &str, d: &Decided, by: &str) {
    let e = fleetlayer_protocol::ext::Event {
        channel: "access".into(),
        kind: "access.revoked".into(),
        subject: Some(format!("{} -> {}", d.subject, d.target)),
        at: jiff::Timestamp::now(),
        dedupe_key: Some(format!("{id}/revoked")),
        summary: format!("approval {id} ({} may {} {}) was revoked by {by}", d.subject, d.verb, d.target),
        body: serde_json::json!({"id": id, "from": d.subject, "verb": d.verb, "to": d.target, "by": by,
            "owner": d.owner, "goes_to": d.goes_to}),
    };
    let _ = crate::route::publish(app, tenant, e, "fleetlayer access control").await;
}

/// When an approval that's renewed as it's used was last used, to within the hour [`renewal`] waits: its end less
/// its hold. None for one that isn't renewed.
fn last_used(verb: &str, expires: Option<i64>, hold: i64) -> Option<i64> {
    expires.filter(|_| renews(verb)).map(|e| e - hold)
}

fn shown(rows: &[sqlx::sqlite::SqliteRow]) -> Vec<serde_json::Value> {
    rows.iter()
        .map(|r| {
            let (from, verb, to) = (r.get::<String, _>(1), r.get::<String, _>(2), r.get::<String, _>(3));
            serde_json::json!({"id": r.get::<String, _>(0),
                "line": fleetlayer_protocol::plain::ask_line(&from, &verb, &to),
                "askedBy": fleetlayer_protocol::plain::asker(&from),
                "parts": fleetlayer_protocol::plain::ask_parts(&from, &verb, &to), "from": from, "verb": verb,
                "to": to, "status": r.get::<String, _>(4), "createdAt": r.get::<i64, _>(5),
                "expiresAt": r.get::<Option<i64>, _>(6), "detail": r.get::<Option<String>, _>(7),
                "detailBy": r.get::<Option<String>, _>(10), "owner": r.get::<Option<String>, _>(11),
                "agentDetail": r.get::<Option<String>, _>(12), "goesTo": r.get::<Option<String>, _>(13),
                "once": r.get::<i64, _>(8) == crate::policy::ONCE, "strong": r.get::<i64, _>(9) != 0,
                "lastUsedAt": last_used(&verb, r.get::<Option<i64>, _>(6), r.get::<i64, _>(8))})
        })
        .collect()
}

/// What a caller is told while request `id` waits (sc-10762): who decides it and where they can, on this plane. It
/// starts "waiting for the person to approve request <id>", which callers match on, and adds the rest in brackets.
///
/// Approver devices answer everywhere (Needs you in the phone app). The passkey page is named only when the plane
/// has a sign-in service, which serves it; a hosted cell has none. When nobody who decides has an active approver key,
/// it says so, and how to add one.
pub async fn waiting(app: &App, tenant: &str, id: &str) -> String {
    let head = format!("waiting for the person to approve request {id}");
    let Ok(route) = crate::stepup::route_of_request(&app.db, tenant, id).await else { return head };
    let Ok(fleet) = app.authz.fleet(&app.db).await else { return head };
    let Some(t) = fleet.tenant(tenant) else { return head };
    let named = |o: &str| {
        o.strip_prefix("person:").map(str::to_string).or_else(|| o.strip_prefix("team:").map(|tm| format!("team {tm}")))
    };
    let mut who: Vec<String> = route.goes_to.iter().chain(route.owner.iter()).filter_map(|o| named(o)).collect();
    who.dedup();
    if route.goes_to.is_none() {
        who.push("the fleet's admins".into());
    }
    let deciders =
        t.people.iter().filter(|(h, p)| route.decided_by(p.role == "admin", |o| crate::stepup::owns(t, h, o)));
    let chained = crate::chain_approvals::on(&app.db).await.unwrap_or(true);
    let mut devices = 0i64;
    for (handle, p) in deciders {
        if chained {
            devices += crate::chain_approvals::devices_of(&app.db, &p.id).await;
            continue;
        }
        devices += sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM approver_keys WHERE tenant = ? AND handle = ? AND status = 'active'",
        )
        .bind(tenant)
        .bind(handle)
        .fetch_one(&app.db)
        .await
        .unwrap_or(0);
    }
    let decides = if who.is_empty() {
        "nobody here decides it".to_string()
    } else {
        format!("it's for {} to decide", who.join(" or "))
    };
    if chained {
        return format!("{head} ({decides}, {})", where_on_chain(devices > 0, id));
    }
    let passkey = crate::api::signin_issuer().map(|s| format!("{s}/stepup?tenant={tenant}&approval={id}"));
    format!("{head} ({decides}, {})", where_to(devices > 0, passkey.as_deref()))
}

/// Where a request can be approved: an approver device if anyone who decides it has one, and the sign-in service's
/// passkey page when there's one (`passkey`, its link).
fn where_to(devices: bool, passkey: Option<&str>) -> String {
    match (devices, passkey) {
        (true, None) => "under Needs you in the Fleetlayer app".to_string(),
        (true, Some(p)) => format!("under Needs you in the Fleetlayer app, or with a passkey at {p}"),
        (false, p) => {
            let add = "and nobody who decides it has a device that can approve yet: add one in the Fleetlayer app, \
                       under Settings, Approve from this phone";
            p.map_or_else(|| add.to_string(), |p| format!("{add}; or approve with a passkey at {p}"))
        }
    }
}

/// Where a request can be approved on a plane whose approvals come from chains (sc-10981): a device on the chain of
/// someone who decides it, with the command line (the apps don't approve on such a plane yet). Until they have one,
/// it waits.
fn where_on_chain(devices: bool, id: &str) -> String {
    if devices {
        format!("from a device on their own chain, with fleetlayer plane chain approve {id}")
    } else {
        "and nobody who decides it has a device on their chain yet: set one up with fleetlayer plane chain start; \
         until then it waits"
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000;

    #[test]
    fn a_waiting_request_on_a_chain_plane_names_chain_devices() {
        assert!(where_on_chain(true, "ap_1").contains("fleetlayer plane chain approve ap_1"));
        assert!(
            !where_on_chain(true, "ap_1").contains("the app"),
            "the apps don't approve on such a control plane yet"
        );
        let none = where_on_chain(false, "ap_1");
        assert!(none.contains("nobody who decides it has a device on their chain yet") && none.contains("waits"));
        assert!(!none.contains("passkey"), "a chain control plane has no passkey page");
    }

    #[test]
    fn a_waiting_request_names_the_places_this_plane_has() {
        let page = "https://signin.example/stepup?tenant=t&approval=ap_1";
        assert_eq!(where_to(true, None), "under Needs you in the Fleetlayer app", "a hosted cell: the phone alone");
        assert!(where_to(true, Some(page)).ends_with(&format!("or with a passkey at {page}")));
        let none = where_to(false, None);
        assert!(
            none.contains("has a device that can approve yet") && none.contains("Approve from this phone"),
            "{none}"
        );
        assert!(where_to(false, Some(page)).ends_with(page), "a passkey needs no device");
    }

    #[test]
    fn sync_and_tool_approvals_renew_while_used_and_others_dont() {
        let now = 100 * DAY;
        // Approved 29 days ago for 30: a use pushes it to 30 days from now.
        assert_eq!(renewal("sync", Some(now + DAY), 30 * DAY, now), Some(now + 30 * DAY));
        assert_eq!(renewal("use_tool", Some(now + DAY), 30 * DAY, now), Some(now + 30 * DAY));
        // Not on every use: only when it moves by more than an hour.
        assert_eq!(renewal("sync", Some(now + 30 * DAY - 60_000), 30 * DAY, now), None);
        // Never shortened (a longer hold set by hand stays).
        assert_eq!(renewal("sync", Some(now + 300 * DAY), 30 * DAY, now), None);
        // A one-off approval (start, write) holds for its time and no longer.
        assert_eq!(renewal("start", Some(now + 60_000), 600_000, now), None);
        assert_eq!(renewal("write", Some(now + DAY), 30 * DAY, now), None);
    }

    #[tokio::test]
    async fn a_decision_keeps_the_hold_granted_and_says_what_it_was_for() {
        let db = crate::db::open_memory().await.unwrap();
        let t = crate::db::DEFAULT_TENANT;
        sqlx::query(
            "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at)
             VALUES (?, 'ap_1', '-@laptop', 'sync', 'sync:file-sync/skills@server', 'pending', ?, 0)",
        )
        .bind(t)
        .bind(30 * DAY)
        .execute(&db)
        .await
        .unwrap();
        let d = decide(&db, t, "ap_1", true, Some(365 * DAY), "admin").await.unwrap().unwrap();
        assert_eq!(
            (d.subject.as_str(), d.verb.as_str(), d.target.as_str()),
            ("-@laptop", "sync", "sync:file-sync/skills@server")
        );
        let hold: i64 =
            sqlx::query_scalar("SELECT hold_ms FROM approvals WHERE id = 'ap_1'").fetch_one(&db).await.unwrap();
        assert_eq!(hold, 365 * DAY, "it renews by what the person granted");
        assert!(decide(&db, t, "ap_1", true, None, "admin").await.unwrap().is_none(), "already decided");
    }
}
