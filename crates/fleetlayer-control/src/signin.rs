//! What the sign-in service asks of the control plane (`docs/sso.md`, step 1c). The sign-in service holds every
//! credential (passkeys, upstream links, sessions, the token-signing key); the control plane holds who belongs where.
//! It reaches these routes with a sign-in token (`fleetlayer admin signin token`), separate from node and API
//! tokens, which may read memberships, redeem invites, ask checks and record sign-ins, for every tenant, and nothing
//! else. No other token reaches them.
//!
//! - `POST /v1/signin/person {person}` → the person and their tenants, with what the ID token says in each
//! - `POST /v1/signin/invite_check {code}` → `{tenant, tenant_name, handle, role, for_person}`, or 400 with why it
//!   can't be used (checked before anyone makes a passkey)
//! - `POST /v1/signin/invite_redeem {code, display_name? | person?}` → `{tenant, person, handle, recovery}`
//! - `POST /v1/signin/check {tenant, who, can, to}` → `{allowed, rules, reason}`
//! - `POST /v1/signin/event {tenant, person, kind, client?, detail?}` → `{}`, into the tenant's audit log
//! - `POST /v1/signin/approval_view {tenant, approval}` → the approval, for the step-up page
//! - `POST /v1/signin/stepup {tenant, person, approval}` → `{approval, person, expiresAt}`: the person confirmed a
//!   role-window approval with their passkey (`stepup.rs`)
//!
//! People, invites and teams are managed on the dashboard (`GET /v1/people`, `POST /v1/people/<action>` in `api.rs`),
//! as the signed-in person through its delegate token; the sign-in service keeps no admin pages.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;

use crate::App;
use crate::db::{Db, hash, new_secret, now_ms};

/// Make (or replace) the sign-in token called `name`: returns it, shown once.
pub async fn token_add(db: &Db, name: &str) -> anyhow::Result<String> {
    anyhow::ensure!(crate::db::valid_name(name), "a token name is letters, digits, - and _");
    let token = format!("fls_{}", new_secret());
    sqlx::query(
        "INSERT INTO signin_tokens (name, token_hash, created_at) VALUES (?, ?, ?)
         ON CONFLICT (name) DO UPDATE SET token_hash = excluded.token_hash, created_at = excluded.created_at",
    )
    .bind(name)
    .bind(hash(&token))
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(token)
}

pub async fn token_remove(db: &Db, name: &str) -> anyhow::Result<bool> {
    let r = sqlx::query("DELETE FROM signin_tokens WHERE name = ?").bind(name).execute(db).await?;
    Ok(r.rows_affected() > 0)
}

pub async fn tokens(db: &Db) -> anyhow::Result<Vec<(String, i64)>> {
    let rows = sqlx::query("SELECT name, created_at FROM signin_tokens ORDER BY name").fetch_all(db).await?;
    Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
}

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

fn bad(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, e.to_string())
}

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Only a sign-in token passes. Returns its name, which audit entries record as `signin:<name>`.
pub(crate) async fn guard(app: &App, headers: &HeaderMap) -> Result<String, (StatusCode, String)> {
    // A plane whose approvals come from people's chains trusts no sign-in service: its token could otherwise mint
    // device tokens, record passkey step-ups and enrol approver keys for anyone (sc-10981).
    if crate::chain_approvals::on(&app.db).await.map_err(internal)? {
        return Err((
            StatusCode::FORBIDDEN,
            "this control plane's approvals come from people's device chains, so it takes no sign-in \
                service"
                .to_string(),
        ));
    }
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or((StatusCode::UNAUTHORIZED, "a sign-in token is needed".to_string()))?;
    let row = sqlx::query("SELECT name FROM signin_tokens WHERE token_hash = ?")
        .bind(hash(token))
        .fetch_optional(&app.db)
        .await
        .map_err(internal)?;
    row.map(|r| r.get::<String, _>(0)).ok_or((StatusCode::UNAUTHORIZED, "a sign-in token is needed".to_string()))
}

/// One of a person's tenants, as the ID token for it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Membership {
    pub tenant: String,
    pub slug: String,
    pub name: String,
    /// `preferred_username`; `fleetlayer.dev/principal` is `person:<handle>`.
    pub handle: String,
    pub role: String,
    /// The teams they're in, directly or through a sub-team, without `everyone`.
    pub teams: Vec<String>,
    /// The flat `groups` claim: the tenant, `<tenant>/role:<role>`, and each team with its parents' path.
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PersonView {
    pub id: String,
    pub display_name: String,
    /// Set by an operator, so services may treat it as verified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub tenants: Vec<Membership>,
}

/// A person and every tenant they're a member of.
pub async fn person(db: &Db, id: &str) -> anyhow::Result<Option<PersonView>> {
    let Some(row) =
        sqlx::query("SELECT display_name, email FROM people WHERE id = ?").bind(id).fetch_optional(db).await?
    else {
        return Ok(None);
    };
    let fleet = crate::directory::Fleet::load(db).await?;
    let mut tenants = vec![];
    for t in &fleet.tenants {
        let Some(handle) = t.handles.get(id) else { continue };
        let Some(member) = t.people.get(handle) else { continue };
        let name: String =
            sqlx::query_scalar("SELECT name FROM tenants WHERE id = ?").bind(&t.id).fetch_one(db).await?;
        let teams: Vec<String> =
            t.teams_of(handle).into_iter().filter(|team| team != crate::people::EVERYONE).collect();
        let mut groups = vec![t.slug.clone(), format!("{}/role:{}", t.slug, member.role)];
        for team in &teams {
            // Engineering > Platform is `acme/engineering/platform`.
            let mut path = t.with_parents(team);
            path.reverse();
            groups.push(format!("{}/{}", t.slug, path.join("/")));
        }
        groups.sort();
        tenants.push(Membership {
            tenant: t.id.clone(),
            slug: t.slug.clone(),
            name,
            handle: handle.clone(),
            role: member.role.clone(),
            teams,
            groups,
        });
    }
    Ok(Some(PersonView { id: id.into(), display_name: row.get(0), email: row.get(1), tenants }))
}

#[derive(Deserialize)]
pub struct PersonQuery {
    person: String,
}

pub async fn post_person(State(app): State<Arc<App>>, headers: HeaderMap, Json(q): Json<PersonQuery>) -> ApiResult {
    guard(&app, &headers).await?;
    match person(&app.db, &q.person).await.map_err(internal)? {
        Some(p) => Ok(Json(serde_json::to_value(p).map_err(internal)?)),
        None => Err((StatusCode::NOT_FOUND, format!("no person {}", q.person))),
    }
}

#[derive(Deserialize)]
pub struct RedeemRequest {
    code: String,
    /// A new account: the name they gave.
    #[serde(default)]
    display_name: Option<String>,
    /// Someone already signed in: their person ID.
    #[serde(default)]
    person: Option<String>,
}

#[derive(Deserialize)]
pub struct InviteCheck {
    code: String,
}

/// Whether an invite can still be used, and what for, without using it.
pub async fn post_invite_check(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<InviteCheck>,
) -> ApiResult {
    guard(&app, &headers).await?;
    let peek = crate::people::invite_peek(&app.db, &r.code).await.map_err(bad)?;
    Ok(Json(serde_json::to_value(peek).map_err(internal)?))
}

