//! Outside agents in the policy (sc-12800): permits take one in only where a rule names it; forbids, `untrusted:` and
//! limits bind it as they bind anyone.

use super::*;
use crate::directory::{Fleet, OutsideMember, Person};

/// The example fleet, with Masha in Home and her outside agent Kiwi (`kiwi@muse`).
fn fleet() -> Fleet {
    let mut f = crate::directory::tests::example();
    let home = f.tenants.iter_mut().find(|t| t.slug == "home").unwrap();
    home.people.insert("m".into(), Person { id: "p_m".into(), role: "member".into(), teams: vec!["everyone".into()] });
    home.handles.insert("p_m".into(), "m".into());
    home.outside_agents.insert(
        "kiwi@muse".into(),
        OutsideMember { owner: "person:m".into(), title: "Kiwi, Masha's Muse agent".into() },
    );
    f
}

fn allowed(policy: &str, who: &str, verb: &str, target: &str) -> bool {
    let f = fleet();
    let p = Compiled::parse(policy).unwrap_or_else(|e| panic!("{policy}: {e}"));
    let s = Some(Scope::new(&f, f.tenant("home").unwrap()));
    p.decide_in(s, who, verb, target, false).unwrap().allowed
}

const HEAD: &str = "version: 2\ndefault: allow\n";

#[test]
fn an_outside_agent_is_never_a_member_even_where_every_agent_is_admitted() {
    let mut f = fleet();
    let home = f.tenants.iter_mut().find(|t| t.slug == "home").unwrap();
    home.agents.push("*@*".into());
    let home = f.tenant("home").unwrap();
    assert!(home.outside_agent("Kiwi@Muse").is_some());
    assert!(!home.is_member(&f, "kiwi@muse"));
    assert!(home.is_member(&f, "recipes@laptop"));
}

#[test]
fn the_default_lets_an_outside_agent_reach_nothing_and_nothing_reach_it() {
    for policy in [HEAD.to_string(), format!("{HEAD}default_people: allow\n")] {
        assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"));
        assert!(!allowed(&policy, "kiwi@muse", "read", "channel:ledger"));
        assert!(!allowed(&policy, "kiwi@muse", "use_tool", "tool:shell@laptop"));
        assert!(!allowed(&policy, "finances@laptop", "message", "kiwi@muse"), "writing to it first takes a rule");
        // The same requests from one of the tenant's own agents are allowed: the default is allow.
        assert!(allowed(&policy, "recipes@laptop", "message", "finances@laptop"));
    }
}

#[test]
fn wildcards_owners_teams_groups_and_outside_never_take_in_an_outside_agent() {
    for who in
        ["\"*\"", "\"*@*\"", "\"kiwi@*\"", "\"kiwi@mu*\"", "owned-by:person:m", "outside", "group:all", "role:member"]
    {
        let policy = format!(
            "version: 2\ndefault: deny\ngroups:\n  all: [\"*@*\"]\nallow:\n  - {{ who: {who}, can: [message, read, use_tool] }}\n"
        );
        assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "{who}");
        assert!(!allowed(&policy, "kiwi@muse", "use_tool", "tool:shell@laptop"), "{who}");
    }
    // The same `*@*` rule still lets the tenant's own agents in.
    let policy = "version: 2\ndefault: deny\nallow:\n  - { who: \"*@*\", can: message }\n";
    assert!(allowed(policy, "recipes@laptop", "message", "finances@laptop"));
}

#[test]
fn a_rule_that_names_an_outside_agent_lets_it_in_without_case() {
    for who in ["kiwi@muse", "Kiwi@MUSE", "\"*@muse\"", "\"k*@muse\"", "outside-agent"] {
        let policy = format!(
            "version: 2\ndefault: deny\nallow:\n  - {{ who: \"{}\", can: message, to: finances@laptop }}\n",
            who.trim_matches('"')
        );
        assert!(allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "{who}");
        assert!(!allowed(&policy, "kiwi@muse", "message", "recipes@laptop"), "{who}: only its target");
    }
    // `except` still narrows.
    let policy = "version: 2\ndefault: deny\nallow:\n  - { who: \"*@muse\", except: kiwi@muse, can: message }\n";
    assert!(!allowed(policy, "kiwi@muse", "message", "finances@laptop"));
}

#[test]
fn writing_to_an_outside_agent_takes_a_rule_that_names_it_as_the_target() {
    let open = "version: 2\ndefault: deny\nallow:\n  - { who: \"*\", can: message }\n  - { who: \"*\", can: message, to: \"*@*\" }\n";
    assert!(!allowed(open, "finances@laptop", "message", "kiwi@muse"));
    assert!(allowed(open, "finances@laptop", "message", "recipes@laptop"));
    let named = "version: 2\ndefault: deny\nallow:\n  - { who: finances@laptop, can: message, to: kiwi@Muse }\n";
    assert!(allowed(named, "finances@laptop", "message", "kiwi@muse"));
    assert!(!allowed(named, "recipes@laptop", "message", "kiwi@muse"));
}

