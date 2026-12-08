//! The split decision, checked every way it can go for a small fleet (sc-10590, `docs/internals.md`, "Rules for single
//! sessions"): for every policy of up to two rules for single sessions over two nodes and their tabs, both defaults,
//! and every message between their sessions, reply or not, the control plane's reading (by node, with names sealed)
//! and the receiving node's check (`fleetlayer_protocol::session_rules::decide`) together give exactly what the policy
//! decides with every tab in the clear; and the plane's hard reading, used where no node checks, never allows what the
//! policy refuses.

use fleetlayer_protocol::session_rules::{Facts, decide};

use super::Sealed;
use crate::directory::{Fleet, Tenant};
use crate::policy::{Compiled, Scope};

/// A session: its tab, its node, and its ID.
type Session = (&'static str, &'static str, &'static str);

const SESSIONS: [Session; 4] = [("x", "b", "1"), ("y", "b", "2"), ("x", "h", "3"), ("y", "h", "4")];
const WHO: [&str; 4] = ["x@b", "*@b", "*", "x@*"];
const TO: [Option<&str>; 4] = [None, Some("x@h"), Some("*@h"), Some("x@*")];
const EXCEPT: [Option<&str>; 2] = [None, Some("x@b")];

fn rules() -> Vec<(&'static str, String)> {
    let mut out = vec![];
    for kind in ["deny", "only", "allow"] {
        for who in WHO {
            for to in TO {
                for except in EXCEPT {
                    let mut r = format!("{{ who: \"{who}\", can: message");
                    if let Some(t) = to {
                        r.push_str(&format!(", to: [\"{t}\"]"));
                    }
                    if let Some(e) = except {
                        r.push_str(&format!(", except: [\"{e}\"]"));
                    }
                    r.push_str(" }");
                    out.push((kind, r));
                }
            }
        }
    }
    out
}

fn policy(default: &str, rules: &[&(&str, String)]) -> String {
    let mut text = format!("version: 2\ndefault: {default}\nask: []\n");
    for kind in ["deny", "only", "allow"] {
        let of: Vec<&String> = rules.iter().filter(|(k, _)| *k == kind).map(|(_, r)| r).collect();
        if !of.is_empty() {
            text.push_str(&format!("{kind}:\n"));
            for r in of {
                text.push_str(&format!("  - {r}\n"));
            }
        }
    }
    text
}

fn clear((tab, node, _): Session) -> String {
    format!("{tab}@{node}")
}

fn by_id((_, node, id): Session) -> String {
    format!("{id}@{node}")
}

/// One policy, every message: the split agrees with the clear decision, and the hard reading is never looser.
fn check(text: &str, fleet: &Fleet, tenant: &Tenant) {
    let p = Compiled::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    let clear_scope = Scope { sealed: Sealed::Nodes(&[]), ..Scope::new(fleet, tenant) };
    let sealed = Scope { sealed: Sealed::Nodes(&["b", "h"]), ..Scope::new(fleet, tenant) };
    let allowed = |scope: Scope, who: &str, to: &str, reply: bool| {
        p.decide_in(Some(scope), who, "message", to, reply).unwrap_or_else(|e| panic!("{text}: {e}")).allowed
    };
    for from in SESSIONS {
        for to in SESSIONS {
            if from.1 == to.1 {
                continue; // a node's own sessions are delivered to without the policy
            }
            for reply in [false, true] {
                let truth = allowed(clear_scope, &clear(from), &clear(to), reply);
                let (who, target) = (by_id(from), by_id(to));
                let plane = allowed(sealed, &who, &target, reply);
                let strict = allowed(Scope { strict: true, ..sealed }, &who, &target, reply);
                let hard = allowed(Scope { hard: true, ..sealed }, &who, &target, reply);
                let facts = Facts { reply, needs_allow: !strict };
                let node = decide(&p.sessions, &[clear(from), who.clone()], &[clear(to), target.clone()], facts, 0);
                let split = plane && node.is_ok();
                assert_eq!(
                    split,
                    truth,
                    "{text}\n{} -> {} (reply {reply}): control plane {plane}, strict {strict}, node {node:?}",
                    clear(from),
                    clear(to)
                );
                assert!(!hard || truth, "{text}\n{} -> {}: the hard reading allowed it", clear(from), clear(to));
            }
        }
    }
}

#[test]
fn the_plane_and_the_receiving_node_together_decide_as_the_policy_does_with_tabs_in_view() {
    let fleet = Fleet::default();
    let tenant = Tenant { id: "default".into(), slug: "home".into(), ..Default::default() };
    let all = rules();
    for default in ["allow", "deny"] {
        check(&policy(default, &[]), &fleet, &tenant);
        for (i, a) in all.iter().enumerate() {
            check(&policy(default, &[a]), &fleet, &tenant);
            for b in &all[i..] {
                check(&policy(default, &[a, b]), &fleet, &tenant);
            }
        }
    }
}

#[test]
fn rules_for_single_sessions_are_read_by_where_each_pattern_sits() {
    use fleetlayer_protocol::session_rules::extract;
    let p = Compiled::parse(
        "version: 2\ndefault: allow\nask: []\ndeny:\n  - { who: \"*@b\", except: [\"ci@b\"], can: message, to: \"*@h\" }\n",
    )
    .unwrap();
    assert_eq!(p.sessions, extract(&serde_json::to_value(&p.file).unwrap()).unwrap());
    let fleet = Fleet::default();
    let tenant = Tenant { id: "default".into(), slug: "home".into(), ..Default::default() };
    let sealed = Scope { sealed: Sealed::Nodes(&["b", "h"]), ..Scope::new(&fleet, &tenant) };
    // A deny's except counts as every session: the plane refuses nobody it might spare, and leaves it to the node.
    let d = p.decide_in(Some(sealed), "1@b", "message", "3@h", false).unwrap();
    assert!(d.allowed, "{:?}", d.because);
    // Read hard, as where no node checks: refused.
    assert!(
        p.decide_in(Some(Scope { hard: true, ..sealed }), "1@b", "message", "3@h", false)
            .unwrap()
            .because
            .iter()
            .any(|b| b.starts_with("deny[0]"))
    );
}

#[tokio::test]
async fn with_names_sealed_a_policy_holds_rules_for_single_sessions_only_once_an_admin_signed_it() {
    use fleetlayer_plane::envelope::EdSigner;
    use fleetlayer_plane::policy::{Draft, SignedPolicy};

    use crate::authz::{record_node_sealing, store};
    use crate::browser_keys::tests::{ed, now, planted};

    let (app, root) = planted().await;
    let db = &app.db;
    let admin = EdSigner::new(ed(1).0);
    let a = "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: message, to: secret@home }\n";
    store(db, "default", a).await.expect("names aren't sealed yet: the control plane reads the tabs itself");
    record_node_sealing(db, "default", "home", true).await.unwrap();
    let e = store(db, "default", a).await.unwrap_err().to_string();
    assert!(e.contains("deny[0]") && e.contains("sign-policy"), "{e}");
    assert!(crate::signed_policy::newest(db, "default").await.unwrap().is_none());

    let d = Draft { root: &root, tenant: "default", version: 1, prev: None, at: now(), root_version: 1, policy: a };
    let v1 = SignedPolicy::make(&d, &admin).unwrap();
    crate::signed_policy::accept(db, &v1, now())
        .await
        .expect("signed, the control plane holds it while names are sealed");
    assert_eq!(crate::signed_policy::newest(db, "default").await.unwrap(), Some(v1));
    assert!(!Compiled::parse(&crate::authz::effective(db, "default").await.unwrap().0).unwrap().sessions.is_empty());
}