pub async fn post_invite_redeem(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<RedeemRequest>,
) -> ApiResult {
    guard(&app, &headers).await?;
    let who = match (&r.display_name, &r.person) {
        (Some(n), None) => crate::people::Redeemer::New { display_name: n },
        (None, Some(p)) => crate::people::Redeemer::Existing { person: p },
        _ => return Err(bad("give display_name (a new account) or person (an existing one), not both")),
    };
    let done = crate::people::invite_redeem(&app.db, &r.code, who).await.map_err(bad)?;
    crate::security::after_redeem(&app, &done.tenant, &done.handle, done.recovery).await;
    Ok(Json(json!({
        "tenant": done.tenant, "person": done.person, "handle": done.handle, "recovery": done.recovery,
        "machines": done.machines
    })))
}

pub async fn post_check(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(req): Json<fleetlayer_protocol::link::AccessCheck>,
) -> ApiResult {
    guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&req.tenant).ok_or_else(|| bad(format!("no tenant {}", req.tenant)))?;
    let d = crate::authz::check_as(&app, &fleet, tenant, &req).await.map_err(|e| bad(e.message))?;
    Ok(Json(serde_json::to_value(d).map_err(internal)?))
}

/// What the sign-in service records: a sign-in, a sign-out, a refusal, a passkey added or removed, an account at an
/// upstream provider linked or unlinked, a node's workload
/// key confirmed or revoked or its owner recorded, a person's device added or removed as a reader of her sealed
/// summaries, a phone's messages key set, a person added to or taken off its list of a fleet's workload admins.
const EVENTS: &[&str] = &[
    "signed_in",
    "signed_out",
    "refused",
    "passkey_added",
    "passkey_removed",
    "upstream_linked",
    "upstream_unlinked",
    "workload_key_confirmed",
    "workload_key_revoked",
    "workload_owner_recorded",
    "seal_key_added",
    "seal_key_removed",
    "messages_key_set",
    "workload_admin_added",
    "workload_admin_removed",
    "approver_enrolled",
    "stepup",
    "passkey_renamed",
];

#[derive(Deserialize)]
pub struct WorkloadCheck {
    tenant: String,
    node: String,
    /// The audience a token is asked for; none when a person confirms the node's key.
    #[serde(default)]
    aud: Option<String>,
}

/// `POST /v1/signin/workload_check {tenant, node, aud?}`: may the sign-in service give this node a workload token for
/// `aud` (or pin its key)? The sign-in service has already checked the node's own signature with the key a person
/// confirmed; this only says no: the node isn't enrolled in the tenant (removed since), or the policy refuses it `read`
/// on `service:workload/<aud>` (as `-@<node>`, looked at only, never asked). It can't make the sign-in service give a
/// token to anyone it wouldn't have.
pub async fn post_workload_check(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<WorkloadCheck>,
) -> ApiResult {
    guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let Some(tenant) = fleet.tenant(&r.tenant) else {
        return Ok(Json(json!({"allowed": false, "reason": "no such tenant"})));
    };
    let enrolment = crate::node_tokens::enrolment(&app.db, &tenant.id, &r.node).await.map_err(internal)?;
    let Some(enrolment) = enrolment else {
        return Ok(Json(json!({"allowed": false, "enrolled": false,
            "reason": format!("node {} isn't enrolled in {}", r.node, tenant.slug)})));
    };
    // Which enrolment of the name this is: it changes when the node is added again or joins with a join token (a new
    // machine), so a key the sign-in service pinned for an earlier one stops working until a person confirms it again.
    // A token rotation keeps it (`node_tokens`). Who owns the node, as the policy decides it (`owners:` first), only in
    // the answer without an audience: a proposal for the sign-in service's confirm page, recorded there once an admin
    // confirms it with their passkey (sc-10322). Never in a token's answer.
    let Some(aud) = r.aud else {
        let owner = crate::authz::try_owner_of(&app, &tenant.id, &format!("-@{}", r.node)).await.map_err(internal)?;
        let owner_id = owner_id(&app.db, &tenant.id, &owner).await;
        // The key the node proved it holds on its link (sc-10343), the same key it asks the sign-in service to pin:
        // the list of nodes waiting there checks each one against it, so a request made with another key stands out
        // (sc-11680). None when it never proved one.
        let sign_key = if crate::db::sign_key_proven(&app.db, &tenant.id, &r.node).await.map_err(internal)? {
            crate::db::node_sign_key(&app.db, &tenant.id, &r.node).await.map_err(internal)?
        } else {
            None
        };
        return Ok(Json(json!({"allowed": true, "tenantSlug": tenant.slug, "enrolment": enrolment, "owner": owner,
            "ownerId": owner_id, "signKey": sign_key})));
    };
    let req = fleetlayer_protocol::link::AccessCheck {
        tenant: tenant.id.clone(),
        who: format!("-@{}", r.node),
        can: "read".into(),
        to: format!("service:workload/{aud}"),
        why: None,
        peek: true,
    };
    let d = crate::authz::check_as(&app, &fleet, tenant, &req).await.map_err(|e| bad(e.message))?;
    Ok(Json(json!({"allowed": d.allowed, "reason": d.reason, "tenantSlug": tenant.slug, "enrolment": enrolment})))
}

/// What the sign-in service records for an owner the policy names: a person by their ID, never their handle, which
/// can be renamed or taken by someone who joins later (a handle no current member has resolves to nobody, empty);
/// a team or the organisation as named (sc-10322).
async fn owner_id(db: &crate::db::Db, tenant: &str, owner: &str) -> String {
    if owner.starts_with("person:") {
        crate::people::resolve_person(db, tenant, owner).await.unwrap_or_default()
    } else {
        owner.to_string()
    }
}

#[derive(Deserialize)]
pub struct EventRequest {
    tenant: String,
    person: String,
    kind: String,
    /// The client (`service:<name>`) it was for, if any.
    #[serde(default)]
    client: Option<String>,
    /// One line: how (passkey, Google), or why refused. Never a credential.
    #[serde(default)]
    detail: Option<String>,
    /// The address the browser came from, when the service knows it (for the person's security email).
    #[serde(default)]
    ip: Option<String>,
    /// A short label for the device: the browser and system its User-Agent names, or a passkey's name.
    #[serde(default)]
    device: Option<String>,
}

#[derive(Deserialize)]
pub struct PasskeyRequest {
    person: String,
    /// The passkey used waits for the operator's approval (an invite added it). Absent: not held.
    #[serde(default)]
    held: bool,
    /// The SHA-256 hex of its credential ID (64 characters), for the audit.
    passkey: String,
    /// The sign-in session that used it (the `sid` its ID tokens carry: 32 hex characters).
    sid: String,
}

