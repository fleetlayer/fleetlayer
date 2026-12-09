//! Rules for single sessions, checked here before a message is delivered (sc-10590, `docs/envelopes.md`, "Rules for
//! single sessions").
//!
//! With names sealed the control plane decides a message by the nodes its rules name and leaves the tabs to this node,
//! which opens the sealed address and so knows both: the target's (its own session) and the sender's (sealed and
//! signed by the sender's node). The rules come with the message, in the tenant's newest signed policy (sc-9495,
//! [`fleetlayer_plane::policy`]); this node checks its signature against the root its Unix user pinned
//! (`crate::seal_devices::root_states`), keeps the newest version it has seen for each tenant in `policy.json` in its
//! state folder, refuses older and forked versions and never skips one ([`fleetlayer_plane::policy::advance`]; it asks
//! for the versions between, [`rules::GAP`]), and checks every message from another node's session against the rules
//! for single sessions in what it keeps, whatever the plane sends with it. So a plane can't change, drop or roll back
//! a `deny` or `only` rule once this node has seen it: whether a message by sealed address is a reply (which an
//! `only` rule lets through) is this node's own record ([`crate::replies`]). Whether an `allow` rule is needed is
//! still the plane's word.
//!
//! A refusal says only what the plane says for a name its sender may not reach ("may message no session by that
//! name"), with the rule in `data.sessionRule` for the plane's audit log.

use std::collections::BTreeMap;

use fleetlayer_plane::policy::{SignedPolicy, Step, advance};
use fleetlayer_plane::root::State;
use fleetlayer_protocol::ext::From;
use fleetlayer_protocol::link::DeliverRequest;
use fleetlayer_protocol::rpc::RpcError;
use fleetlayer_protocol::session_rules::{self as rules, Carried, Facts, Rules};

use crate::Node;
use crate::sessions::Session;

/// The newest signed policy seen for each tenant.
type Held = BTreeMap<String, SignedPolicy>;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn path(node: &Node) -> std::path::PathBuf {
    crate::sync::state_dir(node).join("policy.json")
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
    tracing::error!("policy.json can't be read, so no message from another node is taken: {e}");
    RpcError::refused("this node can't read the signed policies it keeps, so it takes no message now")
}

/// The refusal that asks the plane for the versions after `version`, the one this node keeps of `tenant`'s policy.
fn gap(tenant: &str, version: u64) -> RpcError {
    let mut e = RpcError::refused(format!(
        "the tenant's policy came without the versions after version {version}, the one this node keeps, so it \
         doesn't take the message"
    ));
    e.data = Some(serde_json::json!({ rules::GAP: { "tenant": tenant, "version": version } }));
    e
}

