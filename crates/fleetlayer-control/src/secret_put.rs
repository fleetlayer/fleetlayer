//! Relaying secrets a person puts on a node (sc-10117, `docs/credentials.md`). The value is sealed to the target's keys
//! on the putting device (the `fleetlayer` command's node, the dashboard in the browser, the phone): the plane sees the
//! secret's name, who put it and where, and ciphertext it can't open. It checks `put_secret` on
//! `secret:<name>@<target>` (the policy's decision goes in the audit log, as every check's does), hands the copy to the
//! target if it's online, answers what the target said, and keeps nothing: no copy waits here for a target that's
//! offline.
//!
//! `link/secret_put` comes from a node, as the node (`-@<node>`). Puts and removals are signed inside by that node, and
//! the target checks the signature with the key it holds for it, so the plane can't forge one.
//!
//! `POST /v1/secrets/put` comes from a person's own device (its device token), as that person: checked as
//! `person:<handle>`, relayed with `by` `person:<id>`. The put inside is signed by the device's approver key, which the
//! target checks with the key the sign-in service pinned for that person, never one the plane hands it, and takes only
//! from its owner or a person its node.yaml lists.
//!
//! `POST /v1/signin/secrets/put` comes from the sign-in service's put form (the dashboard links to it), with the
//! sign-in service's own token and nothing else, for a person signed in there: checked as `person:<handle>` (audited as
//! through the sign-in service), relayed with `by` `person:<id>`. The put inside is signed by the person's passkey
//! through WebAuthn, which the target checks with that passkey's key as the sign-in service serves it.

use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::link::{self as l, PutAction, SecretDeliver, SecretPut, SecretPutResult};

use crate::App;

/// The most a sealed copy may be: a value plus its armour and both layers' headers.
const SEALED_MAX: usize = 64 << 10;

/// What a put says when its target is offline (the node's own check says the same).
pub fn offline(target: &str) -> String {
    format!("{target} is offline; try again when it's back (a put secret is never kept anywhere to send later)")
}

fn refused(error: String) -> SecretPutResult {
    SecretPutResult { ok: false, error: Some(error), ..Default::default() }
}

/// Check, relay and answer one put from `by` in `tenant`.
pub async fn relay(app: &Arc<App>, tenant: &str, by: &str, r: SecretPut) -> SecretPutResult {
    relay_as(app, tenant, by, by, None, r).await
}

/// `POST /v1/secrets/put` [`SecretPut`]: a put from a person's own device, sealed and signed there; answers what the
/// target said ([`SecretPutResult`]). Only a device token: a delegate token or a node's has no device key to sign with.
pub async fn post_put(
    axum::extract::State(app): axum::extract::State<Arc<App>>,
    headers: axum::http::HeaderMap,
    axum::Json(r): axum::Json<SecretPut>,
) -> Result<axum::Json<SecretPutResult>, (axum::http::StatusCode, String)> {
    let Some(device) = crate::devices::of(&app, &headers).await? else {
        return Err((
            axum::http::StatusCode::FORBIDDEN,
            "only a person's own device puts a secret here: it seals and signs the put itself".into(),
        ));
    };
    tracing::info!(person = %device.handle, device = %device.id, target = %r.target, name = %r.name, "a person puts a secret");
    let by = l::person_signer(&device.person);
    Ok(axum::Json(relay_as(&app, crate::db::DEFAULT_TENANT, &device.who(), &by, None, r).await))
}

/// What the sign-in service's put form relays: a person signed in there, the tenant she put in, and the put.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SigninPut {
    pub tenant: String,
    /// The person's ID (`p_…`).
    pub person: String,
    pub put: SecretPut,
}

/// Why the audit log shows a put from the sign-in service's form.
const VIA_SIGNIN: &str = "through the sign-in service's put form, signed with the person's passkey";

