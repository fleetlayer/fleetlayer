//! Webhook endpoints' owners on a plane with several people (sc-10308).

use super::*;

fn acme<'a>(f: &'a Fleet) -> Scope<'a> {
    Scope::new(f, f.tenant("acme").unwrap())
}

/// sc-10308: a webhook endpoint is its owner node's owner's, so on a plane with several people another person's
/// agents don't read its settings and parser; one no node owns is the admins'.
#[test]
fn a_webhook_endpoint_is_its_nodes_owners() {
    let mut f = crate::directory::tests::example();
    f.set_node_owner("t_acme", "d-mac", Some(crate::people::Owner::Person("p_d".into())));
    f.tenants.iter_mut().find(|t| t.slug == "acme").unwrap().agents.extend(["*@d-mac".into(), "*@laptop".into()]);
    for (label, node) in [("sentry", Some("d-mac")), ("github", Some("laptop")), ("loose", None)] {
        f.endpoints.insert(("t_acme".into(), label.into()), node.map(str::to_string));
    }
    let s = Some(acme(&f));
    let p = Compiled::parse("version: 2\ndefault: allow\n").unwrap();
    assert_eq!(p.owner_of(s, "endpoint:sentry"), "person:d");
    assert_eq!(p.owner_of(s, "endpoint:loose"), "");
    let ok = |who: &str, to: &str| p.decide_in(s, who, "read", to, false).unwrap().allowed;
    // D is a member, A an admin, and laptop is A's.
    assert!(ok("work@d-mac", "endpoint:sentry"), "her own");
    assert!(!ok("work@d-mac", "endpoint:github"), "the admin's");
    assert!(!ok("work@d-mac", "endpoint:loose"), "nobody's: the admins'");
    assert!(ok("work@laptop", "endpoint:loose"));
    assert!(!ok("work@laptop", "endpoint:sentry"), "hers, not the admin's agents'");
    // `owners:` still says otherwise where it names one.
    let named = Compiled::parse("version: 2\ndefault: allow\nowners:\n  \"endpoint:loose\": person:d\n").unwrap();
    assert!(named.decide_in(s, "work@d-mac", "read", "endpoint:loose", false).unwrap().allowed);
    // A plane of one person: one no node owns is everyone's, as before.
    let mut one = f.clone();
    one.tenants.iter_mut().find(|t| t.slug == "acme").unwrap().people.retain(|h, _| h == "d");
    assert!(p.decide_in(Some(acme(&one)), "work@d-mac", "read", "endpoint:loose", false).unwrap().allowed);
}
