//! Taking back an approval before its time runs out (sc-10504): `POST /v1/approvals/<id>/revoke`.

use super::*;

/// `POST /v1/approvals/<id>/revoke`: take back an approval before its time runs out (sc-10504). Whoever may decide such
/// a request may revoke it, with the same tokens as deciding (admin, approve or delegate). Revoking only narrows what an
/// agent may do, so no passkey or device signature is asked for, even on a plane whose approvals come from chains. The
/// agent's next use asks again; anything it did already stays done.
pub async fn post_approval_revoke(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult {
    let route = crate::stepup::route_of_request(&app.db, DEFAULT_TENANT, &id).await.map_err(internal)?;
    let Approver { by, as_admin, .. } = approver(&app, &headers, "revoking an approval", &id, &route).await?;
    if let Some(why) = crate::approvals::revoke_refusal(&app.db, DEFAULT_TENANT, &id).await.map_err(internal)? {
        return Err((StatusCode::CONFLICT, why));
    }
    let gone = || (StatusCode::NOT_FOUND, format!("no approval {id} holds now"));
    let view = crate::stepup::view(&app.db, DEFAULT_TENANT, &id)
        .await
        .map_err(internal)?
        .filter(|v| v["status"] == "approved")
        .ok_or_else(gone)?;
    let line = fleetlayer_protocol::plain::ask_line(
        view["from"].as_str().unwrap_or("?"),
        view["verb"].as_str().unwrap_or("?"),
        view["to"].as_str().unwrap_or("?"),
    );
    // Recorded first, like a decision: a revoke the audit log doesn't show never happens.
    let entry = crate::audit::Entry {
        decision: "revoked".into(),
        subject: by.clone(),
        verb: "revoke".into(),
        target: id.clone(),
        reason: format!(
            "{line}: taken back before it ran out{}",
            if as_admin { "; as one of the tenant's admins, though it was someone else's to decide" } else { "" }
        ),
    };
    app.audit.record(&app.db, DEFAULT_TENANT, entry).await.map_err(|e| {
        tracing::error!(id, "the audit log can't be written, so refusing to revoke an approval: {e}");
        (StatusCode::SERVICE_UNAVAILABLE, "the control plane's audit log can't be written now".to_string())
    })?;
    let Some(d) = crate::approvals::revoke(&app.db, DEFAULT_TENANT, &id, &by).await.map_err(internal)? else {
        // Lost a race (it ran out, or was revoked already): the entry above didn't take effect, and this one says so.
        let entry = crate::audit::Entry {
            decision: "denied".into(),
            subject: by.clone(),
            verb: "revoke".into(),
            target: id.clone(),
            reason: format!("approval {id} wasn't holding any more: this revoke changed nothing"),
        };
        if let Err(e) = app.audit.record(&app.db, DEFAULT_TENANT, entry).await {
            tracing::error!(id, "a revoke that changed nothing couldn't be recorded: {e}");
        }
        return Err(gone());
    };
    crate::approvals::announce_revoked(&app, DEFAULT_TENANT, &id, &d, &by).await;
    Ok(Json(json!({"id": id, "revoked": true, "from": d.subject, "verb": d.verb, "to": d.target,
        "line": fleetlayer_protocol::copy::approval::revoked(&line, &id)})))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, bearer, pending};
    use super::*;

    /// Approve request `id` as the admin token would, for `hold`.
    async fn approve(app: &App, id: &str, hold: i64) {
        crate::approvals::decide(&app.db, DEFAULT_TENANT, id, true, Some(hold), "admin token").await.unwrap().unwrap();
    }

    fn admin() -> HeaderMap {
        bearer("admin-token")
    }

    async fn revoke(app: &Arc<App>, h: HeaderMap, id: &str) -> Result<Value, (StatusCode, String)> {
        post_approval_revoke(State(app.clone()), h, axum::extract::Path(id.to_string())).await.map(|j| j.0)
    }

    #[tokio::test]
    async fn a_revoked_approval_lets_nothing_more_through_and_the_next_use_asks_again() {
        let app = app().await;
        pending(&app, "ap_1", "use_tool", "tool:browser@laptop").await;
        approve(&app, "ap_1", 365 * 86_400_000).await;
        let check = || {
            crate::approvals::check(
                &app,
                DEFAULT_TENANT,
                "ops@admin",
                "use_tool",
                "tool:browser@laptop",
                3_600_000,
                None,
            )
        };
        assert!(matches!(check().await.unwrap(), crate::approvals::Status::Approved));
        let held = crate::approvals::held(&app.db, DEFAULT_TENANT).await.unwrap();
        assert_eq!(held.len(), 1, "it's listed as holding: {held:?}");

        let r = revoke(&app, admin(), "ap_1").await.unwrap();
        assert_eq!(r["revoked"], true);
        assert!(r["line"].as_str().unwrap().starts_with("Revoked: "), "{r}");
        assert!(crate::approvals::held(&app.db, DEFAULT_TENANT).await.unwrap().is_empty());
        // The next use files a new request rather than going through.
        assert!(matches!(check().await.unwrap(), crate::approvals::Status::Pending(id) if id != "ap_1"));
        // Revoking again: it no longer holds.
        assert_eq!(revoke(&app, admin(), "ap_1").await.unwrap_err().0, StatusCode::NOT_FOUND);
        // It's in the audit log, with who did it.
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'revoke' AND target = 'ap_1'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(n, 1);
        let by: String =
            sqlx::query_scalar("SELECT decided_by FROM approvals WHERE id = 'ap_1'").fetch_one(&app.db).await.unwrap();
        assert_eq!(by, "revoked by admin token");
    }

    #[tokio::test]
    async fn a_use_renewing_it_never_brings_a_revoked_approval_back() {
        let app = app().await;
        pending(&app, "ap_1", "sync", "bundle:x@laptop").await;
        approve(&app, "ap_1", 30 * 86_400_000).await;
        crate::approvals::revoke(&app.db, DEFAULT_TENANT, "ap_1", "admin token").await.unwrap().unwrap();
        // The renewal's write, as a use that read it just before the revoke would make it.
        sqlx::query(
            "UPDATE approvals SET expires_at = ? WHERE tenant = 'default' AND id = 'ap_1' AND status = 'approved'",
        )
        .bind(crate::db::now_ms() + 86_400_000)
        .execute(&app.db)
        .await
        .unwrap();
        assert!(crate::approvals::held(&app.db, DEFAULT_TENANT).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_window_or_a_single_use_isnt_revoked_and_says_what_to_do() {
        let app = app().await;
        pending(&app, "ap_w", "activate", "window:admin").await;
        approve(&app, "ap_w", 3_600_000).await;
        let (code, why) = revoke(&app, admin(), "ap_w").await.unwrap_err();
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(why.contains("role deactivate admin"), "{why}");
        pending(&app, "ap_o", "call", "tool:deploy@hub").await;
        approve(&app, "ap_o", crate::policy::ONCE).await;
        assert_eq!(revoke(&app, admin(), "ap_o").await.unwrap_err().0, StatusCode::CONFLICT);
        assert!(crate::approvals::held(&app.db, DEFAULT_TENANT).await.unwrap().is_empty(), "neither is listed");
    }

    /// Parsed as the router parses it: the dashboard asks with `held=1`.
    #[test]
    fn held_is_read_from_the_query_as_1_or_true() {
        let q = |uri: &str| Query::<ApprovalsQuery>::try_from_uri(&uri.parse().unwrap()).map(|q| q.0.held);
        assert!(q("http://x/v1/approvals?held=1").unwrap());
        assert!(q("http://x/v1/approvals?held=true").unwrap());
        assert!(!q("http://x/v1/approvals").unwrap());
        assert!(!q("http://x/v1/approvals?held=0").unwrap());
    }

    #[tokio::test]
    async fn support_access_isnt_revoked_here() {
        let app = app().await;
        pending(&app, "ap_s", "open", "support-window:sw_1").await;
        approve(&app, "ap_s", 3_600_000).await;
        let (code, why) = revoke(&app, admin(), "ap_s").await.unwrap_err();
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(why.contains("support"), "{why}");
        assert!(crate::approvals::held(&app.db, DEFAULT_TENANT).await.unwrap().is_empty());
        // Nor through the write itself, should it be reached.
        assert!(crate::approvals::revoke(&app.db, DEFAULT_TENANT, "ap_s", "x").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn revoking_needs_a_token_that_decides() {
        let app = app().await;
        pending(&app, "ap_1", "use_tool", "tool:browser@laptop").await;
        approve(&app, "ap_1", 86_400_000).await;
        assert_eq!(revoke(&app, HeaderMap::new(), "ap_1").await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(revoke(&app, bearer("not-a-token"), "ap_1").await.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(crate::approvals::held(&app.db, DEFAULT_TENANT).await.unwrap().len(), 1, "still holds");
    }
}