#[test]
fn deny_rules_bind_an_outside_agent_through_wildcards_owners_and_outside() {
    let allow = "allow:\n  - { who: kiwi@muse, can: message, to: finances@laptop }\n";
    assert!(allowed(&format!("version: 2\ndefault: deny\n{allow}"), "kiwi@muse", "message", "finances@laptop"));
    for who in ["\"*\"", "\"*@*\"", "\"kiwi@*\"", "owned-by:person:m", "outside", "outside-agent", "\"*@muse\""] {
        let policy = format!("version: 2\ndefault: deny\n{allow}deny:\n  - {{ who: {who}, can: message }}\n");
        assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "deny {who}");
    }
    // And `only`.
    let policy =
        format!("version: 2\ndefault: deny\n{allow}only:\n  - {{ who: \"*@*\", can: message, to: recipes@laptop }}\n");
    assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"));
}

#[test]
fn an_outside_agent_counts_as_reading_untrusted_input_whatever_the_policy_says() {
    for untrusted in ["", "untrusted: [\"*\"]\n", "untrusted: [\"*@*\"]\n"] {
        let policy = format!(
            "version: 2\ndefault: deny\n{untrusted}allow:\n  - {{ who: kiwi@muse, can: put_secret, to: finances@laptop }}\n"
        );
        assert!(!allowed(&policy, "kiwi@muse", "put_secret", "finances@laptop"), "{untrusted:?}");
    }
}

#[test]
fn an_outside_agents_owner_is_its_records_never_an_owners_pattern() {
    let f = fleet();
    let p = Compiled::parse("version: 2\ndefault: allow\nowners:\n  \"*@muse\": person:a\n").unwrap();
    let s = Some(Scope::new(&f, f.tenant("home").unwrap()));
    assert_eq!(p.owner_of(s, "kiwi@muse"), "person:m");
    assert_eq!(p.owner_of(s, "Kiwi@Muse"), "person:m");
    assert_eq!(p.owner_of(s, "other@muse"), "person:a", "not an outside agent: the pattern decides");
}

#[test]
fn the_class_term_is_a_valid_term_on_both_sides() {
    let p = "version: 2\ndefault: deny\nallow:\n  - { who: outside-agent, can: message, to: finances@laptop }\n  - { who: finances@laptop, can: message, to: outside-agent }\n";
    assert!(allowed(p, "kiwi@muse", "message", "finances@laptop"));
    assert!(allowed(p, "finances@laptop", "message", "kiwi@muse"));
    assert!(!allowed(p, "recipes@laptop", "message", "finances@laptop"), "outside-agent isn't everyone");
}

#[test]
fn a_wildcard_in_a_forbids_exemptions_never_lets_an_outside_agent_out() {
    // A deny's `except:` exempts an outside agent only where it names one.
    let deny = |except: &str| {
        format!(
            "{HEAD}allow:\n  - {{ who: kiwi@muse, can: message, to: finances@laptop }}\ndeny:\n  - {{ who: \"*\", except: {except}, can: message }}\n"
        )
    };
    assert!(!allowed(&deny("\"*@*\""), "kiwi@muse", "message", "finances@laptop"));
    assert!(allowed(&deny("\"*@*\""), "recipes@laptop", "message", "finances@laptop"), "its own agents are exempt");
    assert!(allowed(&deny("\"*@muse\""), "kiwi@muse", "message", "finances@laptop"), "naming it exempts it");
    // An only's `to:` is its exemption list too: `*@*` there doesn't let triage reach kiwi@muse.
    let only = |to: &str| {
        format!(
            "{HEAD}allow:\n  - {{ who: triage@laptop, can: message, to: kiwi@muse }}\nonly:\n  - {{ who: triage@laptop, can: message, to: {to} }}\n"
        )
    };
    assert!(!allowed(&only("\"*@*\""), "triage@laptop", "message", "kiwi@muse"));
    assert!(allowed(&only("\"*@*\""), "triage@laptop", "message", "finances@laptop"));
    assert!(allowed(&only("Kiwi@Muse"), "triage@laptop", "message", "kiwi@muse"), "naming it lets it through");
    // A deny that names it binds it without case.
    let named = format!(
        "{HEAD}allow:\n  - {{ who: kiwi@muse, can: message, to: finances@laptop }}\ndeny:\n  - {{ who: KIWI@muse, can: message }}\n"
    );
    assert!(!allowed(&named, "kiwi@muse", "message", "finances@laptop"));
}
