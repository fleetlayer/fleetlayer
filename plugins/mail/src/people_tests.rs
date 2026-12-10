//! Emails of shares and mentions (sc-8618).

use std::sync::Arc;

use async_trait::async_trait;
use fleetlayer_plugin::{Handler, Peer};
use fleetlayer_protocol::rpc::RpcError;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::outbox::{Mail, Outbox};
use crate::people::{HOLD_MS, People, RATE_MS, SOURCE, Took, render};
use crate::provider::{Fail, Provider};

fn shared(body: Value) -> Value {
    json!({"channel": "people", "kind": "person.shared", "at": "2026-12-04T09:00:00Z", "body": body})
}

fn mentioned(body: Value) -> Value {
    json!({"channel": "people", "kind": "person.mentioned", "at": "2026-12-04T09:00:00Z", "body": body})
}

/// What the control plane sends for Alex, with things from the page that must never reach an email.
fn alex(extra: Value) -> Value {
    let mut b = json!({"to": "person:alex", "toId": "p_alex", "toName": "Alex", "email": "alex@example.com",
        "from": "person:sam", "fromName": "Sam", "what": "page:sam/secret-folder", "where": "page:sam/secret-folder",
        "title": "Merger plan", "text": "the numbers are bad", "link": "https://pages.example.com/sam/secret-folder/",
        "routes": ["email"]});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

fn people(d: &std::path::Path) -> People {
    People::open(d, Some("https://dashboard.example.com/access".into()))
}

fn email(t: Took) -> crate::people::Item {
    match t {
        Took::Email { item, .. } => item,
        other => panic!("expected an email, got {other:?}"),
    }
}

/// Take an event and queue its email: true when it made a new one.
fn q(p: &mut People, o: &Outbox, id: i64, ev: &Value, now: i64) -> bool {
    let t = p.take(id, ev, SOURCE);
    p.queue(o, t, now).unwrap()
}

#[test]
fn each_kind_says_who_and_what_and_nothing_from_the_page() {
    let d = tempfile::tempdir().unwrap();
    let o = Outbox::open(d.path()).unwrap();
    let mut p = people(d.path());
    // A page shared with them.
    let page = email(p.take(1, &shared(alex(json!({}))), SOURCE));
    let b = crate::people::Batch {
        person: "p_alex".into(),
        to: "person:alex".into(),
        kind: "shared".into(),
        items: vec![page],
    };
    let r = render(&b, p.settings_url.as_deref());
    assert_eq!(r.subject, "Sam shared a page with you");
    assert_eq!(
        r.text,
        "Sam shared a page with you.\n\nhttps://pages.example.com/sam/secret-folder/\n\nTo choose how Fleetlayer tells \
         you of shares and mentions: https://dashboard.example.com/access"
    );
    assert_eq!(r.html.matches("<a href=").count(), 2, "{}", r.html);
    for s in ["Merger plan", "the numbers are bad"] {
        assert!(!r.text.contains(s) && !r.html.contains(s) && !r.subject.contains(s));
    }
    // A session: no title or tab, and no link unless the event has an https one.
    let session = alex(json!({"what": "session:abc@laptop", "session": "review@laptop", "title": "review@laptop",
        "link": null}));
    let s = email(p.take(2, &shared(session), SOURCE));
    let b = crate::people::Batch { items: vec![s], ..b.clone() };
    let r = render(&b, None);
    assert_eq!(r.subject, "Sam shared a session with you");
    assert!(r.text.starts_with("Sam shared a session with you.\n\nTo choose how"), "{}", r.text);
    assert!(r.text.contains("Notifications on the Access page"), "without settings_url, where to find it");
    assert!(!r.text.contains("review@laptop") && !r.html.contains("<a href="));
    // A mention: no quoted text.
    let m = email(p.take(3, &mentioned(alex(json!({}))), SOURCE));
    let b = crate::people::Batch { kind: "mentioned".into(), items: vec![m], ..b };
    let r = render(&b, None);
    assert_eq!(r.subject, "Sam mentioned you on a page");
    assert!(!r.text.contains("numbers"), "{}", r.text);
    // Only https links: anything else is left out, and the email still goes.
    for (i, bad) in ["http://pages.example.com/x/", "javascript:alert(1)", "https://a.example/x\"onclick=", "https://"]
        .iter()
        .enumerate()
    {
        let item = email(p.take(10 + i as i64, &shared(alex(json!({"link": bad}))), SOURCE));
        assert_eq!(item.link, None, "{bad}");
    }
    // A sharer's name is one line, whatever it held.
    let item = email(p.take(20, &shared(alex(json!({"fromName": "Eve\nSubject: hi"}))), SOURCE));
    assert_eq!(item.from, "Eve Subject: hi");
    // The queued email (and what the outbox keeps) holds none of it either.
    q(&mut p, &o, 21, &shared(alex(json!({}))), 0);
    let m = o.waiting().pop().unwrap();
    for s in ["Merger plan", "the numbers are bad"] {
        assert!(!m.subject.contains(s) && !m.text.contains(s) && !m.html.contains(s), "{s}");
    }
    let kept = std::fs::read_to_string(d.path().join("outbox").join(format!("{}.json", m.key))).unwrap();
    for s in ["Merger plan", "the numbers are bad"] {
        assert!(!kept.contains(s), "{s} kept in the outbox");
    }
}

#[test]
fn only_people_with_an_address_as_they_chose() {
    let d = tempfile::tempdir().unwrap();
    let mut p = people(d.path());
    let ev = shared(alex(json!({})));
    assert_eq!(p.take(1, &ev, "a webhook"), Took::Skip("not the control plane's people event"));
    assert_eq!(p.take(2, &shared(alex(json!({"toId": null}))), SOURCE), Took::Skip("names no person"));
    assert_eq!(p.take(3, &shared(alex(json!({"toId": ""}))), SOURCE), Took::Skip("names no person"));
    let other = json!({"channel": "people", "kind": "person.poked", "body": alex(json!({}))});
    assert_eq!(p.take(4, &other, SOURCE), Took::Skip("a kind that sends no email"));
    // Routes: none (as the default), Slack only or nothing chosen, email, the default.
    let mut no_routes = alex(json!({}));
    no_routes.as_object_mut().unwrap().remove("routes");
    assert!(email(p.take(5, &shared(no_routes), SOURCE)).fallback);
    for r in [json!(["slack"]), json!([])] {
        let t = p.take(6, &shared(alex(json!({"routes": r}))), SOURCE);
        assert_eq!(t, Took::Skip("the person chose not to hear this by email"));
    }
    assert!(!email(p.take(7, &shared(alex(json!({"routes": ["slack", "email"]}))), SOURCE)).fallback);
    assert!(email(p.take(8, &shared(alex(json!({"routes": ["default"]}))), SOURCE)).fallback);
    assert_eq!(p.take(8, &shared(alex(json!({}))), SOURCE), Took::Skip("taken already"), "redelivered");
    // No verified address: said the first time.
    let none = shared(alex(json!({"email": null})));
    let first = Took::NoAddress { to: "person:alex".into(), event: 9, event_kind: "person.shared".into(), first: true };
    assert_eq!(p.take(9, &none, SOURCE), first);
    assert!(matches!(p.take(10, &none, SOURCE), Took::NoAddress { first: false, .. }));
}

#[test]
fn a_burst_in_a_minute_is_folded_into_one_email_and_never_dropped() {
    let d = tempfile::tempdir().unwrap();
    let o = Outbox::open(d.path()).unwrap();
    let mut p = people(d.path());
    let t0 = 1_000_000;
    q(&mut p, &o, 1, &shared(alex(json!({}))), t0);
    for id in [2, 3] {
        assert!(!q(&mut p, &o, id, &shared(alex(json!({}))), t0 + 1000), "folded");
    }
    // A mention is another kind: its own email.
    assert!(q(&mut p, &o, 4, &mentioned(alex(json!({}))), t0 + 1000));
    let waiting = o.waiting();
    assert_eq!(waiting.len(), 2);
    let m = waiting.iter().find(|m| m.kind == "person.shared").unwrap();
    assert_eq!(m.next_at, t0, "the first goes at once");
    assert_eq!(m.subject, "Sam shared a page with you, and 2 more shares");
    assert!(m.text.contains("And 2 more shares since: see them in Fleetlayer."), "{}", m.text);
    assert_eq!(m.people.as_ref().unwrap().items.len(), 3);
    // It went: the next one in the same minute waits for the minute to pass, and more fold into it.
    let b = m.people.clone().unwrap();
    p.sent(&b, t0 + 2000);
    o.finish(m, "sent", t0 + 2000).unwrap();
    q(&mut p, &o, 5, &shared(alex(json!({}))), t0 + 3000);
    q(&mut p, &o, 6, &shared(alex(json!({}))), t0 + 4000);
    let next = o.waiting().into_iter().find(|m| m.kind == "person.shared").unwrap();
    assert_eq!(next.next_at, t0 + 2000 + RATE_MS);
    assert_eq!(next.subject, "Sam shared a page with you, and 1 more share");
    // Folded in while one was going out: queued for the next.
    let carried = next.people.clone().unwrap();
    q(&mut p, &o, 7, &shared(alex(json!({}))), t0 + 5000);
    let now_file = o.get(&next.key).unwrap().people.unwrap();
    let extra: Vec<_> =
        now_file.items.into_iter().filter(|i| !carried.items.iter().any(|c| c.event == i.event)).collect();
    o.finish(&next, "sent", t0 + 70_000).unwrap();
    assert!(p.requeue(&o, &next, extra, t0 + 70_000).unwrap());
    let last = o.waiting().into_iter().find(|m| m.kind == "person.shared").unwrap();
    assert_eq!(last.people.unwrap().items.iter().map(|i| i.event).collect::<Vec<_>>(), [7]);
    assert_eq!(last.next_at, t0 + 70_000 + RATE_MS);
}

#[test]
fn someone_who_never_chose_gets_email_only_when_slack_didnt_tell_them() {
    let d = tempfile::tempdir().unwrap();
    let o = Outbox::open(d.path()).unwrap();
    let mut p = people(d.path());
    let default =
        |id| shared(alex(json!({"routes": ["default"], "link": format!("https://pages.example.com/x/{id}/")})));
    q(&mut p, &o, 1, &default(1), 0);
    let m = o.waiting().pop().unwrap();
    assert_eq!(m.next_at, HOLD_MS, "held for Slack's word");
    let b = m.people.clone().unwrap();
    let said = |id: i64, result: &str| {
        json!({"channel": "notices", "kind": "people.delivered",
            "body": {"to": "person:alex", "route": "slack", "result": result, "eventId": id}})
    };
    // Slack couldn't: the email stays.
    p.heard(&said(1, "no_slack_user"), "slack on agents", 10);
    p.heard(&said(1, "failed"), "slack on agents", 10);
    assert_eq!(p.left(&b).items.len(), 1);
    // Only a plugin's word counts, never an agent's.
    p.heard(&said(1, "sent"), "qa@laptop", 10);
    assert_eq!(p.left(&b).items.len(), 1);
    // Slack told them: nothing left to email.
    p.heard(&said(1, "sent"), "slack on agents", 20);
    assert!(p.left(&b).items.is_empty());
    // A person who chose email isn't held, and Slack's word changes nothing for them.
    let chosen = mentioned(alex(json!({"routes": ["slack", "email"]})));
    q(&mut p, &o, 2, &chosen, 0);
    let m = o.waiting().into_iter().find(|m| m.kind == "person.mentioned").unwrap();
    assert_eq!(m.next_at, 0, "no waiting");
    p.heard(&said(2, "sent"), "slack on agents", 30);
    assert_eq!(p.left(m.people.as_ref().unwrap()).items.len(), 1);
}

/// The node's side, for the plugin's requests: answers everything, and keeps what was published.
struct FakeNode(Arc<Mutex<Vec<Value>>>);

#[async_trait]
impl Handler for FakeNode {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        if method == fleetlayer_protocol::ext::method::EVENT_PUBLISH {
            self.0.lock().await.push(p);
        }
        Ok(json!({}))
    }
}

