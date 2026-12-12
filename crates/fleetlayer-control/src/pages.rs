//! `fleetlayer pages push` from machines without the pages vault: which node hosts each pages space (from
//! `link/pages_spaces`, kept in memory), and opening a push to it (`link/pages_open`), checked as `write` on
//! `page:<space>/<name>` and recorded like any other stream.

use std::sync::Arc;
use std::time::Duration;

use fleetlayer_protocol::link::{self as l, PagesOpen, PagesServe, ToolOpened};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::Value;

use crate::App;

/// A space or page name: lower-case letters, digits and hyphens.
pub(crate) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 60
        && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `node` hosts these spaces now, replacing what it said before. A space another node hosts while it's linked stays
/// with that node, loudly: two services writing one space would each show half of it. Returns the spaces refused.
pub async fn claim(app: &App, tenant: &str, node: &str, spaces: &[String]) -> Vec<String> {
    let online = app.links.online(tenant).await;
    let mut map = app.links.pages.lock().await;
    map.retain(|(t, space), host| !(t == tenant && host == node && !spaces.contains(space)));
    let mut refused = vec![];
    for space in spaces {
        if !valid_name(space) {
            tracing::warn!(node, space, "ignoring a pages space with an unusable name");
            refused.push(space.clone());
            continue;
        }
        let key = (tenant.to_string(), space.clone());
        match map.get(&key) {
            Some(other) if other != node && online.contains(other) => {
                tracing::error!(
                    tenant,
                    space,
                    host = %other,
                    claimed_by = node,
                    "two nodes host the pages space {space}: {other} keeps it and {node}'s is ignored; give one of \
                     them another name"
                );
                refused.push(space.clone());
            }
            Some(other) if other != node => {
                tracing::warn!(tenant, space, from = %other, to = node, "the pages space moved to another node");
                map.insert(key, node.to_string());
            }
            _ => {
                map.insert(key, node.to_string());
            }
        }
    }
    refused
}

/// A push from one of `node`'s sessions: checked, then a stream to the space's node.
pub async fn open(app: &Arc<App>, tenant: &str, node: &str, t: PagesOpen) -> Result<ToolOpened, RpcError> {
    if !valid_name(&t.space) {
        return Err(RpcError::invalid_params(format!(
            "space {:?}: use lower-case letters, digits and hyphens",
            t.space
        )));
    }
    if !valid_name(&t.name) {
        return Err(RpcError::invalid_params(format!(
            "page name {:?}: use lower-case letters, digits and hyphens",
            t.name
        )));
    }
    if t.date.as_deref().is_some_and(|d| d.len() != 10 || !d.bytes().all(|b| b.is_ascii_digit() || b == b'-')) {
        return Err(RpcError::invalid_params("date: use YYYY-MM-DD"));
    }
    let caller = format!("{}@{}", t.caller, node);
    let target = format!("page:{}/{}", t.space, t.name);
    crate::authz::check_why(app, tenant, &caller, "write", &target, t.justification.as_deref()).await?;
    let host = app
        .links
        .pages
        .lock()
        .await
        .get(&(tenant.to_string(), t.space.clone()))
        .cloned()
        .ok_or_else(|| RpcError::not_here(format!("no pages service has a space called {}", t.space)))?;
    let server = app
        .links
        .peer(tenant, &host)
        .await
        .ok_or_else(|| RpcError::not_here(format!("the pages node for {} ({host}) is offline", t.space)))?;
    let id = app
        .streams
        .create(&app.db, tenant, &format!("pages:{}/{}", t.space, t.name), node, &host, &caller)
        .await
        .map_err(RpcError::internal)?;
    app.streams.granted(&id, &caller, "write", &target).await;
    // A stream nobody opens is forgotten.
    let (app2, id2) = (app.clone(), id.clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        app2.streams.forget(&id2).await;
    });
    let serve = PagesServe {
        stream_id: id.clone(),
        space: t.space.clone(),
        name: t.name.clone(),
        new: t.new,
        date: t.date.clone(),
        untrusted: crate::authz::untrusted(app, tenant, &caller).await,
        caller,
    };
    if let Err(e) = server.request_within::<_, Value>(l::method::PAGES_SERVE, &serve, Duration::from_secs(20)).await {
        app.streams.forget(&id).await;
        crate::streams::finish(app, &id, 0, 0, &format!("refused: {}", e.message)).await;
        return Err(e);
    }
    Ok(ToolOpened { stream_id: id })
}

