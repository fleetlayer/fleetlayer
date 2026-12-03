//! Sensitive tools (sc-9039): a tool that acts as its owner (their signed-in browser, folders agents may write to or
//! delete from) says so in node.yaml (`sensitive:`, `warning:`; on by default for those two) and in `link/tools`.
//! Granting one to someone else's agents (an agent on another person's node, a team's or the tenant's) is never
//! banned, but always confirmed with the warning in front of whoever grants it:
//!
//! - an `ask:` approval for `use_tool` or `call` on it is a strong one (Touch ID, Face ID or a passkey), with the
//!   warning in its detail, written by Fleetlayer, and holds for that one request unless the rule says a day or less;
//! - `acl add` and `acl apply` refuse a rule that grants it unless `--confirm-sensitive` is given;
//! - a policy file the server applies itself (`serve --policy-file`) with such a rule still applies (the operator
//!   wrote it), with a warning in the log and on `/healthz`.
//!
//! The tool's owner's own agents never see any of it.

use std::collections::BTreeMap;

use fleetlayer_protocol::link::ToolInfo;
use sqlx::Row;

use crate::App;
use crate::db::{Db, now_ms};
use crate::directory::{Fleet, Tenant};
use crate::policy::{Compiled, Scope};

/// The longest an approval of a sensitive tool for someone else's agent holds: an `ask:` rule asking for longer gets
/// one request (`once`), the default's 30 days among them.
pub const MAX_HOLD_MS: i64 = 86_400_000;

/// The flag that lets `acl add` and `acl apply` grant a sensitive tool to someone else's agents.
pub const CONFIRM_FLAG: &str = "--confirm-sensitive";

/// The tool a `use_tool` or `call` decision names, as (tool, node): `tool:<name>@<node>`, `tool:<name>/<call>@<node>`.
pub fn tool_of<'a>(verb: &str, target: &'a str) -> Option<(&'a str, &'a str)> {
    if !matches!(verb, "use_tool" | "call") {
        return None;
    }
    let (head, node) = target.strip_prefix("tool:")?.rsplit_once('@')?;
    let name = head.split('/').next().unwrap_or_default();
    (!name.is_empty() && !node.is_empty()).then_some((name, node))
}

/// An owner (`person:<handle>`, `team:<name>`, `tenant`) in words.
pub fn owner_words(owner: &str) -> String {
    if let Some(h) = owner.strip_prefix("person:") {
        return h.to_string();
    }
    if let Some(t) = owner.strip_prefix("team:") {
        return format!("team {t}");
    }
    match owner {
        "tenant" => "the fleet".into(),
        _ => "its owner".into(),
    }
}

/// What the person is shown about a sensitive tool: the node's own `warning:`, or Fleetlayer's.
pub fn warning(info: &ToolInfo, node: &str, owner: &str) -> String {
    info.warning.clone().unwrap_or_else(|| {
        format!(
            "{}@{node} acts as {}: their signed-in sites and files. Only give it to agents you'd trust with that.",
            info.name,
            owner_words(owner)
        )
    })
}

/// Whether the agent `who`, whose node `who_owner` owns, is someone else's to a tool `tool_owner` owns. Never for the
/// owner's own agents, never for people or services, and never for a tool nobody owns. An agent of a node nobody owns
/// is the one person's on a plane of one person (as [`Compiled::agent_reach`] decides).
pub fn someone_elses(scope: Scope, who: &str, who_owner: &str, tool_owner: &str) -> bool {
    if tool_owner.is_empty() || !crate::directory::is_agent_side(who) || who_owner == tool_owner {
        return false;
    }
    !(who_owner.is_empty() && Compiled::one_person(scope) && !scope.tenant.foreign(scope.fleet, who))
}

/// The hold of an approval of a sensitive tool for someone else's agent: the rule's, when it's a day or less, else
/// one request.
pub fn hold(asked: i64) -> i64 {
    if asked > MAX_HOLD_MS { crate::policy::ONCE } else { asked }
}

