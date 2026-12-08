//! Rules for single sessions while names are sealed (sc-10590, `docs/envelopes.md`, "Rules for single sessions").
//!
//! With names sealed the control plane never reads a session's tab, so it can't check a rule such as
//! `only: [{who: worker@build, can: message, to: [review@home]}]` alone. It checks each rule's node part, and the node a
//! message goes to, which opens both sessions' tabs from the sealed address, checks the rest against the rules an admin
//! signed. This module is the part both sides share: which rules can be split that way ([`extract`], the same on the
//! control plane, the command line that signs them and in tests) and how the receiving node decides ([`decide`],
//! [`limits`]).
//!
//! A rule qualifies when it's a `deny`, `only` or `allow` rule for `message` alone, names only agents (`<tab>@<node>`
//! with globs, `*@<node>`, `-@<node>`, `*`, or a group of those) and names some sessions of a node and not others.
//! A pattern matches a session by any name it goes by here: its tab and its session ID, each as `<name>@<node>`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The rules for single sessions of one policy, groups written out: what an admin signs and a node checks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<Rule>,
}

/// One rule, as the policy has it, for `message` alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Where it is in the policy: `deny[2]`, `only[0]`, `allow[1]`.
    pub at: String,
    pub who: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<String>,
    /// None: every target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Vec<String>>,
    /// When it stops applying, in milliseconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
}

impl Rules {
    pub fn is_empty(&self) -> bool {
        self.deny.is_empty() && self.only.is_empty() && self.allow.is_empty()
    }

    /// Where each rule is in the policy (`deny[2]`), every kind.
    pub fn places(&self) -> impl Iterator<Item = &str> {
        self.deny.iter().chain(&self.only).chain(&self.allow).map(|r| r.at.as_str())
    }

    /// The bytes an admin signs and everyone compares: the rules as compact JSON, in the policy's order.
    pub fn canonical(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Whether a target's `<name>` (of `<name>@<node>`) is how the policy names something other than a session.
pub fn names_a_thing(name: &str) -> bool {
    const THINGS: [&str; 9] =
        ["tool:", "command:", "endpoint:", "sync:", "page:", "app:", "channel:", "service:", "host:"];
    let n = name.to_ascii_lowercase();
    THINGS.iter().any(|k| n.starts_with(k))
}

/// Whether `pattern` names some sessions of a node matching `node` (any node, with None) and not others: `<name>@<nodes>`
/// with a name other than `*` or `-` (a tab, a glob on tabs, a session's ID). People, plugins, `*@<node>` and a node's
/// shell (`-`) don't; as a target (`target`), neither do tools, shared commands, endpoints, sync bundles, pages, apps,
/// channels, services and hosts. As a subject those prefixes aren't reserved, so a tab could be one: it counts.
pub fn names_some_sessions(pattern: &str, node: Option<&str>, target: bool) -> bool {
    match pattern.rsplit_once('@') {
        Some((name, n)) => {
            name != "*"
                && name != "-"
                && !crate::ext::reserved_tab(name)
                && !(target && names_a_thing(name))
                && node.is_none_or(|node| glob(n, node))
        }
        None => false,
    }
}

/// Whether a node can check `pattern` against the names it knows a session or a shell by: `*`, or `<name>@<node>`
/// naming an agent (a tab, an ID, `*`, `-`), never a person, a plugin, a group or a thing.
pub fn agent_term(pattern: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    match pattern.rsplit_once('@') {
        Some((name, node)) => {
            !name.is_empty()
                && !node.is_empty()
                && !node.contains('@')
                && !crate::ext::reserved_tab(name)
                && !names_a_thing(name)
                && !name.contains(':')
        }
        None => false,
    }
}

/// Whether `text` matches `pattern`, where `*` matches any run of characters: as Cedar's `like` does for the policy.
pub fn glob(pattern: &str, text: &str) -> bool {
    crate::session_list::glob(pattern, text)
}

/// A policy's `until:`: a date (the start of that day, UTC) or a timestamp with its offset, in milliseconds.
pub fn parse_until(s: &str) -> Result<i64, String> {
    let s = s.trim();
    if let Ok(t) = s.parse::<jiff::Timestamp>() {
        return Ok(t.as_millisecond());
    }
    if s.parse::<jiff::civil::Date>().is_ok()
        && let Ok(t) = format!("{s}T00:00:00Z").parse::<jiff::Timestamp>()
    {
        return Ok(t.as_millisecond());
    }
    Err(format!("until: {s:?} isn't a date (2026-12-31) or a timestamp with its offset (2026-12-31T18:00:00Z)"))
}

/// A string or a list of them, as the policy writes `who`, `can`, `to` and `except`.
fn items(v: Option<&Value>) -> Option<Vec<String>> {
    match v? {
        Value::String(s) => Some(vec![s.clone()]),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string)).collect(),
        _ => None,
    }
}