/// Write `held` so that a crash leaves the old file or the new one, and the new one survives a power cut once this
/// returns: a node that forgot a version it took could be sent an older one again.
fn save(node: &Node, held: &Held) -> Result<(), RpcError> {
    use std::io::Write as _;
    let p = path(node);
    let tmp = p.with_extension("json.tmp");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(held).unwrap_or_default())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &p)?;
        if let Some(dir) = p.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    };
    write().map_err(|e| {
        tracing::error!("policy.json can't be written: {e}");
        RpcError::refused("this node can't keep the signed policy it was sent, so it doesn't take the message")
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

/// The rules for single sessions in a signed policy, read once per version.
fn rules_of(s: &SignedPolicy) -> Result<Rules, RpcError> {
    static READ: std::sync::Mutex<BTreeMap<String, Rules>> = std::sync::Mutex::new(BTreeMap::new());
    let hash = s.hash();
    let mut read = READ.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(r) = read.get(&hash) {
        return Ok(r.clone());
    }
    let refused = |e: String| RpcError::refused(format!("a signed policy whose rules don't read: {e}"));
    let v: serde_json::Value = yaml_serde::from_str(&s.policy).map_err(|e| refused(e.to_string()))?;
    let rules = rules::extract(&v).map_err(refused)?;
    if read.len() > 64 {
        read.clear();
    }
    read.insert(hash, rules.clone());
    Ok(rules)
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
    (vouched, sealed): (bool, bool),
) -> Result<(), RpcError> {
    let to = target(node, session);
    let root = || crate::seal_devices::root_states(node);
    let unvouched = crate::hosted::untrusted(node) && !(vouched && from_session(node, &r.from));
    // Whether it's a reply: for a message that came by a sealed address this node checked (its sender's node and
    // session bound to it, `sealed`), this node's own record of what the target sent (sc-10963), never the plane's
    // word nor the sender's node's; by the sender's tab only where its node sealed one (`vouched`).
    let reply = sealed.then(|| {
        from_session(node, &r.from)
            && crate::replies::replied(
                node,
                &session.session_id,
                r.from.node.as_deref().unwrap_or_default(),
                r.from.session_id.as_deref(),
                r.from.name.as_deref().filter(|_| vouched),
            )
    });
    decide_with(node, (&r.from, wire_name), r.session_rules.as_ref(), &to, (unvouched, reply), root).await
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
    (unvouched, reply_here): (bool, Option<bool>),
    root: F,
) -> Result<(), RpcError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<State>, String>>,
{
    if carried.is_none() && !from_session(node, sent_by) && !unvouched {
        return Ok(());
    }
    let _one = LOCK.lock().await;
    let mut held = load(node)?;
    let (from, shown) = sender(sent_by, wire_name);
    let now = now_ms();
    let mut deciding: Vec<(String, Rules, bool)> = vec![];
    let mut reply = reply_here.unwrap_or(false);
    if let Some(c) = carried {
        // The plane's word counts only for a message no sender's node vouched for.
        if reply_here.is_none() {
            reply = c.reply;
        }
        let roots = root().await.map_err(|why| {
            RpcError::refused(format!(
                "this node can't check the rules for single sessions that come with the message, so it doesn't take \
                 it: {why}"
            ))
        })?;
        let state = roots
            .last()
            .ok_or_else(|| RpcError::refused("this node has no fleet key to check the policies against"))?;
        if c.tenants.len() > rules::MAX_TENANTS {
            return Err(RpcError::refused(format!(
                "a message that carries more than {} tenants' policies isn't taken",
                rules::MAX_TENANTS
            )));
        }
        // Versions kept for another root than the one pinned now (its person re-pinned the plane) are dropped: they
        // can't follow on from anything the new root's admins sign.
        let before = held.len();
        held.retain(|_, h| h.root == state.root);
        let mut changed = held.len() != before;
        for t in &c.tenants {
            let signed: SignedPolicy = serde_json::from_value(t.rules.clone())
                .map_err(|e| RpcError::refused(format!("a tenant's policy that isn't a signed policy: {e}")))?;
            if t.between.len() > rules::MAX_BETWEEN {
                return Err(RpcError::refused(format!(
                    "a tenant's policy came with more than {} versions between, which this node doesn't take",
                    rules::MAX_BETWEEN
                )));
            }
            let between = t
                .between
                .iter()
                .map(|v| serde_json::from_value::<SignedPolicy>(v.clone()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| RpcError::refused(format!("a version between that isn't a signed policy: {e}")))?;
            let kept = held.get(&signed.tenant).map(SignedPolicy::head);
            if let Some(h) = &kept
                && between.is_empty()
                && signed.version > h.version.saturating_add(1)
            {
                return Err(gap(&signed.tenant, h.version));
            }
            match advance(&signed.tenant, kept.as_ref(), &between, &signed, &roots, now / 1000) {
                Ok(step) => {
                    if step == Step::Newer {
                        rules_of(&signed)?;
                    }
                    // Only as the key log's newest version of the tenant's policy (`crate::key_log`): the version
                    // everyone else is shown, and none newer held back. One held already is checked again too, and
                    // stops counting once a newer one has been logged for longer than the log's lag. The versions
                    // between are bound to it by their hashes.
                    let head = crate::key_log::Record {
                        kind: fleetlayer_tlog::key_leaf::Kind::Policy.name().into(),
                        subject: signed.tenant.clone(),
                        seq: signed.version,
                        hash: signed.hash(),
                        held: step == Step::Same,
                    };
                    crate::key_log::prove(node, state, vec![head]).await.map_err(|why| {
                        RpcError::refused(format!("the tenant's policy that came with the message can't be taken: {why}"))
                    })?;
                    if step == Step::Newer {
                        held.insert(signed.tenant.clone(), signed.clone());
                        changed = true;
                    }
                }
                Err(why) => {
                    tracing::error!(tenant = %signed.tenant, version = signed.version, "a signed policy refused: {why}");
                    return Err(RpcError::refused(format!(
                        "the tenant's policy that came with the message can't be taken: {why}"
                    )));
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
        decide_with(node, (from, Some("1")), c.as_ref(), to, (false, None), || async { Ok(vec![st.clone()]) }).await
    }

    #[tokio::test]
    async fn a_node_keeps_the_newest_signed_policy_and_checks_every_message_from_another_node_against_its_rules() {
        use fleetlayer_plane::Key;
        use fleetlayer_plane::envelope::EdSigner;
        use fleetlayer_plane::policy::Draft;
        let dir = tempfile::tempdir().unwrap();
        let node = Node::for_test(dir.path());
        let st = root_of(&Key::from_seed(&[1; 32]));
        let admin = EdSigner::new(Key::from_seed(&[1; 32]));
        let now = now_ms() / 1000;
        let deny = "version: 2\ndefault: allow\ndeny:\n  - { who: \"*\", can: message, to: secret@n }\n";
        let allow = "version: 2\ndefault: deny\nallow:\n  - { who: worker@build, can: message, to: review@n }\n";
        let sign = |by: &EdSigner, version: u64, prev: Option<&SignedPolicy>, policy: &str, at: i64| {
            let prev = prev.map(SignedPolicy::hash);
            let d = Draft {
                root: &st.root,
                tenant: "default",
                version,
                prev: prev.as_deref(),
                at,
                root_version: st.version,
                policy,
            };
            SignedPolicy::make(&d, by).unwrap()
        };
        let carry = |s: &SignedPolicy, needs_allow: bool| {
            let rules = serde_json::to_value(s).unwrap();
            Some(Carried { tenants: vec![TenantRules { rules, needs_allow, between: vec![] }], reply: false })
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

        let v1 = sign(&admin, 1, None, deny, now - 10);
        let e = run(&node, &worker, carry(&v1, false), &secret, &st).await.unwrap_err();
        assert_eq!(e.message, "1@build may message no session by that name on n");
        assert_eq!(e.data.unwrap()["sessionRule"], "deny[0]");
        run(&node, &worker, carry(&v1, false), &review, &st).await.unwrap();
        // Kept: a message that comes with no policy is still decided by it.
        assert!(run(&node, &worker, None, &secret, &st).await.is_err());
        assert!(limited(&node, &["1@build".to_string()]));
        // A newer version replaces it; the older one is refused from then on.
        let v2 = sign(&admin, 2, Some(&v1), "version: 2\ndefault: allow\n", now - 5);
        run(&node, &worker, carry(&v2, false), &secret, &st).await.unwrap();
        let e = run(&node, &worker, carry(&v1, false), &review, &st).await.unwrap_err();
        assert!(e.message.contains("older"), "{}", e.message);
        run(&node, &worker, None, &secret, &st).await.unwrap();
        assert!(!limited(&node, &["1@build".to_string()]));
        // Another version 2 (a fork), and one signed by someone who isn't the root's admin: refused.
        let fork = sign(&admin, 2, Some(&v1), deny, now - 5);
        assert!(run(&node, &worker, carry(&fork, false), &review, &st).await.unwrap_err().message.contains("forked"));
        let stranger = sign(&EdSigner::new(Key::from_seed(&[2; 32])), 3, Some(&v2), deny, now);
        assert!(run(&node, &worker, carry(&stranger, false), &review, &st).await.is_err());
        // An allow rule the plane says is needed, matched by the sender's tab.
        let v3 = sign(&admin, 3, Some(&v2), allow, now);
        run(&node, &worker, carry(&v3, true), &review, &st).await.unwrap();
        assert!(run(&node, &worker, carry(&v3, true), &secret, &st).await.is_err());
        assert!(run(&node, &from, carry(&v3, true), &review, &st).await.is_err(), "its tab isn't worker");
        run(&node, &from, carry(&v3, false), &review, &st).await.unwrap();
        // A message from this node's own sessions with no policy isn't checked. Version 5 alone skips 4: refused,
        // asking for the versions after 3 (sc-10962); with 4 between, taken.
        let own = From { node: Some("n".into()), ..worker.clone() };
        let v4 = sign(&admin, 4, Some(&v3), allow, now);
        let v5 = sign(&admin, 5, Some(&v4), deny, now + 1);
        let e = run(&node, &worker, carry(&v5, false), &review, &st).await.unwrap_err();
        assert_eq!(e.data.unwrap()[rules::GAP], serde_json::json!({"tenant": "default", "version": 3}));
        let mut with = carry(&v5, false).unwrap();
        with.tenants[0].between = vec![serde_json::to_value(&v4).unwrap()];
        run(&node, &worker, Some(with), &review, &st).await.unwrap();
        assert!(run(&node, &worker, None, &secret, &st).await.is_err(), "version 5 kept");
        run(&node, &own, None, &secret, &st).await.unwrap();
    }

    /// sc-10963: for a message its sender's node vouched for, whether it's a reply (which an `only` rule lets through)
    /// is this node's own record of what the target sent, whatever the plane says.
    #[tokio::test]
    async fn only_this_nodes_record_makes_a_vouched_message_a_reply() {
        use fleetlayer_plane::Key;
        use fleetlayer_plane::envelope::EdSigner;
        use fleetlayer_plane::policy::Draft;
        let dir = tempfile::tempdir().unwrap();
        let node = Node::for_test(dir.path());
        let st = root_of(&Key::from_seed(&[1; 32]));
        let admin = EdSigner::new(Key::from_seed(&[1; 32]));
        let only = "version: 2\ndefault: allow\nonly:\n  - { who: worker@build, can: message, to: review@n }\n";
        let d = Draft {
            root: &st.root,
            tenant: "default",
            version: 1,
            prev: None,
            at: now_ms() / 1000 - 10,
            root_version: st.version,
            policy: only,
        };
        let signed = SignedPolicy::make(&d, &admin).unwrap();
        let carried = |reply: bool| Carried {
            tenants: vec![TenantRules {
                rules: serde_json::to_value(&signed).unwrap(),
                needs_allow: false,
                between: vec![],
            }],
            reply,
        };
        let worker = From {
            label: "w".into(),
            name: Some("worker".into()),
            node: Some("build".into()),
            session_id: Some("1".into()),
        };
        let secret = ["secret@n".to_string(), "9@n".to_string()];
        let go = |c: Carried, reply_here: Option<bool>| {
            let node = &node;
            let worker = &worker;
            let secret = &secret;
            let st = st.clone();
            async move {
                decide_with(node, (worker, None), Some(&c), secret, (false, reply_here), || async { Ok(vec![st]) })
                    .await
            }
        };
        // Vouched, and this node's record says secret never messaged worker: the plane's "reply" changes nothing.
        assert!(go(carried(true), Some(false)).await.is_err());
        // This node's record says it did: a reply, past the only list, whatever the plane says.
        go(carried(false), Some(true)).await.unwrap();
        // Not vouched (the sender's node doesn't seal): the plane's word, as before.
        go(carried(true), None).await.unwrap();
        assert!(go(carried(false), None).await.is_err());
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
        let deny = "version: 2\ndefault: allow\ndeny:\n  - { who: worker@build, can: message, to: secret@n }\n";
        let d = fleetlayer_plane::policy::Draft {
            root: &st.root,
            tenant: "default",
            version: 1,
            prev: None,
            at: now_ms() / 1000 - 10,
            root_version: st.version,
            policy: deny,
        };
        let signed = SignedPolicy::make(&d, &admin).unwrap();
        let carried = Some(Carried {
            tenants: vec![TenantRules {
                rules: serde_json::to_value(&signed).unwrap(),
                needs_allow: false,
                between: vec![],
            }],
            reply: false,
        });
        let worker = From {
            label: "w".into(),
            name: Some("worker".into()),
            node: Some("build".into()),
            session_id: Some("1".into()),
        };
        let secret = ["secret@n".to_string(), "9@n".to_string()];
        let review = ["review@n".to_string(), "8@n".to_string()];
        // Held from a message that came with them.
        run(&node, &worker, carried, &review, &st).await.unwrap();
        // The plane writing as a person, or as nobody: as from anyone where it doesn't trust its plane.
        let plane = From { label: "Nathan".into(), name: Some("person:nathan".into()), ..Default::default() };
        let e = decide_with(&node, (&plane, None), None, &secret, (true, None), || async { Ok(vec![st.clone()]) })
            .await
            .unwrap_err();
        assert_eq!(e.data.unwrap()["sessionRule"], "deny[0]");
        decide_with(&node, (&plane, None), None, &review, (true, None), || async { Ok(vec![st.clone()]) })
            .await
            .unwrap();
        // Trusted: not checked, as before.
        decide_with(&node, (&plane, None), None, &secret, (false, None), || async { Ok(vec![st.clone()]) })
            .await
            .unwrap();
        // A session's name the plane wrote with no sealed address behind it (sc-10854): as from anyone, so the deny for
        // worker@build refuses it too, where read as other@build it would pass.
        let forged = From {
            label: "o".into(),
            name: Some("other".into()),
            node: Some("build".into()),
            session_id: Some("2".into()),
        };
        decide_with(&node, (&forged, None), None, &secret, (false, None), || async { Ok(vec![st.clone()]) })
            .await
            .unwrap();
        let e = decide_with(&node, (&forged, None), None, &secret, (true, None), || async { Ok(vec![st.clone()]) })
            .await
            .unwrap_err();
        assert_eq!(e.data.unwrap()["sessionRule"], "deny[0]");
    }
}
