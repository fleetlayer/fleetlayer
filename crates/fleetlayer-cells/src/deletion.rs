//! Deleting a cell through the provisioner, and bringing it back before its purge (sc-10772).
//!
//! `DELETE /v1/cells/<name>` with `{"reason"}` stops the cell at once (the `deleted` suspension) and marks it for the
//! purger (`spec.deletion`), which deletes its namespace, its replica and the Cell once `purge_at` has passed. The
//! request is signed only by the account service's key, so its purge can't come sooner than 30 days after the cell was
//! first suspended for any standing reason (this one included), and never sooner than a day from now: a stolen key buys
//! a visible suspension, not a wipe. `POST /v1/cells/<name>/undelete` lifts both until the purger has begun.
//!
//! Each change is a merge patch carrying the Cell's `resourceVersion`, so it can't land on a Cell that changed since it
//! was read (the purger marking it, another request): that answers 409 and the account service asks again.

use axum::http::StatusCode;
use axum::response::Response;
use jiff::{SignedDuration, Timestamp};
use kube::ResourceExt;
use kube::api::{Api, Patch, PatchParams};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config;
use crate::crd::{Cell, CellSpec, DELETE_REASONS, DELETED, DELETION_MARKS, PURGING};
use crate::provision::{Server, answer, state};

/// The purge comes at least this long after the cell was first suspended, for a delete without the owner's device.
pub const PURGE_AFTER_SUSPENSION_DAYS: i64 = 30;
/// And never sooner than this after the delete itself.
pub const PURGE_FLOOR_HOURS: i64 = 24;

/// When a cell deleted now with the account service's key may be purged: 30 days after the earliest of its standing
/// suspensions (this delete's own included, so 30 days from now when it had none), and at least a day from now.
pub fn purge_at(spec: &CellSpec, now: Timestamp) -> Timestamp {
    let earliest = spec.suspensions.values().filter_map(|t| t.parse::<Timestamp>().ok()).fold(now, Timestamp::min);
    let after_suspension = earliest + SignedDuration::from_hours(24 * PURGE_AFTER_SUSPENSION_DAYS);
    after_suspension.max(now + SignedDuration::from_hours(PURGE_FLOOR_HOURS))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteRequest {
    reason: String,
}

fn unavailable() -> Response {
    answer(StatusCode::SERVICE_UNAVAILABLE, json!({ "error": "the cluster didn't answer" }))
}

fn changed() -> Response {
    answer(StatusCode::CONFLICT, json!({ "error": "the cell changed while this was asked: ask again" }))
}

/// Whether the purger has begun (its mark, or the Cell's deletion under way): too late to undelete.
pub fn purging(cell: &Cell) -> bool {
    cell.metadata.deletion_timestamp.is_some() || cell.annotations().contains_key(PURGING)
}

async fn read(server: &Server, name: &str) -> Result<Cell, Box<Response>> {
    if config::check_cell_name(name).is_err() {
        return Err(Box::new(answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" }))));
    }
    let cells: Api<Cell> = Api::all(server.client.clone());
    match cells.get_opt(name).await {
        Ok(Some(c)) => Ok(c),
        Ok(None) => Err(Box::new(answer(StatusCode::NOT_FOUND, json!({ "error": "no such cell" })))),
        Err(e) => {
            tracing::error!("reading cell {name}: {e}");
            Err(Box::new(unavailable()))
        }
    }
}

/// Patches the Cell only if it's still the version read, logging first like every change.
/// Logs `entry`, then merge-patches the Cell with `patch` (its `spec`, and an undelete's `metadata.annotations`) only if
/// it's still the version read.
async fn change(server: &Server, cell: &Cell, entry: Value, mut patch: Value) -> Result<Cell, Box<Response>> {
    let name = cell.name_any();
    if let Err(e) = server.log.append(entry) {
        tracing::error!("writing the log: {e:#}");
        return Err(Box::new(answer(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "the provisioner can't write its log" }),
        )));
    }
    patch["metadata"]["resourceVersion"] = json!(cell.resource_version());
    let cells: Api<Cell> = Api::all(server.client.clone());
    match cells.patch(&name, &PatchParams::default(), &Patch::Merge(&patch)).await {
        Ok(c) => Ok(c),
        Err(kube::Error::Api(e)) if e.code == 409 => Err(Box::new(changed())),
        Err(e) => {
            tracing::error!("changing {name}: {e}");
            let _ = server.log.append(json!({ "event": "failed", "cell": name, "error": e.to_string() }));
            Err(Box::new(unavailable()))
        }
    }
}

/// `DELETE /v1/cells/<name>`: 202 with the cell's state, `purge_at` set. Asking again answers the same.
pub async fn delete(server: &Server, keyid: &str, name: &str, body: &[u8]) -> Response {
    let req: DeleteRequest = match serde_json::from_slice(body) {
        Ok(r) => r,
        Err(e) => return answer(StatusCode::UNPROCESSABLE_ENTITY, json!({ "error": format!("the body: {e}") })),
    };
    if !DELETE_REASONS.contains(&req.reason.as_str()) {
        return answer(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "error": format!("a deletion's reason is one of {}", DELETE_REASONS.join(", ")) }),
        );
    }
    let cell = match read(server, name).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    if purging(&cell) && cell.spec.deletion.is_none() {
        // Being deleted by the cluster's operator, or marked by something other than a deletion: not ours to answer for.
        return answer(StatusCode::CONFLICT, json!({ "error": "the cell is being deleted outside the provisioner" }));
    }
    let cell = if cell.spec.deletion.is_some() {
        cell
    } else {
        // A deletion stops the cell like any suspension, so it counts against the same hourly limit.
        if let Some(refused) = server.refuse_burst(keyid, name, "delete", &req.reason).await {
            return refused;
        }
        let now = Timestamp::now();
        let purge = purge_at(&cell.spec, now);
        let entry = json!({
            "event": "delete", "cell": name, "key": keyid, "reason": req.reason, "at": now.to_string(),
            "purge_at": purge.to_string()
        });
        let spec = json!({
            "suspensions": { DELETED: now.to_string() },
            "deletion": { "reason": req.reason, "requestedAt": now.to_string(), "purgeAt": purge.to_string() }
        });
        match change(server, &cell, entry, json!({ "spec": spec })).await {
            Ok(c) => c,
            Err(r) => return *r,
        }
    };
    answer(StatusCode::ACCEPTED, state(&cell, &server.config, &server.settings.public))
}

