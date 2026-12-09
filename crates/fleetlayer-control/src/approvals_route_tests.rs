//! Who a request goes to (sc-10116): a member's own requests go to her, not to every admin; a rule can send a kind of
//! request to the admins; a team's node's requests go to its members. Part of `devices`' tests, for their fixtures.

use super::tests::{bearer, node, sam};
use super::*;

const POLICY: &str = r#"version: 2
default: allow
owners:
  "*@shared": "team:family"
allow:
  - { who: "*", can: call, to: "tool:deploy@hub", confirm_sensitive: true }
ask:
  - { who: "*", can: call, to: "tool:deploy@*", for: 10m }
  - { who: "*", can: call, to: "tool:audit@*", for: 10m, approvers: admins }
"#;

/// Sam (a member) with a laptop and a device, Ada (an admin), Kim in team family, a shared node the team owns, a spare
/// node nobody owns, and one request of each kind filed through access control itself.
async fn household() -> (Arc<App>, String, String, String, String) {
    let (app, sam, sams_device) = sam().await;
    let invite = |handle: &'static str, role: &'static str, teams: Vec<String>| {
        let app = app.clone();
        async move {
            let i = crate::people::NewInvite { handle, role, teams: &teams, person: None };
            let code = crate::people::invite(&app.db, DEFAULT_TENANT, i, "admin").await.unwrap();
            crate::people::invite_redeem(&app.db, &code, crate::people::Redeemer::New { display_name: handle })
                .await
                .unwrap()
                .person
        }
    };
    crate::people::team_add(&app.db, DEFAULT_TENANT, "family", None, "admin").await.unwrap();
    let ada = invite("ada", "admin", vec![]).await;
    let kim = invite("kim", "member", vec!["family".into()]).await;
    node(&app.db, "shared", None).await;
    // Made after Ada joined: the tenant's first admin takes the nodes nobody owned then (billing).
    node(&app.db, "spare", None).await;
    let tenant = crate::people::Owner::Tenant(DEFAULT_TENANT.into()).stored();
    node(&app.db, "hub", Some(&tenant)).await;
    for pattern in ["*@laptop", "*@spare", "*@shared", "*@hub"] {
        crate::people::agent_admit(&app.db, DEFAULT_TENANT, pattern, "admin").await.unwrap();
    }
    crate::authz::store(&app.db, DEFAULT_TENANT, POLICY).await.unwrap();
    for (who, target) in [
        ("api@laptop", "tool:deploy@laptop"),
        ("api@laptop", "tool:audit@laptop"),
        ("invoices@spare", "tool:deploy@spare"),
        ("app@shared", "tool:deploy@shared"),
        ("api@laptop", "tool:deploy@hub"),
    ] {
        let e = crate::authz::check_why(&app, DEFAULT_TENANT, who, "call", target, None).await.unwrap_err();
        assert!(e.message.contains("approval"), "{who} -> {target}: {}", e.message);
    }
    (app, sam, sams_device, ada, kim)
}

