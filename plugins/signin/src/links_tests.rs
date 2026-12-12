//! A person links and unlinks their own upstream account from the account page (sc-10092): a fresh passkey for each,
//! bound to the session that started it, and every refusal the story names.

use super::*;
use fleetlayer_oidc::testing::{FakeIssuer, good, param};

/// Start a link at the account page with the person's passkey: the provider's address and its state cookie.
async fn start_link(a: &Arc<web::App>, key: &mut SoftPasskey, cookie: &str) -> Resp {
    let body = json!({"action": "link", "upstream": "acme-google"});
    let (id, credential) = confirm_at(a, key, 0, cookie, "/account/links/confirm", body).await;
    post_as(a, "/account/links/start", cookie, json!({"id": id, "credential": credential})).await
}

/// The provider vouches for `claims` (given the nonce), and the browser with `cookie` comes back to the callback.
async fn come_back(
    a: &Arc<web::App>,
    f: &FakeIssuer,
    started: &Resp,
    cookie: &str,
    claims: impl Fn(&str) -> Value,
) -> Resp {
    assert_eq!(started.status, StatusCode::OK, "{}", started.text);
    let to = started.body["redirect"].as_str().expect("off to the provider");
    let state = param(to, "state");
    assert_eq!(started.cookie.as_deref(), Some(format!("fleetlayer-upstream={state}").as_str()));
    *f.token.lock().unwrap() = Some(good(f, claims(&param(to, "nonce"))));
    let both = format!("{cookie}; fleetlayer-upstream={state}");
    call(a, "GET", &format!("/upstream/acme-google/callback?code=c&state={state}"), Some(&both), None, "").await
}

fn other_account(f: &FakeIssuer, nonce: &str, sub: &str) -> Value {
    let mut c = workspace_claims(f, nonce);
    c["sub"] = json!(sub);
    c
}

fn events(seen: &Arc<Mutex<Seen>>, kind: &str) -> usize {
    seen.lock().unwrap().events.iter().filter(|e| e.starts_with(kind)).count()
}