/// A node whose control plane refuses subscriptions to some channels, and keeps each status the plugin reports.
struct RefusingNode(&'static [&'static str], Arc<Mutex<Vec<Value>>>);

#[async_trait]
impl Handler for RefusingNode {
    async fn request(&self, _peer: &Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        if method == fleetlayer_protocol::ext::method::EVENT_SUBSCRIBE && self.0.iter().any(|c| p["channel"] == *c) {
            return Err(RpcError::refused("no rule allows plugin:mail@agents-mail to subscribe"));
        }
        Ok(json!({"events": []}))
    }

    async fn notification(&self, _peer: &Peer, method: &str, p: Value) {
        if method == fleetlayer_protocol::ext::method::PLUGIN_STATUS {
            self.1.lock().await.push(p);
        }
    }
}

/// The plugin, started with `tell_people` on or off, against a node refusing `refuse`: the statuses it reported.
async fn statuses_when_refused(tell_people: bool, refuse: &'static [&'static str]) -> Vec<Value> {
    let d = tempfile::tempdir().unwrap();
    let section: crate::config::Section = serde_json::from_value(json!({
        "from": "Fleetlayer <fleet@example.com>", "provider": "smtp", "smtp": {"host": "smtp.example.com"},
        "manage_url": "https://signin.example.com/", "state_dir": d.path(), "tell_people": tell_people}))
    .unwrap();
    let config = crate::config::Config::from_section(d.path(), section).unwrap();
    let statuses = Arc::new(Mutex::new(vec![]));
    let (a, b) = tokio::io::duplex(1 << 16);
    let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
    let (peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(FakeNode(Arc::new(Mutex::new(vec![])))));
    let (_node, _) = fleetlayer_plugin::connect(br, bw, Arc::new(RefusingNode(refuse, statuses.clone())));
    let r = Arc::new(crate::Running {
        engine: Mutex::new(crate::engine::Engine::open(&config.state_dir, None, "https://signin.example.com/".into())),
        suppressed: Mutex::new(crate::engine::Suppressed::open(&config.state_dir)),
        outbox: Outbox::open(&config.state_dir).unwrap(),
        provider: Box::new(FakeProvider(Arc::default())),
        peer,
        problem: Mutex::new(None),
        refused: Mutex::new(None),
        node: "agents-mail".into(),
        people: tell_people.then(|| Mutex::new(People::open(&config.state_dir, None))),
        per_person: Mutex::default(),
        config,
    });
    crate::subscribe(r.clone()).await;
    // A later round with nothing stuck in the outbox keeps the problem.
    r.round().await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    statuses.lock().await.clone()
}