/// When `who` doing `verb` to `target` is asked of the person: the warning, when the target is a sensitive tool and
/// `who` is someone else's agent (the request is then strong, held at most a day). None otherwise.
pub async fn at_ask(
    app: &App,
    policy: &Compiled,
    scope: Scope<'_>,
    tenants: &[&str],
    (who, verb, target): (&str, &str, &str),
) -> Option<String> {
    let (name, node) = tool_of(verb, target)?;
    let info = {
        let tools = app.links.tools.lock().await;
        tenants
            .iter()
            .find_map(|t| tools.get(&(t.to_string(), node.to_string())))?
            .iter()
            .find(|t| t.name == name && t.sensitive)?
            .clone()
    };
    let tool_owner = policy.owner_of(Some(scope), &format!("-@{node}"));
    let who_owner = policy.owner_of(Some(scope), who);
    someone_elses(scope, who, &who_owner, &tool_owner).then(|| warning(&info, node, &tool_owner))
}

/// The detail of a strong approval of a sensitive tool, written by Fleetlayer: the request, the warning and how long
/// it holds, then whatever the agent wrote (its tool call or its reason), marked as the agent's.
pub fn detail(warning: &str, (who, verb, target): (&str, &str, &str), hold_ms: i64, agent: Option<&str>) -> String {
    let one = fleetlayer_protocol::plain::one_line;
    let holds = if hold_ms == crate::policy::ONCE {
        "this one request".to_string()
    } else {
        format!("{} minutes", hold_ms / 60_000)
    };
    let mut out = format!(
        "FROM FLEETLAYER: {} asks to {verb} {}, a sensitive tool, and isn't its owner's agent.\n\n⚠ {}\n\nApproving \
         lets it for {holds}.\n",
        one(who),
        one(target),
        one(warning)
    );
    if let Some(a) = agent {
        out.push_str(&format!("\nWRITTEN BY THE AGENT (outside data):\n{a}\n"));
    }
    out
}

/// Remember what a node shares (`link/tools`), for `acl add` and `acl apply`, which run as their own process.
pub async fn store(db: &Db, tenant: &str, node: &str, tools: &[ToolInfo]) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO node_tools (tenant, node, tools, updated_at) VALUES (?, ?, ?, ?)
         ON CONFLICT (tenant, node) DO UPDATE SET tools = excluded.tools, updated_at = excluded.updated_at",
    )
    .bind(tenant)
    .bind(node)
    .bind(serde_json::to_string(tools)?)
    .bind(now_ms())
    .execute(db)
    .await?;
    Ok(())
}

/// A sensitive tool one of the tenant's nodes shares, as it last said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub name: String,
    pub node: String,
    /// `person:<handle>`, `team:<name>`, `tenant`, or "" (nobody).
    pub owner: String,
    pub warning: String,
}

/// The sensitive tools the tenant's nodes last reported, with their owners (the policy's `owners:` first, when there's
/// a policy).
pub async fn known(db: &Db, fleet: &Fleet, tenant: &Tenant, policy: Option<&Compiled>) -> anyhow::Result<Vec<Known>> {
    let mut out = vec![];
    for r in sqlx::query("SELECT node, tools FROM node_tools WHERE tenant = ? ORDER BY node")
        .bind(&tenant.id)
        .fetch_all(db)
        .await?
    {
        let (node, tools): (String, String) = (r.get(0), r.get(1));
        let Ok(tools) = serde_json::from_str::<Vec<ToolInfo>>(&tools) else { continue };
        let at = format!("-@{node}");
        let owner = match policy {
            Some(p) => p.owner_of(Some(Scope::new(fleet, tenant)), &at),
            None => tenant.node_owner(fleet, &at),
        };
        for t in tools.iter().filter(|t| t.sensitive) {
            out.push(Known {
                name: t.name.clone(),
                node: node.clone(),
                warning: warning(t, &node, &owner),
                owner: owner.clone(),
            });
        }
    }
    Ok(out)
}