/// `terms` with each `group:<name>` written out as its members. None when a group isn't there, or holds a member a
/// node can't check.
fn expand(terms: &[String], groups: &serde_json::Map<String, Value>) -> Option<Vec<String>> {
    let mut out = vec![];
    for t in terms {
        match t.strip_prefix("group:") {
            Some(g) => {
                let members = items(groups.get(g))?;
                out.extend(members);
            }
            None => out.push(t.clone()),
        }
    }
    out.iter().all(|t| agent_term(t)).then_some(out)
}

/// One rule as a rule for single sessions, if it is one: for `message` alone, every term a node can check, and some
/// term naming some sessions of a node and not others.
fn rule_of(r: &Value, at: String, groups: &serde_json::Map<String, Value>) -> Result<Option<Rule>, String> {
    let Some(r) = r.as_object() else { return Ok(None) };
    // Only the fields a rule for single sessions may have: anything else (confirm_sensitive) keeps it with the plane.
    let plain = |k: &str, v: &Value| match k {
        "who" | "can" | "to" | "except" | "why" | "until" => true,
        "confirm_sensitive" => matches!(v, Value::Null | Value::Bool(false)),
        _ => false,
    };
    if !r.iter().all(|(k, v)| plain(k, v)) {
        return Ok(None);
    }
    if items(r.get("can")).as_deref() != Some(&["message".to_string()][..]) {
        return Ok(None);
    }
    let Some(who) = items(r.get("who")).and_then(|w| expand(&w, groups)) else { return Ok(None) };
    let except = match r.get("except") {
        None | Some(Value::Null) => vec![],
        e => match items(e).and_then(|e| expand(&e, groups)) {
            Some(e) => e,
            None => return Ok(None),
        },
    };
    let to = match r.get("to") {
        None | Some(Value::Null) => None,
        t => match items(t).and_then(|t| expand(&t, groups)) {
            Some(t) => Some(t),
            None => return Ok(None),
        },
    };
    let names = who.iter().chain(&except).any(|p| names_some_sessions(p, None, false))
        || to.iter().flatten().any(|p| names_some_sessions(p, None, true));
    if !names {
        return Ok(None);
    }
    let until = match r.get("until") {
        None | Some(Value::Null) => None,
        Some(Value::String(u)) => Some(parse_until(u).map_err(|e| format!("{at}: {e}"))?),
        Some(_) => return Err(format!("{at}: until is a date or a timestamp")),
    };
    Ok(Some(Rule { at, who, except, to, until }))
}

/// The rules for single sessions in a policy file, as JSON (the YAML parsed as it is, or the control plane's own
/// parse): its `deny`, `only` and `allow` rules that a node can check, in order, with groups written out.
pub fn extract(policy: &Value) -> Result<Rules, String> {
    let empty = serde_json::Map::new();
    let groups = policy.get("groups").and_then(Value::as_object).unwrap_or(&empty);
    let mut out = Rules::default();
    for (kind, list) in [("deny", &mut out.deny), ("only", &mut out.only), ("allow", &mut out.allow)] {
        for (i, r) in policy.get(kind).and_then(Value::as_array).into_iter().flatten().enumerate() {
            if let Some(rule) = rule_of(r, format!("{kind}[{i}]"), groups)? {
                list.push(rule);
            }
        }
    }
    Ok(out)
}

