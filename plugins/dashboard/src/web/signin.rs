//! Signing in and out: the sign-in page, Fleetlayer's sign-in (OpenID Connect) and its back-channel logout, the
//! login key, and where a browser may be sent back to afterwards.

use super::*;

/// `/_/approvals/<id>/confirm`, with an ID of plain characters and nothing after it but `?again=1`.
pub(super) fn is_confirm_path(p: &str) -> bool {
    let p = p.strip_suffix("?again=1").unwrap_or(p);
    p.strip_prefix("/_/approvals/")
        .and_then(|r| r.strip_suffix("/confirm"))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
}

pub(crate) fn safe_next(next: Option<&str>) -> String {
    match next {
        // No whitespace or control characters: a browser drops a tab or newline before parsing, so `/\t/evil.example`
        // would become `//evil.example`, another site
        Some(n) if n.chars().any(|c| c.is_whitespace() || c.is_control()) => "/".into(),
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.starts_with("/\\") && !n.starts_with("/_/") => {
            n.to_string()
        }
        // The extension's panel, back on the session it was opening (`crate::panel`).
        Some(n) if n.starts_with("/_/panel/session?") => n.to_string(),
        // The one app page someone comes back to after signing in: confirming a window after their passkey.
        Some(n) if is_confirm_path(n) => n.to_string(),
        _ => "/".into(),
    }
}