/// `POST /v1/signin/passkey {person, held, passkey, sid}`: the person just used their passkey in the sign-in session
/// `sid` (signing in, re-verifying, or making one with an invite). Kept per session, for changes to people and chat
/// shares, which need a recent use by the session that acts (`people::passkey_fresh`); a held one never counts, and
/// the last use in a session wins.
pub async fn post_passkey(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<PasskeyRequest>) -> ApiResult {
    guard(&app, &headers).await?;
    if !crate::people::valid_sid(&r.sid) {
        return Err(bad("sid is the sign-in session's ID: 32 hex characters"));
    }
    if r.passkey.len() != 64 || !r.passkey.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("passkey is the SHA-256 hex of the credential ID: 64 hex characters"));
    }
    if !crate::people::signs_in(&app.db, &r.person).await.map_err(internal)? {
        return Err((StatusCode::FORBIDDEN, format!("{} never signs in", r.person)));
    }
    let report =
        crate::people::PasskeyReport { person: &r.person, sid: &r.sid, held: r.held, passkey: Some(&r.passkey) };
    crate::people::passkey_used(&app.db, &report).await.map_err(internal)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct DeviceRequest {
    /// The person's ID, who has just signed in at the sign-in service.
    person: String,
    /// What they'll see it listed as: `Sam's iPhone`.
    label: String,
    /// The tenant they signed in for (its ID). Devices act in the default tenant only, so any other is refused:
    /// passing a sign-in check elsewhere never yields a device here.
    tenant: String,
    /// Only say whether a device could be added now (a member, under the limit, a label that's allowed).
    #[serde(default)]
    dry: bool,
    /// The sign-in session the device was approved in (its ID tokens' `sid`: 32 hex characters), stored with the
    /// device: only that session's passkey uses count for it (`people::passkey_fresh`). Absent: none ever does.
    #[serde(default)]
    sid: Option<String>,
}

/// `POST /v1/signin/device` `{person, label, tenant, dry?, sid?}`: the sign-in service adds a device for someone who has
/// just signed in there for `tenant`, and passes its token on to that device. `{id, token}`: the token is shown once
/// and acts as that person only. Recorded in the audit log. With `dry`, nothing is added: `{}` when one could be.
pub async fn post_device(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<DeviceRequest>) -> ApiResult {
    let by = guard(&app, &headers).await?;
    // An empty one is none (no session, so no chat shares from the device).
    let sid = r.sid.as_deref().filter(|s| !s.is_empty());
    if sid.is_some_and(|s| !crate::people::valid_sid(s)) {
        return Err(bad("sid is the sign-in session's ID: 32 hex characters"));
    }
    // Someone who never signs in gets device tokens only from an admin (`fleetlayer admin device add`).
    if !crate::people::signs_in(&app.db, &r.person).await.map_err(internal)? {
        return Err((StatusCode::FORBIDDEN, format!("{} never signs in", r.person)));
    }
    if r.tenant != crate::db::DEFAULT_TENANT {
        return Err((StatusCode::FORBIDDEN, "a device can be added only for this control plane's own tenant".into()));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let handle = fleet
        .tenant(crate::db::DEFAULT_TENANT)
        .and_then(|t| t.handles.get(&r.person).cloned())
        .ok_or((StatusCode::FORBIDDEN, format!("{} isn't a member of the tenant", r.person)))?;
    if r.dry {
        crate::devices::addable(&app.db, crate::db::DEFAULT_TENANT, &r.person, &r.label).await.map_err(bad)?;
        return Ok(Json(json!({})));
    }
    let (id, token) =
        crate::devices::add(&app.db, crate::db::DEFAULT_TENANT, &r.person, &r.label, sid, &format!("signin:{by}"))
            .await
            .map_err(bad)?;
    let added = format!("added for {} (by signin:{by})", serde_json::to_string(&r.label).unwrap_or_default());
    if let Err(e) = crate::devices::audit(&app, &format!("person:{handle}"), "device.add", &id, added).await {
        // Never a device nobody can see was added.
        let _ = crate::devices::remove(&app.db, crate::db::DEFAULT_TENANT, &id, None).await;
        return Err(e);
    }
    Ok(Json(json!({"id": id, "token": token})))
}

#[derive(Deserialize)]
pub struct SignedOutRequest {
    /// The person's ID.
    pub person: String,
    /// When they signed out everywhere (milliseconds): devices added at or before it are removed. 0 when only `sids`
    /// count (a removed passkey's sessions).
    pub before: i64,
    /// The sign-in sessions it ended (their `sid`s): every device added from one of them is removed, whenever it was
    /// added, so neither a clock that differs between the two services nor a sign-in finished just after decides.
    #[serde(default)]
    pub sids: Vec<String>,
}

/// `POST /v1/signin/signed_out {person, before, sids?}`: the person was signed out everywhere (themselves, an
/// administrator's `signout`, their Google account stopped) or a passkey of theirs was removed, so every device added
/// from a session that ended, or (for `before`) added by then, is removed with its approver keys, and its token stops
/// working: the apps show they're signed out. On record first, with how many: removals that can't be recorded don't
/// happen, and the sign-in service tries again. `{removed}`.
pub async fn post_signed_out(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<SignedOutRequest>,
) -> ApiResult {
    let by = guard(&app, &headers).await?;
    if r.sids.len() > 10_000 || !r.sids.iter().all(|s| crate::people::valid_sid(s)) {
        return Err(bad("sids are sign-in sessions' IDs (32 hex characters each), at most 10,000"));
    }
    // Never in the future: a device added after the call, from a sign-in since, stays.
    let before = r.before.min(crate::db::now_ms());
    let tenant = crate::db::DEFAULT_TENANT;
    let ids = crate::devices::signed_out(&app.db, tenant, &r.person, before, &r.sids).await.map_err(internal)?;
    // Their browser keys enrolled by then are revoked too
    crate::browser_keys::signed_out(&app.db, tenant, &r.person, before, &format!("signin:{by}"))
        .await
        .map_err(internal)?;
    if ids.is_empty() {
        return Ok(Json(json!({"removed": 0})));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let subject = fleet
        .tenant(tenant)
        .and_then(|t| t.handles.get(&r.person).cloned())
        .map_or_else(|| r.person.clone(), |h| format!("person:{h}"));
    let entry = crate::audit::Entry {
        decision: "changed".into(),
        subject,
        verb: "device.remove_all".into(),
        target: format!("device:{}", ids.join(",")),
        reason: format!(
            "signed out: {} device(s) from {} ended sign-in session(s) or added by {before} removed, with their approver \
             keys (by signin:{by})",
            ids.len(),
            r.sids.len()
        ),
    };
    app.audit.record(&app.db, tenant, entry).await.map_err(internal)?;
    let removed = crate::devices::delete(&app.db, tenant, &ids).await.map_err(internal)?;
    Ok(Json(json!({"removed": removed})))
}

pub async fn post_event(State(app): State<Arc<App>>, headers: HeaderMap, Json(e): Json<EventRequest>) -> ApiResult {
    let by = guard(&app, &headers).await?;
    if !EVENTS.contains(&e.kind.as_str()) {
        return Err(bad(format!("kind is one of {}", EVENTS.join(", "))));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&e.tenant).ok_or_else(|| bad(format!("no tenant {}", e.tenant)))?;
    let subject = match tenant.handles.get(&e.person) {
        Some(h) => format!("person:{h}"),
        // Someone refused for not being a member has no handle here.
        None => e.person.clone(),
    };
    let detail = e.detail.unwrap_or_default();
    if detail.contains('\n') || detail.chars().count() > 300 {
        return Err(bad("detail is one line of at most 300 characters"));
    }
    let client = e.client.unwrap_or_else(|| "service:signin".into());
    let entry = crate::audit::Entry {
        decision: "recorded".into(),
        subject: subject.clone(),
        verb: format!("signin.{}", e.kind),
        target: client.clone(),
        reason: if detail.is_empty() { format!("by signin:{by}") } else { format!("{detail} (by signin:{by})") },
    };
    app.audit.record(&app.db, &tenant.id, entry).await.map_err(internal)?;
    // A member's: on the security channel too, for their email (a refusal of someone who isn't one names nobody).
    if let Some(handle) = subject.strip_prefix("person:") {
        let ip = e.ip.as_deref().and_then(crate::security::ip);
        let device = e.device.as_deref().and_then(crate::security::label);
        let what = e.kind.replace('_', " ");
        crate::security::publish(
            &app,
            &tenant.id,
            &format!("signin.{}", e.kind),
            handle,
            format!("person:{handle}: {what}{}", device.as_deref().map(|d| format!(" on {d}")).unwrap_or_default()),
            json!({"client": client, "detail": (!detail.is_empty()).then_some(&detail), "ip": ip, "device": device}),
            None,
        )
        .await;
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct ApprovalViewRequest {
    tenant: String,
    approval: String,
}

/// `POST /v1/signin/approval_view {tenant, approval}`: one approval, for the step-up page to show what's being
/// approved. 404 when there's none by that ID in the tenant.
pub async fn post_approval_view(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<ApprovalViewRequest>,
) -> ApiResult {
    guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&r.tenant).ok_or((StatusCode::NOT_FOUND, format!("no tenant {}", r.tenant)))?;
    let mut v = crate::stepup::view(&app.db, &tenant.id, &r.approval)
        .await
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, format!("no request {}", r.approval)))?;
    // An enrolment shows the key it's for: its name, where it came from and its fingerprints, to compare with the
    // device's.
    let (verb, to) =
        (v["verb"].as_str().unwrap_or_default().to_string(), v["to"].as_str().unwrap_or_default().to_string());
    if let Some(k) = crate::approvers::enrolment_view(&app.db, &tenant.id, &verb, &to).await.map_err(internal)? {
        v["approverKey"] = k;
    }
    Ok(Json(v))
}

#[derive(Deserialize)]
pub struct ApproverKeyRequest {
    tenant: String,
    key: String,
}

/// `POST /v1/signin/approver_key` `{tenant, key}` (the sign-in service's token): `{status, person}` for one approver
/// key, `status: none` when there's none. The sign-in service checks a pinned key against this before trusting it (sc-8682): a
/// key removed here, or a person no longer in the tenant, stops counting there. The control plane can take a key
/// away this way, never add one: the sign-in service only pins what its person confirmed on its own page.
pub async fn post_approver_key(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<ApproverKeyRequest>,
) -> ApiResult {
    guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&r.tenant).ok_or((StatusCode::NOT_FOUND, format!("no tenant {}", r.tenant)))?;
    // No such key is an answer (`none`), never a 404: a 404 from a proxy mustn't read as
    // "gone" at the sign-in service, which unpins on it.
    match crate::approvers::get(&app.db, &tenant.id, &r.key).await.map_err(internal)? {
        Some(k) => Ok(Json(serde_json::json!({"status": k.status, "person": k.person}))),
        None => Ok(Json(serde_json::json!({"status": "none", "person": null}))),
    }
}