/// `POST /v1/signin/secrets/put` [`SigninPut`]: a put from the sign-in service's form, sealed and signed with the
/// person's passkey in her browser; answers what the target said. Only the sign-in service's token: no person's,
/// device's or node's.
pub async fn post_signin_put(
    axum::extract::State(app): axum::extract::State<Arc<App>>,
    headers: axum::http::HeaderMap,
    axum::Json(r): axum::Json<SigninPut>,
) -> Result<axum::Json<SecretPutResult>, (axum::http::StatusCode, String)> {
    let via = crate::signin::guard(&app, &headers).await?;
    let fleet = app.authz.fleet(&app.db).await.map_err(|e| (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let Some(tenant) = fleet.tenant(&r.tenant) else {
        return Err((axum::http::StatusCode::NOT_FOUND, format!("no tenant {}", r.tenant)));
    };
    let Some(handle) = tenant.handles.get(&r.person) else {
        return Ok(axum::Json(refused(format!("{} isn't a member of this fleet", r.person))));
    };
    tracing::info!(%via, person = %handle, target = %r.put.target, name = %r.put.name, "a person puts a secret through the sign-in service");
    let (tenant, who, by) = (tenant.id.clone(), format!("person:{handle}"), l::person_signer(&r.person));
    Ok(axum::Json(relay_as(&app, &tenant, &who, &by, Some(VIA_SIGNIN), r.put).await))
}

/// [`relay`], checked in the policy as `who` (with `why` in the audit log) and handed to the target as from `by` (a
/// person: their handle, and their ID, which no one else can take later).
async fn relay_as(app: &Arc<App>, tenant: &str, who: &str, by: &str, why: Option<&str>, r: SecretPut) -> SecretPutResult {
    if !l::secret_name_ok(&r.name) {
        return refused(format!(
            "{:?} isn't a secret name: letters, digits, -, _ and ., starting with a letter or digit, at most 64",
            r.name
        ));
    }
    if !crate::db::valid_name(&r.target) {
        return refused(format!("{:?} isn't a node name", r.target));
    }
    if r.sealed.is_empty() {
        return refused("nothing sealed".into());
    }
    if r.sealed.len() > SEALED_MAX {
        return refused(format!("a sealed copy over {} KiB", SEALED_MAX >> 10));
    }
    let target = format!("secret:{}@{}", r.name, r.target);
    if let Err(e) = crate::authz::check_why(app, tenant, who, "put_secret", &target, why).await {
        return refused(e.message);
    }
    let Some(peer) = app.links.peer(tenant, &r.target).await else { return refused(offline(&r.target)) };
    let d = SecretDeliver { name: r.name.clone(), action: r.action, sealed: r.sealed, by: by.to_string() };
    match peer.request_within::<_, SecretPutResult>(l::method::SECRET_DELIVER, &d, Duration::from_secs(60)).await {
        Ok(res) => {
            if r.action != PutAction::Probe {
                tracing::info!(%by, %target, action = ?r.action, ok = res.ok, "a put secret relayed");
            }
            res
        }
        // A node from before this release doesn't know the method.
        Err(e) if e.code == fleetlayer_protocol::rpc::code::METHOD_NOT_FOUND => {
            refused(format!("{} runs a version that can't take put secrets: upgrade it", r.target))
        }
        Err(e) => refused(format!("{} didn't answer: {}", r.target, e.message)),
    }
}

#[cfg(test)]
mod tests {
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};

    use super::*;

    fn put(target: &str) -> SecretPut {
        SecretPut { target: target.into(), name: "openai".into(), action: PutAction::Put, sealed: "sealed".into() }
    }

    /// A device puts as its person, on what the policy lets that person put on: their own machine passes the policy
    /// (and is refused here only for being offline), someone else's is refused by it, and nothing but a device's token
    /// puts at all.
    #[tokio::test]
    async fn a_device_puts_as_its_person_where_the_policy_lets_them() {
        let (app, sam, _) = crate::notify::tests::family().await;
        let (_, token) = crate::devices::add(&app.db, crate::db::DEFAULT_TENANT, &sam, "Sam's phone", None, "test")
            .await
            .unwrap();
        let mut phone = HeaderMap::new();
        phone.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
        let res = |r: Result<axum::Json<SecretPutResult>, (StatusCode, String)>| r.unwrap().0;
        let own = res(post_put(State(app.clone()), phone.clone(), axum::Json(put("laptop"))).await);
        assert!(!own.ok && own.error.as_deref() == Some(offline("laptop").as_str()), "{own:?}");
        let theirs = res(post_put(State(app.clone()), phone.clone(), axum::Json(put("kitchen"))).await);
        let e = theirs.error.unwrap();
        assert!(!theirs.ok && !e.contains("offline"), "{e}");
        let bad = res(post_put(State(app.clone()), phone.clone(), axum::Json(put("no such node!"))).await);
        assert!(bad.error.unwrap().contains("isn't a node name"));
        let e = post_put(State(app.clone()), HeaderMap::new(), axum::Json(put("laptop"))).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        let mut stranger = HeaderMap::new();
        stranger.insert("authorization", HeaderValue::from_static("Bearer fld_nonsense"));
        assert!(post_put(State(app.clone()), stranger, axum::Json(put("laptop"))).await.is_err());
    }

    /// The sign-in service's form puts as the person it names, in her tenant, with the sign-in token alone: a device's
    /// or no token is refused, and someone who isn't a member gets nothing relayed.
    #[tokio::test]
    async fn the_sign_in_services_form_puts_as_its_person_with_its_own_token_only() {
        let (app, sam, _) = crate::notify::tests::family().await;
        let token = crate::signin::token_add(&app.db, "signin").await.unwrap();
        let mut signin = HeaderMap::new();
        signin.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
        let body = |person: &str, target: &str| {
            axum::Json(SigninPut { tenant: crate::db::DEFAULT_TENANT.into(), person: person.into(), put: put(target) })
        };
        let own = post_signin_put(State(app.clone()), signin.clone(), body(&sam, "laptop")).await.unwrap().0;
        assert!(!own.ok && own.error.as_deref() == Some(offline("laptop").as_str()), "{own:?}");
        let theirs = post_signin_put(State(app.clone()), signin.clone(), body(&sam, "kitchen")).await.unwrap().0;
        assert!(!theirs.ok && !theirs.error.unwrap().contains("offline"));
        let stranger = post_signin_put(State(app.clone()), signin.clone(), body("p_nobody", "laptop")).await.unwrap().0;
        assert!(stranger.error.unwrap().contains("isn't a member"));
        // A device's token, or none: refused before anything is looked at.
        let (_, device) = crate::devices::add(&app.db, crate::db::DEFAULT_TENANT, &sam, "Sam's phone", None, "test").await.unwrap();
        let mut phone = HeaderMap::new();
        phone.insert("authorization", HeaderValue::from_str(&format!("Bearer {device}")).unwrap());
        assert_eq!(post_signin_put(State(app.clone()), phone, body(&sam, "laptop")).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(post_signin_put(State(app.clone()), HeaderMap::new(), body(&sam, "laptop")).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
    }
}
