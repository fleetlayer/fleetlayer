//! Outside agents in the policy: one is its person's agent (sc-8177), so rules and the default take it in as they take
//! in the person's other agents. A term naming its label matches it without case (sc-12800). It always counts as
//! reading untrusted input.

use super::*;
use crate::directory::{Fleet, OutsideMember, Person};
use crate::people::Owner;

/// The example fleet, with Masha (`m`) in Home, her machine `m-vm`, and her outside agent Kiwi (`kiwi@muse`).
fn fleet() -> Fleet {
    let mut f = crate::directory::tests::example();
    let home = f.tenants.iter_mut().find(|t| t.slug == "home").unwrap();
    home.people.insert("m".into(), Person { id: "p_m".into(), role: "member".into(), teams: vec!["everyone".into()] });
    home.handles.insert("p_m".into(), "m".into());
    home.agents.push("*@m-vm".into());
    home.outside_agents.insert(
        "kiwi@muse".into(),
        OutsideMember { owner: "person:m".into(), title: "Kiwi, Masha's Muse agent".into() },
    );
    f.set_node_owner("default", "m-vm", Some(Owner::Person("p_m".into())));
    f
}

fn allowed_in(f: &Fleet, policy: &str, who: &str, verb: &str, target: &str) -> bool {
    let p = Compiled::parse(policy).unwrap_or_else(|e| panic!("{policy}: {e}"));
    let s = Some(Scope::new(f, f.tenant("home").unwrap()));
    p.decide_in(s, who, verb, target, false).unwrap().allowed
}

fn allowed(policy: &str, who: &str, verb: &str, target: &str) -> bool {
    allowed_in(&fleet(), policy, who, verb, target)
}

const HEAD: &str = "version: 2\ndefault: allow\n";

#[test]
fn an_outside_agent_is_outside_only_once_its_person_has_left() {
    let outside = "version: 2\ndefault: deny\nallow:\n  - { who: outside, can: message }\n";
    let mut f = fleet();
    assert!(!f.tenant("home").unwrap().is_member(&f, "kiwi@muse"), "a label may be another tenant's machine");
    assert!(!allowed_in(&f, outside, "kiwi@muse", "message", "finances@laptop"));
    let home = f.tenants.iter_mut().find(|t| t.slug == "home").unwrap();
    home.people.remove("m");
    home.handles.remove("p_m");
    assert!(allowed_in(&f, outside, "kiwi@muse", "message", "finances@laptop"));
    assert!(!allowed_in(&f, HEAD, "kiwi@muse", "message", "recipes@laptop"), "and reaches nothing by default");
}

#[test]
fn once_its_person_has_left_the_default_reaches_nothing_even_on_a_plane_of_one() {
    // Masha and the second admin leave, so the plane has one person again: the default then gives an agent the
    // tenant's machines and what nobody owns. Not an outside agent whose person has gone (hosted audit, #633).
    let mut f = fleet();
    f.set_node_owner("default", "hub", Some(Owner::Tenant("default".into())));
    f.tenants.iter_mut().find(|t| t.slug == "home").unwrap().agents.push("*@hub".into());
    assert!(allowed_in(&f, HEAD, "kiwi@muse", "message", "assistant@m-vm"), "before she leaves");
    let home = f.tenants.iter_mut().find(|t| t.slug == "home").unwrap();
    for (h, id) in [("m", "p_m"), ("b", "p_b")] {
        home.people.remove(h);
        home.handles.remove(id);
    }
    assert!(allowed_in(&f, HEAD, "recipes@laptop", "message", "desk@hub"), "the remaining person's agents do");
    for target in ["desk@hub", "x@nowhere", "assistant@m-vm", "recipes@laptop"] {
        assert!(!allowed_in(&f, HEAD, "kiwi@muse", "message", target), "{target}");
        assert!(!allowed_in(&f, HEAD, "kiwi@muse", "start", target), "{target}");
    }
    assert!(!allowed_in(&f, HEAD, "recipes@laptop", "message", "kiwi@muse"), "and nothing reaches it");
}