#[derive(Deserialize)]
pub struct EnrolConfirm {
    tenant: String,
    /// The person's ID (the sign-in's `sub`).
    person: String,
    approval: String,
    /// Whether they said the page's fingerprints match the device's.
    matches: bool,
}

/// `POST /v1/signin/enrol_confirm` `{tenant, person, approval, matches}`: the person, back from their passkey on an
/// enrolment request, says whether the fingerprints on the page match the ones their device shows. Matching, with a
/// step-up of theirs for this very request (single use, five minutes) and their own pending key that hasn't lapsed,
/// approves the request and activates the key; not matching refuses it and removes the key. The only way a key
/// becomes active.
pub async fn post_enrol_confirm(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<EnrolConfirm>,
) -> ApiResult {
    let by = guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&r.tenant).ok_or((StatusCode::NOT_FOUND, format!("no tenant {}", r.tenant)))?;
    let handle = tenant
        .handles
        .get(&r.person)
        .cloned()
        .ok_or((StatusCode::FORBIDDEN, "this person isn't a member of the tenant".to_string()))?;
    let view = crate::stepup::view(&app.db, &tenant.id, &r.approval)
        .await
        .map_err(internal)?
        .filter(|v| v["status"] == "pending")
        .ok_or((StatusCode::NOT_FOUND, format!("no pending request {}", r.approval)))?;
    let (verb, to) = (view["verb"].as_str().unwrap_or_default(), view["to"].as_str().unwrap_or_default());
    let Some((key, key_handle)) = crate::approvers::enrols(verb, to) else {
        return Err((StatusCode::BAD_REQUEST, format!("request {} doesn't enrol an approver key", r.approval)));
    };
    let person = format!("person:{handle}");
    if key_handle != handle {
        return Err((StatusCode::FORBIDDEN, format!("only person:{key_handle} enrols their own key")));
    }
    let k = crate::approvers::get(&app.db, &tenant.id, &key)
        .await
        .map_err(internal)?
        .filter(|k| k.request == r.approval)
        .ok_or((StatusCode::NOT_FOUND, format!("no approver key for request {}", r.approval)))?;
    let by_whom = format!("{person} (passkey at signin:{by})");
    if !r.matches {
        let entry = crate::audit::Entry {
            decision: "refused".into(),
            subject: by_whom.clone(),
            verb: "approve".into(),
            target: r.approval.clone(),
            reason: format!("the fingerprints of approver key {} didn't match the device's", k.id),
        };
        app.audit.record(&app.db, &tenant.id, entry).await.map_err(internal)?;
        if let Some(d) =
            crate::approvals::decide(&app.db, &tenant.id, &r.approval, false, None, &by_whom).await.map_err(internal)?
        {
            crate::approvers::remove(&app.db, &tenant.id, &k.id).await.map_err(internal)?;
            crate::security::approver_removed(&app, &tenant.id, &k.id, "a refused enrolment").await;
            crate::approvals::announce_decided(&app, &tenant.id, &r.approval, &d, false, &by_whom).await;
        }
        return Ok(Json(json!({"approval": r.approval, "enrolled": false})));
    }
    let lapsed = crate::approvers::enrolment_view(&app.db, &tenant.id, verb, to)
        .await
        .map_err(internal)?
        .is_none_or(|v| v["lapsed"] == true || v["status"] != "pending");
    if lapsed {
        return Err((StatusCode::CONFLICT, format!("approver key {} lapsed: enrol the device again", k.id)));
    }
    // Their passkey on this very request, within five minutes, used once.
    if !crate::stepup::consume(&app.db, &tenant.id, &r.approval, &r.person, crate::policy::ONCE)
        .await
        .map_err(internal)?
    {
        return Err((
            StatusCode::FORBIDDEN,
            "confirm this request with your passkey first (it holds for 5 minutes)".into(),
        ));
    }
    match crate::approvers::confirm(&app.db, &tenant.id, &k.id, &r.approval, &r.person, true, None)
        .await
        .map_err(internal)?
    {
        crate::approvers::Step::Active { usable_at } => {
            let entry = crate::audit::Entry {
                decision: "approved".into(),
                subject: by_whom.clone(),
                verb: "approve".into(),
                target: r.approval.clone(),
                reason: format!(
                    "{} may enroll {to} (confirmed with a passkey, fingerprints matched)",
                    view["from"].as_str().unwrap_or("?")
                ),
            };
            app.audit.record(&app.db, &tenant.id, entry).await.map_err(internal)?;
            let d = crate::approvals::decide(&app.db, &tenant.id, &r.approval, true, None, &by_whom)
                .await
                .map_err(internal)?;
            if let Some(d) = d {
                crate::approvals::announce_decided(&app, &tenant.id, &r.approval, &d, true, &by_whom).await;
            }
            crate::approvers::announce_active(&app, &tenant.id, &k, usable_at).await;
            Ok(Json(json!({"approval": r.approval, "enrolled": k.id, "usableAt": usable_at})))
        }
        // They have a device already: it confirms the new one, signed, before the new one counts.
        crate::approvers::Step::Waiting(w) => Ok(Json(json!({"approval": r.approval, "waiting": w}))),
        crate::approvers::Step::Gone => {
            Err((StatusCode::CONFLICT, format!("approver key {} lapsed: enrol the device again", k.id)))
        }
    }
}