/// Without the notices rule, someone who never chose would hear of everything twice: with `tell_people` on, a refused
/// notices subscription is the plugin's problem, and stays one; with it off, nothing is asked and nothing is wrong.
#[tokio::test]
async fn a_refused_notices_subscription_is_the_plugins_problem() {
    let s = statuses_when_refused(true, &["notices"]).await;
    let last = s.last().expect("a status");
    let problem = last["problem"].as_str().unwrap_or_default();
    assert!(
        problem.starts_with(
            "unchosen people will get email as well as Slack: add the notices rule (allow: {who: \
             plugin:mail@agents-mail, can: subscribe, to: channel:notices})"
        ),
        "{s:?}"
    );
    assert!(s.len() >= 2 && s.iter().all(|x| x["problem"] == last["problem"]), "kept after a round: {s:?}");

    let s = statuses_when_refused(false, &["notices"]).await;
    assert!(s.iter().all(|x| x["problem"].is_null()), "{s:?}");
}

struct FakeProvider(Arc<std::sync::Mutex<Vec<Mail>>>);

#[async_trait]
impl Provider for FakeProvider {
    async fn send(&self, _from: &str, mail: &Mail) -> Result<(), Fail> {
        self.0.lock().unwrap().push(mail.clone());
        Ok(())
    }
    fn name(&self) -> &'static str {
        "fake"
    }
}

