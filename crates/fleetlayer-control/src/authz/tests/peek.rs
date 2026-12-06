//! A node's plugin only looking at what someone may do with a session (`link/access_check` with `peek`): an agent's
//! read of another session (sc-10309), and a person's read or close of one (sc-10266), each a yes or no that files
//! nothing.

use super::*;

#[tokio::test]
async fn a_node_looks_at_whether_an_agent_may_read_another_session() {
    let (app, acme) = example().await;
    let ask = |who: &str, to: &str, peek: bool| fleetlayer_protocol::link::AccessCheck {
        tenant: "acme".into(),
        who: who.into(),
        can: "read".into(),
        to: to.into(),
        why: None,
        peek,
    };
    let text = "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"*@laptop\", can: read, to: \"*@web\" }\n";
    store(&app.db, &acme, text).await.unwrap();
    people::agent_admit(&app.db, &acme, "ops@web", "admin").await.unwrap();
    // The leases plugin's question (sc-10309): only looked at, a yes or no.
    assert!(access_check(&app, "web", &ask("billing@laptop", "ops@web", true)).await.unwrap().allowed);
    assert!(!access_check(&app, "web", &ask("ops@web", "billing@laptop", true)).await.unwrap().allowed);
    // Not looked at: refused, from the node the agent is on as from any other.
    let e = access_check(&app, "web", &ask("billing@laptop", "ops@web", false)).await.unwrap_err();
    assert!(e.message.contains("only with peek"), "{}", e.message);
    let e = access_check(&app, "web", &ask("ops@web", "billing@laptop", false)).await.unwrap_err();
    assert!(e.message.contains("only looked at"), "{}", e.message);
    assert!(crate::approvals::list(&app.db, &acme, false).await.unwrap().is_empty(), "looking files nothing");
}

/// The leases plugin's questions about a person (sc-10266): may they read or close this session (or the node's own
/// `-@<node>`)? Named by ID or as `person:<handle>`; yes on their own, no on another person's, only looked at, and
/// nothing filed.
#[tokio::test]
async fn a_node_looks_at_whether_a_person_may_read_or_close_a_session() {
    let (app, _) = example().await;
    let db = &app.db;
    let b = {
        let i = NewInvite { handle: "b", role: "member", teams: &[], person: None };
        let code = people::invite(db, "default", i, "admin").await.unwrap();
        people::invite_redeem(db, &code, Redeemer::New { display_name: "b" }).await.unwrap().person
    };
    crate::db::enrol(db, "default", "desk").await.unwrap();
    people::node_owner(db, "default", "desk", Some(&Owner::Person(b.clone())), "admin", "default").await.unwrap();
    people::agent_admit(db, "default", "notes@desk", "admin").await.unwrap();
    // The leases plugin's node asks.
    people::agent_admit(db, "default", "-@laptop", "admin").await.unwrap();
    let ask = |who: &str, can: &str, to: &str, peek: bool| fleetlayer_protocol::link::AccessCheck {
        tenant: "default".into(),
        who: who.into(),
        can: can.into(),
        to: to.into(),
        why: None,
        peek,
    };
    let allowed = |who: &'static str, can: &'static str, to: &'static str| {
        let app = &app;
        async move { access_check(app, "laptop", &ask(who, can, to, true)).await.unwrap().allowed }
    };
    for can in ["read", "close"] {
        assert!(allowed("person:b", can, "notes@desk").await, "{can} on her own session");
        assert!(allowed("person:b", can, "-@desk").await, "{can} on her own machine");
        assert!(!allowed("person:b", can, "recipes@laptop").await, "{can} on another person's session");
        assert!(!allowed("person:b", can, "-@laptop").await, "{can} on another person's machine");
        assert!(allowed("person:a", can, "recipes@laptop").await, "{can} on his own session");
    }
    // Named by ID too.
    assert!(access_check(&app, "laptop", &ask(&b, "close", "notes@desk", true)).await.unwrap().allowed);
    // Only looked at, and someone who isn't a member is no person here.
    let e = access_check(&app, "laptop", &ask("person:b", "close", "notes@desk", false)).await.unwrap_err();
    assert!(e.message.contains("only looked at"), "{}", e.message);
    assert!(access_check(&app, "laptop", &ask("person:nobody", "close", "notes@desk", true)).await.is_err());
    assert!(crate::approvals::list(db, "default", false).await.unwrap().is_empty(), "looking files nothing");
}