#[derive(Deserialize)]
pub struct StepupRequest {
    tenant: String,
    /// The person's ID (the sign-in's `sub`).
    person: String,
    approval: String,
}

/// `POST /v1/signin/stepup {tenant, person, approval}`: the person just confirmed this approval with a fresh passkey
/// check. Recorded for 5 minutes, single use (`stepup.rs`), and audited. 403 with the reason when the person isn't one
/// of the tenant's admins or the approval isn't a pending role-window request; 404 when there's no such approval.
pub async fn post_stepup(State(app): State<Arc<App>>, headers: HeaderMap, Json(r): Json<StepupRequest>) -> ApiResult {
    let by = guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&r.tenant).ok_or((StatusCode::NOT_FOUND, format!("no tenant {}", r.tenant)))?;
    let Some(view) = crate::stepup::view(&app.db, &tenant.id, &r.approval).await.map_err(internal)? else {
        return Err((StatusCode::NOT_FOUND, format!("no request {}", r.approval)));
    };
    let (handle, role) = match tenant.handles.get(&r.person).and_then(|h| tenant.people.get(h).map(|p| (h, p))) {
        Some((h, p)) => (h.clone(), p.role.clone()),
        None => return Err((StatusCode::FORBIDDEN, "this person isn't a member of the tenant".into())),
    };
    let owns = |o: &str| crate::stepup::owns(tenant, &handle, o);
    if let Some(why) = crate::stepup::refusal(&app.db, &tenant.id, &r.approval, &role, owns).await.map_err(internal)? {
        return Err((StatusCode::FORBIDDEN, why));
    }
    let person = format!("person:{handle}");
    let entry = crate::audit::Entry {
        decision: "recorded".into(),
        subject: person.clone(),
        verb: "signin.stepup".into(),
        target: r.approval.clone(),
        reason: format!("confirmed with a passkey, for 5 minutes (by signin:{by})"),
    };
    app.audit.record(&app.db, &tenant.id, entry).await.map_err(internal)?;
    // Kept by person ID (a new person given this handle later inherits nothing), and for the window the page showed.
    let hold = view["holdMs"].as_i64().unwrap_or(0);
    let expires =
        crate::stepup::record(&app.db, &tenant.id, &r.approval, &r.person, &by, hold).await.map_err(internal)?;
    // Enrolling one of their own approver keys: the page asks them next whether the fingerprints match
    // (`post_enrol_confirm`); the passkey alone enrols nothing.
    let verb = view["verb"].as_str().unwrap_or_default().to_string();
    let to = view["to"].as_str().unwrap_or_default().to_string();
    let confirm = crate::approvers::enrols(&verb, &to).filter(|(_, h)| *h == handle).map(|_| "enrol");
    Ok(Json(json!({"approval": r.approval, "person": person, "expiresAt": expires, "confirm": confirm})))
}

#[derive(Deserialize)]
pub struct JoinRequest {
    tenant: String,
    display_name: String,
    /// What to make the handle from (an email's local part).
    hint: String,
    /// The upstream provider that vouched for them, for the audit log.
    via: String,
}

/// `POST /v1/signin/join`: someone an upstream provider vouches for joins its tenant as a member (`join: {role:
/// member}` in the sign-in service's settings). Never another role; recorded as the sign-in token, via the upstream.
pub async fn post_join(State(app): State<Arc<App>>, headers: HeaderMap, Json(j): Json<JoinRequest>) -> ApiResult {
    let token = guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&j.tenant).ok_or_else(|| bad(format!("no tenant {}", j.tenant)))?;
    let name = j.display_name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(bad("a display name is 1 to 100 characters"));
    }
    let by = format!("signin:{token} via {}", j.via);
    let done = crate::people::join(&app.db, &tenant.id, name, &j.hint, &by).await.map_err(bad)?;
    Ok(Json(json!({"tenant": done.tenant, "person": done.person, "handle": done.handle, "recovery": false,
        "machines": done.machines})))
}

/// Teams from an upstream provider's groups, at a sign-in through it or the sign-in service's daily resync.
#[derive(Deserialize)]
pub struct TeamsSyncRequest {
    tenant: String,
    person: String,
    upstream: String,
    teams: Vec<String>,
}