/// Whether one of `terms` matches a party that goes by `names` (`<name>@<node>` each; a service or a plugin by its own
/// name). `*` is every agent: whoever sends a message to a node's session is one.
fn any(terms: &[String], names: &[String]) -> bool {
    terms.iter().any(|t| t == "*" || names.iter().any(|n| glob(t, n)))
}

fn in_force(r: &Rule, now_ms: i64) -> bool {
    r.until.is_none_or(|u| now_ms < u)
}

fn subject(r: &Rule, from: &[String]) -> bool {
    any(&r.who, from) && !any(&r.except, from)
}

fn target(r: &Rule, to: &[String]) -> bool {
    r.to.as_deref().is_none_or(|t| any(t, to))
}

/// What the control plane sends with a message rules for single sessions decide (`DeliverRequest::session_rules`):
/// each deciding tenant's signed rules, and whether it's a reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Carried {
    pub tenants: Vec<TenantRules>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply: bool,
}

/// One tenant's newest signed policy (`fleetlayer_plane::policy::SignedPolicy`), whose rules for single sessions decide
/// the message ([`extract`]), and whether one of its `allow` rules must let the message through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantRules {
    pub rules: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_allow: bool,
    /// The signed versions between the one the receiving node said it keeps and `rules`, oldest first, sent when the
    /// node asked for them ([`GAP`]): a node never skips a version (sc-10962).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub between: Vec<Value>,
}

/// The key of a node's refusal (`data`) when a tenant's policy came without the versions between the one it keeps and
/// the one sent: `{"policyGap": {"tenant": …, "version": <the version it keeps>}}`. The plane sends the message again,
/// once, with them.
pub const GAP: &str = "policyGap";

/// The most versions between one message may carry: a node further behind than that takes no message the tenant's
/// rules decide until its person re-pins or resets it (versions come one per change an admin signs, so it's far).
pub const MAX_BETWEEN: usize = 256;

/// How long after a session messages another a message back counts as a reply, which an `only` rule lets through: 24
/// hours. The plane keeps its window by session ID (`acl::replying`); a node that checks rules for single sessions
/// keeps its own for its sessions' sealed sends (sc-10963).
pub const REPLY_WINDOW_MS: i64 = 24 * 3600 * 1000;

/// The most tenants' policies one message may carry.
pub const MAX_TENANTS: usize = 16;

/// What the plane says about a message the rules decide, beside the rules themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    /// The target messaged the sender within the reply window: an `only` list lets it through.
    pub reply: bool,
    /// The rest of the policy doesn't allow it: an `allow` rule here must.
    pub needs_allow: bool,
}

/// The receiving node's decision on a message from a sender that goes by `from` to a session that goes by `to`: Ok,
/// or the rule that refuses it (`deny[0]`; `allow` when none allows what needed one).
pub fn decide(rules: &Rules, from: &[String], to: &[String], facts: Facts, now_ms: i64) -> Result<(), String> {
    for r in rules.deny.iter().filter(|r| in_force(r, now_ms)) {
        if subject(r, from) && target(r, to) {
            return Err(r.at.clone());
        }
    }
    if !facts.reply {
        for r in rules.only.iter().filter(|r| in_force(r, now_ms)) {
            if subject(r, from) && !target(r, to) {
                return Err(r.at.clone());
            }
        }
    }
    if facts.needs_allow && !rules.allow.iter().any(|r| in_force(r, now_ms) && subject(r, from) && target(r, to)) {
        return Err("allow".into());
    }
    Ok(())
}