/// A page's folder: a page name, optionally after a date (`2026-11-29-signing-qa`).
fn valid_folder(s: &str) -> bool {
    valid_name(s) || (s.len() > 11 && s.as_bytes()[10] == b'-' && valid_name(&s[11..]) && valid_name(&s[..10]))
}

/// A reply in a page's chat, or a read of its history, from one of `node`'s sessions: checked as `write` (a reply) or
/// `read` (the history) on `page:<space>/<folder>`, then passed to the node hosting the space. The caller the pages
/// service sees is the one recorded here, never one the asking node names.
pub async fn chat(app: &Arc<App>, tenant: &str, node: &str, t: l::PagesChat) -> Result<Value, RpcError> {
    if !valid_name(&t.space) || !valid_folder(&t.folder) {
        return Err(RpcError::invalid_params(
            "say the page as <space>/<folder>, lower-case letters, digits and hyphens",
        ));
    }
    if t.caller.contains('@') || t.caller.contains(':') || t.caller.is_empty() || t.caller.len() > 128 {
        return Err(RpcError::invalid_params("caller is a tab or -"));
    }
    if let Some(text) = &t.text
        && (text.trim().is_empty() || text.len() > l::PAGES_REPLY_MAX)
    {
        return Err(RpcError::invalid_params(format!("a reply is 1 to {} bytes", l::PAGES_REPLY_MAX)));
    }
    if let Some(d) = &t.done {
        if t.text.is_none() {
            return Err(RpcError::invalid_params("marking comments done goes with a reply: say what changed"));
        }
        if d.comments.is_empty() || d.comments.len() > l::PAGES_DONE_MAX || d.comments.contains(&0) {
            return Err(RpcError::invalid_params(format!(
                "mark 1 to {} comments done, by their numbers from 1",
                l::PAGES_DONE_MAX
            )));
        }
    }
    let shown = !t.caller.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c));
    if !shown {
        return Err(RpcError::invalid_params("the caller's name has control or hidden characters"));
    }
    let caller = format!("{}@{}", t.caller, node);
    let target = format!("page:{}/{}", t.space, t.folder);
    let verb = if t.text.is_some() { "write" } else { "read" };
    crate::authz::check_why(app, tenant, &caller, verb, &target, t.justification.as_deref()).await?;
    if t.text.is_some() {
        // Replies are limited like acting on a session, once allowed: 20 a minute per caller, 10 a minute per page.
        crate::authz::act_rate(app, &caller, &target)?;
    }
    // A reply from an agent that reads outside input is outside data, as its messages are.
    let untrusted = t.text.is_some() && crate::authz::untrusted(app, tenant, &caller).await;
    let host = app
        .links
        .pages
        .lock()
        .await
        .get(&(tenant.to_string(), t.space.clone()))
        .cloned()
        .ok_or_else(|| RpcError::not_here(format!("no pages service has a space called {}", t.space)))?;
    let server = app
        .links
        .peer(tenant, &host)
        .await
        .ok_or_else(|| RpcError::not_here(format!("the pages node for {} ({host}) is offline", t.space)))?;
    let serve = l::PagesChatServe { space: t.space, folder: t.folder, caller, text: t.text, done: t.done, untrusted };
    server.request_within(l::method::PAGES_CHAT_SERVE, &serve, Duration::from_secs(20)).await
}

/// How many pages one agent may email in a day.
pub const EMAILS_PER_DAY: i64 = 20;
const DAY_MS: i64 = 24 * 3600 * 1000;