fn to_of(v: &Value) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = v["approvals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["to"].as_str().unwrap().to_string(), a["mayDecide"] == true))
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn a_members_request_goes_to_her_and_not_to_an_admin() {
    let (app, sam, sams_device, ada, kim) = household().await;
    let delegate = db::add_token(&app.db, DEFAULT_TENANT, "dash", "delegate").await.unwrap();
    let as_person = |p: &str| {
        let mut h = bearer(&delegate);
        h.insert(crate::api::PERSON_HEADER, p.parse().unwrap());
        h
    };
    let list = async |h: HeaderMap| {
        crate::api::get_approvals(State(app.clone()), h, axum::extract::Query(Default::default())).await.unwrap().0
    };
    let deploy = |node: &str| format!("tool:deploy@{node}");
    let audit = "tool:audit@laptop".to_string();

    // Sam decides his own node's request; the audit one a rule sends to the admins he still reads (his agent asked).
    let v = list(as_person(&sam)).await;
    assert_eq!(to_of(&v), [(audit.clone(), false), (deploy("hub"), false), (deploy("laptop"), true)], "{v}");
    assert_eq!(to_of(&list(bearer(&sams_device)).await), to_of(&v), "his device reads the same");
    // Ada, an admin: what goes to nobody in particular (spare's) and what a rule sends to the admins; never Sam's
    // own or the family's.
    let v = list(as_person(&ada)).await;
    assert_eq!(to_of(&v), [(audit.clone(), true), (deploy("hub"), true), (deploy("spare"), true)], "{v}");
    // Kim, in the family team: the shared node's.
    assert_eq!(to_of(&list(as_person(&kim)).await), [(deploy("shared"), true)]);
    // The admin token still reads and decides everything.
    assert_eq!(list(bearer("admin-token")).await["approvals"].as_array().unwrap().len(), 5);

    let id_of = |v: &Value, to: &str| {
        v["approvals"].as_array().unwrap().iter().find(|a| a["to"] == to).unwrap()["id"].as_str().unwrap().to_string()
    };
    let all = list(bearer("admin-token")).await;
    let decide = |h: HeaderMap, id: String| {
        let app = app.clone();
        async move {
            let body: crate::api::ApprovalBody = serde_json::from_value(json!({"approve": true})).unwrap();
            crate::api::post_approval(State(app), h, axum::extract::Path(id), Json(body)).await
        }
    };
    // Ada can't decide Sam's, nor read it by ID; Sam can.
    let sams = id_of(&all, &deploy("laptop"));
    let e = decide(as_person(&ada), sams.clone()).await.unwrap_err();
    assert_eq!(e.0, StatusCode::FORBIDDEN, "{}", e.1);
    assert!(e.1.contains("person:sam's to decide"), "{}", e.1);
    let one = crate::api::get_approval(State(app.clone()), as_person(&ada), axum::extract::Path(sams.clone())).await;
    assert_eq!(one.unwrap_err().0, StatusCode::NOT_FOUND);
    let _ = decide(as_person(&sam), sams).await.unwrap();
    // Sam can't decide the one sent to the admins; Ada can.
    let audits = id_of(&all, &audit);
    assert_eq!(decide(as_person(&sam), audits.clone()).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let _ = decide(as_person(&ada), audits).await.unwrap();
    // A family member decides the team's node's; Sam, outside the team, doesn't.
    let shared = id_of(&all, &deploy("shared"));
    assert_eq!(decide(as_person(&sam), shared.clone()).await.unwrap_err().0, StatusCode::FORBIDDEN);
    let _ = decide(as_person(&kim), shared).await.unwrap();
}

#[tokio::test]
async fn an_admin_hears_only_the_requests_that_go_to_admins() {
    let (app, sam, _, ada, _) = household().await;
    let route_of = |to: &str| {
        let (app, to) = (app.clone(), to.to_string());
        async move {
            let all = crate::approvals::list(&app.db, DEFAULT_TENANT, true).await.unwrap();
            let a = all.iter().find(|a| a["to"] == to.as_str()).unwrap();
            crate::stepup::Route {
                owner: a["owner"].as_str().map(str::to_string),
                goes_to: a["goesTo"].as_str().map(str::to_string),
            }
        }
    };
    let laptop = route_of("tool:deploy@laptop").await;
    assert_eq!(laptop.goes_to.as_deref(), Some("person:sam"));
    // Push notifications follow the same rule.
    assert!(crate::api::decides_approval(&app, &sam, &laptop).await);
    assert!(!crate::api::decides_approval(&app, &ada, &laptop).await);
    // The tenant's own hub: the admins', though Sam's agent asked.
    assert_eq!(route_of("tool:deploy@hub").await.goes_to, None);
    let spare = route_of("tool:deploy@spare").await;
    assert_eq!(spare.goes_to, None, "nobody's node: the admins'");
    assert!(crate::api::decides_approval(&app, &ada, &spare).await);
    assert!(!crate::api::decides_approval(&app, &sam, &spare).await);
    // The event feed: Ada's shows spare's request, not Sam's.
    let delegate = db::add_token(&app.db, DEFAULT_TENANT, "dash", "delegate").await.unwrap();
    let mut h = bearer(&delegate);
    h.insert(crate::api::PERSON_HEADER, ada.parse().unwrap());
    // Refusals likewise: one between Sam's own sessions isn't an admin's to see; one that touches nobody's node is.
    crate::route::denied(&app, DEFAULT_TENANT, "api@laptop", "web@laptop", "message").await;
    crate::route::denied(&app, DEFAULT_TENANT, "api@laptop", "web@spare", "message").await;
    crate::route::denied(&app, DEFAULT_TENANT, "invoices@spare", "api@laptop", "message").await;
    let q = Query(serde_json::from_value(json!({"after": "0", "channel": "access"})).unwrap());
    let Json(v) = crate::api::get_events(State(app.clone()), h, q).await.unwrap();
    let asks: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "access.ask")
        .map(|e| e["body"]["to"].as_str().unwrap())
        .collect();
    assert!(asks.contains(&"tool:deploy@spare") && !asks.contains(&"tool:deploy@laptop"), "{v}");
    let denied: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "access.denied")
        .map(|e| e["subject"].as_str().unwrap())
        .collect();
    assert_eq!(denied, ["api@laptop -> web@spare", "invoices@spare -> api@laptop"], "{v}");
}

/// What an agent is told while its request waits (sc-10762): who decides it, and whether they can yet.
#[tokio::test]
async fn a_waiting_request_says_who_decides_it_and_whether_they_can() {
    let (app, sam, _, _, _) = household().await;
    let all = crate::approvals::list(&app.db, DEFAULT_TENANT, true).await.unwrap();
    let says = async |to: &str| {
        let id = all.iter().find(|a| a["to"] == to).unwrap()["id"].as_str().unwrap().to_string();
        let s = crate::approvals::waiting(&app, DEFAULT_TENANT, &id).await;
        assert!(s.starts_with(&format!("waiting for the person to approve request {id} (")), "{s}");
        s
    };
    let sams = says("tool:deploy@laptop").await;
    assert!(sams.contains("it's for sam to decide, and nobody who decides it has a device"), "{sams}");
    assert!(says("tool:audit@laptop").await.contains("it's for the fleet's admins to decide"));
    assert!(says("tool:deploy@shared").await.contains("it's for team family to decide"));

    // Once Sam has an approver key, the app's Approvals tab; no passkey page, as this plane has no sign-in service.
    sqlx::query(
        "INSERT INTO approver_keys (tenant, id, handle, person, name, node, sign_key, read_key, status, request, created_at)
         VALUES (?, 'ak_sam', 'sam', ?, 'phone', 'phone', 'k', 'k', 'active', 'ap_x', 0)",
    )
    .bind(DEFAULT_TENANT)
    .bind(&sam)
    .execute(&app.db)
    .await
    .unwrap();
    assert!(
        says("tool:deploy@laptop").await.ends_with("(it's for sam to decide, in the Fleetlayer app's Approvals tab)")
    );
    // The admins still have none.
    assert!(says("tool:audit@laptop").await.contains("nobody who decides it has a device"));
}
