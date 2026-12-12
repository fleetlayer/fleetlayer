//! Pairing a phone from a QR code (sc-11018): the way the owner of a self-hosted fleet reaches it from their phone
//! without a sign-in service, an invite or a passkey. `fleetlayer up` asks for a one-time code here
//! (`fleetlayer admin device pair`) and prints it in a QR code; the app trades it once at `POST /v1/devices/pair`
//! for an ordinary device token ([`crate::devices`]) acting as that person.
//!
//! It gives nothing `device add` doesn't: making a code takes the same access (the database, or the admin token), and
//! the device it makes acts as its person only. A code is shown once, kept only as a hash, works once, and stops
//! working after [`CODE_SECS`]. Everyone after the owner still joins with an invite and a passkey.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::App;
use crate::db::{Db, now_ms};

/// How long a pairing code works: long enough to install the app and scan.
pub const CODE_SECS: i64 = 10 * 60;
/// A pairing code's prefix.
pub const PREFIX: &str = "flp_";
/// The largest body `POST /v1/devices/pair` reads.
pub const MAX_BODY: usize = 1024;
/// How long a code is kept after it stops working, so a late try can be told it expired or was used.
const KEEP_SECS: i64 = 24 * 60 * 60;

type Refusal = (StatusCode, String);

/// A new code that pairs a device with `person` in `tenant`: the code, shown once, and when it stops working (unix
/// milliseconds). Expired codes are dropped as it's made.
pub async fn new_code(db: &Db, tenant: &str, person: &str, by: &str) -> anyhow::Result<(String, i64)> {
    let bytes: [u8; 20] = rand::random();
    let code = format!("{PREFIX}{}", fleetlayer_plane::base32(&bytes));
    let now = now_ms();
    let expires = now + CODE_SECS * 1000;
    let mut tx = db.begin().await?;
    sqlx::query("DELETE FROM device_pairing WHERE expires_at <= ?")
        .bind(now - KEEP_SECS * 1000)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO device_pairing (code_hash, tenant, person, expires_at, created_by, created_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(crate::db::hash(&code))
    .bind(tenant)
    .bind(person)
    .bind(expires)
    .bind(by)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    crate::people::log(
        &mut *tx,
        tenant,
        by,
        "device.pair_code",
        &format!("person:{person}"),
        "a pairing code was made",
    )
    .await?;
    tx.commit().await?;
    Ok((code, expires))
}

/// The person a pairing code is for, when nobody's named: the tenant's first admin, or, on a fleet nobody has joined
/// yet, a new admin called `handle` (the owner, who can add a passkey later through the sign-in service), who then owns
/// every node nobody owns yet ([`crate::people::give_ownerless_to_first`]). Answers the person's ID and handle.
pub async fn owner(db: &Db, tenant: &str, handle: &str, by: &str) -> anyhow::Result<(String, String)> {
    let admin: Option<(String, String)> = sqlx::query_as(
        "SELECT person, handle FROM members WHERE tenant = ? AND role = 'admin' AND removed_at IS NULL
         ORDER BY added_at LIMIT 1",
    )
    .bind(tenant)
    .fetch_optional(db)
    .await?;
    if let Some(found) = admin {
        return Ok(found);
    }
    crate::people::ensure_slug("handle", handle)?;
    anyhow::ensure!(!crate::people::handle_taken(db, tenant, handle).await?, "the handle {handle} is taken here");
    let person = format!("p_{}", crate::db::new_id());
    let mut tx = db.begin().await?;
    sqlx::query("INSERT INTO people (id, display_name, created_at, sign_in) VALUES (?, ?, ?, 1)")
        .bind(&person)
        .bind(handle)
        .bind(now_ms())
        .execute(&mut *tx)
        .await?;
    // Only while there's no admin, in the same statement: two at once can't both become the owner.
    let added = sqlx::query(
        "INSERT INTO members (tenant, person, handle, role, added_at)
         SELECT ?1, ?2, ?3, 'admin', ?4
         WHERE NOT EXISTS (SELECT 1 FROM members WHERE tenant = ?1 AND role = 'admin' AND removed_at IS NULL)",
    )
    .bind(tenant)
    .bind(&person)
    .bind(handle)
    .bind(now_ms())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    anyhow::ensure!(added == 1, "someone became this fleet's admin meanwhile: run it again");
    crate::people::log(&mut *tx, tenant, by, "member.owner", &format!("person:{handle}"), "the fleet's first admin")
        .await?;
    tx.commit().await?;
    // The machines `fleetlayer up` enrolled before anyone joined are theirs, as when the first admin signs up: without
    // this, the owner who paired by QR code may start nothing on their own computer (sc-12516).
    crate::people::give_ownerless_to_first(db, tenant, &person).await?;
    Ok((person, handle.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairRequest {
    code: String,
    /// What the person sees the device listed as (`Sam's iPhone`); `Phone` without one.
    label: Option<String>,
}

/// Why a code was refused: the `reason` in the refusal, which the app turns into its own words.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Refused {
    /// Never made here, or so long expired it's gone.
    Wrong,
    /// Used already, by this phone or another.
    Used,
    /// Made here, but its ten minutes are up.
    Expired,
}

impl Refused {
    pub fn reason(self) -> &'static str {
        match self {
            Refused::Wrong => "wrong",
            Refused::Used => "used",
            Refused::Expired => "expired",
        }
    }

    fn says(self) -> &'static str {
        match self {
            Refused::Wrong => "this computer didn't make that code: run fleetlayer phone on the computer you mean",
            Refused::Used => "that code was used already: run fleetlayer phone on your computer for a new one",
            Refused::Expired => "that code expired: run fleetlayer phone on your computer for a new one",
        }
    }
}

/// A refused code: logged, and the first refused try of a code the tenant made goes in its audit log (a wrong code has
/// no tenant), then answered with its reason. Later tries of the same code are only logged, so a code someone has seen
/// once (in a screenshot) can't fill the audit log. The code itself is never logged.
async fn refuse(db: &Db, code: &str, why: Refused) -> PairRefusal {
    let first: Option<(String, String)> = sqlx::query_as(
        "UPDATE device_pairing SET refused_at = ? WHERE code_hash = ? AND refused_at IS NULL RETURNING tenant, person",
    )
    .bind(now_ms())
    .bind(crate::db::hash(code))
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    tracing::warn!(
        reason = why.reason(),
        tenant = first.as_ref().map(|k| k.0.as_str()),
        audited = first.is_some(),
        "a phone's pairing code was refused"
    );
    if let Some((tenant, person)) = first {
        let what = match why {
            Refused::Used => "a pairing code was tried again after it was used",
            _ => "a pairing code was tried after it expired",
        };
        crate::peers::log(db, &tenant, "pair", "denied", "device.pair", &format!("person:{person}"), what).await;
    }
    PairRefusal(why)
}

/// Use a code up and add its device: `{token, device, person, handle}`. A refused code says why
/// ([`Refused`]): telling them apart gives nothing away, since only the code's holder can learn anything from it.
pub async fn pair(db: &Db, code: &str, label: &str) -> Result<Value, PairError> {
    if !code.starts_with(PREFIX) || code.len() > 64 {
        tracing::warn!(reason = "wrong", "a phone's pairing code was refused");
        return Err(PairRefusal(Refused::Wrong).into());
    }
    if !crate::devices::valid_label(label) {
        return Err((StatusCode::BAD_REQUEST, "a device's label is one line of 1 to 60 characters".into()).into());
    }
    let internal = |e: sqlx::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let now = now_ms();
    // Used up by the statement that reads it, so two trades of one code can't both get a device.
    let row: Option<(String, String, String)> = sqlx::query_as(
        "UPDATE device_pairing SET used_at = ?1 WHERE code_hash = ?2 AND used_at IS NULL AND expires_at > ?1
         RETURNING tenant, person, created_by",
    )
    .bind(now)
    .bind(crate::db::hash(code))
    .fetch_optional(db)
    .await
    .map_err(internal)?;
    let Some((tenant, person, by)) = row else {
        let seen: Option<(Option<i64>,)> = sqlx::query_as("SELECT used_at FROM device_pairing WHERE code_hash = ?")
            .bind(crate::db::hash(code))
            .fetch_optional(db)
            .await
            .map_err(internal)?;
        let why = match seen {
            None => Refused::Wrong,
            Some((Some(_),)) => Refused::Used,
            Some((None,)) => Refused::Expired,
        };
        return Err(refuse(db, code, why).await.into());
    };
    let (id, token) = crate::devices::add(db, &tenant, &person, label, None, &format!("pair:{by}"))
        .await
        .map_err(|e| (StatusCode::CONFLICT, e.to_string()))?;
    let handle = crate::people::handle_of(db, &tenant, &person)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let what = format!("added for {} from a pairing code", serde_json::to_string(label).unwrap_or_default());
    crate::people::log(db, &tenant, &format!("person:{person}"), "device.add", &format!("device:{id}"), &what)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(json!({"token": token, "device": id, "person": person, "handle": handle}))
}

/// A refused code, answered 403 with `{error, reason}` (`wrong`, `used` or `expired`).
#[derive(Debug)]
pub struct PairRefusal(pub Refused);

/// Why `pair` failed: a refused code, or anything else (a bad label, the device limit, the database).
#[derive(Debug)]
pub enum PairError {
    Code(PairRefusal),
    Other(Refusal),
}

impl From<PairRefusal> for PairError {
    fn from(r: PairRefusal) -> Self {
        PairError::Code(r)
    }
}

impl From<Refusal> for PairError {
    fn from(r: Refusal) -> Self {
        PairError::Other(r)
    }
}

#[cfg(test)]
impl PairError {
    fn status(&self) -> StatusCode {
        match self {
            PairError::Code(_) => StatusCode::FORBIDDEN,
            PairError::Other((s, _)) => *s,
        }
    }
}

impl axum::response::IntoResponse for PairError {
    fn into_response(self) -> axum::response::Response {
        match self {
            PairError::Code(PairRefusal(why)) => {
                (StatusCode::FORBIDDEN, Json(json!({"error": why.says(), "reason": why.reason()}))).into_response()
            }
            PairError::Other(r) => r.into_response(),
        }
    }
}

/// `POST /v1/devices/pair` `{code, label?}`: no token; the code is the permission.
pub async fn post_pair(State(app): State<Arc<App>>, Json(r): Json<PairRequest>) -> Result<Json<Value>, PairError> {
    pair(&app.db, r.code.trim(), r.label.as_deref().unwrap_or("Phone")).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::DEFAULT_TENANT;

    async fn db() -> Db {
        crate::db::open_memory().await.unwrap()
    }

    #[tokio::test]
    async fn a_code_pairs_one_device_once_for_its_person() {
        let db = db().await;
        let (person, handle) = owner(&db, DEFAULT_TENANT, "sam", "cli").await.unwrap();
        assert_eq!(handle, "sam");
        let (code, expires) = new_code(&db, DEFAULT_TENANT, &person, "cli").await.unwrap();
        assert!(code.starts_with(PREFIX) && code.len() == 36, "{code}");
        assert!(expires > now_ms() + 9 * 60 * 1000);
        let got = pair(&db, &code, "Sam's iPhone").await.unwrap();
        assert_eq!(got["person"], person.as_str());
        assert_eq!(got["handle"], "sam");
        assert!(got["token"].as_str().unwrap().starts_with(crate::devices::PREFIX));
        let listed = crate::devices::list(&db, DEFAULT_TENANT, &person).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["label"], "Sam's iPhone");
        assert_eq!(refused(pair(&db, &code, "Again").await), Some(Refused::Used), "works once");
    }

    fn refused(r: Result<Value, PairError>) -> Option<Refused> {
        match r {
            Err(PairError::Code(PairRefusal(why))) => Some(why),
            _ => None,
        }
    }

    async fn denied(db: &Db) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT reason FROM audit_outbox WHERE verb = 'device.pair' AND decision = 'denied' ORDER BY rowid",
        )
        .fetch_all(db)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_refused_code_says_why_and_leaves_a_trace_in_its_tenant() {
        let db = db().await;
        let (person, _) = owner(&db, DEFAULT_TENANT, "sam", "cli").await.unwrap();
        let (code, _) = new_code(&db, DEFAULT_TENANT, &person, "cli").await.unwrap();
        sqlx::query("UPDATE device_pairing SET expires_at = ?").bind(now_ms() - 1).execute(&db).await.unwrap();
        assert_eq!(refused(pair(&db, &code, "Phone").await), Some(Refused::Expired));
        // An expired code stays a day, so a new code made meanwhile doesn't make it "wrong".
        let (fresh, _) = new_code(&db, DEFAULT_TENANT, &person, "cli").await.unwrap();
        assert_eq!(refused(pair(&db, &code, "Phone").await), Some(Refused::Expired));
        assert!(pair(&db, &fresh, "Phone").await.is_ok());
        // Tried again and again: each is refused, only the first is audited.
        for _ in 0..3 {
            assert_eq!(refused(pair(&db, &fresh, "Phone").await), Some(Refused::Used));
        }
        // A code nobody made belongs to no tenant: logged, never audited.
        assert_eq!(refused(pair(&db, "flp_nottherightcode", "Phone").await), Some(Refused::Wrong));
        assert_eq!(refused(pair(&db, "fld_sometoken", "Phone").await), Some(Refused::Wrong));
        assert_eq!(
            denied(&db).await,
            ["a pairing code was tried after it expired", "a pairing code was tried again after it was used"]
        );
        let (code, _) = new_code(&db, DEFAULT_TENANT, &person, "cli").await.unwrap();
        assert_eq!(
            pair(&db, &code, "").await.unwrap_err().status(),
            StatusCode::BAD_REQUEST,
            "a label is checked first"
        );
        assert!(pair(&db, &code, "Phone").await.is_ok(), "a refused label doesn't use the code up");
    }

    #[tokio::test]
    async fn the_phone_gets_the_reason_and_words_with_a_403() {
        use axum::response::IntoResponse;
        let r = PairError::from(PairRefusal(Refused::Expired)).into_response();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["reason"], "expired");
        assert!(v["error"].as_str().unwrap().contains("fleetlayer phone"));
    }

    #[tokio::test]
    async fn the_owner_is_made_once_and_found_after() {
        let db = db().await;
        let (first, _) = owner(&db, DEFAULT_TENANT, "sam", "cli").await.unwrap();
        let (again, handle) = owner(&db, DEFAULT_TENANT, "alex", "cli").await.unwrap();
        assert_eq!((again.as_str(), handle.as_str()), (first.as_str(), "sam"), "an admin exists: no second owner");
        assert!(crate::people::signs_in(&db, &first).await.unwrap(), "the owner can add a passkey later");
        assert!(owner(&crate::db::open_memory().await.unwrap(), DEFAULT_TENANT, "Not A Handle", "cli").await.is_err());
    }

    /// `fleetlayer up` enrols its machine before anyone has joined, then makes the owner with the first pairing code: the
    /// machine is theirs, or the default policy lets them start nothing on it from the phone (sc-12516, the stranger
    /// run). A machine enrolled after that keeps the owner it was given.
    #[tokio::test]
    async fn the_first_owner_owns_the_machines_enrolled_before_them() {
        use crate::people::{Owner, owner_of_node};
        let db = db().await;
        crate::db::enrol(&db, DEFAULT_TENANT, "laptop").await.unwrap();
        assert_eq!(owner_of_node(&db, DEFAULT_TENANT, "laptop").await.unwrap(), None);
        let (person, _) = owner(&db, DEFAULT_TENANT, "sam", "cli").await.unwrap();
        assert_eq!(owner_of_node(&db, DEFAULT_TENANT, "laptop").await.unwrap(), Some(Owner::Person(person.clone())));
        crate::db::enrol(&db, DEFAULT_TENANT, "shared").await.unwrap();
        owner(&db, DEFAULT_TENANT, "sam", "cli").await.unwrap();
        assert_eq!(owner_of_node(&db, DEFAULT_TENANT, "shared").await.unwrap(), None, "only when the owner is made");
    }
}