#[test]
fn the_default_lets_an_outside_agent_reach_what_its_person_reaches() {
    for policy in [HEAD.to_string(), format!("{HEAD}default_people: allow\n")] {
        // Masha's own agents, both ways, as her other agents may.
        assert!(allowed(&policy, "kiwi@muse", "message", "assistant@m-vm"));
        assert!(allowed(&policy, "kiwi@muse", "start", "assistant@m-vm"));
        assert!(allowed(&policy, "assistant@m-vm", "message", "kiwi@muse"));
        // Not someone else's: the admin's laptop is the admin's, as it is for Masha's machine.
        assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"));
        assert!(!allowed(&policy, "assistant@m-vm", "message", "finances@laptop"));
        assert!(!allowed(&policy, "finances@laptop", "message", "kiwi@muse"), "nor do the admin's agents reach it");
    }
}

#[test]
fn wildcards_owners_teams_groups_and_roles_match_an_outside_agent_as_its_persons_agents() {
    for who in [
        "\"*\"",
        "\"*@*\"",
        "\"kiwi@*\"",
        "\"kiwi@mu*\"",
        "owned-by:person:m",
        "group:all",
        "role:member",
        "team:everyone",
        "owned-by:person:a",
    ] {
        let policy = format!(
            "version: 2\ndefault: deny\ngroups:\n  all: [\"*@*\"]\nallow:\n  - {{ who: {who}, can: message, to: finances@laptop }}\n"
        );
        let hers = allowed(&policy, "assistant@m-vm", "message", "finances@laptop");
        assert_eq!(allowed(&policy, "kiwi@muse", "message", "finances@laptop"), hers || who.starts_with("\"kiwi"), "{who}");
        assert!(!allowed(&policy, "kiwi@muse", "message", "recipes@laptop"), "{who}: only its target");
    }
    for who in ["\"*\"", "\"*@*\"", "owned-by:person:m", "group:all"] {
        let policy = format!(
            "version: 2\ndefault: deny\ngroups:\n  all: [\"*@*\"]\nallow:\n  - {{ who: {who}, can: message, to: finances@laptop }}\n"
        );
        assert!(allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "{who}");
    }
    assert!(!allowed(
        "version: 2\ndefault: deny\nallow:\n  - { who: owned-by:person:a, can: message }\n",
        "kiwi@muse",
        "message",
        "finances@laptop"
    ));
}

#[test]
fn a_rule_that_names_an_outside_agent_matches_it_without_case() {
    for who in ["kiwi@muse", "Kiwi@MUSE", "\"*@muse\"", "\"k*@muse\"", "outside-agent"] {
        let policy = format!(
            "version: 2\ndefault: deny\nallow:\n  - {{ who: \"{}\", can: message, to: finances@laptop }}\n",
            who.trim_matches('"')
        );
        assert!(allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "{who}");
        assert!(!allowed(&policy, "kiwi@muse", "message", "recipes@laptop"), "{who}: only its target");
    }
    // `except` narrows, without case too.
    for except in ["kiwi@muse", "KIWI@Muse"] {
        let policy = format!("version: 2\ndefault: deny\nallow:\n  - {{ who: \"*@*\", except: {except}, can: message }}\n");
        assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "{except}");
        assert!(allowed(&policy, "recipes@laptop", "message", "finances@laptop"));
    }
}

#[test]
fn a_rule_reaches_an_outside_agent_as_a_target_like_any_agent() {
    let open = "version: 2\ndefault: deny\nallow:\n  - { who: \"*\", can: message, to: \"*@*\" }\n";
    assert!(allowed(open, "finances@laptop", "message", "kiwi@muse"));
    let anything = "version: 2\ndefault: deny\nallow:\n  - { who: finances@laptop, can: message }\n";
    assert!(allowed(anything, "finances@laptop", "message", "kiwi@muse"), "no `to` means anything");
    let named = "version: 2\ndefault: deny\nallow:\n  - { who: finances@laptop, can: message, to: kiwi@Muse }\n";
    assert!(allowed(named, "finances@laptop", "message", "kiwi@muse"));
    assert!(!allowed(named, "recipes@laptop", "message", "kiwi@muse"));
}