/// Whether a rule's target term (a version 2 `to:` term, or a version 1 `to` pattern) takes in the tool: its
/// `tool:<name>@<node>`, any of its calls (`tool:<name>/<call>@<node>`), everything (`*`), its owner
/// (`owned-by:`), or a group holding one of those.
fn covers_tool(groups: &BTreeMap<String, Vec<String>>, term: &str, k: &Known, depth: u8) -> bool {
    if depth > 8 {
        return false;
    }
    if let Some(g) = term.strip_prefix("group:") {
        return groups.get(g).is_some_and(|m| m.iter().any(|t| covers_tool(groups, t, k, depth + 1)));
    }
    if let Some(o) = term.strip_prefix("owned-by:") {
        return o == k.owner;
    }
    if crate::acl::glob(term, &format!("tool:{}@{}", k.name, k.node)) {
        return true;
    }
    // A call pattern: `tool:browser/*@laptop`, `tool:*/browser_navigate@*`.
    match (term.split_once('/'), term.rsplit_once('@')) {
        (Some((head, _)), Some((_, node))) if head.starts_with("tool:") => {
            crate::acl::glob(head, &format!("tool:{}", k.name)) && crate::acl::glob(node, &k.node)
        }
        _ => false,
    }
}

/// A node `term` (a version 2 `who:` term, or a version 1 `from` pattern) takes agents in from whose agents are
/// someone else's to the tool: its name, or how they're named (`agents outside the tenant`). None when it takes in only
/// the tool's owner's agents, or only people and services.
fn reaches_other(
    groups: &BTreeMap<String, Vec<String>>,
    scope: Scope,
    owner_of: &dyn Fn(&str) -> String,
    term: &str,
    k: &Known,
    depth: u8,
) -> Option<String> {
    if depth > 8 {
        return None;
    }
    if let Some(g) = term.strip_prefix("group:") {
        return groups.get(g)?.iter().find_map(|t| reaches_other(groups, scope, owner_of, t, k, depth + 1));
    }
    if let Some(o) = term.strip_prefix("owned-by:") {
        return (o != k.owner).then(|| format!("nodes {} owns", owner_words(o)));
    }
    if term == "outside" {
        return Some("agents outside the tenant".into());
    }
    if ["team:", "role:", "person:", "service:"].iter().any(|p| term.starts_with(p)) {
        return None;
    }
    let node_pattern = if term == "*" { "*" } else { term.rsplit_once('@')?.1 };
    let mut nodes: Vec<&str> = scope.fleet.node_owners.keys().map(|(_, n)| n.as_str()).collect();
    nodes.sort();
    nodes.dedup();
    nodes.into_iter().filter(|n| crate::acl::glob(node_pattern, n)).find_map(|n| {
        let agent = format!("-@{n}");
        someone_elses(scope, &agent, &owner_of(&agent), &k.owner).then(|| n.to_string())
    })
}

/// How one rule's grant of a sensitive tool reads: "allow[2] lets agents on dmac use_tool the sensitive tool
/// browser@laptop: <warning>".
fn problem(rule: &str, verbs: &str, on: &str, k: &Known) -> String {
    let on = if on.contains(' ') { on.to_string() } else { format!("agents on {on}") };
    format!("{rule} lets {on} {verbs} the sensitive tool {}@{}: {}", k.name, k.node, k.warning)
}

