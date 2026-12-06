//! Subscribing to channels on a plane with several people (sc-10255).

use super::tests::company;
use super::*;

/// sc-10255: on a plane with several people, a channel nobody owns (a repository's CI, a chat room, mail) is heard
/// by admins' agents, the tenant's own and agents on machines nobody owns (only an admin enrols one, sc-10305), and by
/// others only once `owners:` gives it to them or their team, or a rule allows it. Channels filtered per subscriber
/// stay open (session status; access and secrets, sc-10254), and a plane of one person is unchanged.
#[test]
fn a_channel_nobody_owns_is_for_admins_agents_on_a_shared_plane() {
    let p = Compiled::parse(
        "version: 2\ndefault: allow\nask: []\nowners:\n  \"channel:ci-eng\": team:eng\n  \"channel:matrix-david\": person:david\n",
    )
    .unwrap();
    let (fleet, mut tenant) = company(&["nathan", "david"]);
    if let Some(n) = tenant.people.get_mut("nathan") {
        n.role = "admin".into();
    }
    let scope = Some(Scope::new(&fleet, &tenant));
    let ok = |who: &str, target: &str| p.decide_in(scope, who, "subscribe", target, false).unwrap().allowed;
    for ch in ["channel:ci", "channel:matrix", "channel:mail"] {
        assert!(ok("api@nmac", ch), "an admin's agent: {ch}");
        assert!(!ok("api@dmac", ch), "a member's agent: {ch}");
        assert!(ok("-@bare", ch) && ok("api@bare", ch), "a machine nobody owns is an admin's (sc-10305): {ch}");
        let d = p.decide_in(scope, "api@dmac", "subscribe", ch, false).unwrap();
        assert!(d.because.iter().any(|b| b.contains("owners:")), "says how to open it: {:?}", d.because);
        assert!(ok("plugin:hooks@svc", ch), "the tenant's own: {ch}");
    }
    let people = p.decide_in(scope, "api@bare", "subscribe", "channel:people", false).unwrap();
    assert!(
        p.people_refusal(&people, "api@bare", "subscribe", "channel:people").is_some(),
        "people's events still take a rule naming the plugin"
    );
    for ch in ["channel:session.status", "channel:access", "channel:secrets"] {
        assert!(ok("api@dmac", ch), "filtered per subscriber, so open: {ch}");
    }
    assert!(ok("api@dmac", "channel:ci-eng") && ok("api@nmac", "channel:ci-eng"), "the team's channel, its members");
    assert!(ok("api@dmac", "channel:matrix-david"), "a person's own channel");
    assert!(!ok("api@nmac", "channel:matrix-david"), "not another person's, admin or not");
    // A rule opens one.
    let r = Compiled::parse(
        "version: 2\ndefault: allow\nask: []\nallow:\n  - { who: \"*@dmac\", can: subscribe, to: \"channel:ci\" }\n",
    )
    .unwrap();
    assert!(r.decide_in(scope, "api@dmac", "subscribe", "channel:ci", false).unwrap().allowed);
    // One person: as before.
    let (fleet, tenant) = company(&["nathan"]);
    let one = Some(Scope::new(&fleet, &tenant));
    assert!(p.decide_in(one, "api@nmac", "subscribe", "channel:ci", false).unwrap().allowed);
    assert!(p.decide_in(one, "-@bare", "subscribe", "channel:ci", false).unwrap().allowed);
}

/// sc-10307: on a plane with several people, a workload token (`service:workload/<aud>`, nobody's) goes by default to
/// the admins' machines, the tenant's and machines nobody owns (the admins'), never a member's: her node would get
/// tokens for any audience, OpenBao's included. A rule naming the audience gives her machine one; one person: as before.
#[test]
fn a_workload_token_is_for_admins_machines_on_a_shared_plane() {
    let p = Compiled::parse("version: 2\ndefault: allow\nask: []\n").unwrap();
    let (fleet, mut tenant) = company(&["nathan", "david"]);
    if let Some(n) = tenant.people.get_mut("nathan") {
        n.role = "admin".into();
    }
    let scope = Some(Scope::new(&fleet, &tenant));
    let ok = |p: &Compiled, who: &str, aud: &str| {
        p.decide_in(scope, who, "read", &format!("service:workload/{aud}"), false).unwrap().allowed
    };
    assert!(ok(&p, "-@nmac", "openbao-workload"), "an admin's machine");
    assert!(ok(&p, "-@bare", "openbao-workload"), "a machine nobody owns is the admins'");
    assert!(ok(&p, "-@svc", "openbao-workload"), "the tenant's machine");
    assert!(!ok(&p, "-@shared", "openbao-workload"), "a team's machine needs a rule too");
    assert!(!ok(&p, "-@dmac", "openbao-workload"), "a member's machine");
    let r = Compiled::parse(
        "version: 2\ndefault: allow\nask: []\nallow:\n  - { who: \"*@dmac\", can: read, to: \"service:workload/her-vault\" }\n",
    )
    .unwrap();
    assert!(ok(&r, "-@dmac", "her-vault"), "a rule naming the audience");
    assert!(!ok(&r, "-@dmac", "openbao-workload"), "only that audience");
    let (fleet, tenant) = company(&["nathan"]);
    let one = Some(Scope::new(&fleet, &tenant));
    for node in ["-@bare", "-@nmac", "-@shared"] {
        assert!(p.decide_in(one, node, "read", "service:workload/openbao-workload", false).unwrap().allowed, "{node}");
    }
}
