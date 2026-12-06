use super::*;
use crate::db::{self, DEFAULT_TENANT as T};

fn ask(scope: Option<&str>, icon: Option<Value>) -> l::Icon {
    l::Icon {
        caller: "web".into(),
        caller_session_id: Some("s1".into()),
        scope: scope.map(str::to_string),
        clear: scope.is_some() && icon.is_none(),
        icon,
        ..Default::default()
    }
}

#[test]
fn icons_are_one_kind_with_a_colour_if_wanted() {
    assert_eq!(
        clean(&json!({"icon": "rocket", "colour": "#AA00ff"})).unwrap(),
        json!({"icon": "rocket", "colour": "#aa00ff"})
    );
    assert_eq!(clean(&json!({"site": "Example.com"})).unwrap(), json!({"site": "example.com"}));
    assert!(clean(&json!({"icon": "rocket", "text": "R"})).is_err(), "one kind");
    assert!(clean(&json!({"picture": "http://example.com/logo.png"})).is_err(), "https only");
    assert!(clean(&json!({"picture": "https://example.com/logo.png?v=2"})).is_ok());
    for bad in
        ["https://10.0.0.1/x.png", "https://user:pw@example.com/x", "https://example.com/\"><x", "https://localhost/x"]
    {
        assert!(clean(&json!({"picture": bad})).is_err(), "{bad}");
    }
    assert!(clean(&json!({"site": "192.168.1.1"})).is_err(), "never an address");
    assert!(clean(&json!({"site": "10.0.0.0x1"})).is_err(), "nor one a URL parser reads as an address");
    assert!(clean(&json!({"text": "a\u{202E}"})).is_err(), "no invisible marks");
    assert!(clean(&json!({"text": "abc"})).is_err());
    assert!(clean(&json!({"icon": "Rocket!"})).is_err());
    assert!(clean(&json!({"icon": "x", "colour": "red"})).is_err());
}

/// A session's own rule beats the deepest folder on its node, which beats its project's; a folder rule on another
/// node, or a sibling folder that shares a prefix, doesn't match.
#[test]
fn the_most_specific_rule_wins() {
    let r = |scope: &str, icon: &str| (scope.to_string(), json!({"icon": icon}), "x".to_string());
    let rules = vec![
        r("project:Site@laptop", "globe"),
        r("folder:~/code@laptop", "code"),
        r("folder:~/code/site@laptop", "rocket"),
        r("folder:~/code/site@desk", "desk"),
        r("session:s9@laptop", "star"),
    ];
    let s = |id: &str, cwd: &str| json!({"sessionId": id, "cwd": cwd, "meta": {"project": "site"}});
    let icon = |node: &str, s: Value| icon_for(&rules, node, &s).map(|i| i["icon"].as_str().unwrap().to_string());
    assert_eq!(icon("laptop", s("s1", "~/code/site/app")).as_deref(), Some("rocket"));
    assert_eq!(icon("laptop", s("s1", "~/code/sites")).as_deref(), Some("code"), "~/code/site isn't ~/code/sites");
    assert_eq!(icon("laptop", s("s9", "~/code/site")).as_deref(), Some("star"));
    assert_eq!(icon("laptop", s("s2", "/srv/other")).as_deref(), Some("globe"), "its project, outside every folder");
    assert_eq!(icon("pi", s("s1", "/srv/other")), None, "a project's rule is one node's");
    assert_eq!(icon("laptop", s("s1", "/home/sam/code/site/x")).as_deref(), Some("rocket"), "~ is any home");
    assert_eq!(icon("laptop", s("s1", "/Users/sam/code")).as_deref(), Some("code"));
    assert_eq!(icon("pi", json!({"sessionId": "s1", "cwd": "/tmp"})), None);
}

/// A session sets rules on its own node and for its own project without asking; a folder on another node needs
/// `close` there, and a project with no session on its node is refused. The fleet shows the icon, and clearing it
/// takes it away.
#[tokio::test]
async fn an_agent_sets_rules_its_node_may_and_the_fleet_shows_them() {
    let app = crate::peers::tests::app().await;
    for n in ["laptop", "desk"] {
        db::enrol(&app.db, T, n).await.unwrap();
        crate::people::agent_admit(&app.db, T, &format!("*@{n}"), "admin").await.unwrap();
    }
    crate::authz::store(&app.db, T, "version: 2\ndefault: deny\n").await.unwrap();
    let s = json!({"sessionId": "s1", "cwd": "~/code/site", "meta": {"tab": "web", "running": true, "project": "Site"}, "ended": null});
    db::replace_sessions(&app.db, T, "laptop", &[s]).await.unwrap();

    let v = from_agent(&app, T, "laptop", ask(Some("project:site"), Some(json!({"icon": "globe"})))).await.unwrap();
    assert_eq!(v["rules"][0]["scope"], "project:site@laptop");
    let fleet = crate::api::fleet(&app, T).await.unwrap();
    assert_eq!(fleet["sessions"][0]["icon"], json!({"icon": "globe"}));

    // A folder rule is more specific (pictures are fetched: icon_images's tests).
    let logo = json!({"text": "S", "colour": "#2f9e44"});
    from_agent(&app, T, "laptop", ask(Some("folder:~/code/site/"), Some(logo.clone()))).await.unwrap();
    let fleet = crate::api::fleet(&app, T).await.unwrap();
    assert_eq!(fleet["sessions"][0]["icon"], logo);

    let e = from_agent(&app, T, "laptop", ask(Some("folder:~/x@desk"), Some(json!({"icon": "x"})))).await.unwrap_err();
    assert_eq!(e.code, fleetlayer_protocol::rpc::code::REFUSED, "{e:?}");
    let e = from_agent(&app, T, "laptop", ask(Some("project:Other"), Some(json!({"icon": "x"})))).await.unwrap_err();
    assert!(e.message.contains("no session on laptop is under Other"), "{e:?}");

    // Another node's rules aren't listed to a caller that may not see them.
    sqlx::query("INSERT INTO icon_rules (tenant, scope, icon, set_by, updated_at) VALUES (?, 'folder:/srv@desk', '{}', 'x@desk', 0)")
        .bind(T)
        .execute(&app.db)
        .await
        .unwrap();
    let v = from_agent(&app, T, "laptop", ask(Some("folder:~/code/site"), None)).await.unwrap();
    assert_eq!(v["rules"].as_array().unwrap().len(), 1, "{v}");
    let fleet = crate::api::fleet(&app, T).await.unwrap();
    assert_eq!(fleet["sessions"][0]["icon"], json!({"icon": "globe"}));
}