/// A page emailed by one of `node`'s sessions to a person: checked as `email` on `page:<space>/<folder>`, to the
/// caller's own person or one who may read the page, only someone who turned pages by email on, at most
/// [`EMAILS_PER_DAY`] a day per caller. Made into an email by the space's node, sent by a mail plugin the policy lets
/// read the page, and audited.
pub async fn email(app: &Arc<App>, tenant: &str, node: &str, t: l::PagesEmail) -> Result<l::PagesEmailed, RpcError> {
    if !valid_name(&t.space) || !valid_folder(&t.folder) {
        return Err(RpcError::invalid_params(
            "say the page as <space>/<folder>, lower-case letters, digits and hyphens",
        ));
    }
    if t.caller.contains('@')
        || t.caller.contains(':')
        || t.caller.is_empty()
        || t.caller.len() > 128
        || t.caller.chars().any(|c| c.is_control() || fleetlayer_protocol::plain::is_hidden(c))
    {
        return Err(RpcError::invalid_params("caller is a tab or -"));
    }
    if let Some(s) = &t.subject
        && (s.trim().is_empty() || s.contains(['\r', '\n']) || s.chars().count() > 200)
    {
        return Err(RpcError::invalid_params("a subject is one line of at most 200 characters"));
    }
    let caller = format!("{}@{}", t.caller, node);
    let target = format!("page:{}/{}", t.space, t.folder);
    let fleet = app.authz.fleet(&app.db).await.map_err(RpcError::internal)?;
    let tn = fleet.tenant(tenant).ok_or_else(|| RpcError::refused("this node's tenant is gone"))?;
    let own = tn.node_owner(&fleet, &caller);
    let to = match t.to.as_deref().map(str::trim) {
        Some(to) if to.starts_with("person:") => to.to_string(),
        Some(to) if !to.is_empty() && !to.contains(':') => format!("person:{to}"),
        Some(to) => return Err(RpcError::invalid_params(format!("{to:?}: send it to a person, person:<handle>"))),
        None if own.starts_with("person:") => own.clone(),
        None => {
            return Err(RpcError::refused(format!("{node} belongs to no one person: say who it's for with --to")));
        }
    };
    let handle = to.trim_start_matches("person:").to_string();
    let person = tn
        .people
        .get(&handle)
        .map(|p| p.id.clone())
        .ok_or_else(|| RpcError::not_here(format!("nobody here is called {handle}")))?;
    crate::authz::check_why(app, tenant, &caller, "email", &target, t.justification.as_deref()).await?;
    // `email` never reaches further than `read`: the caller and the person both read the page.
    if !matches!(crate::authz::dry(app, tenant, &caller, "read", &target).await, crate::authz::Dry::Allowed { .. }) {
        return Err(RpcError::refused(format!("{caller} may not read {}/{}", t.space, t.folder)));
    }
    if !matches!(crate::authz::dry(app, tenant, &to, "read", &target).await, crate::authz::Dry::Allowed { .. }) {
        return Err(RpcError::refused(format!(
            "{handle} can't see {}/{}: share it with them first (fleetlayer pages share)",
            t.space, t.folder
        )));
    }
    if !crate::notifications::page_emails(&app.db, tenant, &person).await {
        return Err(RpcError::refused(format!(
            "{handle} hasn't turned on pages by email: they can, under Notifications on the dashboard's Access page"
        )));
    }
    let people = crate::people::people(&app.db).await.map_err(RpcError::internal)?;
    let address = people
        .iter()
        .find(|p| p.id == person)
        .and_then(|p| p.email.clone())
        .ok_or_else(|| RpcError::refused(format!("{handle} has no email address here yet")))?;
    let lock = caller_lock(&caller).await;
    let _counting = lock.lock().await;
    let since = crate::db::now_ms() - DAY_MS;
    let sent: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM audit_log WHERE verb = 'page.email' AND subject = ? AND at > ?)
              + (SELECT COUNT(*) FROM audit_outbox WHERE verb = 'page.email' AND subject = ? AND at > ?)",
    )
    .bind(&caller)
    .bind(since)
    .bind(&caller)
    .bind(since)
    .fetch_one(&app.db)
    .await
    .map_err(RpcError::internal)?;
    if sent >= EMAILS_PER_DAY {
        return Err(RpcError::new(
            fleetlayer_protocol::rpc::code::RATE_LIMITED,
            format!("{caller} emailed {EMAILS_PER_DAY} pages in the last day: send a link instead, or wait"),
        ));
    }
    let mailer = mailer(app, tenant, &target).await?;

    // The page, made into an email on the space's node.
    let host = app
        .links
        .pages
        .lock()
        .await
        .get(&(tenant.to_string(), t.space.clone()))
        .cloned()
        .ok_or_else(|| RpcError::not_here(format!("no pages service has a space called {}", t.space)))?;
    let server = app
        .links
        .peer(tenant, &host)
        .await
        .ok_or_else(|| RpcError::not_here(format!("the pages node for {} ({host}) is offline", t.space)))?;
    let serve = l::PagesEmailServe {
        space: t.space.clone(),
        folder: t.folder.clone(),
        caller: caller.clone(),
        sent_by: fleetlayer_protocol::plain::principal(&caller),
        settings_url: crate::api::dashboard().map(|d| format!("{}/access", d.trim_end_matches('/'))),
        subject: t.subject.clone(),
    };
    let made: l::PagesEmailRendered =
        server.request_within(l::method::PAGES_EMAIL_SERVE, &serve, Duration::from_secs(30)).await?;

    // Sent by the mail plugin, once per key.
    let key = format!(
        "page-{}",
        hex::encode(
            &<sha2::Sha256 as sha2::Digest>::digest(
                format!("{caller}\n{target}\n{to}\n{}", crate::db::now_ms()).as_bytes()
            )[..12]
        )
    );
    let mail = fleetlayer_protocol::ext::MailSend {
        key: key.clone(),
        kind: "page".into(),
        person: to.clone(),
        to: address,
        subject: made.subject,
        text: made.text,
        html: made.html,
        inline: made.inline,
    };
    let (mail_node, plugin) = mailer;
    let peer = app
        .links
        .peer(tenant, &mail_node)
        .await
        .ok_or_else(|| RpcError::not_here(format!("the mail node ({mail_node}) is offline")))?;
    let queued: fleetlayer_protocol::ext::MailQueued = peer
        .request_within(l::method::MAIL_SEND_SERVE, &l::MailSendServe { plugin, mail }, Duration::from_secs(30))
        .await?;
    let why = t.justification.as_deref().map(|w| format!(": {w}")).unwrap_or_default();
    crate::people::log(&app.db, tenant, &caller, "page.email", &target, &format!("to {to} ({key}){why}"))
        .await
        .map_err(RpcError::internal)?;
    Ok(l::PagesEmailed { to, queued: queued.queued, linked: made.linked })
}

