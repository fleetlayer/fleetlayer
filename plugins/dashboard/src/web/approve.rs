//! Approving a request that needs the person's passkey: the confirm page the sign-in service's step-up sends them back
//! to, which approves at once when they came by their own Approve (one touch, Nathan 9 Dec 2026).

use super::*;

/// What only this viewer's own Approve link carries back from the sign-in service for request `id`: a hash of their
/// session's CSRF token and the request. Another site can't make it, so a link to the confirm page from anywhere else
/// never approves anything; only the Approve button the person pressed, followed by their passkey for that request,
/// does.
pub(super) fn approve_key(csrf: &str, id: &str) -> String {
    use sha2::Digest;
    hex::encode(&sha2::Sha256::digest(format!("fleetlayer dashboard approve v1\0{csrf}\0{id}").as_bytes())[..16])
}

/// Whether `a` and `b` are equal, taking as long whichever byte differs.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `/_/approvals/<id>/confirm`: where the sign-in service's passkey page sends the person back. The step-up is
/// recorded. Coming back from the person's own Approve (its [`approve_key`]), the passkey was the approval: it's
/// approved here at once and the person goes back to Needs you, on to the next item. Otherwise (an old link) this page
/// shows the request once more and approves it with one press, within the five minutes the step-up holds.
pub(super) async fn confirm(
    State(app): St,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let here = format!("/_/approvals/{}/confirm", form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>());
    // Arriving from the sign-in service is a cross-site navigation, which doesn't carry the SameSite=Strict session
    // cookie: go round once through a page here, so the browser sends it.
    let key = q.get("k").filter(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()));
    if auth::session_id(&headers).is_none() && !q.contains_key("again") {
        let k = key.map(|k| format!("&k={k}")).unwrap_or_default();
        return Html(fleetlayer_web::continue_page(
            &format!("{here}?again=1{k}"),
            fleetlayer_web::Hop::Continue,
            "Fleetlayer",
        ))
        .into_response();
    }
    let v = match viewer(&app, &headers, &here).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    app.cache.forget().await;
    let snap = app.snapshot(&v).await;
    let Some(a) = snap.approvals.iter().find(|a| a.id == id && a.status == "pending") else {
        return simple(
            StatusCode::NOT_FOUND,
            "Nothing to approve",
            r#"<p>That request isn't waiting any more: it was decided, or it expired.</p><a class="btn btn-block" href="/needs-you">Back to Needs you</a>"#,
        );
    };
    if !app.powers(&v).await.windows {
        return simple(
            StatusCode::FORBIDDEN,
            "This link is for another dashboard",
            r#"<p>Open the request from your own Needs you page.</p><a class="btn btn-block" href="/needs-you">Back to Needs you</a>"#,
        );
    }
    // The person's own Approve, then their passkey: that's the approval.
    if let Some(k) = key
        && same(k.as_bytes(), approve_key(&v.csrf, &id).as_bytes())
    {
        let (Ok(msg) | Err(msg)) = decide_now(&app, &v, &id, true).await;
        return back(&headers, Some("/needs-you"), &msg);
    }
    // Anything but a window: the request in plain words where it has them, else as access control words it, with the
    // agent's own text.
    if let Some(body) = views::plain_request(a, Some(&crate::names::asker_title(&a.from))) {
        return simple(
            StatusCode::OK,
            "Approve this request?",
            &format!(
                r#"{body}<p>Your passkey is confirmed. Approve within five minutes, or ask again.</p><form class="login-form" method="post" action="/_/approvals/{}"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="back" value="/needs-you"><button class="btn btn-primary btn-block" name="decision" value="approve">Approve</button></form><a class="btn btn-ghost btn-block" href="/needs-you">Not now</a>"#,
                esc(&form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>()),
                esc(&v.csrf),
            ),
        );
    }
    if !a.to.starts_with("window:") {
        return simple(
            StatusCode::OK,
            "Approve this request?",
            &format!(
                r#"<p>{}</p>{}<p>Your passkey is confirmed. Approve within five minutes, or ask again.</p><form class="login-form" method="post" action="/_/approvals/{}"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="back" value="/needs-you"><button class="btn btn-primary btn-block" name="decision" value="approve">Approve</button></form><a class="btn btn-ghost btn-block" href="/needs-you">Not now</a>"#,
                esc(&a.line),
                a.detail.as_deref().map(|d| format!(r#"<p class="why">{}</p>"#, esc(d))).unwrap_or_default(),
                esc(&form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>()),
                esc(&v.csrf),
            ),
        );
    }
    let what = a.to.strip_prefix("window:").unwrap_or(&a.to);
    simple(
        StatusCode::OK,
        "Open the window?",
        &format!(
            r#"<p>{} asks to open the <span class="addr">{}</span> window.{}</p><p>Your passkey is confirmed. Approve within five minutes, or ask again.</p><form class="login-form" method="post" action="/_/approvals/{}"><input type="hidden" name="csrf" value="{}"><input type="hidden" name="back" value="/needs-you"><button class="btn btn-primary btn-block" name="decision" value="approve">Open the window</button></form><a class="btn btn-ghost btn-block" href="/needs-you">Not now</a>"#,
            views::addr(&a.from),
            esc(what),
            a.detail.as_deref().map(|d| format!(" {}", esc(d))).unwrap_or_default(),
            esc(&form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>()),
            esc(&v.csrf),
        ),
    )
}