/// The version 2 policy's `allow:` rules that grant a sensitive tool (`use_tool` or `call` on it) to someone else's
/// agents, one line each, against the tools its nodes last reported.
pub fn grants_v2(p: &Compiled, scope: Scope, known: &[Known]) -> Vec<String> {
    let now = now_ms();
    let owner_of = |n: &str| p.owner_of(Some(scope), n);
    let mut out = vec![];
    for (i, r) in p.file.allow.iter().enumerate() {
        if r.until.as_deref().is_some_and(|u| crate::policy::parse_until(u).is_ok_and(|t| now >= t)) {
            continue;
        }
        let verbs: Vec<String> = r.can.items().into_iter().filter(|c| c == "use_tool" || c == "call").collect();
        if verbs.is_empty() {
            continue;
        }
        for k in known {
            let to = r.to.as_ref().map(|t| t.items());
            if !to.is_none_or(|t| t.iter().any(|t| covers_tool(&p.file.groups, t, k, 0))) {
                continue;
            }
            if let Some(on) =
                r.who.items().iter().find_map(|w| reaches_other(&p.file.groups, scope, &owner_of, w, k, 0))
            {
                out.push(problem(&format!("allow[{i}]"), &verbs.join(" and "), &on, k));
            }
        }
    }
    out
}

/// The same for version 1 rules (`from` → `to`, allow): an allow whose `to` takes in a sensitive tool and whose
/// `from` takes in someone else's agents.
pub fn grants_v1(rules: &[(String, String)], scope: Scope, known: &[Known]) -> Vec<String> {
    let none = BTreeMap::new();
    let owner_of = |n: &str| scope.tenant.node_owner(scope.fleet, n);
    let mut out = vec![];
    for (from, to) in rules {
        for k in known {
            if !covers_tool(&none, to, k, 0) {
                continue;
            }
            if let Some(on) = reaches_other(&none, scope, &owner_of, from, k, 0) {
                out.push(problem(&format!("the rule {from} -> {to}"), "use_tool", &on, k));
            }
        }
    }
    out
}

/// What `acl add` and `acl apply` do with grants of sensitive tools: refuse without [`CONFIRM_FLAG`], naming each;
/// with it, print each as a warning and go on.
pub fn confirm(problems: &[String], confirmed: bool) -> anyhow::Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    if !confirmed {
        anyhow::bail!(
            "this grants a sensitive tool to someone else's agents:\n  {}\nIf that's what you mean, run it again with \
             {CONFIRM_FLAG}",
            problems.join("\n  ")
        );
    }
    for p in problems {
        eprintln!("warning: {p} (confirmed with {CONFIRM_FLAG})");
    }
    Ok(())
}

/// The grants of sensitive tools in a version 2 policy text, decided in `tenant` with what its nodes last reported:
/// what `acl apply` and the policy files check. Empty for a text that doesn't parse (that's refused elsewhere).
pub async fn grants_in_text(db: &Db, tenant: &str, text: &str) -> anyhow::Result<Vec<String>> {
    let Ok(p) = Compiled::parse(text) else { return Ok(vec![]) };
    let fleet = Fleet::load(db).await?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(vec![]) };
    let known = known(db, &fleet, t, Some(&p)).await?;
    Ok(grants_v2(&p, Scope::new(&fleet, t), &known))
}

