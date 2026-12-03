//! Mentions: a person (or a page's agent, through the pages service) tags another person with `@handle` in a page's
//! chat, and that person is told: the control plane publishes `person.mentioned` on the `people` channel, and a
//! notifier (the Slack and mail plugins; the phone app later) delivers it. The event carries the person's `routes` for
//! mentions (`notifications.rs`), and each notifier delivers only by a route listed.
//!
//! - **Only someone who may read the page is told.** A mention of someone who can't is refused, saying so, with
//!   `shareOffer` when the speaker may share the page with them (one click in the Share pane).
//! - **Never the agent's business.** What's addressed to people isn't said to the session; that's the pages service's
//!   part. Here a mention only tells a person.
//! - **Recorded:** each mention is an audit entry, so who told whom about what is on record, and the notifier publishes
//!   how its delivery went (`people.delivered`).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};

use crate::App;

/// The most people one message mentions.
pub const MAX_PEOPLE: usize = 10;
/// The longest text a mention carries, in characters.
pub const TEXT_MAX: usize = 500;

/// The channel mentions are published on: the control plane's own (nobody else publishes there), and only plugins
/// (notifiers) subscribe, since its events carry people's addresses and what was said to them.
pub const CHANNEL: &str = "people";
/// The source the control plane publishes [`CHANNEL`]'s events under (mentions and shares alike), which notifiers check.
pub const SOURCE: &str = "fleetlayer people";

/// Only a notifier plugin the operator named may subscribe to [`CHANNEL`]: a rule that allows it by name (`allow: [{who:
/// plugin:slack@<node>, can: subscribe, to: channel:people}]`), never a default or a pattern an agent fits. An agent
/// never hears what's said between people, even one that calls itself a plugin.
pub async fn may_subscribe(
    app: &App,
    tenant: &str,
    target: &str,
    channel: &str,
) -> Result<(), fleetlayer_protocol::rpc::RpcError> {
    use fleetlayer_protocol::rpc::RpcError;
    if channel != CHANNEL && channel != crate::security::CHANNEL {
        return Ok(());
    }
    let refused = || {
        RpcError::refused(format!(
            "only a notifier plugin a rule names may subscribe to {channel} (its events carry people's addresses and \
             what happened to them): allow: [{{who: plugin:<name>@<node>, can: subscribe, to: channel:{channel}}}]"
        ))
    };
    if !target.starts_with("plugin:") || target.contains('*') {
        return Err(refused());
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let t = fleet.tenant(tenant).ok_or_else(refused)?;
    let p = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)?.ok_or_else(refused)?;
    let scope = crate::policy::Scope::from_home(&fleet, t, Some(tenant));
    let to = format!("channel:{channel}");
    let d = p.decide_in(Some(scope), target, "subscribe", &to, false).map_err(RpcError::internal)?;
    if d.allowed && p.people_refusal(&d, target, "subscribe", &to).is_none() { Ok(()) } else { Err(refused()) }
}

type ApiResult = Result<Json<Value>, (StatusCode, String)>;

fn internal(e: impl std::fmt::Display) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

#[derive(Debug, serde::Deserialize)]
pub struct PostMention {
    /// The people's handles (`david`, `@david` or `person:david`).
    to: Vec<String>,
    /// Where it was written: `page:<space>/<folder>`.
    #[serde(rename = "where")]
    place: String,
    text: String,
    /// The address that opens it (the page), when the service knows it.
    #[serde(default)]
    link: Option<String>,
    /// With the pages service's speak token and no `Fleetlayer-Person`: the session whose reply mentions them
    /// (`<tab>@<node>`, as the control plane recorded the reply).
    #[serde(default)]
    from: Option<String>,
}