/// The plugin end to end: Slack's word stops an email, no Slack user lets it go after the wait, a chosen person
/// isn't held, and each email's notices are published as `people.delivered` with route `email`.
#[tokio::test]
async fn the_plugin_holds_sends_and_says_how_it_went() {
    let d = tempfile::tempdir().unwrap();
    let section: crate::config::Section = serde_json::from_value(json!({
        "from": "Fleetlayer <fleet@example.com>", "provider": "smtp", "smtp": {"host": "smtp.example.com"},
        "manage_url": "https://signin.example.com/", "state_dir": d.path(), "tell_people": true,
        "settings_url": "https://dashboard.example.com/access"}))
    .unwrap();
    let config = crate::config::Config::from_section(d.path(), section).unwrap();
    let published = Arc::new(Mutex::new(vec![]));
    let (a, b) = tokio::io::duplex(1 << 16);
    let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
    // The plugin's requests are answered by the other end: the node's, which keeps what was published.
    let (peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(FakeNode(Arc::new(Mutex::new(vec![])))));
    let (_node, _) = fleetlayer_plugin::connect(br, bw, Arc::new(FakeNode(published.clone())));
    let sent = Arc::new(std::sync::Mutex::new(vec![]));
    let r = crate::Running {
        engine: Mutex::new(crate::engine::Engine::open(&config.state_dir, None, "https://signin.example.com/".into())),
        suppressed: Mutex::new(crate::engine::Suppressed::open(&config.state_dir)),
        outbox: Outbox::open(&config.state_dir).unwrap(),
        provider: Box::new(FakeProvider(sent.clone())),
        peer,
        problem: Mutex::new(None),
        refused: Mutex::new(None),
        node: "agents-mail".into(),
        people: Some(Mutex::new(People::open(&config.state_dir, config.section.settings_url.clone()))),
        per_person: Mutex::default(),
        config,
    };
    let due_now = || {
        for mut m in r.outbox.waiting() {
            m.next_at = 0;
            r.outbox.update(&m).unwrap();
        }
    };
    let slack = |id: i64, result: &str| {
        json!({"channel": "notices", "kind": "people.delivered",
            "body": {"to": "person:alex", "route": "slack", "result": result, "eventId": id}})
    };
    let default = shared(alex(json!({"routes": ["default"]})));

    // Slack told them: no email.
    r.take(1, &default, SOURCE).await;
    r.take(0, &slack(1, "sent"), "slack on agents").await;
    r.round().await;
    assert!(r.outbox.waiting()[0].next_at > crate::now_ms(), "held for a minute first");
    due_now();
    r.round().await;
    assert!(sent.lock().unwrap().is_empty() && r.outbox.waiting().is_empty(), "Slack told them");
    let log = std::fs::read_to_string(d.path().join("sent.log")).unwrap();
    assert!(log.contains("1-person.shared person.shared slack told them"), "{log}");

    // No Slack user for them: the email goes after the wait.
    r.take(2, &default, SOURCE).await;
    r.take(0, &slack(2, "no_slack_user"), "slack on agents").await;
    due_now();
    r.round().await;
    assert_eq!(sent.lock().unwrap().len(), 1);
    assert_eq!(sent.lock().unwrap()[0].subject, "Sam shared a page with you");

    // A person who chose email: no waiting.
    r.take(3, &mentioned(alex(json!({"routes": ["email"]}))), SOURCE).await;
    r.round().await;
    assert_eq!(sent.lock().unwrap().len(), 2);

    // No address: said once, and each notice's delivery says no_address.
    r.take(4, &mentioned(alex(json!({"email": null}))), SOURCE).await;
    r.take(5, &mentioned(alex(json!({"email": null}))), SOURCE).await;

    let published = published.lock().await.clone();
    let delivered: Vec<(i64, &str, &str)> = published
        .iter()
        .filter(|e| e["kind"] == "people.delivered")
        .map(|e| {
            let b = &e["body"];
            (b["eventId"].as_i64().unwrap(), b["route"].as_str().unwrap(), b["result"].as_str().unwrap())
        })
        .collect();
    assert_eq!(
        delivered,
        [(2, "email", "sent"), (3, "email", "sent"), (4, "email", "no_address"), (5, "email", "no_address")]
    );
    assert_eq!(published.iter().filter(|e| e["kind"] == "mail.no_address").count(), 1);
    for e in &published {
        assert!(!e.to_string().contains("alex@example.com"), "no address published: {e}");
    }
}

