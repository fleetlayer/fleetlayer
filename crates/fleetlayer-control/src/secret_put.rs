//! Relaying secrets a person puts on a node (sc-10117, `docs/credentials.md`). The value is sealed to the target's keys
//! on the putting device (the `fleetlayer` command's node, the dashboard in the browser, the phone): the plane sees the
//! secret's name, who put it and where, and ciphertext it can't open. It checks `put_secret` on
//! `secret:<name>@<target>` (the policy's decision goes in the audit log, as every check's does), hands the copy to the
//! target if it's online, answers what the target said, and keeps nothing: no copy waits here for a target that's
//! offline.
//!
//! `link/secret_put` comes from a node, as the node (`-@<node>`). Puts and removals are signed inside by that node, and
//! the target checks the signature with the key it holds for it, so the plane can't forge one. (Puts from a person's
//! device, the dashboard and the app, come next: their signatures need a key the target can check that the plane
//! doesn't vouch for.)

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
    if let Err(e) = crate::authz::check(app, tenant, by, "put_secret", &target).await {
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
