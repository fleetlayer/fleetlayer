//! Calls from signed-in people through the control plane (sc-10266): a person ends a lease only when the access
//! policy lets them close its holder's session, and sees what another person's leases claim only as an agent would.

use super::*;

#[tokio::test]
async fn a_person_ends_a_lease_only_when_they_may_close_its_holder() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "laptop", "online": true}, {"name": "hers", "online": true}],
        "sessions": [{"node": "laptop", "ended": null, "meta": {"tab": "a", "status": "working"}},
                     {"node": "laptop", "ended": null, "meta": {"tab": "b", "status": "working"}},
                     {"node": "hers", "ended": null, "meta": {"tab": "m", "status": "working"}}]});
    let a = authority(dir.path(), fake.clone()).await;
    let sock = a.paths.socket();
    let take = |who: &'static str, reason: &'static str| {
        let sock = sock.clone();
        async move {
            let args = json!({"kind": "build-server", "reason": reason});
            let got = crate::serve::ask(&sock, "acquire", Some(who), args, |_| {}).await.unwrap();
            got["lease"]["id"].as_u64().unwrap()
        }
    };
    let mine = take("a@laptop", "my build").await;
    let hers = take("m@hers", "her private build").await;
    *fake.unclosable.lock().unwrap() = vec!["m@hers".into()];
    *fake.unreadable.lock().unwrap() = vec!["m@hers".into()];
    // Only a person, and only the methods listed for people.
    let e = a.clone().person_call("a@laptop", "release", &json!({"id": mine})).await.unwrap_err();
    assert!(e.contains("only a person"), "{e}");
    let e = a.clone().person_call("person:nathan", "acquire", &json!({"kind": "build-server"})).await.unwrap_err();
    assert!(e.contains("can't call acquire"), "{e}");
    assert_eq!(runner::PERSON_METHODS, ["release", "show", "list", "turns"]);
    // Someone who may not close her session can't end her lease, and sees what it claims hidden.
    let e = a.clone().person_call("person:nathan", "release", &json!({"id": hers})).await.unwrap_err();
    assert!(e.contains("nathan may not end lease") && e.contains("m@hers"), "{e}");
    let shown = a.clone().person_call("person:nathan", "show", &json!({"id": hers})).await.unwrap();
    assert!(!shown.to_string().contains("her private build") && shown["lease"]["hidden"] == true, "{shown}");
    assert_eq!(shown["lease"]["holder"], "another person's session@hers", "a person never learns her session's name");
    let list = a.clone().person_call("person:nathan", "list", &json!({})).await.unwrap();
    assert!(!list.to_string().contains("her private build") && list.to_string().contains("my build"), "{list}");
    // A lease whose holder's session the person may close: ended, the holder told who, the next in line goes on.
    fake.sent.lock().unwrap().clear();
    let ended = a.clone().person_call("person:nathan", "release", &json!({"id": mine})).await.unwrap();
    assert_eq!(ended, json!({"ended": mine}));
    let asked = fake.close_asked.lock().unwrap().clone();
    assert!(asked.contains(&("person:nathan".to_string(), "a@laptop".to_string())), "{asked:?}");
    let gone = a.engine.lock().await.ended(mine).cloned().unwrap();
    assert_eq!(
        (gone.why, gone.by.as_deref(), gone.detail.as_deref()),
        (EndReason::EndedByPerson, Some("person:nathan"), Some("by nathan"))
    );
    let told = |f: &Fake| {
        f.sent
            .lock()
            .unwrap()
            .iter()
            .any(|(to, t)| to == "a@laptop" && t.contains("has ended: a person ended it (by nathan)"))
    };
    eventually(|| told(&fake)).await;
    let e = a.clone().person_call("person:nathan", "release", &json!({"id": mine})).await.unwrap_err();
    assert!(e.contains("already ended"), "{e}");
    let e = a.clone().person_call("person:nathan", "release", &json!({"id": 999})).await.unwrap_err();
    assert!(e.contains("no lease #999"), "{e}");
    // A waiting one is cancelled the same way: hers and b's hold both slots, a waits.
    take("b@laptop", "first").await;
    let waiter = {
        let sock = sock.clone();
        tokio::spawn(async move {
            let args = json!({"kind": "build-server", "reason": "third", "wait": true});
            crate::serve::ask(&sock, "acquire", Some("a@laptop"), args, |_| {}).await
        })
    };
    let waiting = || {
        let e = a.engine.try_lock();
        e.ok().and_then(|e| e.waiting("build-server").into_iter().find(|l| l.reason == "third").map(|l| l.id))
    };
    eventually(|| waiting().is_some()).await;
    let w = waiting().unwrap();
    a.clone().person_call("person:nathan", "release", &json!({"id": w})).await.unwrap();
    assert_eq!(a.engine.lock().await.ended(w).map(|e| e.why), Some(EndReason::EndedByPerson));
    let answer = waiter.await.unwrap();
    assert!(answer.is_err(), "its waiting caller hears it ended: {answer:?}");
}

/// Builds that take turns (sc-11020): a person's one tap adds a one-slot kind named after the machine and tells the
/// sessions working on its nodes; Stop takes it away; a kind the settings already have is never covered over.
#[tokio::test]
async fn a_person_makes_a_machines_builds_take_turns_and_stops_them() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    *fake.decisions.lock().unwrap() = vec![decision(true, "allowed")];
    *fake.fleet.lock().unwrap() = json!({"nodes": [{"name": "ci", "machine": "box", "online": true}, {"name": "laptop", "online": true}],
        "sessions": [{"node": "ci", "ended": null, "meta": {"tab": "a", "status": "working"}},
                     {"node": "ci", "ended": null, "meta": {"tab": "b", "status": "idle"}},
                     {"node": "laptop", "ended": null, "meta": {"tab": "c", "status": "working"}}]});
    let a = authority(dir.path(), fake.clone()).await;
    let on = a.clone().person_call("person:nathan", "turns", &json!({"machine": "box", "on": true})).await.unwrap();
    assert_eq!(on["changed"], true, "{on}");
    assert_eq!(a.settings.lock().await.kinds["box"].slots, Some(1));
    let sent = fake.sent.lock().unwrap().clone();
    let to: Vec<&str> = sent.iter().filter(|(_, t)| t.contains("lease run box")).map(|(to, _)| to.as_str()).collect();
    assert_eq!(to, ["a@ci"], "only the session working on the machine is told: {sent:?}");
    let marked = |f: &Fake| {
        f.readings.lock().unwrap().iter().any(|r| r.kind == "lease.kind" && r.key == "box" && r.data["turns"] == true)
    };
    eventually(|| marked(&fake)).await;
    let off = a.clone().person_call("person:nathan", "turns", &json!({"machine": "box", "on": false})).await.unwrap();
    assert_eq!(off["changed"], true, "{off}");
    assert!(!a.settings.lock().await.kinds.contains_key("box"));
    let e = a.clone().person_call("person:nathan", "turns", &json!({"machine": "build-server", "on": true})).await;
    assert!(e.unwrap_err().contains("already have a kind called build-server"));
}