#[tokio::test]
async fn a_passkey_user_links_their_google_account_and_unlinks_it_with_a_fresh_passkey_each_time() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    // No join: before this, only an admin's invite could link the account.
    let (a, f) = with_upstream(dir.path(), &control, false).await;
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let r = via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.text.contains("link this account under Linked accounts"), "{}", r.text);

    let home = call(&a, "GET", "/", Some(&cookie), None, "").await;
    assert!(home.text.contains("href=\"/account/links\""), "{}", home.text);
    let page = call(&a, "GET", "/account/links", Some(&cookie), None, "").await;
    assert!(
        page.text.contains("data-link=\"acme-google\"") && page.text.contains("Link Google account"),
        "{}",
        page.text
    );

    // Linking: a passkey for it, the provider, back to this session.
    let started = start_link(&a, &mut key, &cookie).await;
    let r = come_back(&a, &f, &started, &cookie, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(r.text.contains("Your Google account is linked"), "{}", r.text);
    {
        let people = a.store.people.lock().await;
        let links = &people.people["p_a"].links;
        assert_eq!(links.len(), 1);
        assert_eq!((links[0].sub.as_str(), links[0].email.as_deref()), ("google-123", Some("sam@acme.example")));
    }
    assert_eq!(events(&seen, "upstream_linked"), 1, "audited, and the security email");
    let page = call(&a, "GET", "/account/links", Some(&cookie), None, "").await;
    assert!(page.text.contains("sam@acme.example") && !page.text.contains("data-link="), "{}", page.text);
    // Unlink asks in the row before the passkey prompt, as Remove does for a passkey (sc-12723).
    assert!(page.text.contains("data-unlink-go=\"") && page.text.contains(">Keep it<"), "{}", page.text);
    assert!(!page.text.contains("confirm("), "{}", page.text);
    // Linked once per provider.
    let r = post_as(&a, "/account/links/confirm", &cookie, json!({"action": "link", "upstream": "acme-google"})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);

    // "Continue with Google" now signs in as them.
    let via = via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(via.status, StatusCode::OK, "{}", via.text);
    let via = via.cookie.unwrap();
    // A session that came through the provider sees the list and can change nothing.
    let page = call(&a, "GET", "/account/links", Some(&via), None, "").await;
    assert!(page.text.contains("Sign in with a passkey to change these"), "{}", page.text);
    assert!(!page.text.contains("data-unlink>") && !page.text.contains("data-unlink-go=\""), "{}", page.text);
    let lid = crate::links::link_id(&a.store.people.lock().await.people["p_a"].links[0]);
    let r = post_as(&a, "/account/links/confirm", &via, json!({"action": "unlink", "link": lid})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);

    // Never the last way in.
    let keys = std::mem::take(&mut a.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys);
    let r = post_as(&a, "/account/links/confirm", &cookie, json!({"action": "unlink", "link": lid})).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    a.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys = keys;

    // A held passkey can't unlink (nor link: `a_link_is_refused_…`).
    a.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys[0].held = true;
    let (id, credential) =
        confirm_at(&a, &mut key, 0, &cookie, "/account/links/confirm", json!({"action": "unlink", "link": lid})).await;
    let r = post_as(&a, "/account/links/unlink", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    a.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys[0].held = false;

    // Unlinking: a passkey for it; the provider's sessions end.
    let (id, credential) =
        confirm_at(&a, &mut key, 0, &cookie, "/account/links/confirm", json!({"action": "unlink", "link": lid})).await;
    let r = post_as(&a, "/account/links/unlink", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert!(a.store.people.lock().await.people["p_a"].links.is_empty());
    assert_eq!(events(&seen, "upstream_unlinked"), 1);
    assert!(call(&a, "GET", "/account/links", Some(&via), None, "").await.status.is_redirection(), "signed out");
    assert!(call(&a, "GET", "/account/links", Some(&cookie), None, "").await.status.is_success(), "this one stays");
    let r = via_upstream(&a, &f, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "unlinked: it signs in as no one");
}

#[tokio::test]
async fn a_link_is_refused_for_someone_elses_account_another_session_a_held_passkey_or_a_non_member() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, false).await;
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let other = passkey_session(&a, "p_two", None).await;
    let other = format!("fleetlayer-signin={other}");

    // That Google account is someone else's: refused, without saying whose.
    let started = start_link(&a, &mut key, &cookie).await;
    let r = come_back(&a, &f, &started, &cookie, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    {
        let mut people = a.store.people.lock().await;
        let mine = people.people.get_mut("p_a").unwrap().links.remove(0);
        people.people.get_mut("p_two").unwrap().links.push(mine);
    }
    let started = start_link(&a, &mut key, &cookie).await;
    let r = come_back(&a, &f, &started, &cookie, |n| workspace_claims(&f, n)).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.text);
    assert!(r.text.contains("linked to someone else") && !r.text.contains("p_two"), "{}", r.text);
    assert!(a.store.people.lock().await.people["p_a"].links.is_empty());

    // Finished in another browser session (signed in as someone else): refused, and the token is spent.
    let started = start_link(&a, &mut key, &cookie).await;
    let r = come_back(&a, &f, &started, &other, |n| other_account(&f, n, "google-456")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    // Signed out in between: the same.
    let started = start_link(&a, &mut key, &cookie).await;
    let r = come_back(&a, &f, &started, "", |n| other_account(&f, n, "google-456")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.text);
    assert!(a.store.people.lock().await.people["p_a"].links.is_empty());

    // A held passkey (added through an invite, waiting for the operator) can't add a way in.
    a.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys[0].held = true;
    let r = start_link(&a, &mut key, &cookie).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    a.store.people.lock().await.people.get_mut("p_a").unwrap().passkeys[0].held = false;

    // Started from another site's page: refused before any passkey.
    let req = Request::builder()
        .method("POST")
        .uri("/account/links/confirm")
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, "https://evil.example")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"action": "link", "upstream": "acme-google"}).to_string()))
        .unwrap();
    assert_eq!(web::router(a.clone()).oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(events(&seen, "upstream_linked"), 1, "only the first link");

    // A provider for a tenant they aren't in: nothing to sign in to, so no link.
    let dir2 = tempfile::tempdir().unwrap();
    let (mut b, f2) = with_upstream(dir2.path(), &control, false).await;
    Arc::get_mut(&mut b).unwrap().upstreams[0].tenant = "elsewhere".into();
    let mut key2 = SoftPasskey::new(true);
    let cookie2 = register(&b, &mut key2).await;
    let started = start_link(&b, &mut key2, &cookie2).await;
    let r = come_back(&b, &f2, &started, &cookie2, |n| workspace_claims(&f2, n)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.text);
    assert!(r.text.contains("a member of elsewhere"), "{}", r.text);
}

/// Unlinking takes away the teams that provider's groups gave: nothing reads that account for the person any more, so
/// they'd never lapse (the review's finding).
#[tokio::test]
async fn unlinking_takes_away_the_teams_the_providers_groups_gave() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let control = control_plane(seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let (a, f) = with_upstream(dir.path(), &control, false).await;
    let a = with_teams(
        a,
        crate::teams::Teams {
            source: crate::teams::Source::Claim("groups".into()),
            map: [("engineering-group".to_string(), vec!["engineering".to_string()])].into(),
            grace_ms: 0,
            expire_ms: 30 * 86_400_000,
        },
    );
    let mut key = SoftPasskey::new(true);
    let cookie = register(&a, &mut key).await;
    let started = start_link(&a, &mut key, &cookie).await;
    assert_eq!(come_back(&a, &f, &started, &cookie, |n| workspace_claims(&f, n)).await.status, StatusCode::OK);
    let groups = |n: &str| {
        let mut c = workspace_claims(&f, n);
        c["groups"] = json!(["engineering-group"]);
        c
    };
    assert_eq!(via_upstream(&a, &f, groups).await.status, StatusCode::OK);
    assert_eq!(synced(&seen), ["teams_sync p_a acme-google engineering"]);
    let lid = crate::links::link_id(&a.store.people.lock().await.people["p_a"].links[0]);
    let (id, credential) =
        confirm_at(&a, &mut key, 0, &cookie, "/account/links/confirm", json!({"action": "unlink", "link": lid})).await;
    let r = post_as(&a, "/account/links/unlink", &cookie, json!({"id": id, "credential": credential})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    assert_eq!(synced(&seen).last().unwrap(), "teams_sync p_a acme-google ");
}
