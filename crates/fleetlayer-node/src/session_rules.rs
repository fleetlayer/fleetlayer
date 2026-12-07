//! Rules for single sessions, checked here before a message is delivered (sc-10590, `docs/envelopes.md`, "Rules for
//! single sessions").
//!
//! With names sealed the control plane decides a message by the nodes its rules name and leaves the tabs to this node,
//! which opens the sealed address and so knows both: the target's (its own session) and the sender's (sealed and
//! signed by the sender's node). The rules come with the message, signed by one of the plane root's admins; this node
//! checks the signature against the root its Unix user pinned (`crate::seal_devices::root_state`), keeps the newest
//! rules it has seen for each tenant in `session-rules.json` in its state folder, refuses older ones, and checks every
//! message from another node's session against what it keeps, whatever the plane sends with it. So a plane can't
//! change, drop or roll back a `deny` or `only` rule once this node has seen it.
//!
//! A refusal says only what the plane says for a name its sender may not reach ("may message no session by that
//! name"), with the rule in `data.sessionRule` for the plane's audit log.

use std::collections::BTreeMap;

use fleetlayer_plane::root::State;
use fleetlayer_plane::session_rules::SignedRules;
use fleetlayer_protocol::ext::From;
use fleetlayer_protocol::link::DeliverRequest;
use fleetlayer_protocol::rpc::RpcError;
use fleetlayer_protocol::session_rules::{self as rules, Carried, Facts, Rules};

use crate::Node;
use crate::sessions::Session;

/// The newest rules seen for each tenant.
type Held = BTreeMap<String, SignedRules>;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn path(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("session-rules.json")
}

fn load(node: &Node) -> Result<Held, RpcError> {
    match std::fs::read(path(node)) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| unreadable(&e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Held::new()),
        Err(e) => Err(unreadable(&e.to_string())),
    }
}

/// A node that can't read what it has seen takes no message from another node: it might have seen stricter rules.
fn unreadable(e: &str) -> RpcError {
    tracing::error!("session-rules.json can't be read, so no message from another node is taken: {e}");
    RpcError::refused("this node can't read the rules for single sessions it keeps, so it takes no message now")
}

fn save(node: &Node, held: &Held) -> Result<(), RpcError> {
    let p = path(node);
    let tmp = p.with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        std::fs::write(&tmp, serde_json::to_vec_pretty(held).unwrap_or_default())?;
        std::fs::rename(&tmp, &p)
    };
    write().map_err(|e| {
        tracing::error!("session-rules.json can't be written: {e}");
        RpcError::refused(
            "this node can't keep the rules for single sessions it was sent, so it doesn't take the message",
        )
    })
}

/// The names a message's sender goes by, as a rule matches them (`<tab>@<node>` and `<session id>@<node>`; a service
/// by its own name), and how the control plane names it, for a refusal in its words.
fn sender(from: &From, wire_name: Option<&str>) -> (Vec<String>, String) {
    let name = from.name.as_deref().unwrap_or("-");
    match from.node.as_deref() {
        Some(n) => {
            let mut names = vec![format!("{name}@{n}")];
            if let Some(id) = from.session_id.as_deref().filter(|id| *id != name) {
                names.push(format!("{id}@{n}"));
            }
            (names, format!("{}@{n}", wire_name.unwrap_or(name)))
        }
        None => (vec![name.to_string()], name.to_string()),
    }
}

fn target(node: &Node, s: &Session) -> Vec<String> {
    let mut names: Vec<String> = s.tab().map(|t| format!("{t}@{}", node.name)).into_iter().collect();
    names.push(format!("{}@{}", s.session_id, node.name));
    names
}