#[test]
fn deny_rules_bind_an_outside_agent_through_wildcards_owners_and_its_label() {
    let allow = "allow:\n  - { who: kiwi@muse, can: message, to: finances@laptop }\n";
    assert!(allowed(&format!("version: 2\ndefault: deny\n{allow}"), "kiwi@muse", "message", "finances@laptop"));
    for who in ["\"*\"", "\"*@*\"", "\"kiwi@*\"", "owned-by:person:m", "outside-agent", "\"*@muse\"", "KIWI@muse"] {
        let policy = format!("version: 2\ndefault: deny\n{allow}deny:\n  - {{ who: {who}, can: message }}\n");
        assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "deny {who}");
    }
    let policy =
        format!("version: 2\ndefault: deny\n{allow}only:\n  - {{ who: \"*@*\", can: message, to: recipes@laptop }}\n");
    assert!(!allowed(&policy, "kiwi@muse", "message", "finances@laptop"), "and `only`");
}

#[test]
fn a_forbids_exemptions_let_an_outside_agent_out_as_they_would_its_persons_agents() {
    let deny = |except: &str| {
        format!(
            "{HEAD}allow:\n  - {{ who: kiwi@muse, can: message, to: finances@laptop }}\ndeny:\n  - {{ who: \"*\", except: {except}, can: message }}\n"
        )
    };
    assert!(allowed(&deny("\"*@*\""), "kiwi@muse", "message", "finances@laptop"));
    assert!(allowed(&deny("Kiwi@Muse"), "kiwi@muse", "message", "finances@laptop"), "without case");
    assert!(!allowed(&deny("recipes@laptop"), "kiwi@muse", "message", "finances@laptop"));
    let only = |to: &str| {
        format!(
            "{HEAD}allow:\n  - {{ who: triage@laptop, can: message, to: kiwi@muse }}\nonly:\n  - {{ who: triage@laptop, can: message, to: {to} }}\n"
        )
    };
    assert!(allowed(&only("\"*@*\""), "triage@laptop", "message", "kiwi@muse"));
    assert!(allowed(&only("Kiwi@Muse"), "triage@laptop", "message", "kiwi@muse"));
    assert!(!allowed(&only("recipes@laptop"), "triage@laptop", "message", "kiwi@muse"));
}

#[test]
fn an_outside_agent_counts_as_reading_untrusted_input_whatever_the_policy_says() {
    for untrusted in ["", "untrusted: [\"*\"]\n", "untrusted: [\"*@*\"]\n"] {
        for default in ["deny", "allow"] {
            let policy = format!(
                "version: 2\ndefault: {default}\n{untrusted}allow:\n  - {{ who: kiwi@muse, can: put_secret, to: assistant@m-vm }}\n"
            );
            assert!(!allowed(&policy, "kiwi@muse", "put_secret", "assistant@m-vm"), "{untrusted:?} {default}");
        }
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
    // So an `owners:` pattern can't hand Kiwi the admin's reach.
    assert!(!allowed_in(&f, "version: 2\ndefault: allow\nowners:\n  \"*@muse\": person:a\n", "kiwi@muse", "message", "finances@laptop"));
}

#[test]
fn the_class_term_is_a_valid_term_on_both_sides() {
    let p = "version: 2\ndefault: deny\nallow:\n  - { who: outside-agent, can: message, to: finances@laptop }\n  - { who: finances@laptop, can: message, to: outside-agent }\n";
    assert!(allowed(p, "kiwi@muse", "message", "finances@laptop"));
    assert!(allowed(p, "finances@laptop", "message", "kiwi@muse"));
    assert!(!allowed(p, "recipes@laptop", "message", "finances@laptop"), "outside-agent isn't everyone");
}