/// `POST /v1/cells/<name>/undelete`: 200 with the cell's state, the deletion and its suspension lifted (the cell runs
/// again unless another reason holds it). 409 once the purger has begun. A cell that isn't deleted answers as it is.
pub async fn undelete(server: &Server, keyid: &str, name: &str) -> Response {
    let cell = match read(server, name).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    if purging(&cell) {
        return answer(
            StatusCode::CONFLICT,
            json!({ "error": "the cell's purge has begun: it can't be brought back" }),
        );
    }
    let cell = if cell.spec.deletion.is_none() && !cell.spec.suspensions.contains_key(DELETED) {
        cell
    } else {
        let entry = json!({ "event": "undelete", "cell": name, "key": keyid, "at": Timestamp::now().to_string() });
        // The deletion's marks go with it, so a later deletion is seen, waited for and counted afresh.
        let mut marks: serde_json::Map<String, Value> =
            DELETION_MARKS.iter().map(|k| (k.to_string(), Value::Null)).collect();
        // Nothing else suspended: the purger's suspended-since goes too, so a later suspension starts its own clock.
        if cell.spec.suspensions.keys().all(|r| r == DELETED) {
            marks.insert(crate::crd::SUSPENDED_SINCE.to_string(), Value::Null);
        }
        let patch = json!({
            "metadata": { "annotations": marks },
            "spec": { "suspensions": { DELETED: null }, "deletion": null }
        });
        match change(server, &cell, entry, patch).await {
            Ok(c) => c,
            Err(r) => return *r,
        }
    };
    answer(StatusCode::OK, state(&cell, &server.config, &server.settings.public))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn a_delete_with_no_earlier_suspension_purges_in_thirty_days() {
        let now = at("2026-12-08T09:00:00Z");
        assert_eq!(purge_at(&CellSpec::default(), now), at("2027-01-07T09:00:00Z"));
    }

    #[test]
    fn an_unpaid_cell_suspended_long_ago_purges_a_day_after_its_delete() {
        // Suspended for not paying on day 7, deleted by the account service on day 37.
        let mut spec = CellSpec::default();
        spec.suspensions.insert("unpaid".into(), "2026-11-01T09:00:00Z".into());
        let now = at("2026-12-01T10:00:00Z");
        assert_eq!(purge_at(&spec, now), at("2026-12-02T10:00:00Z"));
    }

    #[test]
    fn the_purge_counts_from_the_earliest_standing_suspension() {
        let mut spec = CellSpec::default();
        spec.suspensions.insert("support".into(), "2026-12-01T09:00:00Z".into());
        spec.suspensions.insert("unpaid".into(), "2026-11-20T09:00:00Z".into());
        // A time that can't be read counts as now, never earlier.
        spec.suspensions.insert("owner".into(), "not a time".into());
        assert_eq!(purge_at(&spec, at("2026-12-08T09:00:00Z")), at("2026-12-20T09:00:00Z"));
    }

    #[test]
    fn a_suspension_dated_in_the_future_doesnt_delay_or_hasten_more_than_thirty_days() {
        let mut spec = CellSpec::default();
        spec.suspensions.insert("unpaid".into(), "2027-06-01T09:00:00Z".into());
        let now = at("2026-12-08T09:00:00Z");
        assert_eq!(purge_at(&spec, now), at("2027-01-07T09:00:00Z"));
    }
}