/// The decision for a sender nobody vouches for: a message the control plane writes itself, with no session of another
/// node behind it, which a node that doesn't trust its plane can't place (sc-10787). It could be anyone, so every `deny`
/// rule for the target refuses it, every `only` rule that leaves the target out does, a reply isn't believed, and where
/// an `allow` must let it through, only one for everyone (`*`) does.
pub fn decide_unvouched(rules: &Rules, to: &[String], needs_allow: bool, now_ms: i64) -> Result<(), String> {
    for r in rules.deny.iter().filter(|r| in_force(r, now_ms)) {
        if target(r, to) {
            return Err(r.at.clone());
        }
    }
    for r in rules.only.iter().filter(|r| in_force(r, now_ms)) {
        if !target(r, to) {
            return Err(r.at.clone());
        }
    }
    let for_everyone = |r: &Rule| r.who.iter().any(|w| w == "*") && r.except.is_empty();
    if needs_allow && !rules.allow.iter().any(|r| in_force(r, now_ms) && for_everyone(r) && target(r, to)) {
        return Err("allow".into());
    }
    Ok(())
}

/// Whether a term could name some session on `node`: `*`, or a pattern whose node part matches it.
fn on_node(term: &str, node: &str) -> bool {
    term == "*" || term.rsplit_once('@').is_some_and(|(_, n)| glob(n, node))
}