/// One line of plain text, at most `max` characters.
pub fn plain(s: &str, max: usize) -> String {
    let kept: String =
        s.chars().map(|c| if c.is_control() || fleetlayer_protocol::plain::is_hidden(c) { ' ' } else { c }).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// `POST /v1/mentions {to, where, text, link?, from?}`: tell each person in `to` that they were mentioned. As a person
/// (their device, or the pages service's speak token naming them), or as the pages service relaying a page's agent
/// (`from`, speak token, no person). Answers `{results: [{handle, told, name?, reason?, shareOffer?}]}`.
pub async fn post(State(app): State<Arc<App>>, headers: HeaderMap, Json(m): Json<PostMention>) -> ApiResult {
    let tenant = crate::db::DEFAULT_TENANT;
    let speak = crate::shares::speak_token(&app, &headers).await?;
    let (from, from_id) = match (&m.from, headers.get(crate::api::PERSON_HEADER), &speak) {
        (Some(session), None, Some(_)) if crate::directory::is_agent_side(session) => (session.clone(), None),
        _ => {
            if crate::devices::of(&app, &headers).await?.is_none() && speak.is_none() {
                return Err((
                    StatusCode::FORBIDDEN,
                    "a mention comes from a person (their device, or the pages service acting for them)".into(),
                ));
            }
            let (_, who, person) = crate::api::acting_person(&app, &headers, "mentions someone", &m.place).await?;
            (who, Some(person))
        }
    };
    if !crate::shares::is_page(&m.place) {
        return Err((StatusCode::BAD_REQUEST, "where: a page, page:<space>/<folder>".into()));
    }
    if m.to.is_empty() || m.to.len() > MAX_PEOPLE {
        return Err((StatusCode::BAD_REQUEST, format!("mention 1 to {MAX_PEOPLE} people at once")));
    }
    let fleet = app.authz.fleet(&app.db).await.map_err(internal)?;
    let t = fleet.tenant(tenant).ok_or((StatusCode::NOT_FOUND, "no tenant".to_string()))?;
    let people = crate::people::people(&app.db).await.map_err(internal)?;
    let name_of = |id: &str, handle: &str| {
        let n = people.iter().find(|p| p.id == id).map(|p| plain(&p.display_name, 60)).unwrap_or_default();
        if n.is_empty() { handle.to_string() } else { n }
    };
    let from_name = match (&from_id, from.strip_prefix("person:")) {
        (Some(id), Some(h)) => name_of(id, h),
        _ => from.clone(),
    };
    // The caller must see the page themselves: a person reads it, a page's agent writes it. Otherwise a mention would
    // tell them who may read a page they can't.
    let (verb, mine) =
        if from_id.is_some() { ("read", "you can't see this page") } else { ("write", "it can't write this page") };
    if matches!(crate::authz::dry(&app, tenant, &from, verb, &m.place).await, crate::authz::Dry::Denied) {
        return Err((StatusCode::FORBIDDEN, format!("{from} may not mention anyone on {}: {mine}", m.place)));
    }
    let text = plain(&m.text, TEXT_MAX);
    // The page's own address, from the pages service only, and only one that is this page: a mention never carries a
    // link the caller chose.
    let (space, folder) = m.place.trim_start_matches("page:").split_once('/').unwrap_or_default();
    let link = match speak {
        Some(_) => m
            .link
            .as_deref()
            .map(|l| plain(l, 500))
            .filter(|l| {
                l.starts_with("https://") || l.starts_with("http://localhost") || l.starts_with("http://127.0.0.1")
            })
            .filter(|l| l.ends_with(&format!("/{space}/{folder}/")) && !l.contains(['<', '>', '|', ' '])),
        None => None,
    };
    let mut results = vec![];
    for raw in &m.to {
        let handle = raw.trim().trim_start_matches("person:").trim_start_matches('@').to_string();
        let found = t.people.get(&handle).filter(|p| p.role != crate::people::AUTOMATION);
        let Some(p) = found else {
            results.push(json!({"handle": handle, "told": false, "reason": format!("nobody here is called {handle}")}));
            continue;
        };
        if Some(&p.id) == from_id.as_ref() {
            results.push(json!({"handle": handle, "told": false, "reason": "that's you"}));
            continue;
        }
        let name = name_of(&p.id, &handle);
        if let Err(e) = crate::authz::act_rate(&app, &format!("mention:{from}"), &format!("mention:{from}->{handle}")) {
            results.push(json!({"handle": handle, "name": name, "told": false, "reason": e.message}));
            continue;
        }
        let reads = !matches!(
            crate::authz::dry(&app, tenant, &format!("person:{handle}"), "read", &m.place).await,
            crate::authz::Dry::Denied
        );
        if !reads {
            let offer =
                !matches!(crate::authz::dry(&app, tenant, &from, "share", &m.place).await, crate::authz::Dry::Denied);
            results.push(json!({
                "handle": handle,
                "name": name,
                "told": false,
                "reason": format!("{name} can't see this page"),
                "shareOffer": offer,
            }));
            continue;
        }
        let email = people.iter().find(|x| x.id == p.id).and_then(|x| x.email.clone());
        let routes = crate::notifications::routes_for(&app.db, tenant, &p.id, "person.mentioned").await;
        let entry = crate::audit::Entry {
            decision: "allowed".into(),
            subject: from.clone(),
            verb: "mention".into(),
            target: format!("person:{handle}"),
            reason: format!("mentioned in {}", m.place),
        };
        app.audit.record(&app.db, tenant, entry).await.map_err(internal)?;
        let e = fleetlayer_protocol::ext::Event {
            channel: CHANNEL.into(),
            kind: "person.mentioned".into(),
            subject: Some(format!("person:{handle}")),
            at: jiff::Timestamp::now(),
            dedupe_key: None,
            summary: format!("{from_name} mentioned {name} in {}", m.place.trim_start_matches("page:")),
            body: json!({
                "to": format!("person:{handle}"),
                "toId": p.id,
                "toName": name,
                "email": email,
                "from": from,
                "fromName": from_name,
                "where": m.place,
                "text": text,
                "link": link,
                "routes": routes,
            }),
        };
        let delivered = crate::route::publish(&app, tenant, e, SOURCE).await;
        let reached = delivered.as_ref().map(|d| !d.deliveries.is_empty()).unwrap_or(false);
        let mut r = json!({"handle": handle, "name": name, "told": true});
        if !reached {
            // Published, but nothing that tells people listens yet: say so rather than pretend.
            r["note"] = json!("nothing is set up to tell people yet (a notifier such as the Slack plugin)");
        }
        results.push(r);
    }
    Ok(Json(json!({"results": results})))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    async fn join(app: &App, handle: &str) -> String {
        let i = crate::people::NewInvite { handle, role: "member", teams: &[], person: None };
        let code = crate::people::invite(&app.db, "default", i, "admin").await.unwrap();
        crate::people::invite_redeem(&app.db, &code, crate::people::Redeemer::New { display_name: handle })
            .await
            .unwrap()
            .person
    }

    /// Someone who can't see the page isn't told, and the speaker is offered to share it; once it's shared, they are.
    #[tokio::test]
    async fn only_someone_who_may_read_the_page_is_told() {
        let app = app().await;
        let nathan = join(&app, "nathan").await;
        join(&app, "david").await;
        let policy = "version: 2\ndefault: deny\nask: []\nowners:\n  \"page:nathan/*\": person:nathan\n";
        crate::authz::store(&app.db, "default", policy).await.unwrap();
        let speak = crate::db::add_token(&app.db, "default", "pages", "speak").await.unwrap();
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {speak}").parse().unwrap());
        h.insert(crate::api::PERSON_HEADER, nathan.parse().unwrap());
        let body = || PostMention {
            to: vec!["@david".into(), "nobody".into()],
            place: "page:nathan/2026-12-01-qa".into(),
            text: "@david have a look".into(),
            link: None,
            from: None,
        };
        let r = post(State(app.clone()), h.clone(), Json(body())).await.unwrap().0;
        assert_eq!(r["results"][0]["told"], false);
        assert_eq!(r["results"][0]["shareOffer"], true);
        assert_eq!(r["results"][1]["reason"], "nobody here is called nobody");
        // David can't see Nathan's page yet: he can't mention anyone on it, so a mention never reveals who reads it.
        let david_id = app.authz.fleet(&app.db).await.unwrap().tenant("default").unwrap().people["david"].id.clone();
        let mut dh = h.clone();
        dh.insert(crate::api::PERSON_HEADER, david_id.parse().unwrap());
        let e =
            post(State(app.clone()), dh, Json(PostMention { to: vec!["nathan".into()], ..body() })).await.unwrap_err();
        assert_eq!(e.0, StatusCode::FORBIDDEN);
        crate::shares::create(&app, "default", &nathan, "david", "page:nathan/2026-12-01-qa", None, None, None)
            .await
            .unwrap();
        // A link that isn't this page's own address is dropped.
        let phish = PostMention { link: Some("https://example.net/login|Open".into()), ..body() };
        let r = post(State(app.clone()), h.clone(), Json(phish)).await.unwrap().0;
        assert_eq!(r["results"][0]["told"], true);
        let link: String = sqlx::query_scalar(
            "SELECT json_extract(body, '$.link') IS NULL FROM events WHERE kind = 'person.mentioned'",
        )
        .fetch_one(&app.db)
        .await
        .map(|b: bool| b.to_string())
        .unwrap();
        assert_eq!(link, "true");
        let page = PostMention { link: Some("https://pages.example/nathan/2026-12-01-qa/".into()), ..body() };
        let r = post(State(app.clone()), h.clone(), Json(page)).await.unwrap().0;
        assert_eq!(r["results"][0]["told"], true);
        let logged: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE verb = 'mention'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(logged, 2);
        let links: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT json_extract(body, '$.link') FROM events WHERE kind = 'person.mentioned' ORDER BY id",
        )
        .fetch_all(&app.db)
        .await
        .unwrap();
        assert_eq!(links, [None, Some("https://pages.example/nathan/2026-12-01-qa/".into())]);
        // Each event carries David's routes for mentions: the default until he chooses, then what he chose.
        sqlx::query(
            "INSERT INTO notification_routes (tenant, person, kind, routes, updated_at)
             VALUES ('default', ?, 'mentioned', '[\"email\"]', 0)",
        )
        .bind(&david_id)
        .execute(&app.db)
        .await
        .unwrap();
        let page = PostMention { link: None, ..body() };
        let _ = post(State(app.clone()), h, Json(page)).await.unwrap();
        let routes: Vec<String> = sqlx::query_scalar(
            "SELECT json_extract(body, '$.routes') FROM events WHERE kind = 'person.mentioned' ORDER BY id",
        )
        .fetch_all(&app.db)
        .await
        .unwrap();
        assert_eq!(routes, ["[\"default\"]", "[\"default\"]", "[\"email\"]"]);
    }

    /// Only the control plane publishes on `people`, and only a notifier plugin a rule names hears it: not an agent,
    /// not a plugin the policy merely lets do everything, not one a pattern fits.
    #[tokio::test]
    async fn people_is_the_control_planes_and_only_a_named_notifier_hears_it() {
        assert!(crate::route::outside_publish_allowed(CHANNEL).is_err());
        let app = app().await;
        for node in ["agents", "laptop"] {
            crate::db::enrol(&app.db, "default", node).await.unwrap();
            crate::people::agent_admit(&app.db, "default", &format!("*@{node}"), "admin").await.unwrap();
        }
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\n").await.unwrap();
        assert!(may_subscribe(&app, "default", "plugin:slack@agents", CHANNEL).await.is_err(), "default allow");
        let named = "version: 2\ndefault: allow\nallow:\n  - { who: plugin:slack@agents, can: subscribe, to: channel:people }\n  - { who: \"plugin:*@laptop\", can: subscribe, to: channel:people }\n";
        crate::authz::store(&app.db, "default", named).await.unwrap();
        may_subscribe(&app, "default", "plugin:slack@agents", CHANNEL).await.unwrap();
        assert!(may_subscribe(&app, "default", "plugin:x@laptop", CHANNEL).await.is_err(), "a pattern");
        assert!(may_subscribe(&app, "default", "qa@agents", CHANNEL).await.is_err(), "an agent");
        may_subscribe(&app, "default", "qa@agents", "ci").await.unwrap();
        // The security channel (sc-8997) the same way: addresses, client addresses and devices.
        let sec = crate::security::CHANNEL;
        assert!(crate::route::outside_publish_allowed(sec).is_err());
        assert!(may_subscribe(&app, "default", "plugin:mail@agents", sec).await.is_err(), "not named");
        let mail = "version: 2\ndefault: allow\nallow:\n  - { who: plugin:mail@agents, can: subscribe, to: channel:security }\n";
        crate::authz::store(&app.db, "default", mail).await.unwrap();
        may_subscribe(&app, "default", "plugin:mail@agents", sec).await.unwrap();
        assert!(may_subscribe(&app, "default", "plugin:slack@agents", sec).await.is_err(), "another plugin");
        assert!(may_subscribe(&app, "default", "qa@agents", sec).await.is_err(), "an agent");
    }

    /// The rate limit counts per sender and person: one reader mentioning someone a lot doesn't stop anyone else
    /// mentioning them.
    #[tokio::test]
    async fn one_sender_cant_use_up_mentions_of_someone() {
        let app = app().await;
        for _ in 0..200 {
            if crate::authz::act_rate(&app, "mention:person:eve", "mention:person:eve->david").is_err() {
                break;
            }
        }
        assert!(crate::authz::act_rate(&app, "mention:person:eve", "mention:person:eve->david").is_err());
        crate::authz::act_rate(&app, "mention:person:nathan", "mention:person:nathan->david").unwrap();
    }
}