/// The single refusal a sender gets for a name it may not reach here, as the control plane words it.
fn not_yours(from: &str, node: &str, rule: Option<&str>) -> RpcError {
    let mut e = RpcError::refused(format!("{from} may message no session by that name on {node}"));
    if let Some(r) = rule {
        e.data = Some(serde_json::json!({"sessionRule": r}));
    }
    e
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn rules_of(s: &SignedRules) -> Result<Rules, RpcError> {
    serde_json::from_str(&s.rules).map_err(|e| RpcError::refused(format!("signed rules that don't read as rules: {e}")))
}

/// Check a message `r` (its sender already restored from a sealed address; `wire_name` what the plane named it by)
/// for `session` against the rules for single sessions: those that came with it, after checking and keeping them,
/// and every other tenant's this node keeps. A message from this node's own sessions, or one no rules came with from
/// something that isn't another node's session (the plane's own notices), isn't checked, except on a node that doesn't
/// trust its plane: there a message no other node's session vouched for (`vouched`: its sealed address was checked and
/// named its sender) is the plane's own word, checked as from anyone (`rules::decide_unvouched`, sc-10787). Its `from`
/// alone is the plane's writing, so it vouches for nothing there (sc-10854).
pub async fn check(
    node: &Node,
    r: &DeliverRequest,
    wire_name: Option<&str>,
    session: &Session,
    vouched: bool,
) -> Result<(), RpcError> {
    let to = target(node, session);
    let root = || crate::seal_devices::root_state(node);
    let unvouched = crate::hosted::untrusted(node) && !(vouched && from_session(node, &r.from));
    decide_with(node, (&r.from, wire_name), r.session_rules.as_ref(), &to, unvouched, root).await
}

/// Whether a sender is another node's session (as its node or a sealed address names it), rather than the plane.
pub fn from_session(node: &Node, from: &From) -> bool {
    from.node.as_deref().is_some_and(|n| n != node.name) && from.session_id.is_some()
}

/// [`check`], for a sender (and the name the plane gave it) messaging the session that goes by `to`, with the plane
/// root's state from `root` when rules came with the message.
async fn decide_with<F, Fut>(
    node: &Node,
    (sent_by, wire_name): (&From, Option<&str>),
    carried: Option<&Carried>,
    to: &[String],
    unvouched: bool,
    root: F,
) -> Result<(), RpcError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<State, String>>,
{
    if carried.is_none() && !from_session(node, sent_by) && !unvouched {
        return Ok(());
    }
    let _one = LOCK.lock().await;
    let mut held = load(node)?;
    let (from, shown) = sender(sent_by, wire_name);
    let now = now_ms();
    let mut deciding: Vec<(String, Rules, bool)> = vec![];
    let mut reply = false;
    if let Some(c) = carried {
        reply = c.reply;
        let state = root().await.map_err(|why| {
            RpcError::refused(format!(
                "this node can't check the rules for single sessions that come with the message, so it doesn't take \
                 it: {why}"
            ))
        })?;
        let mut changed = false;
        for t in &c.tenants {
            let signed: SignedRules = serde_json::from_value(t.rules.clone())
                .map_err(|e| RpcError::refused(format!("rules for single sessions that aren't signed rules: {e}")))?;
            signed
                .check(&state, now / 1000)
                .map_err(|e| RpcError::refused(format!("rules for single sessions: {e}")))?;
            match held.get(&signed.tenant) {
                Some(h) if h.at > signed.at || (h.at == signed.at && *h != signed) => {
                    return Err(RpcError::refused(
                        "the rules for single sessions that came with the message are older than ones this node has \
                         seen: try again",
                    ));
                }
                Some(h) if *h == signed => {}
                _ => {
                    held.insert(signed.tenant.clone(), signed.clone());
                    changed = true;
                }
            }
            deciding.push((signed.tenant.clone(), rules_of(&signed)?, t.needs_allow));
        }
        if changed {
            save(node, &held)?;
        }
    }
    // Every other tenant's rules this node keeps still refuse what they refuse: a plane can't leave them out.
    for (tenant, h) in &held {
        if !deciding.iter().any(|(t, ..)| t == tenant) {
            deciding.push((tenant.clone(), rules_of(h)?, false));
        }
    }
    for (_, rules, needs_allow) in &deciding {
        let decided = if unvouched {
            rules::decide_unvouched(rules, to, *needs_allow, now)
        } else {
            rules::decide(rules, &from, to, Facts { reply, needs_allow: *needs_allow }, now)
        };
        if let Err(rule) = decided {
            tracing::info!(%rule, from = %shown, session = ?to.last(), "refused by a rule for single sessions");
            return Err(not_yours(&shown, &node.name, Some(&rule)));
        }
    }
    Ok(())
}

/// Whether the rules this node keeps could refuse the sender of a sealed address some session here: then whatever this
/// node answers about the name it asks for (missing, ambiguous, stopped) is the one refusal a refused name gets, so the
/// sender learns no more by asking than by sending.
pub fn limited(node: &Node, from: &[String]) -> bool {
    let Ok(held) = load(node) else { return true };
    let now = now_ms();
    held.values().any(|h| rules_of(h).is_ok_and(|r| rules::limits(&r, from, &node.name, now)))
}

/// [`not_yours`] for a sealed address's sender this node's rules limit ([`limited`]).
pub fn masked(from_session: &str, sender_node: &str, node: &str) -> RpcError {
    not_yours(&format!("{from_session}@{sender_node}"), node, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetlayer_protocol::session_rules::TenantRules;

    #[test]
    fn a_sender_goes_by_its_tab_and_its_id_and_is_shown_as_the_plane_names_it() {
        let from = From {
            label: "x".into(),
            name: Some("worker".into()),
            node: Some("build".into()),
            session_id: Some("4f2c".into()),
        };
        let (names, shown) = sender(&from, Some("4f2c"));
        assert_eq!(names, ["worker@build", "4f2c@build"]);
        assert_eq!(shown, "4f2c@build");
        let service = From { label: "deck".into(), name: Some("service:deck".into()), ..Default::default() };
        assert_eq!(sender(&service, None), (vec!["service:deck".to_string()], "service:deck".to_string()));
        let e = not_yours("4f2c@build", "home", Some("deny[0]"));
        assert_eq!(e.message, "4f2c@build may message no session by that name on home");
        assert_eq!(e.data.unwrap()["sessionRule"], "deny[0]");
    }

    fn root_of(key: &fleetlayer_plane::Key) -> State {
        let admin = fleetlayer_plane::root::Admin::new(fleetlayer_plane::root::Alg::EdDSA, &key.public()).unwrap();
        let v1 = fleetlayer_plane::root::first("fp_abcdefghijklmnopqrstuvwxyz", &admin, &key.public(), 100).sign(key);
        fleetlayer_plane::root::check(None, &v1, 100).unwrap()
    }

    async fn run(node: &Node, from: &From, c: Option<Carried>, to: &[String], st: &State) -> Result<(), RpcError> {
        decide_with(node, (from, Some("1")), c.as_ref(), to, false, || async { Ok(st.clone()) }).await
    }

    #[tokio::test]
    async fn a_node_keeps_the_newest_signed_rules_and_checks_every_message_from_another_node_against_them() {
        use fleetlayer_plane::Key;
        use fleetlayer_plane::envelope::EdSigner;
        let dir = tempfile::tempdir().unwrap();
        let node = Node::for_test(dir.path());
        let st = root_of(&Key::from_seed(&[1; 32]));
        let admin = EdSigner::new(Key::from_seed(&[1; 32]));
        let now = now_ms() / 1000;
        let deny = r#"{"deny":[{"at":"deny[0]","who":["*"],"to":["secret@n"]}]}"#;
        let signed = |rules: &str, at: i64| SignedRules::make(&st.root, "default", rules, &admin, at).unwrap();
        let carry = |s: &SignedRules, needs_allow: bool| {
            let rules = serde_json::to_value(s).unwrap();
            Some(Carried { tenants: vec![TenantRules { rules, needs_allow }], reply: false })
        };
        let from = From {
            label: "w".into(),
            name: Some("1".into()),
            node: Some("build".into()),
            session_id: Some("1".into()),
        };
        let worker = From { name: Some("worker".into()), ..from.clone() };
        let secret = ["secret@n".to_string(), "9@n".to_string()];
        let review = ["review@n".to_string(), "8@n".to_string()];

        let v1 = signed(deny, now - 10);
        let e = run(&node, &worker, carry(&v1, false), &secret, &st).await.unwrap_err();
        assert_eq!(e.message, "1@build may message no session by that name on n");
        assert_eq!(e.data.unwrap()["sessionRule"], "deny[0]");
        run(&node, &worker, carry(&v1, false), &review, &st).await.unwrap();
        // Kept: a message that comes with no rules is still decided by them.
        assert!(run(&node, &worker, None, &secret, &st).await.is_err());
        assert!(limited(&node, &["1@build".to_string()]));
        // Newer rules replace them; older ones are refused from then on.
        let v2 = signed("{}", now - 5);
        run(&node, &worker, carry(&v2, false), &secret, &st).await.unwrap();
        let e = run(&node, &worker, carry(&v1, false), &review, &st).await.unwrap_err();
        assert!(e.message.contains("older than ones this node has seen"), "{}", e.message);
        run(&node, &worker, None, &secret, &st).await.unwrap();
        assert!(!limited(&node, &["1@build".to_string()]));
        // Signed by someone who isn't the root's admin: refused.
        let stranger =
            SignedRules::make(&st.root, "default", deny, &EdSigner::new(Key::from_seed(&[2; 32])), now).unwrap();
        assert!(run(&node, &worker, carry(&stranger, false), &review, &st).await.is_err());
        // An allow rule the plane says is needed, matched by the sender's tab.
        let allow = signed(r#"{"allow":[{"at":"allow[0]","who":["worker@build"],"to":["review@n"]}]}"#, now);
        run(&node, &worker, carry(&allow, true), &review, &st).await.unwrap();
        assert!(run(&node, &worker, carry(&allow, true), &secret, &st).await.is_err());
        assert!(run(&node, &from, carry(&allow, true), &review, &st).await.is_err(), "its tab isn't worker");
        run(&node, &from, carry(&allow, false), &review, &st).await.unwrap();
        // A message from this node's own sessions with no rules isn't checked.
        let own = From { node: Some("n".into()), ..worker.clone() };
        let deny_now = signed(deny, now + 1);
        run(&node, &worker, carry(&deny_now, false), &review, &st).await.unwrap();
        run(&node, &own, None, &secret, &st).await.unwrap();
    }

    /// sc-10787: on a node that doesn't trust its plane, a message with no other node's session behind it is checked
    /// against the rules it holds as from anyone; elsewhere such a notice isn't checked, as before.
    #[tokio::test]
    async fn the_planes_own_words_meet_every_rule_on_an_untrusted_node() {
        use fleetlayer_plane::Key;
        use fleetlayer_plane::envelope::EdSigner;
        let dir = tempfile::tempdir().unwrap();
        let node = Node::for_test(dir.path());
        let st = root_of(&Key::from_seed(&[1; 32]));
        let admin = EdSigner::new(Key::from_seed(&[1; 32]));
        let deny = r#"{"deny":[{"at":"deny[0]","who":["worker@build"],"to":["secret@n"]}]}"#;
        let signed = SignedRules::make(&st.root, "default", deny, &admin, now_ms() / 1000 - 10).unwrap();
        let carried =
            Some(Carried { tenants: vec![TenantRules { rules: serde_json::to_value(&signed).unwrap(), needs_allow: false }], reply: false });
        let worker = From { label: "w".into(), name: Some("worker".into()), node: Some("build".into()), session_id: Some("1".into()) };
        let secret = ["secret@n".to_string(), "9@n".to_string()];
        let review = ["review@n".to_string(), "8@n".to_string()];
        // Held from a message that came with them.
        run(&node, &worker, carried, &review, &st).await.unwrap();
        // The plane writing as a person, or as nobody: as from anyone where it doesn't trust its plane.
        let plane = From { label: "Nathan".into(), name: Some("person:nathan".into()), ..Default::default() };
        let e = decide_with(&node, (&plane, None), None, &secret, true, || async { Ok(st.clone()) }).await.unwrap_err();
        assert_eq!(e.data.unwrap()["sessionRule"], "deny[0]");
        decide_with(&node, (&plane, None), None, &review, true, || async { Ok(st.clone()) }).await.unwrap();
        // Trusted: not checked, as before.
        decide_with(&node, (&plane, None), None, &secret, false, || async { Ok(st.clone()) }).await.unwrap();
        // A session's name the plane wrote with no sealed address behind it (sc-10854): as from anyone, so the deny for
        // worker@build refuses it too, where read as other@build it would pass.
        let forged = From { label: "o".into(), name: Some("other".into()), node: Some("build".into()), session_id: Some("2".into()) };
        decide_with(&node, (&forged, None), None, &secret, false, || async { Ok(st.clone()) }).await.unwrap();
        let e = decide_with(&node, (&forged, None), None, &secret, true, || async { Ok(st.clone()) }).await.unwrap_err();
        assert_eq!(e.data.unwrap()["sessionRule"], "deny[0]");
    }
}