/// Whether the rules could refuse the sender `from` some session on `node`, so that what the node answers about a name
/// (missing, ambiguous, stopped) mustn't differ from a refusal: some rule in force applies to the sender and, for
/// `deny` and `allow`, could name a session there; an `only` rule limits it everywhere.
pub fn limits(rules: &Rules, from: &[String], node: &str, now_ms: i64) -> bool {
    let reaches = |r: &Rule| r.to.as_deref().is_none_or(|t| t.iter().any(|t| on_node(t, node)));
    let applies = |r: &&Rule| in_force(r, now_ms) && subject(r, from);
    rules.deny.iter().filter(applies).any(reaches)
        || rules.only.iter().any(|r| applies(&r))
        || rules.allow.iter().filter(applies).any(reaches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_message_rules_a_node_can_check_are_taken_out() {
        let p = json!({
            "version": 2, "default": "allow",
            "groups": {"workers": ["worker-*@build"], "people": ["team:ops"]},
            "deny": [
                {"who": "group:workers", "can": "message", "to": "secret@home"},
                {"who": "*@build", "can": ["message"], "to": ["*@home"]},
                {"who": "worker@build", "can": ["message", "read"], "to": "*@home"},
                {"who": "group:people", "can": "message", "to": "secret@home"},
                {"who": "worker@build", "can": "message", "to": "tool:browser@laptop"}
            ],
            "only": [{"who": "*@triage", "can": "message", "to": ["inbox@home", "*@laptop"], "until": "2030-01-01"}],
            "allow": [{"who": "*@build", "except": "worker-2@build", "can": "message", "to": "*@home"},
                      {"who": "x@build", "can": "message", "to": "y@home", "confirm_sensitive": true}]
        });
        let r = extract(&p).unwrap();
        assert_eq!(r.deny.len(), 1, "{r:?}");
        assert_eq!(r.deny[0].at, "deny[0]");
        assert_eq!(r.deny[0].who, names(&["worker-*@build"]), "the group written out");
        assert_eq!(r.only[0].until, Some(parse_until("2030-01-01").unwrap()));
        assert_eq!(r.allow.iter().map(|r| r.at.as_str()).collect::<Vec<_>>(), ["allow[0]"], "except names one");
        assert_eq!(extract(&p).unwrap().canonical(), r.canonical(), "the same bytes every time");
        let bad = json!({"deny": [{"who": "a@b", "can": "message", "to": "c@d", "until": "soon"}]});
        assert!(extract(&bad).is_err());
    }

    #[test]
    fn the_node_refuses_by_deny_only_and_a_missing_allow() {
        let r = extract(&json!({
            "deny": [{"who": "worker@build", "can": "message", "to": "secret@home"}],
            "only": [{"who": "*@triage", "can": "message", "to": ["inbox@home"]}],
            "allow": [{"who": "*@build", "except": "worker@build", "can": "message", "to": "review@home"}]
        }))
        .unwrap();
        let worker = names(&["worker@build", "w1@build"]);
        let other = names(&["ci@build", "c1@build"]);
        let secret = names(&["secret@home", "s1@home"]);
        let review = names(&["review@home", "r1@home"]);
        let none = Facts::default();
        let needs = Facts { needs_allow: true, ..none };
        assert_eq!(decide(&r, &worker, &secret, none, 0), Err("deny[0]".into()));
        assert_eq!(decide(&r, &other, &secret, none, 0), Ok(()));
        // By ID as well as by tab.
        assert_eq!(decide(&r, &names(&["w1@build"]), &names(&["s1@home"]), none, 0), Ok(()));
        let triage = names(&["mail@triage"]);
        assert_eq!(decide(&r, &triage, &review, none, 0), Err("only[0]".into()));
        assert_eq!(decide(&r, &triage, &review, Facts { reply: true, ..none }, 0), Ok(()));
        assert_eq!(decide(&r, &triage, &names(&["inbox@home"]), none, 0), Ok(()));
        assert_eq!(decide(&r, &other, &review, needs, 0), Ok(()));
        assert_eq!(decide(&r, &worker, &review, needs, 0), Err("allow".into()), "left out by except");
        assert_eq!(decide(&r, &other, &secret, needs, 0), Err("allow".into()));
    }

    #[test]
    fn a_sender_nobody_vouches_for_meets_every_rule() {
        let r = extract(&json!({
            "deny": [{"who": "worker@build", "can": "message", "to": "secret@home"}],
            "allow": [{"who": "*@build", "can": "message", "to": "review@home"},
                      {"who": "*", "can": "message", "to": "inbox@home"}]
        }))
        .unwrap();
        let secret = names(&["secret@home", "s1@home"]);
        let review = names(&["review@home", "r1@home"]);
        let inbox = names(&["inbox@home", "i1@home"]);
        // Whoever it claims to be, a deny for the target applies.
        assert_eq!(decide_unvouched(&r, &secret, false, 0), Err("deny[0]".into()));
        assert_eq!(decide_unvouched(&r, &review, false, 0), Ok(()));
        // Where an allow must let it through, only one for everyone does.
        assert_eq!(decide_unvouched(&r, &review, true, 0), Err("allow".into()));
        assert_eq!(decide_unvouched(&r, &inbox, true, 0), Ok(()));
        // An only rule for anyone limits it, reply or not.
        let only = extract(&json!({"only": [{"who": "*@triage", "can": "message", "to": ["inbox@home"]}]})).unwrap();
        assert_eq!(decide_unvouched(&only, &review, false, 0), Err("only[0]".into()));
        assert_eq!(decide_unvouched(&only, &inbox, false, 0), Ok(()));
    }

    #[test]
    fn a_rule_past_its_until_is_as_if_it_werent_there() {
        let r =
            extract(&json!({"deny": [{"who": "a@b", "can": "message", "to": "c@d", "until": "2026-01-01"}]})).unwrap();
        let at = parse_until("2026-01-01").unwrap();
        let (a, c) = (names(&["a@b"]), names(&["c@d"]));
        assert!(decide(&r, &a, &c, Facts::default(), at - 1).is_err());
        assert!(decide(&r, &a, &c, Facts::default(), at).is_ok());
        assert!(limits(&r, &a, "d", at - 1) && !limits(&r, &a, "d", at));
    }

    #[test]
    fn a_sender_is_limited_where_a_rule_could_refuse_it() {
        let r = extract(&json!({
            "deny": [{"who": "worker@build", "can": "message", "to": "secret@home"}],
            "only": [{"who": "*@triage", "can": "message", "to": ["inbox@home"]}]
        }))
        .unwrap();
        assert!(limits(&r, &names(&["worker@build"]), "home", 0));
        assert!(!limits(&r, &names(&["worker@build"]), "laptop", 0));
        assert!(!limits(&r, &names(&["ci@build"]), "home", 0));
        assert!(limits(&r, &names(&["x@triage"]), "laptop", 0), "an only list limits it everywhere");
    }
}