/// The node and name of the first mail plugin the policy names in `mailers` that runs with the `mailer` role (as its
/// own node reports) and that the policy lets read `target`: it gets the page's content and the person's address.
async fn mailer(app: &App, tenant: &str, target: &str) -> Result<(String, String), RpcError> {
    let policy = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)?;
    let named = policy.mailers();
    if named.is_empty() {
        return Err(RpcError::not_here(
            "no mail plugin is named to send this fleet's email: an admin names it in the policy's mailers \
             (fleetlayer.ai/docs/plugins/mail)",
        ));
    }
    let statuses =
        crate::readings::latest(&app.db, tenant, &["node.status".to_string()]).await.map_err(RpcError::internal)?;
    let mut running = false;
    for (node, name) in named {
        // A node's own report only: a node can't claim another's plugin.
        let Some(r) = statuses.iter().find(|r| r["key"].as_str() == Some(node) && r["node"].as_str() == Some(node))
        else {
            continue;
        };
        let mails = r["data"]["plugins"].as_array().into_iter().flatten().any(|p| {
            p["name"].as_str() == Some(name)
                && p["enabled"].as_bool() != Some(false)
                && p["state"].as_str() == Some("running")
                && p["roles"].as_array().is_some_and(|r| r.iter().any(|r| r == "mailer"))
        });
        if !mails {
            continue;
        }
        running = true;
        let who = format!("plugin:{name}@{node}");
        if matches!(crate::authz::dry(app, tenant, &who, "read", target).await, crate::authz::Dry::Allowed { .. }) {
            return Ok((node.to_string(), name.to_string()));
        }
    }
    Err(RpcError::not_here(if running {
        format!("no mail plugin may read {target}: allow it with a rule (who: plugin:<name>@<node>, can: read)")
    } else {
        "the mail plugin the policy names isn't running: start it, or check its node (fleetlayer.ai/docs/plugins/mail)"
            .to_string()
    }))
}