/// An email the control plane allowed (a page): queued once per key, sent with its images, and refused for an address
/// that bounced for good.
#[tokio::test]
async fn an_allowed_email_goes_once_with_its_images() {
    use base64::Engine;
    let d = tempfile::tempdir().unwrap();
    let section: crate::config::Section = serde_json::from_value(json!({
        "from": "Fleetlayer <fleet@example.com>", "provider": "smtp", "smtp": {"host": "smtp.example.com"},
        "manage_url": "https://signin.example.com/", "state_dir": d.path()}))
    .unwrap();
    let config = crate::config::Config::from_section(d.path(), section).unwrap();
    let (a, b) = tokio::io::duplex(1 << 16);
    let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
    let (peer, _) = fleetlayer_plugin::connect(ar, aw, Arc::new(FakeNode(Arc::new(Mutex::new(vec![])))));
    let (_node, _) = fleetlayer_plugin::connect(br, bw, Arc::new(FakeNode(Arc::new(Mutex::new(vec![])))));
    let sent = Arc::new(std::sync::Mutex::new(vec![]));
    let r = crate::Running {
        engine: Mutex::new(crate::engine::Engine::open(&config.state_dir, None, "https://signin.example.com/".into())),
        suppressed: Mutex::new(crate::engine::Suppressed::open(&config.state_dir)),
        outbox: Outbox::open(&config.state_dir).unwrap(),
        provider: Box::new(FakeProvider(sent.clone())),
        peer,
        problem: Mutex::new(None),
        refused: Mutex::new(None),
        node: "agents-mail".into(),
        people: None,
        per_person: Mutex::default(),
        config,
    };
    let s = fleetlayer_protocol::ext::MailSend {
        key: "page-41".into(),
        kind: "page".into(),
        person: "person:sam".into(),
        to: "sam@example.com".into(),
        subject: "Daily report".into(),
        text: "Shipped today".into(),
        html: "<p>Shipped today <img src=\"cid:a.jpg\"></p>".into(),
        inline: vec![fleetlayer_protocol::ext::MailInline {
            cid: "a.jpg".into(),
            content_type: "image/jpeg".into(),
            name: "a.jpg".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"jpeg"),
        }],
    };
    assert!(r.send(&s).await.unwrap().queued);
    assert!(r.send(&s).await.unwrap().queued, "the same key again: answered, not queued twice");
    r.round().await;
    let got = sent.lock().unwrap().clone();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((got[0].kind.as_str(), got[0].inline.len()), ("page", 1));
    let log = std::fs::read_to_string(d.path().join("sent.log")).unwrap();
    assert!(log.contains("page-41 page sent") && !log.contains("sam@"), "{log}");

    let bounce = json!({"channel": "mail-bounces", "kind": "postmark.bounce", "body": {"hard": true,
        "addressSha256": hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"sam@example.com")), "domain": "example.com"}});
    r.suppressed.lock().await.take(&bounce);
    let e = r.send(&fleetlayer_protocol::ext::MailSend { key: "page-42".into(), ..s }).await.unwrap_err();
    assert!(e.message.contains("bounced for good"), "{e:?}");
}