pub(super) fn login_html(app: &App, msg: &str, next: &str) -> String {
    let enc_next: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
    let mut body = String::new();
    if app.auth.oidc.is_some() {
        body.push_str(&format!(
            r#"<a class="btn btn-primary btn-block" href="/_/login/start?next={}">Sign in with Fleetlayer</a>"#,
            esc(&enc_next)
        ));
    }
    if app.auth.browser {
        body.push_str(&format!(
            r#"<a class="btn btn-primary btn-block" href="/_/browser?next={}">Sign in with this browser</a>"#,
            esc(&enc_next)
        ));
    }
    if app.auth.key.is_some() {
        let (err, invalid) = if msg.is_empty() {
            (String::new(), "")
        } else {
            (
                format!(r#"<p class="field-error" id="login-error" role="alert">{}</p>"#, esc(msg)),
                r#" aria-invalid="true" aria-describedby="login-error""#,
            )
        };
        body.push_str(&format!(
            r#"<form class="login-form" method="post" action="/_/login"><input type="hidden" name="next" value="{}"><label class="label" for="login">Login key</label><input class="input mono" type="password" id="login" name="login" autocomplete="current-password" required spellcheck="false"{invalid}>{err}<button class="btn {} btn-block" type="submit">Sign in{}</button></form>"#,
            esc(next),
            if app.auth.oidc.is_some() { "btn-ghost" } else { "btn-primary" },
            if app.auth.oidc.is_some() { " with the login key" } else { "" },
        ));
    } else if !msg.is_empty() {
        body.push_str(&format!(r#"<p class="field-error" role="alert">{}</p>"#, esc(msg)));
    }
    body
}

#[derive(Deserialize)]
pub(super) struct NextQuery {
    next: Option<String>,
    /// Ask for the passkey again even when signed in (before a change that's hard to undo).
    #[serde(default)]
    fresh: Option<String>,
}

pub(super) async fn login_page(State(app): St, Query(q): Query<NextQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    if app.auth.is_open() {
        return Redirect::to(&next).into_response();
    }
    // In the extension's panel, a passkey can't be asked for: sign in in a tab, and the panel follows.
    if crate::panel::framed() {
        return crate::panel::sign_in(&next);
    }
    let enc: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
    if app.auth.oidc.is_some() && app.auth.key.is_none() && !app.auth.browser {
        return Redirect::to(&format!("/_/login/start?next={enc}")).into_response();
    }
    if app.auth.browser && app.auth.oidc.is_none() && app.auth.key.is_none() {
        return Redirect::to(&format!("/_/browser?next={enc}")).into_response();
    }
    simple(StatusCode::OK, "Fleetlayer", &login_html(&app, "", &next))
}

pub(super) async fn signed_out(State(app): St) -> Response {
    // A browser with a key stays signed out until someone asks to sign in with it (`web/browser-key.js`)
    let stay = if app.auth.browser {
        r#"<div id="signed-out" hidden></div><script src="/_/assets/browser-key.js" defer></script>"#
    } else {
        ""
    };
    simple(
        StatusCode::OK,
        "Signed out",
        &format!(r#"<p class="hint">You're signed out.</p>{}{stay}"#, login_html(&app, "", "/")),
    )
}

pub(super) const OIDC_COOKIE: &str = "dashboard_oidc";

pub(super) fn oidc_cookie(state: &str, secure: bool, max_age: u64) -> String {
    let s = if secure { "; Secure" } else { "" };
    format!("{OIDC_COOKIE}={state}; HttpOnly{s}; SameSite=Lax; Path=/_/auth; Max-Age={max_age}")
}

pub(super) async fn login_start(State(app): St, Query(q): Query<NextQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    let Some(oidc) = &app.auth.oidc else { return Redirect::to("/_/login").into_response() };
    let max_age = q.fresh.is_some().then_some(0);
    match oidc.start_with(&next, max_age).await {
        Ok((url, state)) => (
            StatusCode::SEE_OTHER,
            [(header::SET_COOKIE, oidc_cookie(&state, app.secure_cookies(), 600)), (header::LOCATION, url)],
        )
            .into_response(),
        Err(e) => {
            tracing::warn!("starting a sign-in: {e:#}");
            simple(
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again soon",
                &login_html(&app, "The sign-in service can't be reached right now. Try again in a minute.", &next),
            )
        }
    }
}

#[derive(Deserialize)]
pub(super) struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub(super) async fn auth_callback(State(app): St, headers: HeaderMap, Query(q): Query<CallbackQuery>) -> Response {
    let Some(oidc) = &app.auth.oidc else { return Redirect::to("/_/login").into_response() };
    let secure = app.secure_cookies();
    let fail = |status: StatusCode, msg: &str| {
        let mut r = simple(status, "Sign in", &login_html(&app, msg, "/"));
        r.headers_mut().append(header::SET_COOKIE, oidc_cookie("", secure, 0).parse().expect("a cookie"));
        r
    };
    if let Some(e) = &q.error {
        tracing::info!("the sign-in service sent back {e:?}");
        return fail(
            StatusCode::FORBIDDEN,
            "Signing in didn't finish. Try again, or ask whoever runs this fleet for access.",
        );
    }
    let (Some(code), Some(state)) = (&q.code, &q.state) else {
        return fail(StatusCode::BAD_REQUEST, "That sign-in link isn't complete. Sign in again.");
    };
    let bound = auth::cookie_value(&headers, OIDC_COOKIE);
    let finished = oidc.finish_claims(code, state, bound.as_deref()).await.and_then(|(claims, next)| {
        let get = |k: &str| claims.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let tenant =
            get("fleetlayer.dev/tenant").ok_or_else(|| anyhow::anyhow!("the ID token doesn't say which tenant"))?;
        let person = fleetlayer_oidc::Person {
            sub: get("sub").unwrap_or_default(),
            tenant,
            handle: get("preferred_username"),
            name: get("name"),
            sid: get("sid"),
        };
        Ok((person, claims.get("auth_time").and_then(|t| t.as_i64()), next))
    });
    match finished {
        Ok((person, auth_time, next)) => {
            if !app.tenant_ok(&person.tenant).await {
                tracing::warn!(who = %person.sub, tenant = %person.tenant, "a sign-in to another tenant was turned away");
                return fail(
                    StatusCode::FORBIDDEN,
                    "You're signed in to another place than the one this dashboard shows.",
                );
            }
            tracing::info!(who = %person.sub, handle = ?person.handle, "signed in to the dashboard");
            let sid = app.auth.start_at(Some(person), auth_time).await;
            // A page, not a redirect: the SameSite=Strict cookie isn't sent on the issuer's cross-site redirect.
            let body = fleetlayer_web::continue_page(&next, fleetlayer_web::Hop::SignIn, "Fleetlayer");
            let mut res = Html(body).into_response();
            let h = res.headers_mut();
            h.append(header::SET_COOKIE, auth::cookie(&sid, secure).parse().expect("a cookie"));
            h.append(header::SET_COOKIE, oidc_cookie("", secure, 0).parse().expect("a cookie"));
            res
        }
        Err(e) => {
            tracing::warn!("a sign-in failed: {e:#}");
            fail(StatusCode::FORBIDDEN, "Signing in didn't work. Sign in again.")
        }
    }
}

#[derive(Deserialize)]
pub(super) struct LoginForm {
    login: String,
    next: Option<String>,
}

pub(super) async fn login(
    State(app): St,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(f): Form<LoginForm>,
) -> Response {
    let next = safe_next(f.next.as_deref());
    let Some(key) = &app.auth.key else { return Redirect::to("/_/login").into_response() };
    let ip = auth::client_ip(peer.ip(), &headers, &app.trusted_proxies);
    if key.locked_out(ip).await {
        return simple(
            StatusCode::TOO_MANY_REQUESTS,
            "Fleetlayer",
            &login_html(&app, "Too many tries: wait 15 minutes.", &next),
        );
    }
    if !key.check(&f.login) {
        key.failed(ip).await;
        tracing::warn!(%ip, "a failed dashboard login");
        return simple(
            StatusCode::UNAUTHORIZED,
            "Fleetlayer",
            &login_html(&app, "That isn't the dashboard's login key.", &next),
        );
    }
    let sid = app.auth.start(None).await;
    ([(header::SET_COOKIE, auth::cookie(&sid, app.secure_cookies()))], Redirect::to(&next)).into_response()
}

#[derive(Deserialize)]
pub(super) struct BackchannelForm {
    logout_token: Option<String>,
}

pub(super) async fn backchannel_logout(State(app): St, Form(f): Form<BackchannelForm>) -> Response {
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    let Some(oidc) = &app.auth.oidc else { return (StatusCode::NOT_FOUND, no_store).into_response() };
    let Some(token) = f.logout_token else { return (StatusCode::BAD_REQUEST, no_store).into_response() };
    match oidc.verify_logout(&token).await {
        Ok(out) => {
            let ended = app.auth.end_signed_out(&out).await;
            tracing::info!(ended, "signed out by the sign-in service");
            (StatusCode::OK, no_store).into_response()
        }
        Err(e) => {
            tracing::warn!("a back-channel logout was refused: {e:#}");
            (StatusCode::BAD_REQUEST, no_store).into_response()
        }
    }
}

pub(super) async fn logout(State(app): St, headers: HeaderMap, Form(f): Form<CsrfForm>) -> Response {
    if let Some(v) = app.auth.viewer(&headers).await
        && !auth_eq(&v.csrf, &f.csrf)
    {
        return simple(StatusCode::FORBIDDEN, "Try again", "<p>That form had expired. Reload and try again.</p>");
    }
    let ended = app.auth.end(&headers).await;
    let clear = [(header::SET_COOKIE, auth::clear_cookie(app.secure_cookies()))];
    if ended.is_some_and(|v| v.person.is_some())
        && let Some(oidc) = &app.auth.oidc
        && let Some(url) = oidc.logout_url().await
    {
        let body = fleetlayer_web::continue_page(&url, fleetlayer_web::Hop::SignOut, "Fleetlayer");
        return (clear, Html(body)).into_response();
    }
    (StatusCode::SEE_OTHER, clear, [(header::LOCATION, "/_/signed-out")]).into_response()
}