/// One lock per caller, held from counting its emails to logging the new one, so parallel calls can't pass the cap.
async fn caller_lock(caller: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: std::sync::LazyLock<
        tokio::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().await;
    locks.retain(|_, l| Arc::strong_count(l) > 1);
    locks.entry(caller.to_string()).or_default().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    use async_trait::async_trait;
    use fleetlayer_plugin::{Handler, Peer};
    use tokio::sync::{Mutex, mpsc};

    use crate::link::NodeConn;

    async fn app() -> Arc<App> {
        Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: Default::default(),
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        })
    }

    /// A linked node's end, answering `link/pages_serve` and keeping what it was asked.
    #[derive(Default)]
    struct FakeNode {
        served: Mutex<Vec<Value>>,
    }

    #[async_trait]
    impl Handler for FakeNode {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            assert_eq!(method, l::method::PAGES_SERVE);
            self.served.lock().await.push(p);
            Ok(serde_json::json!({}))
        }
    }

    struct Nothing;
    #[async_trait]
    impl Handler for Nothing {
        async fn request(&self, _peer: &Peer, method: &str, _p: Value) -> Result<Value, RpcError> {
            Err(RpcError::method_not_found(method))
        }
    }

    /// Links `node` to the control plane, as `link::run` does.
    async fn link(app: &App, node: &str) -> Arc<FakeNode> {
        let (a_tx, a_rx) = mpsc::channel(16);
        let (b_tx, b_rx) = mpsc::channel(16);
        let fake = Arc::new(FakeNode::default());
        let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, fake.clone());
        app.links.nodes.lock().await.insert(("default".into(), node.into()), NodeConn { peer: control_side, conn: 0 });
        fake
    }

    fn push(space: &str, name: &str) -> PagesOpen {
        PagesOpen {
            space: space.into(),
            name: name.into(),
            caller: "qa".into(),
            new: false,
            date: Some("2026-11-27".into()),
            justification: None,
        }
    }

    /// A linked node's end for a page sent as an email: it makes the email (`link/pages_email_serve`) or sends it
    /// (`link/mail_send_serve`), and keeps what it was asked.
    #[derive(Default)]
    struct EmailNode {
        asked: Mutex<Vec<(String, Value)>>,
    }

    #[async_trait]
    impl Handler for EmailNode {
        async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
            self.asked.lock().await.push((method.to_string(), p));
            match method {
                l::method::PAGES_EMAIL_SERVE => Ok(serde_json::json!({"subject": "Daily report", "text": "t",
                    "html": "<p>t</p>", "linked": ["flow.svg: mail apps show only JPEG, PNG and GIF"]})),
                l::method::MAIL_SEND_SERVE => Ok(serde_json::json!({"queued": true})),
                other => Err(RpcError::method_not_found(other)),
            }
        }
    }

    async fn link_email(app: &App, node: &str) -> Arc<EmailNode> {
        let (a_tx, a_rx) = mpsc::channel(16);
        let (b_tx, b_rx) = mpsc::channel(16);
        let fake = Arc::new(EmailNode::default());
        let (control_side, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, Arc::new(Nothing));
        let (_node_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, fake.clone());
        app.links.nodes.lock().await.insert(("default".into(), node.into()), NodeConn { peer: control_side, conn: 0 });
        fake
    }

    fn email_req(to: Option<&str>) -> l::PagesEmail {
        l::PagesEmail {
            space: "personal".into(),
            folder: "2026-12-10-daily".into(),
            caller: "qa".into(),
            to: to.map(str::to_string),
            subject: None,
            justification: Some("the daily report".into()),
        }
    }

    /// A page goes by email only to someone who said yes, through a mail plugin its own node reports, and each one
    /// is audited and counted.
    #[tokio::test]
    async fn a_page_goes_by_email_only_to_someone_who_said_yes() {
        let app = app().await;
        // The policy the test changes, with `extra` after the mailers it names (`mailers` itself when it's None).
        let policy = |mailers: Option<&str>, extra: &str| {
            let mailers = mailers.unwrap_or("[\"plugin:mail@mail\"]");
            format!(
                "version: 2\ndefault: allow\nask: []\nowners:\n  \"page:personal/*\": person:sam\nmailers: {mailers}\nallow:\n  - {{ who: \"qa@laptop\", can: email, to: [\"page:personal/*\"] }}\n  - {{ who: \"qa@laptop\", can: read, to: [\"page:personal/*\"] }}\n{extra}"
            )
        };
        crate::authz::store(&app.db, "default", &policy(Some("[]"), "")).await.unwrap();
        for n in ["laptop", "home", "mail"] {
            crate::db::enrol(&app.db, "default", n).await.unwrap();
        }
        crate::people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let sam = crate::notifications::tests::join(&app, "sam").await;
        let kim = crate::notifications::tests::join(&app, "kim").await;
        let owner = crate::people::Owner::Person(sam.clone());
        crate::people::node_owner(&app.db, "default", "laptop", Some(&owner), "test", "default").await.unwrap();
        // The mail node is the fleet's own, as a service's node is.
        let fleet_owns = crate::people::Owner::Tenant("default".into());
        crate::people::node_owner(&app.db, "default", "mail", Some(&fleet_owns), "test", "default").await.unwrap();
        crate::people::person_email(&app.db, &sam, Some("sam@example.com"), "test").await.unwrap();
        crate::people::person_email(&app.db, &kim, Some("kim@example.com"), "test").await.unwrap();
        let home = link_email(&app, "home").await;
        claim(&app, "default", "home", &["personal".into()]).await;
        let mail = link_email(&app, "mail").await;

        // Nobody sends mail yet, and Sam hasn't said yes.
        let e = email(&app, "default", "laptop", email_req(None)).await.unwrap_err();
        assert!(e.message.contains("hasn't turned on pages by email"), "{}", e.message);
        let yes = |id: String| {
            let db = app.db.clone();
            async move {
                sqlx::query("INSERT INTO notification_routes (tenant, person, kind, routes, updated_at) VALUES ('default', ?, 'pages', '[\"email\"]', 0)")
                    .bind(id).execute(&db).await.unwrap();
            }
        };
        yes(sam.clone()).await;
        let status = |key: &str, node: &str| {
            serde_json::json!({"kind": "node.status", "key": key, "data": {"plugins": [
            {"name": "mail", "enabled": true, "state": "running", "roles": ["mailer"]}]}, "node": node})
        };
        // A plugin that says it's a mailer isn't one until an admin names it.
        crate::readings::publish(&app, "default", "laptop", vec![status("laptop", "laptop")]).await.unwrap();
        let e = email(&app, "default", "laptop", email_req(None)).await.unwrap_err();
        assert!(e.message.contains("an admin names it in the policy's mailers"), "{}", e.message);
        crate::authz::store(&app.db, "default", &policy(None, "")).await.unwrap();
        let e = email(&app, "default", "laptop", email_req(None)).await.unwrap_err();
        assert!(e.message.contains("names isn't running"), "{}", e.message);
        // Another node can't say the mail node runs it: only its own reading counts.
        crate::readings::publish(&app, "default", "laptop", vec![status("mail", "laptop")]).await.unwrap();
        let e = email(&app, "default", "laptop", email_req(None)).await.unwrap_err();
        assert!(e.message.contains("names isn't running"), "{}", e.message);
        crate::readings::publish(&app, "default", "mail", vec![status("mail", "mail")]).await.unwrap();

        // `email` reaches no further than `read`.
        let no_read = "deny:\n  - { who: \"qa@laptop\", can: read, to: [\"page:personal/*\"] }\n";
        crate::authz::store(&app.db, "default", &policy(None, no_read)).await.unwrap();
        let e = email(&app, "default", "laptop", email_req(None)).await.unwrap_err();
        assert!(e.message.contains("qa@laptop may not read personal/2026-12-10-daily"), "{}", e.message);
        crate::authz::store(&app.db, "default", &policy(None, "")).await.unwrap();

        let sent = email(&app, "default", "laptop", email_req(None)).await.unwrap();
        assert_eq!((sent.to.as_str(), sent.queued, sent.linked.len()), ("person:sam", true, 1));
        let made = home.asked.lock().await.clone();
        assert_eq!(made[0].0, l::method::PAGES_EMAIL_SERVE);
        assert_eq!(
            (made[0].1["caller"].as_str(), made[0].1["sentBy"].as_str()),
            (Some("qa@laptop"), Some("qa on laptop"))
        );
        let asked = mail.asked.lock().await.clone();
        assert_eq!(asked[0].0, l::method::MAIL_SEND_SERVE);
        let m = &asked[0].1;
        assert_eq!((m["plugin"].as_str(), m["mail"]["to"].as_str()), (Some("mail"), Some("sam@example.com")));
        assert_eq!((m["mail"]["kind"].as_str(), m["mail"]["person"].as_str()), (Some("page"), Some("person:sam")));
        let logged: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_outbox WHERE verb = 'page.email' AND subject = 'qa@laptop'")
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert_eq!(logged, 1);

        // Kim said yes but can't see the page; then can.
        yes(kim.clone()).await;
        let kim_reads =
            |can: &str| format!("{can}:\n  - {{ who: \"person:kim\", can: read, to: [\"page:personal/*\"] }}\n");
        crate::authz::store(&app.db, "default", &policy(None, &kim_reads("deny"))).await.unwrap();
        let e = email(&app, "default", "laptop", email_req(Some("kim"))).await.unwrap_err();
        assert!(e.message.contains("kim can't see personal/2026-12-10-daily"), "{}", e.message);
        let kim_allowed = policy(None, "").replace(
            "\n  - { who: \"qa@laptop\"",
            "\n  - { who: \"person:kim\", can: read, to: [\"page:personal/*\"] }\n  - { who: \"qa@laptop\"",
        );
        crate::authz::store(&app.db, "default", &kim_allowed).await.unwrap();
        assert_eq!(email(&app, "default", "laptop", email_req(Some("person:kim"))).await.unwrap().to, "person:kim");

        // A day's worth, then no more.
        for _ in 2..EMAILS_PER_DAY {
            email(&app, "default", "laptop", email_req(None)).await.unwrap();
        }
        let e = email(&app, "default", "laptop", email_req(None)).await.unwrap_err();
        assert!(e.message.contains("emailed 20 pages in the last day"), "{}", e.message);

        // Bad requests.
        let bad = l::PagesEmail { subject: Some("two\nlines".into()), ..email_req(None) };
        assert!(email(&app, "default", "laptop", bad).await.is_err());
        let bad = l::PagesEmail { to: Some("team:ops".into()), ..email_req(None) };
        assert!(email(&app, "default", "laptop", bad).await.unwrap_err().message.contains("send it to a person"));
        let bad = l::PagesEmail { caller: "qa@elsewhere".into(), ..email_req(None) };
        assert!(email(&app, "default", "laptop", bad).await.is_err());
    }

    #[tokio::test]
    async fn a_second_node_claiming_a_linked_nodes_space_is_refused() {
        let app = app().await;
        link(&app, "home").await;
        link(&app, "vps").await;
        assert!(claim(&app, "default", "home", &["personal".into(), "family".into()]).await.is_empty());
        assert_eq!(claim(&app, "default", "vps", &["personal".into(), "work".into()]).await, ["personal"]);
        let map = app.links.pages.lock().await.clone();
        assert_eq!(map[&("default".into(), "personal".into())], "home");
        assert_eq!(map[&("default".into(), "work".into())], "vps");
        drop(map);
        // A node's new list replaces its old one.
        claim(&app, "default", "home", &["personal".into()]).await;
        assert!(!app.links.pages.lock().await.contains_key(&("default".into(), "family".into())));
        // Once home is gone, the space can move.
        app.links.nodes.lock().await.remove(&("default".into(), "home".into()));
        assert!(claim(&app, "default", "vps", &["personal".into(), "work".into()]).await.is_empty());
        assert!(!claim(&app, "default", "vps", &["Bad Name".into()]).await.is_empty());
    }

    #[tokio::test]
    async fn a_push_asks_for_write_on_the_page_then_opens_a_stream_to_the_spaces_node() {
        let app = app().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        crate::db::enrol(&app.db, "default", "home").await.unwrap();
        crate::people::agent_admit(&app.db, "default", "qa@laptop", "admin").await.unwrap();
        let home = link(&app, "home").await;
        claim(&app, "default", "home", &["personal".into()]).await;

        // Fleetlayer's default asks before an agent writes a page.
        let e = open(&app, "default", "laptop", push("personal", "signing-qa")).await.unwrap_err();
        assert!(e.message.to_lowercase().contains("approv"), "{}", e.message);
        assert!(home.served.lock().await.is_empty());

        // A fleet that never asks (`ask: []`) pushes straight away.
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        let opened = open(&app, "default", "laptop", push("personal", "signing-qa")).await.unwrap();
        let served = home.served.lock().await.clone();
        assert_eq!(served.len(), 1);
        assert_eq!(served[0]["streamId"], opened.stream_id);
        assert_eq!(served[0]["caller"], "qa@laptop");
        assert_eq!(served[0]["date"], "2026-11-27");

        // A space nobody hosts, a node that's gone, and names that can't be folders.
        let e = open(&app, "default", "laptop", push("work", "x")).await.unwrap_err();
        assert!(e.message.contains("no pages service has a space called work"), "{}", e.message);
        app.links.nodes.lock().await.remove(&("default".into(), "home".into()));
        let e = open(&app, "default", "laptop", push("personal", "x")).await.unwrap_err();
        assert!(e.message.contains("the pages node for personal (home) is offline"), "{}", e.message);
        assert!(open(&app, "default", "laptop", push("personal", "../etc")).await.is_err());
        assert!(open(&app, "default", "laptop", push("Personal", "x")).await.is_err());
    }

    #[tokio::test]
    async fn a_policy_can_keep_an_agent_out_of_a_space() {
        let app = app().await;
        crate::db::enrol(&app.db, "default", "laptop").await.unwrap();
        crate::people::agent_admit(&app.db, "default", "triage@laptop", "admin").await.unwrap();
        link(&app, "home").await;
        claim(&app, "default", "home", &["personal".into()]).await;
        let policy = "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"triage@*\", can: write, to: \"page:personal/*\" }\n";
        crate::authz::store(&app.db, "default", policy).await.unwrap();
        let mut req = push("personal", "x");
        req.caller = "triage".into();
        let e = open(&app, "default", "laptop", req).await.unwrap_err();
        assert!(e.message.contains("deny[0]"), "{}", e.message);
    }
}