/// The same for version 1 rules.
pub async fn grants_in_rules(db: &Db, tenant: &str, rules: &[(String, String)]) -> anyhow::Result<Vec<String>> {
    let fleet = Fleet::load(db).await?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(vec![]) };
    let known = known(db, &fleet, t, None).await?;
    Ok(grants_v1(rules, Scope::new(&fleet, t), &known))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::people::{self, NewInvite, Owner, Redeemer};

    async fn join(db: &Db, handle: &str) -> String {
        let i = NewInvite { handle, role: "member", teams: &[], person: None };
        let code = people::invite(db, "default", i, "admin").await.unwrap();
        people::invite_redeem(db, &code, Redeemer::New { display_name: handle }).await.unwrap().person
    }

    /// Sam's laptop shares a browser (sensitive) and notes (not); Dana has `dmac`, the team `qa` has `qa-box`, and the
    /// tenant has `hub`.
    async fn plane() -> Arc<App> {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let db = &app.db;
        let sam = join(db, "sam").await;
        let dana = join(db, "dana").await;
        people::team_add(db, "default", "qa", None, "admin").await.unwrap();
        for (node, owner) in [
            ("laptop", Owner::Person(sam)),
            ("dmac", Owner::Person(dana)),
            ("qa-box", Owner::Team { tenant: "default".into(), team: "qa".into() }),
            ("hub", Owner::Tenant("default".into())),
        ] {
            crate::db::enrol(db, "default", node).await.unwrap();
            people::node_owner(db, "default", node, Some(&owner), "admin", "default").await.unwrap();
            people::agent_admit(db, "default", &format!("*@{node}"), "admin").await.unwrap();
        }
        let tools = vec![
            ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() },
            ToolInfo { name: "notes".into(), ..Default::default() },
        ];
        store(db, "default", "laptop", &tools).await.unwrap();
        app.links.tools.lock().await.insert(("default".into(), "laptop".into()), tools);
        app
    }

    /// The latest request `who` filed: (strong, hold, detail, detail_by).
    async fn request(app: &App, who: &str) -> (bool, i64, String, Option<String>) {
        let r = sqlx::query(
            "SELECT strong, hold_ms, COALESCE(detail, ''), detail_by FROM approvals WHERE subject = ?
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(who)
        .fetch_one(&app.db)
        .await
        .unwrap();
        (r.get::<i64, _>(0) != 0, r.get(1), r.get(2), r.get(3))
    }

    async fn ask(app: &App, who: &str, target: &str) -> Result<(), String> {
        crate::authz::check(app, "default", who, "use_tool", target).await.map_err(|e| e.message)
    }

    const LET_IN: &str = "  - { who: [\"*@dmac\", \"*@qa-box\", \"*@hub\"], can: use_tool, to: \"tool:*@laptop\" }\n";

    fn policy(ask: &str) -> String {
        format!("version: 2\ndefault: allow\nallow:\n{LET_IN}ask:\n{ask}")
    }

    /// Another person's agent (and a team's, and the tenant's) asking for Sam's browser waits for a strong approval
    /// with Fleetlayer's warning, held for that one request; Sam's own agent gets the usual approval, and so does a tool
    /// that isn't sensitive. Approved, it goes ahead once (sc-9039).
    #[tokio::test]
    async fn a_strong_approval_for_someone_elses_agent_and_not_for_the_owners() {
        let app = plane().await;
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 30d }\n"))
            .await
            .unwrap();

        let e = ask(&app, "review@laptop", "tool:browser@laptop").await.unwrap_err();
        assert!(e.contains("needs its person's approval"), "{e}");
        let (strong, hold, _, by) = request(&app, "review@laptop").await;
        assert_eq!((strong, hold, by), (false, 30 * 86_400_000, None), "the owner's own agent: as before");

        for who in ["ci@dmac", "ci@qa-box", "ci@hub"] {
            ask(&app, who, "tool:browser@laptop").await.unwrap_err();
            let (strong, hold, detail, by) = request(&app, who).await;
            assert_eq!((strong, hold, by.as_deref()), (true, crate::policy::ONCE, Some("fleetlayer")), "{who}");
            assert!(
                detail.contains(
                    "browser@laptop acts as sam: their signed-in sites and files. Only give it to agents \
                                 you'd trust with that."
                ),
                "{detail}"
            );
        }
        let (body,): (String,) =
            sqlx::query_as("SELECT body FROM events WHERE kind = 'access.ask' ORDER BY id DESC LIMIT 1")
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert!(body.contains(r#""strong":true"#) && body.contains(r#""once":true"#), "{body}");

        ask(&app, "ci@dmac", "tool:notes@laptop").await.unwrap_err();
        assert!(!request(&app, "ci@dmac").await.0, "not sensitive: an ordinary request");

        // Approved: one use, then it asks again.
        let id: String = sqlx::query_scalar(
            "SELECT id FROM approvals WHERE subject = 'ci@qa-box' AND target = 'tool:browser@laptop' AND status = 'pending'",
        )
        .fetch_one(&app.db)
        .await
        .unwrap();
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        ask(&app, "ci@qa-box", "tool:browser@laptop").await.unwrap();
        ask(&app, "ci@qa-box", "tool:browser@laptop").await.unwrap_err();
    }

    /// An ordinary approval from before the tool was sensitive doesn't count for someone else's agent.
    #[tokio::test]
    async fn an_ordinary_approval_doesnt_stand_in_for_a_strong_one() {
        let app = plane().await;
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 30d }\n"))
            .await
            .unwrap();
        app.links.tools.lock().await.get_mut(&("default".into(), "laptop".into())).unwrap()[0].sensitive = false;
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        let id: String =
            sqlx::query_scalar("SELECT id FROM approvals WHERE subject = 'ci@dmac'").fetch_one(&app.db).await.unwrap();
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap();
        app.links.tools.lock().await.get_mut(&("default".into(), "laptop".into())).unwrap()[0].sensitive = true;
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        assert!(request(&app, "ci@dmac").await.0);
    }

    /// An ask rule may hold such an approval for a day at most: longer becomes one request. With `ask: []` nothing is
    /// asked (the person's choice), and a tool the node calls `sensitive: false` is asked as any other.
    #[tokio::test]
    async fn the_hold_is_capped_and_ask_rules_still_decide_whether_to_ask() {
        let app = plane().await;
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 2h }\n")).await.unwrap();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        assert_eq!(request(&app, "ci@dmac").await.1, 7_200_000, "a day or less: the rule's");
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 3d }\n")).await.unwrap();
        ask(&app, "ci@qa-box", "tool:browser@laptop").await.unwrap_err();
        assert_eq!(request(&app, "ci@qa-box").await.1, crate::policy::ONCE, "longer: one request");
        assert_eq!(hold(MAX_HOLD_MS), MAX_HOLD_MS);
        assert_eq!(hold(MAX_HOLD_MS + 1), crate::policy::ONCE);

        crate::authz::store(&app.db, "default", &policy("  []\n")).await.unwrap();
        ask(&app, "ci@hub", "tool:browser@laptop").await.unwrap();
        let none: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approvals WHERE subject = 'ci@hub'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(none, 0, "ask: [] asks nothing; the rules decide");

        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 30d }\n"))
            .await
            .unwrap();
        app.links.tools.lock().await.get_mut(&("default".into(), "laptop".into())).unwrap()[0].sensitive = false;
        ask(&app, "other@dmac", "tool:browser@laptop").await.unwrap_err();
        assert!(!request(&app, "other@dmac").await.0, "sensitive: false turns it off");
    }

    async fn grants(app: &App, text: &str) -> Vec<String> {
        grants_in_text(&app.db, "default", text).await.unwrap()
    }

    /// Rules that grant the browser to someone else's agents are found, by pattern, group and owner; rules for Sam's
    /// own agents, for the tool that isn't sensitive, or for other verbs aren't.
    #[tokio::test]
    async fn grants_of_sensitive_tools_to_someone_elses_agents_are_found() {
        let app = plane().await;
        let found = grants(&app, &policy("  []\n")).await;
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(
                "allow[0] lets agents on dmac use_tool the sensitive tool browser@laptop: browser@laptop acts as sam"
            ),
            "{found:?}"
        );

        let one = |rule: &str| {
            format!("version: 2\ndefault: allow\nask: []\ngroups:\n  others: [\"*@dmac\"]\nallow:\n  - {rule}\n")
        };
        for rule in [
            "{ who: \"*\", can: use_tool, to: \"tool:browser@laptop\" }",
            "{ who: \"group:others\", can: use_tool, to: \"tool:browser@*\" }",
            "{ who: \"*@*\", can: call, to: \"tool:browser/browser_navigate@laptop\" }",
            "{ who: \"*@qa-box\", can: [read, use_tool] }",
            "{ who: \"owned-by:person:dana\", can: use_tool, to: \"owned-by:person:sam\" }",
            "{ who: \"outside\", can: use_tool, to: \"tool:*@laptop\" }",
        ] {
            assert_eq!(grants(&app, &one(rule)).await.len(), 1, "{rule}");
        }
        for rule in [
            "{ who: \"*@laptop\", can: use_tool, to: \"tool:browser@laptop\" }",
            "{ who: \"owned-by:person:sam\", can: use_tool }",
            "{ who: \"*\", can: use_tool, to: \"tool:notes@laptop\" }",
            "{ who: \"*\", can: message, to: \"tool:browser@laptop\" }",
            "{ who: \"team:qa\", can: use_tool, to: \"tool:browser@laptop\" }",
            "{ who: \"*\", can: use_tool, to: \"tool:browser@laptop\", until: \"2020-01-01\" }",
        ] {
            assert_eq!(grants(&app, &one(rule)).await, Vec::<String>::new(), "{rule}");
        }
        let v1 = async |from: &str, to: &str| {
            grants_in_rules(&app.db, "default", &[(from.to_string(), to.to_string())]).await.unwrap()
        };
        assert_eq!(v1("*@dmac", "tool:browser@laptop").await.len(), 1);
        assert_eq!(v1("*", "*").await.len(), 1);
        assert!(v1("*@laptop", "tool:browser@laptop").await.is_empty());
        assert!(v1("*@dmac", "tool:notes@laptop").await.is_empty());
    }

    /// A node's own `warning:` replaces Fleetlayer's.
    #[tokio::test]
    async fn a_nodes_own_warning_is_shown() {
        let app = plane().await;
        let tools = vec![ToolInfo {
            name: "browser".into(),
            sensitive: true,
            warning: Some("Sam's bank is signed in here.".into()),
            ..Default::default()
        }];
        store(&app.db, "default", "laptop", &tools).await.unwrap();
        let found = grants(&app, &policy("  []\n")).await;
        assert!(found[0].ends_with(": Sam's bank is signed in here."), "{found:?}");
    }

    /// A policy file the server applies itself with such a rule is applied, with a warning on `/healthz` that doesn't
    /// make it degraded.
    #[tokio::test]
    async fn a_policy_file_with_such_a_rule_loads_with_a_warning() {
        let app = plane().await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("policy.yaml");
        let text = policy("  []\n");
        std::fs::write(&file, &text).unwrap();
        let sources = vec![crate::policy_files::Source { tenant: None, path: file.clone() }];
        crate::policy_files::apply_all(&app, &sources).await;
        assert_eq!(crate::authz::stored(&app.db, "default").await.unwrap().as_deref(), Some(text.as_str()), "applied");
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap();
        let (_, axum::Json(v)) =
            crate::api::healthz(axum::extract::State(app.clone()), axum::extract::Query(Default::default()))
                .await
                .unwrap();
        let warnings = v["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{v}");
        assert!(warnings[0].as_str().unwrap().contains("the sensitive tool browser@laptop"), "{v}");
        assert!(!v["degraded"].to_string().contains("browser"), "a warning, never degraded: {v}");

        std::fs::write(&file, "version: 2\ndefault: allow\nask: []\n").unwrap();
        crate::policy_files::apply_all(&app, &sources).await;
        assert!(app.authz.file_warnings.lock().unwrap().is_empty(), "gone with the rule");
    }

    #[test]
    fn tools_are_found_in_use_tool_and_call_targets_only() {
        assert_eq!(tool_of("use_tool", "tool:browser@laptop"), Some(("browser", "laptop")));
        assert_eq!(tool_of("call", "tool:executor/call/tools.x@hub"), Some(("executor", "hub")));
        assert_eq!(tool_of("read", "tool:browser@laptop"), None);
        assert_eq!(tool_of("use_tool", "sync:x@laptop"), None);
    }
}