pub async fn post_teams_sync(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<TeamsSyncRequest>,
) -> ApiResult {
    let token = guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let tenant = fleet.tenant(&r.tenant).ok_or_else(|| bad(format!("no tenant {}", r.tenant)))?;
    let by = format!("signin:{token} via upstream {}", r.upstream);
    let done =
        crate::people::teams_sync(&app.db, &tenant.id, &r.person, &r.upstream, &r.teams, &by).await.map_err(bad)?;
    Ok(Json(json!(done)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::people::{self, NewInvite, Redeemer};

    /// Every kind the sign-in service sends is one the plane takes: an unknown one is refused, and its audit entry lost
    /// (the owners page's `workload_owner_recorded` was, until sc-10377's follow-up).
    #[test]
    fn every_event_the_signin_service_sends_is_taken() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/signin/src");
        let mut files = vec![dir.clone()];
        let mut sent = std::collections::BTreeSet::new();
        while let Some(f) = files.pop() {
            if f.is_dir() {
                files.extend(std::fs::read_dir(&f).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            // `.event(tenant, person, "kind", …)` and `.event_from(tenant, person, "kind", …)`, on one line or several.
            for call in text.split(".event").skip(1).filter(|c| c.starts_with('(') || c.starts_with("_from(")) {
                // The kind is the third argument; one passed in a variable isn't checked here.
                let args = call.split(".await").next().unwrap_or_default();
                if let Some(kind) =
                    args.split(',').nth(2).map(str::trim).and_then(|k| k.strip_prefix('"')?.strip_suffix('"'))
                {
                    sent.insert(kind.to_string());
                }
            }
        }
        assert!(sent.contains("workload_key_confirmed"), "found {sent:?}");
        let missing: Vec<_> = sent.iter().filter(|k| !EVENTS.contains(&k.as_str())).collect();
        assert!(missing.is_empty(), "the sign-in service sends {missing:?}, which post_event refuses");
    }

    #[tokio::test]
    async fn a_persons_tenants_say_what_their_id_tokens_will() {
        let db = crate::db::open_memory().await.unwrap();
        let acme = people::tenant_add(&db, "acme", "Acme", "admin").await.unwrap().id;
        people::team_add(&db, &acme, "engineering", None, "admin").await.unwrap();
        people::team_add(&db, &acme, "platform", Some("engineering"), "admin").await.unwrap();
        let teams = vec!["platform".to_string()];
        let code =
            people::invite(&db, &acme, NewInvite { handle: "a", role: "admin", teams: &teams, person: None }, "admin")
                .await
                .unwrap();
        let a = people::invite_redeem(&db, &code, Redeemer::New { display_name: "A" }).await.unwrap().person;
        let home = people::invite(
            &db,
            "default",
            NewInvite { handle: "a", role: "member", teams: &[], person: Some(&a) },
            "admin",
        )
        .await
        .unwrap();
        people::invite_redeem(&db, &home, Redeemer::Existing { person: &a }).await.unwrap();
        let p = person(&db, &a).await.unwrap().unwrap();
        assert_eq!(p.display_name, "A");
        assert_eq!(p.email, None);
        assert!(people::person_email(&db, &a, Some("not an address"), "admin").await.is_err());
        assert!(people::person_email(&db, "p_nobody", Some("a@acme.example"), "admin").await.is_err());
        people::person_email(&db, &a, Some(" a@acme.example "), "admin").await.unwrap();
        assert_eq!(person(&db, &a).await.unwrap().unwrap().email.as_deref(), Some("a@acme.example"));
        let logged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_outbox WHERE verb = 'person.email'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(logged, 2, "logged in both of their tenants");
        people::person_email(&db, &a, None, "admin").await.unwrap();
        assert_eq!(person(&db, &a).await.unwrap().unwrap().email, None);
        let acme = p.tenants.iter().find(|t| t.slug == "acme").unwrap();
        assert_eq!(acme.handle, "a");
        assert_eq!(acme.teams, ["engineering", "platform"]);
        assert_eq!(acme.groups, ["acme", "acme/engineering", "acme/engineering/platform", "acme/role:admin"]);
        let default = p.tenants.iter().find(|t| t.tenant == "default").unwrap();
        assert_eq!(default.groups, ["default", "default/role:member"]);
        assert!(person(&db, "p_nobody").await.unwrap().is_none());
    }

    /// A person owner is recorded by ID: a current member's handle gives their ID, a removed member's handle (which
    /// someone else may take later) gives nobody; teams and the organisation pass through.
    #[tokio::test]
    async fn an_owner_is_recorded_by_id_never_by_a_handle() {
        let db = crate::db::open_memory().await.unwrap();
        let acme = people::tenant_add(&db, "acme", "Acme", "admin").await.unwrap().id;
        let invite = |handle: &'static str| {
            let (db, acme) = (db.clone(), acme.clone());
            async move {
                let code =
                    people::invite(&db, &acme, NewInvite { handle, role: "member", teams: &[], person: None }, "admin")
                        .await
                        .unwrap();
                people::invite_redeem(&db, &code, Redeemer::New { display_name: handle }).await.unwrap().person
            }
        };
        let sam = invite("sam").await;
        assert!(sam.starts_with("p_"));
        assert_eq!(owner_id(&db, &acme, "person:sam").await, sam);
        people::member_remove(&db, &acme, "sam", "admin").await.unwrap();
        assert_eq!(owner_id(&db, &acme, "person:sam").await, "", "a removed member's handle names nobody");
        // Invited back under another handle, which frees hers; someone new then takes it. It names them, a different
        // ID, so a machine recorded for the first sam stays hers.
        let back = people::invite(
            &db,
            &acme,
            NewInvite { handle: "samantha", role: "member", teams: &[], person: Some(&sam) },
            "admin",
        )
        .await
        .unwrap();
        people::invite_redeem(&db, &back, Redeemer::Existing { person: &sam }).await.unwrap();
        assert_eq!(owner_id(&db, &acme, "person:samantha").await, sam);
        let new_sam = invite("sam").await;
        assert_ne!(new_sam, sam);
        assert_eq!(owner_id(&db, &acme, "person:sam").await, new_sam);
        assert_eq!(owner_id(&db, &acme, "team:ops").await, "team:ops");
        assert_eq!(owner_id(&db, &acme, "tenant").await, "tenant");
        assert_eq!(owner_id(&db, &acme, "").await, "");
    }

    fn bearer(t: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {t}").parse().unwrap());
        h
    }

    /// The sign-in service reports each passkey use with its session, whether it was held, and which passkey; the last
    /// use in a session wins, and a report without a session (an older sign-in service) counts for none (sc-9087).
    #[tokio::test]
    async fn a_passkey_report_names_its_session_and_whether_it_was_held() {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let code = people::invite(
            &app.db,
            "default",
            NewInvite { handle: "a", role: "admin", teams: &[], person: None },
            "admin",
        )
        .await
        .unwrap();
        let a = people::invite_redeem(&app.db, &code, Redeemer::New { display_name: "A" }).await.unwrap().person;
        let t = token_add(&app.db, "signin").await.unwrap();
        let report = |body: serde_json::Value| {
            let app = app.clone();
            let t = t.clone();
            async move {
                let r: PasskeyRequest = serde_json::from_value(body).unwrap();
                let _ = post_passkey(State(app), bearer(&t), Json(r)).await.unwrap();
            }
        };
        let sid = "0123456789abcdef0123456789abcdef";
        let fresh = || people::passkey_fresh(&app.db, &a, Some(sid));
        let pk = "ab".repeat(32);
        report(json!({"person": a, "held": true, "passkey": pk, "sid": sid})).await;
        assert_eq!(fresh().await.unwrap(), people::PasskeyUse::Held);
        report(json!({"person": a, "held": false, "passkey": pk, "sid": sid})).await;
        assert_eq!(fresh().await.unwrap(), people::PasskeyUse::Fresh);
        report(json!({"person": a, "held": true, "passkey": pk, "sid": sid})).await;
        assert_eq!(fresh().await.unwrap(), people::PasskeyUse::Held, "the last use in the session wins");
        // A report without its sid or passkey isn't read; a malformed one is refused.
        assert!(serde_json::from_value::<PasskeyRequest>(json!({"person": a})).is_err());
        for body in
            [json!({"person": a, "sid": "abc", "passkey": pk}), json!({"person": a, "sid": sid, "passkey": "xyz"})]
        {
            let r: PasskeyRequest = serde_json::from_value(body).unwrap();
            let e = post_passkey(State(app.clone()), bearer(&t), Json(r)).await.unwrap_err();
            assert_eq!(e.0, StatusCode::BAD_REQUEST, "{}", e.1);
        }
    }

    #[tokio::test]
    async fn only_a_sign_in_token_reaches_the_routes() {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let code = people::invite(
            &app.db,
            "default",
            NewInvite { handle: "a", role: "admin", teams: &[], person: None },
            "admin",
        )
        .await
        .unwrap();
        let admin = crate::db::add_token(&app.db, "default", "dash", "admin").await.unwrap();
        let q = |c: &str| Json(RedeemRequest { code: c.into(), display_name: Some("A".into()), person: None });
        let refused = post_invite_redeem(State(app.clone()), bearer(&admin), q(&code)).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::UNAUTHORIZED, "an admin API token isn't a sign-in token");
        let t = token_add(&app.db, "signin").await.unwrap();
        let done = post_invite_redeem(State(app.clone()), bearer(&t), q(&code)).await.unwrap();
        let person = done.0["person"].as_str().unwrap().to_string();
        let p =
            post_person(State(app.clone()), bearer(&t), Json(PersonQuery { person: person.clone() })).await.unwrap();
        assert_eq!(p.0["tenants"][0]["handle"], "a");
        let ask = fleetlayer_protocol::link::AccessCheck {
            tenant: "default".into(),
            who: person.clone(),
            can: "read".into(),
            to: "service:quietdeck/a/inbox".into(),
            ..Default::default()
        };
        let d = post_check(State(app.clone()), bearer(&t), Json(ask)).await.unwrap();
        assert_eq!(d.0["allowed"], true, "{}", d.0);
        let e = EventRequest {
            tenant: "default".into(),
            person: person.clone(),
            kind: "signed_in".into(),
            client: Some("service:hub".into()),
            detail: Some("passkey".into()),
            ip: Some("203.0.113.9".into()),
            device: Some("Safari on macOS".into()),
        };
        crate::people::person_email(&app.db, &person, Some("a@example.com"), "test").await.unwrap();
        let _done = post_event(State(app.clone()), bearer(&t), Json(e)).await.unwrap();
        // On the security channel too, for the person's email: their address, where and on what (sc-8997).
        let (kind, subject, body): (String, String, String) =
            sqlx::query_as("SELECT kind, subject, body FROM events WHERE channel = 'security'")
                .fetch_one(&app.db)
                .await
                .unwrap();
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!((kind.as_str(), subject.as_str()), ("signin.signed_in", "person:a"));
        assert_eq!(
            (&body["email"], &body["ip"], &body["device"], &body["client"]),
            (&json!("a@example.com"), &json!("203.0.113.9"), &json!("Safari on macOS"), &json!("service:hub"))
        );
        // The step-up and the approver enrolment, dropped with a 400 before, are taken.
        for kind in ["approver_enrolled", "stepup"] {
            let e = EventRequest {
                tenant: "default".into(),
                person: person.clone(),
                kind: kind.into(),
                client: None,
                detail: Some("approval a1".into()),
                ip: Some("not an address".into()),
                device: None,
            };
            let _ = post_event(State(app.clone()), bearer(&t), Json(e)).await.unwrap();
        }
        let ips: Vec<String> = sqlx::query_scalar(
            "SELECT body FROM events WHERE channel = 'security' AND kind IN ('signin.approver_enrolled', 'signin.stepup')",
        )
        .fetch_all(&app.db)
        .await
        .unwrap();
        assert_eq!(ips.len(), 2);
        assert!(
            ips.iter().all(|b| b.contains("\"ip\":null")),
            "an address that doesn't parse isn't passed on: {ips:?}"
        );
        let logged: String = sqlx::query_scalar(
            "SELECT subject || ' ' || verb || ' ' || target || ' ' || reason FROM audit_log WHERE verb = 'signin.signed_in'",
        )
        .fetch_one(&app.db)
        .await
        .unwrap();
        assert_eq!(logged, "person:a signin.signed_in service:hub passkey (by signin:signin)");
        token_remove(&app.db, "signin").await.unwrap();
        let gone = post_person(State(app), bearer(&t), Json(PersonQuery { person })).await.unwrap_err();
        assert_eq!(gone.0, StatusCode::UNAUTHORIZED, "a revoked token stops at once");
    }

    #[tokio::test]
    async fn sign_in_tokens_are_their_own() {
        let db = crate::db::open_memory().await.unwrap();
        let t = token_add(&db, "signin").await.unwrap();
        assert!(t.starts_with("fls_"));
        assert_eq!(tokens(&db).await.unwrap().len(), 1);
        // Not an API token: the read and admin routes don't take it.
        assert!(crate::db::token_scope(&db, &t).await.unwrap().is_none());
        assert!(token_remove(&db, "signin").await.unwrap());
    }

    /// A control plane with a sign-in token, and that token's headers.
    async fn signin_app() -> (Arc<App>, HeaderMap) {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let t = token_add(&app.db, "signin").await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {t}").parse().unwrap());
        (app, h)
    }

    /// `handle` joins the tenant as `role`: their person ID.
    async fn join(app: &App, handle: &'static str, role: &'static str) -> String {
        let i = NewInvite { handle, role, teams: &[], person: None };
        let code = people::invite(&app.db, "default", i, "admin").await.unwrap();
        people::invite_redeem(&app.db, &code, Redeemer::New { display_name: handle }).await.unwrap().person
    }

    #[tokio::test]
    async fn the_signin_service_records_a_passkey_stepup_for_an_admin_and_a_pending_window_request() {
        let (app, h) = signin_app().await;
        let join = |handle: &'static str, role: &'static str| join(&app, handle, role);
        let a = join("a", "admin").await;
        let b = join("b", "member").await;
        sqlx::query(
            "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at, detail)
             VALUES ('default', 'ap_w', 'ops@admin', 'activate', 'window:admin', 'pending', 3600000, 0, 'upgrade postgres')",
        )
        .execute(&app.db)
        .await
        .unwrap();
        let view = |tenant: &str, approval: &str| {
            Json(ApprovalViewRequest { tenant: tenant.into(), approval: approval.into() })
        };
        let Json(v) = post_approval_view(State(app.clone()), h.clone(), view("default", "ap_w")).await.unwrap();
        assert_eq!(
            (v["to"].as_str(), v["status"].as_str(), v["detail"].as_str()),
            (Some("window:admin"), Some("pending"), Some("upgrade postgres"))
        );
        assert_eq!(
            post_approval_view(State(app.clone()), h.clone(), view("default", "ap_x")).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        assert!(
            post_approval_view(State(app.clone()), HeaderMap::new(), view("default", "ap_w")).await.is_err(),
            "the sign-in token only"
        );
        let step = |person: &str| {
            Json(StepupRequest { tenant: "default".into(), person: person.into(), approval: "ap_w".into() })
        };
        let e = post_stepup(State(app.clone()), h.clone(), step(&b)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "a member isn't an admin: {}", e.1);
        let Json(ok) = post_stepup(State(app.clone()), h.clone(), step(&a)).await.unwrap();
        assert_eq!(ok["person"], "person:a");
        assert!(crate::stepup::consume(&app.db, "default", "ap_w", &a, 3_600_000).await.unwrap());
        let logged: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'signin.stepup' AND target = 'ap_w'")
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(logged, 1);
        // Enrolling one's own approver key: the passkey alone enrols nothing. The page then asks whether the
        // fingerprints match, and only "they match", after a step-up of theirs on that request, activates it.
        let now = crate::db::now_ms();
        for id in ["apk_1", "apk_2", "apk_3"] {
            sqlx::query(
                "INSERT INTO approver_keys (tenant, id, handle, name, node, sign_key, read_key, status, request, created_at)
                 VALUES ('default', ?, 'a', 'phone', 'device', 'x', 'y', 'pending', ?, ?)",
            )
            .bind(id)
            .bind(format!("ap_{id}"))
            .bind(now)
            .execute(&app.db)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at, detail)
                 VALUES ('default', ?, 'person:a', 'enroll', ?, 'pending', 0, 0, 'enrol')",
            )
            .bind(format!("ap_{id}"))
            .bind(format!("approver:a/{id}"))
            .execute(&app.db)
            .await
            .unwrap();
        }
        let c = join("c", "admin").await;
        let step_on = |person: &str, id: &str| {
            Json(StepupRequest { tenant: "default".into(), person: person.into(), approval: format!("ap_{id}") })
        };
        let confirm = |person: &str, id: &str, matches: bool| {
            Json(EnrolConfirm {
                tenant: "default".into(),
                person: person.into(),
                approval: format!("ap_{id}"),
                matches,
            })
        };
        let status = |id: &'static str| {
            sqlx::query_scalar::<_, String>("SELECT status FROM approver_keys WHERE id = ?").bind(id).fetch_one(&app.db)
        };
        // The page shows the key's name and fingerprints.
        let Json(v) = post_approval_view(State(app.clone()), h.clone(), view("default", "ap_apk_1")).await.unwrap();
        assert_eq!(v["approverKey"]["name"], "phone");
        // Not without a step-up first, and never someone else's key.
        let e = post_enrol_confirm(State(app.clone()), h.clone(), confirm(&a, "apk_1", true)).await.unwrap_err();
        assert!(e.1.contains("passkey"), "{}", e.1);
        let Json(other) = post_stepup(State(app.clone()), h.clone(), step_on(&c, "apk_1")).await.unwrap();
        assert!(other["confirm"].is_null(), "another admin's step-up asks nothing more");
        assert!(post_enrol_confirm(State(app.clone()), h.clone(), confirm(&c, "apk_1", true)).await.is_err());
        let Json(own) = post_stepup(State(app.clone()), h.clone(), step_on(&a, "apk_1")).await.unwrap();
        assert_eq!(own["confirm"], "enrol");
        assert_eq!(status("apk_1").await.unwrap(), "pending", "the passkey alone enrols nothing");
        let Json(ok) = post_enrol_confirm(State(app.clone()), h.clone(), confirm(&a, "apk_1", true)).await.unwrap();
        assert_eq!(ok["enrolled"], "apk_1");
        assert_eq!(status("apk_1").await.unwrap(), "active");
        // "They don't match" refuses it and removes the key.
        let _ = post_enrol_confirm(State(app.clone()), h.clone(), confirm(&a, "apk_2", false)).await.unwrap();
        assert_eq!(status("apk_2").await.unwrap(), "removed");
        // A lapsed key isn't activated, even with a step-up.
        sqlx::query("UPDATE approver_keys SET created_at = 0 WHERE id = 'apk_3'").execute(&app.db).await.unwrap();
        let _ = post_stepup(State(app.clone()), h.clone(), step_on(&a, "apk_3")).await.unwrap();
        let e = post_enrol_confirm(State(app.clone()), h.clone(), confirm(&a, "apk_3", true)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::CONFLICT, "{}", e.1);
    }

    /// A member enrols her own approver keys the whole way (sc-10502): the enrolment goes to her, so her passkey step-up
    /// and "These match" activate her first key, her first key vouches for her second, and another admin can't step in.
    #[tokio::test]
    async fn a_member_enrols_her_own_keys_through_the_sign_in_page_and_a_vouch() {
        use base64::Engine;
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
        let (app, h) = signin_app().await;
        let join = |handle: &'static str, role: &'static str| join(&app, handle, role);
        let (kim, ana) = (join("kim", "member").await, join("ana", "admin").await);
        let rng = SystemRandom::new();
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let pair = || {
            let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref(), &rng).unwrap()
        };
        let enrol = async |name: &str| {
            let (sign, read) = (pair(), pair());
            let (sk, rk) = (b64(sign.public_key().as_ref()), b64(read.public_key().as_ref()));
            let e =
                crate::approvers::enroll(&app, "default", "person:kim", "device phone", "kim", name, &sk, &rk, None)
                    .await
                    .unwrap();
            (e, sign)
        };
        let status = async |id: &str| -> String {
            sqlx::query_scalar("SELECT status FROM approver_keys WHERE id = ?")
                .bind(id)
                .fetch_one(&app.db)
                .await
                .unwrap()
        };
        let (first, sign) = enrol("Kim's phone").await;
        let goes_to: Option<String> = sqlx::query_scalar("SELECT goes_to FROM approvals WHERE id = ?")
            .bind(&first.request)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(goes_to.as_deref(), Some("person:kim"), "her enrolment goes to her, not the admins");
        let step = |person: &str, approval: &str| {
            Json(StepupRequest { tenant: "default".into(), person: person.into(), approval: approval.into() })
        };
        let confirm = |person: &str, approval: &str| {
            Json(EnrolConfirm {
                tenant: "default".into(),
                person: person.into(),
                approval: approval.into(),
                matches: true,
            })
        };
        let e = post_stepup(State(app.clone()), h.clone(), step(&ana, &first.request)).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN, "an admin doesn't step in: {}", e.1);
        let Json(own) = post_stepup(State(app.clone()), h.clone(), step(&kim, &first.request)).await.unwrap();
        assert_eq!(own["confirm"], "enrol");
        let Json(ok) = post_enrol_confirm(State(app.clone()), h.clone(), confirm(&kim, &first.request)).await.unwrap();
        assert_eq!(ok["enrolled"], first.id.as_str());
        assert_eq!(status(&first.id).await, "active");
        // Her second device: her first key vouches for it, signed over the enrolment request as it stands.
        let (second, _) = enrol("Kim's Mac").await;
        let r = crate::approvers::request(&app.db, "default", &second.request).await.unwrap().unwrap();
        let issuer = crate::api::signin_issuer();
        let msg = crate::approvers::decision_bytes_v2("default", issuer.as_deref(), &r, true).unwrap();
        let mut signed = HeaderMap::new();
        signed.insert(crate::approvers::KEY_HEADER, first.id.parse().unwrap());
        signed
            .insert(crate::approvers::SIGNATURE_HEADER, b64(sign.sign(&rng, &msg).unwrap().as_ref()).parse().unwrap());
        let path = axum::extract::Path(second.request.clone());
        let Json(v) = crate::api::post_approval(State(app.clone()), signed, path, crate::api::ApprovalBody::new(true))
            .await
            .unwrap();
        assert_eq!(v["vouched"], true, "{v}");
        assert_eq!(status(&second.id).await, "pending", "the vouch is one half: her passkey is the other");
    }
}
