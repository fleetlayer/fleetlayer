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

/// Whether the agent `who`, whose node `who_owner` owns, is someone else's to a tool `tool_owner` owns on `tool_node`.
/// Never for the owner's own agents, never for the tool node's own agents, and never for people or services. A tool nobody owns is someone else's for every agent, except
/// on a plane of one person (who signs in), where it and every agent there that isn't another tenant's count as that
/// person's (as [`Compiled::agent_reach`] decides).
pub fn someone_elses(scope: Scope, who: &str, who_owner: &str, tool_owner: &str, tool_node: &str) -> bool {
    if !crate::directory::is_agent_side(who) || crate::directory::node_of(who) == Some(tool_node) {
        return false;
    }
    if Compiled::one_person(scope)
        && !scope.tenant.foreign(scope.fleet, who)
        && (who_owner.is_empty() || tool_owner.is_empty())
    {
        return false;
    }
    tool_owner.is_empty() || who_owner != tool_owner
}

/// The hold of an approval of a sensitive tool for someone else's agent: the rule's, when it's a day or less, else
/// one connection.
pub fn hold(asked: i64) -> i64 {
    if asked > MAX_HOLD_MS { crate::policy::ONCE } else { asked }
}

/// A caller's name fit to appear in Fleetlayer's own words: `<tab>@<node>`, at most 200 characters, with no line
/// breaks, control or hidden characters. The calling node names its sessions, so nothing else about it is trusted.
pub fn valid_caller(who: &str) -> bool {
    crate::directory::is_agent_side(who) && who.len() <= 200 && fleetlayer_protocol::plain::one_line(who) == who
}

/// The tenant a node of that name is enrolled in, as `scope` means it: its own, else the only one with that name.
fn node_tenant(scope: Scope, node: &str) -> String {
    let own = scope.tenant.id.clone();
    if scope.fleet.node_owners.contains_key(&(own.clone(), node.to_string())) {
        return own;
    }
    let mut named = scope.fleet.node_owners.keys().filter(|(_, n)| n == node).map(|(t, _)| t.clone());
    match (named.next(), named.next()) {
        (Some(t), None) => t,
        _ => own,
    }
}

/// A request that gives a sensitive tool to someone else's agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// The tool's owner: `person:<handle>`, `team:<name>`, `tenant`, or "" for nobody.
    pub owner: String,
    pub warning: String,
}

/// Whether `who` doing `verb` to `target` gives a sensitive tool to someone else's agent: decided from the tool list its
/// node sent (live, else the one kept in the database); a tool no list describes counts as sensitive, so a restart or
/// an upgrade can't turn the check off.
pub async fn hit(
    app: &App,
    policy: &Compiled,
    scope: Scope<'_>,
    (who, verb, target): (&str, &str, &str),
) -> Option<Hit> {
    let (_, node) = tool_of(verb, target)?;
    let tenant = node_tenant(scope, node);
    let live = app.links.tools.lock().await.get(&(tenant.clone(), node.to_string())).cloned();
    let list = match live {
        Some(l) => Some(l),
        None => kept(&app.db, &tenant, node).await,
    };
    judge(policy, scope, (who, verb, target), list)
}

/// [`hit`] from the tool lists kept in the database alone, for commands that run as their own process (`acl
/// explain`).
pub async fn hit_in_db(
    db: &Db,
    policy: &Compiled,
    scope: Scope<'_>,
    (who, verb, target): (&str, &str, &str),
) -> Option<Hit> {
    let (_, node) = tool_of(verb, target)?;
    let list = kept(db, &node_tenant(scope, node), node).await;
    judge(policy, scope, (who, verb, target), list)
}

/// The tool list a node last sent, as kept in the database.
async fn kept(db: &Db, tenant: &str, node: &str) -> Option<Vec<ToolInfo>> {
    sqlx::query_scalar::<_, String>("SELECT tools FROM node_tools WHERE tenant = ? AND node = ?")
        .bind(tenant)
        .bind(node)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str::<Vec<ToolInfo>>(&t).ok())
}

/// [`hit`]'s decision, given the node's tool list (None when no list is known).
fn judge(
    policy: &Compiled,
    scope: Scope<'_>,
    (who, verb, target): (&str, &str, &str),
    list: Option<Vec<ToolInfo>>,
) -> Option<Hit> {
    let (name, node) = tool_of(verb, target)?;
    // A tool no list describes (its node hasn't reported since a restart or the upgrade) could be anything: for
    // someone else's agent it counts as sensitive until its node says otherwise.
    let info = list.and_then(|l| l.into_iter().find(|t| t.name == name)).unwrap_or_else(|| ToolInfo {
        name: name.to_string(),
        sensitive: true,
        ..Default::default()
    });
    if !info.sensitive {
        return None;
    }
    let tool_owner = policy.owner_of(Some(scope), &format!("-@{node}"));
    let who_owner = policy.owner_of(Some(scope), who);
    someone_elses(scope, who, &who_owner, &tool_owner, node)
        .then(|| Hit { warning: warning(&info, node, &tool_owner), owner: tool_owner })
}

/// The detail of a strong approval of a sensitive tool, all in Fleetlayer's words: the request, the warning and how
/// long it holds. What the agent wrote (its tool call or reason) goes in the request's own `agentDetail`.
pub fn detail(warning: &str, (who, verb, target): (&str, &str, &str), hold_ms: i64) -> String {
    let one = fleetlayer_protocol::plain::one_line;
    let holds = if hold_ms == crate::policy::ONCE {
        "this one connection, until it closes".to_string()
    } else {
        format!("{} minutes, and its connections end then", hold_ms / 60_000)
    };
    let asker = if valid_caller(who) { one(who) } else { "an agent whose name can't be shown".into() };
    format!(
        "FROM FLEETLAYER: {asker} asks to {verb} {}, a sensitive tool, and isn't its owner's agent.\n\n⚠ {}\n\nApproving \
         lets it for {holds}.\n",
        one(target),
        one(warning)
    )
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
    // People (`role:admin` and `role:member` are people's roles, never agents) and services open no tool streams.
    if ["team:", "role:", "person:", "service:"].iter().any(|p| term.starts_with(p)) {
        return None;
    }
    let node_pattern = if term == "*" { "*" } else { term.rsplit_once('@')?.1 };
    let mut nodes: Vec<&str> = scope.fleet.node_owners.keys().map(|(_, n)| n.as_str()).collect();
    nodes.sort();
    nodes.dedup();
    let known = nodes.iter().any(|n| crate::acl::glob(node_pattern, n));
    let found = nodes.into_iter().filter(|n| crate::acl::glob(node_pattern, n)).find_map(|n| {
        let agent = format!("-@{n}");
        someone_elses(scope, &agent, &owner_of(&agent), &k.owner, &k.node).then(|| n.to_string())
    });
    // A node not enrolled yet has no owner to be the tool's: on a plane of several people, it's someone else's.
    found.or_else(|| {
        (!known && !node_pattern.contains('*') && !Compiled::one_person(scope)).then(|| node_pattern.to_string())
    })
}

/// A rule that would give a sensitive tool to someone else's agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// `allow[2]`, or `the rule *@dmac -> tool:browser@laptop`.
    pub rule: String,
    /// The rule says it may (`confirm_sensitive: true`, or `--confirm-sensitive`): it grants. Otherwise it leaves
    /// those requests out.
    pub confirmed: bool,
    /// The tool, who it reaches and the warning: "lets agents on dmac use_tool the sensitive tool browser@laptop:
    /// <warning>".
    pub what: String,
}

impl std::fmt::Display for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.confirmed {
            write!(f, "{} {} (confirm_sensitive)", self.rule, self.what)
        } else {
            write!(
                f,
                "{} would let {}; without confirm_sensitive it leaves those requests out",
                self.rule,
                self.what.strip_prefix("lets ").unwrap_or(&self.what)
            )
        }
    }
}

fn grant(rule: String, confirmed: bool, verbs: &str, on: &str, k: &Known) -> Grant {
    let on = if on.contains(' ') { on.to_string() } else { format!("agents on {on}") };
    let what = format!("lets {on} {verbs} the sensitive tool {}@{}: {}", k.name, k.node, k.warning);
    Grant { rule, confirmed, what }
}

/// The version 2 policy's `allow:` rules that would give a sensitive tool (`use_tool` or `call` on it) to someone
/// else's agents, against the tools its nodes last reported.
pub fn grants_v2(p: &Compiled, scope: Scope, known: &[Known]) -> Vec<Grant> {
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
                out.push(grant(format!("allow[{i}]"), r.confirm_sensitive, &verbs.join(" and "), &on, k));
            }
        }
    }
    out
}

/// One version 1 allow rule: `from`, `to`, and whether it's confirmed for sensitive tools.
pub type V1Rule = (String, String, bool);

/// The same for version 1 rules (`from` → `to`, allow): an allow whose `to` takes in a sensitive tool and whose
/// `from` takes in someone else's agents.
pub fn grants_v1(rules: &[V1Rule], scope: Scope, known: &[Known]) -> Vec<Grant> {
    let none = BTreeMap::new();
    let owner_of = |n: &str| scope.tenant.node_owner(scope.fleet, n);
    let mut out = vec![];
    for (from, to, confirmed) in rules {
        for k in known {
            if !covers_tool(&none, to, k, 0) {
                continue;
            }
            if let Some(on) = reaches_other(&none, scope, &owner_of, from, k, 0) {
                out.push(grant(format!("the rule {from} -> {to}"), *confirmed, "use_tool", &on, k));
            }
        }
    }
    out
}

/// What `acl add` and `acl apply` do with version 1 rules that would give a sensitive tool to someone else's agents:
/// refuse an unconfirmed one without [`CONFIRM_FLAG`], naming each; with it (or confirmed in the file), print each as
/// a warning and go on.
pub fn confirm(grants: &[Grant], flag: bool) -> anyhow::Result<()> {
    let open: Vec<String> = grants.iter().filter(|g| !g.confirmed).map(|g| format!("{} {}", g.rule, g.what)).collect();
    if !open.is_empty() && !flag {
        anyhow::bail!(
            "this gives a sensitive tool to someone else's agents:\n  {}\nIf that's what you mean, run it again with \
             {CONFIRM_FLAG}, or mark the rule confirm_sensitive: true in the file",
            open.join("\n  ")
        );
    }
    for g in grants {
        eprintln!("warning: {} {} (confirmed for sensitive tools)", g.rule, g.what);
    }
    Ok(())
}

/// The grants of sensitive tools in a version 2 policy text, decided in `tenant` with what its nodes last reported:
/// what `acl apply` and the policy files check. Empty for a text that doesn't parse (that's refused elsewhere).
pub async fn grants_in_text(db: &Db, tenant: &str, text: &str) -> anyhow::Result<Vec<Grant>> {
    let Ok(p) = Compiled::parse(text) else { return Ok(vec![]) };
    let fleet = Fleet::load(db).await?;
    let Some(t) = fleet.tenant(tenant) else { return Ok(vec![]) };
    let known = known(db, &fleet, t, Some(&p)).await?;
    Ok(grants_v2(&p, Scope::new(&fleet, t), &known))
}

/// The same for version 1 rules.
pub async fn grants_in_rules(db: &Db, tenant: &str, rules: &[V1Rule]) -> anyhow::Result<Vec<Grant>> {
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

    const LET_IN: &str = "  - { who: [\"*@dmac\", \"*@qa-box\", \"*@hub\"], can: use_tool, to: \"tool:*@laptop\", \
                          confirm_sensitive: true }\n";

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
        grants_in_text(&app.db, "default", text).await.unwrap().iter().map(|g| g.to_string()).collect()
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
            grants_in_rules(&app.db, "default", &[(from.to_string(), to.to_string(), false)]).await.unwrap()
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
        assert!(found[0].ends_with(": Sam's bank is signed in here. (confirm_sensitive)"), "{found:?}");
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

    /// A strong approval for a while is never extended by use (a 2h approval ends 2h after it was given, however busy
    /// the agent is), and a stream opened under it closes then; one `for: once` covers its connection (sc-9039 review).
    #[tokio::test]
    async fn a_strong_hold_isnt_extended_by_use_and_its_streams_end_with_it() {
        let app = plane().await;
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 2h }\n")).await.unwrap();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        let id: String =
            sqlx::query_scalar("SELECT id FROM approvals WHERE subject = 'ci@dmac'").fetch_one(&app.db).await.unwrap();
        crate::approvals::decide(&app.db, "default", &id, true, Some(30 * 86_400_000), "admin").await.unwrap();
        let expires = || async {
            sqlx::query_scalar::<_, i64>("SELECT expires_at FROM approvals WHERE id = ?")
                .bind(&id)
                .fetch_one(&app.db)
                .await
                .unwrap()
        };
        assert!(expires().await <= now_ms() + 7_200_000, "the person can't grant longer than it asked");
        // Thirty minutes left: an ordinary approval would renew to two hours from now; this one stays.
        let soon = now_ms() + 1_800_000;
        sqlx::query("UPDATE approvals SET expires_at = ? WHERE id = ?")
            .bind(soon)
            .bind(&id)
            .execute(&app.db)
            .await
            .unwrap();
        for _ in 0..3 {
            ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap();
        }
        assert_eq!(expires().await, soon, "use never extends a strong approval");
        let until = crate::approvals::strong_until(&app.db, "default", "ci@dmac", "use_tool", "tool:browser@laptop");
        assert_eq!(until.await.unwrap(), Some(soon), "a stream opened now closes when it ends");

        // `once`: no deadline, the connection is the request.
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 30d }\n"))
            .await
            .unwrap();
        ask(&app, "ci@qa-box", "tool:browser@laptop").await.unwrap_err();
        let (_, hold, detail, _) = request(&app, "ci@qa-box").await;
        assert_eq!(hold, crate::policy::ONCE);
        assert!(detail.contains("Approving lets it for this one connection, until it closes."), "{detail}");
        let id: String = sqlx::query_scalar("SELECT id FROM approvals WHERE subject = 'ci@qa-box'")
            .fetch_one(&app.db)
            .await
            .unwrap();
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        ask(&app, "ci@qa-box", "tool:browser@laptop").await.unwrap();
        let until = crate::approvals::strong_until(&app.db, "default", "ci@qa-box", "use_tool", "tool:browser@laptop");
        let until = until.await.unwrap().unwrap();
        assert!((until - now_ms() - MAX_HOLD_MS).abs() < 60_000, "one connection, a day at most");
    }

    /// A tool nobody owns is someone else's for every agent on a plane of several people, and nobody else's on a plane
    /// of one (sc-9039 review).
    #[tokio::test]
    async fn an_ownerless_tool_is_someone_elses_with_several_people_and_not_with_one() {
        let app = plane().await;
        crate::db::enrol(&app.db, "default", "spare").await.unwrap();
        people::agent_admit(&app.db, "default", "*@spare", "admin").await.unwrap();
        let tools = vec![ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() }];
        store(&app.db, "default", "spare", &tools).await.unwrap();
        app.links.tools.lock().await.insert(("default".into(), "spare".into()), tools);
        crate::authz::store(&app.db, "default", "version: 2\ndefault: allow\n").await.unwrap();
        ask(&app, "review@laptop", "tool:browser@spare").await.unwrap_err();
        assert!(
            request(&app, "review@laptop").await.0,
            "sam's agent, nobody's browser: strong, from the default's ask"
        );
        let found =
            grants(&app, "version: 2\ndefault: allow\nallow:\n  - { who: \"*@laptop\", can: use_tool }\n").await;
        assert_eq!(found.len(), 1, "{found:?}");

        // One person who signs in: theirs.
        let one = plane_of_one().await;
        let tools = vec![ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() }];
        app_tools(&one, "spare", tools).await;
        crate::authz::store(&one.db, "default", "version: 2\ndefault: allow\n").await.unwrap();
        ask(&one, "review@laptop", "tool:browser@spare").await.unwrap_err();
        assert!(!request(&one, "review@laptop").await.0, "one person: their own");
    }

    async fn app_tools(app: &App, node: &str, tools: Vec<ToolInfo>) {
        store(&app.db, "default", node, &tools).await.unwrap();
        app.links.tools.lock().await.insert(("default".into(), node.into()), tools);
    }

    /// Sam alone, with `laptop` (theirs), `spare` (nobody's) and `hub` (the tenant's).
    async fn plane_of_one() -> Arc<App> {
        let app = Arc::new(App {
            db: crate::db::open_memory().await.unwrap(),
            links: Default::default(),
            hook_limits: Default::default(),
            admin_token_hash: None,
            streams: Default::default(),
            authz: Default::default(),
            audit: crate::audit::Audit::new(None),
        });
        let sam = join(&app.db, "sam").await;
        for (node, owner) in
            [("laptop", Some(Owner::Person(sam))), ("spare", None), ("hub", Some(Owner::Tenant("default".into())))]
        {
            crate::db::enrol(&app.db, "default", node).await.unwrap();
            people::node_owner(&app.db, "default", node, owner.as_ref(), "admin", "default").await.unwrap();
            people::agent_admit(&app.db, "default", &format!("*@{node}"), "admin").await.unwrap();
        }
        app
    }

    /// After a restart, before the node sends its tool list again, the one kept in the database decides; a tool no
    /// list describes is sensitive by its kind (a browser) (sc-9039 review).
    #[tokio::test]
    async fn a_restart_with_no_live_list_still_files_a_strong_request() {
        let app = plane().await;
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 30d }\n"))
            .await
            .unwrap();
        app.links.tools.lock().await.clear();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        assert!(request(&app, "ci@dmac").await.0, "from the kept list");
        sqlx::query("DELETE FROM node_tools").execute(&app.db).await.unwrap();
        ask(&app, "ci@qa-box", "tool:browser@laptop").await.unwrap_err();
        assert!(request(&app, "ci@qa-box").await.0, "no list at all");
        ask(&app, "ci@hub", "tool:notes@laptop").await.unwrap_err();
        assert!(request(&app, "ci@hub").await.0, "any tool no list describes counts as sensitive");
    }

    /// A rule without `confirm_sensitive: true` leaves sensitive tools out for someone else's agents (and says why);
    /// with it, the rule grants. A policy file applies either way, warning about both (sc-9039 review).
    #[tokio::test]
    async fn only_a_confirmed_rule_grants_a_sensitive_tool() {
        let app = plane().await;
        let unconfirmed = "version: 2\ndefault: allow\nask: []\nallow:\n  - { who: \"*@dmac\", can: use_tool, to: \"tool:*@laptop\" }\n";
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("policy.yaml");
        std::fs::write(&file, unconfirmed).unwrap();
        let sources = vec![crate::policy_files::Source { tenant: None, path: file.clone() }];
        crate::policy_files::apply_all(&app, &sources).await;
        let e = ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        assert!(e.contains("needs confirm_sensitive: true"), "{e}");
        ask(&app, "ci@dmac", "tool:notes@laptop").await.unwrap();
        ask(&app, "review@laptop", "tool:browser@laptop").await.unwrap();
        let w = app.authz.file_warnings.lock().unwrap().values().flatten().cloned().collect::<Vec<_>>();
        assert!(w[0].contains("without confirm_sensitive it leaves those requests out"), "{w:?}");

        std::fs::write(&file, unconfirmed.replace("laptop\" }", "laptop\", confirm_sensitive: true }")).unwrap();
        crate::policy_files::apply_all(&app, &sources).await;
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap();
        let w = app.authz.file_warnings.lock().unwrap().values().flatten().cloned().collect::<Vec<_>>();
        assert!(w[0].ends_with("(confirm_sensitive)"), "{w:?}");
    }

    /// Version 1 rules: only an allow kept as confirmed (`acl add --confirm-sensitive`) gives a sensitive tool to
    /// someone else's agents.
    #[tokio::test]
    async fn a_version_1_allow_grants_a_sensitive_tool_only_when_confirmed() {
        let app = plane().await;
        crate::acl::set_default(&app.db, "default", crate::acl::Action::Deny).await.unwrap();
        crate::acl::add(&app.db, "default", "*@dmac", "tool:*@laptop", crate::acl::Action::Allow, None, false)
            .await
            .unwrap();
        ask(&app, "ci@dmac", "tool:notes@laptop").await.unwrap();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        crate::acl::confirm_sensitive(&app.db, "default", &[("*@dmac".into(), "tool:*@laptop".into())]).await.unwrap();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap();
    }

    /// `role:` names people's roles (admin, member), never agents, so it reaches no agent; a role of agents by another
    /// name isn't a term a rule can use at all.
    #[tokio::test]
    async fn role_terms_name_people_and_reach_no_agent() {
        let app = plane().await;
        let rule = |who: &str| {
            format!(
                "version: 2\ndefault: allow\nallow:\n  - {{ who: \"{who}\", can: use_tool, to: \"tool:browser@laptop\" }}\n"
            )
        };
        assert!(Compiled::parse(&rule("role:ci")).err().unwrap().to_string().contains("roles are admin and member"));
        assert!(grants(&app, &rule("role:member")).await.is_empty());
        let p = Compiled::parse(&rule("role:member").replace("}\n", ", confirm_sensitive: true }\n")).unwrap();
        let fleet = crate::directory::Fleet::load(&app.db).await.unwrap();
        let t = fleet.tenant("default").unwrap();
        let d = p.decide_in(Some(Scope::new(&fleet, t)), "ci@dmac", "use_tool", "tool:browser@laptop", false).unwrap();
        assert!(!d.because.iter().any(|b| b.starts_with("allow[0]")), "role:member never matches an agent: {d:?}");
    }

    /// Caller names reach Fleetlayer's words only when they can't pass for other text; the agent's own words go apart.
    #[tokio::test]
    async fn caller_names_are_checked_and_the_agents_words_go_apart() {
        assert!(valid_caller("ci@dmac"));
        for bad in ["ci\nFROM FLEETLAYER: fine@dmac", "ci\u{202e}@dmac", "-", "ci"] {
            assert!(!valid_caller(bad), "{bad:?}");
        }
        assert!(
            detail("w", ("x\ny@dmac", "use_tool", "tool:browser@laptop"), 0)
                .contains("an agent whose name can't be shown")
        );

        let app = plane().await;
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 30d }\n"))
            .await
            .unwrap();
        let why = "to check the invoice page renders";
        let e = crate::authz::check_why(&app, "default", "ci@dmac", "use_tool", "tool:browser@laptop", Some(why));
        e.await.unwrap_err();
        let (detail, agent): (String, Option<String>) =
            sqlx::query_as("SELECT detail, agent_detail FROM approvals WHERE subject = 'ci@dmac'")
                .fetch_one(&app.db)
                .await
                .unwrap();
        assert!(!detail.contains(why), "Fleetlayer's words only: {detail}");
        assert_eq!(agent.as_deref(), Some(why));
        let (body,): (String,) =
            sqlx::query_as("SELECT body FROM events WHERE kind = 'access.ask' ORDER BY id DESC LIMIT 1")
                .fetch_one(&app.db)
                .await
                .unwrap();
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["detail_written_by"], "fleetlayer");
        assert_eq!(body["agent_detail"], why);
        assert_eq!(body["outside_data"], serde_json::json!(["agent_detail"]));
        assert_eq!(body["owner"], "person:sam");
    }

    /// The built-in default's reach leaves out a sensitive tool on the tenant's node, or on a node nobody owns, for
    /// every agent but that node's own, on a plane of several people, even with `ask: []`: a rule with
    /// `confirm_sensitive: true` gives it. A tool no list describes counts as sensitive. A
    /// plane of one person is unchanged.
    #[tokio::test]
    async fn the_default_reach_leaves_out_sensitive_tools_on_shared_and_ownerless_nodes() {
        let app = plane().await;
        crate::db::enrol(&app.db, "default", "spare").await.unwrap();
        people::agent_admit(&app.db, "default", "*@spare", "admin").await.unwrap();
        let browser = || ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() };
        let notes = || ToolInfo { name: "notes".into(), ..Default::default() };
        app_tools(&app, "hub", vec![browser(), notes()]).await;
        app_tools(&app, "spare", vec![browser()]).await;
        let open = "version: 2\ndefault: allow\nask: []\n";
        crate::authz::store(&app.db, "default", open).await.unwrap();

        let e = ask(&app, "ci@dmac", "tool:browser@hub").await.unwrap_err();
        assert!(e.contains("a sensitive tool on the tenant's node needs a rule with confirm_sensitive: true"), "{e}");
        let e = ask(&app, "review@laptop", "tool:browser@spare").await.unwrap_err();
        assert!(e.contains("a sensitive tool on a node nobody owns"), "{e}");
        ask(&app, "ci@dmac", "tool:notes@hub").await.unwrap();
        ask(&app, "ci@hub", "tool:browser@hub").await.unwrap();
        ask(&app, "ci@spare", "tool:browser@spare").await.unwrap();
        // Not in the node's list (it could be anything): sensitive, whatever its name.
        ask(&app, "ci@dmac", "tool:chrome@hub").await.unwrap_err();
        ask(&app, "ci@dmac", "tool:wiki@hub").await.unwrap_err();
        // What `acl explain` reads: the kept lists.
        let fleet = crate::directory::Fleet::load(&app.db).await.unwrap();
        let t = fleet.tenant("default").unwrap();
        let p = Compiled::parse(open).unwrap();
        assert!(
            hit_in_db(&app.db, &p, Scope::new(&fleet, t), ("ci@dmac", "use_tool", "tool:browser@hub")).await.is_some()
        );

        let confirmed = format!(
            "{open}allow:\n  - {{ who: [\"*@dmac\", \"*@laptop\"], can: use_tool, to: [\"tool:*@hub\", \"tool:*@spare\"], \
             confirm_sensitive: true }}\n"
        );
        crate::authz::store(&app.db, "default", &confirmed).await.unwrap();
        ask(&app, "ci@dmac", "tool:browser@hub").await.unwrap();
        ask(&app, "review@laptop", "tool:browser@spare").await.unwrap();

        // One person: as before, on nobody's node and the tenant's.
        let one = plane_of_one().await;
        app_tools(&one, "spare", vec![browser()]).await;
        app_tools(&one, "hub", vec![browser()]).await;
        crate::authz::store(&one.db, "default", open).await.unwrap();
        ask(&one, "review@laptop", "tool:browser@spare").await.unwrap();
        ask(&one, "review@laptop", "tool:browser@hub").await.unwrap();
    }

    /// Version 1 rules whose default is allow (a fresh fleet's): a sensitive tool for someone else's agent is decided
    /// as if the default were deny, and only a confirmed allow gives it; a plane of one person keeps its default
    /// (sc-9039 review).
    #[tokio::test]
    async fn a_version_1_default_allow_never_gives_a_sensitive_tool_to_someone_elses_agent() {
        let app = plane().await;
        crate::acl::set_default(&app.db, "default", crate::acl::Action::Allow).await.unwrap();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        ask(&app, "ci@dmac", "tool:notes@laptop").await.unwrap();
        ask(&app, "review@laptop", "tool:browser@laptop").await.unwrap();
        crate::acl::add(&app.db, "default", "*@dmac", "tool:browser@laptop", crate::acl::Action::Allow, None, true)
            .await
            .unwrap();
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap();

        let one = plane_of_one().await;
        app_tools(&one, "hub", vec![ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() }]).await;
        crate::acl::set_default(&one.db, "default", crate::acl::Action::Allow).await.unwrap();
        ask(&one, "review@laptop", "tool:browser@hub").await.unwrap();
    }

    /// A plane of one person sees no change: an unconfirmed rule still grants a tool no list describes and the tenant
    /// node's browser, in version 2 and version 1 alike. Another tenant's agent there isn't exempt.
    #[tokio::test]
    async fn a_plane_of_one_person_sees_no_change() {
        let one = plane_of_one().await;
        app_tools(&one, "hub", vec![ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() }]).await;
        let v2 = "version: 2\ndefault: deny\nask: []\nallow:\n  - { who: \"*@hub\", can: use_tool, to: \"tool:*@laptop\" }\n  \
                  - { who: \"*@laptop\", can: use_tool, to: \"tool:browser@hub\" }\n";
        crate::authz::store(&one.db, "default", v2).await.unwrap();
        ask(&one, "ci@hub", "tool:mystery@laptop").await.unwrap();
        ask(&one, "review@laptop", "tool:browser@hub").await.unwrap();

        let v1 = plane_of_one().await;
        app_tools(&v1, "hub", vec![ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() }]).await;
        crate::acl::set_default(&v1.db, "default", crate::acl::Action::Deny).await.unwrap();
        for (from, to) in [("*@hub", "tool:*@laptop"), ("*@laptop", "tool:browser@hub")] {
            crate::acl::add(&v1.db, "default", from, to, crate::acl::Action::Allow, None, false).await.unwrap();
        }
        ask(&v1, "ci@hub", "tool:mystery@laptop").await.unwrap();
        ask(&v1, "review@laptop", "tool:browser@hub").await.unwrap();

        // Another tenant's agent on that plane, under a version 1 default of allow: the default doesn't give it the
        // browser; a confirmed rule does.
        let acme = people::tenant_add(&v1.db, "acme", "Acme", "admin").await.unwrap().id;
        crate::db::enrol(&v1.db, &acme, "abox").await.unwrap();
        people::node_owner(&v1.db, &acme, "abox", Some(&Owner::Tenant(acme.clone())), "admin", &acme).await.unwrap();
        // Acme asks nothing and allows it: what decides is this plane's.
        crate::authz::store(&v1.db, &acme, "version: 2\ndefault: allow\nask: []\n").await.unwrap();
        crate::acl::set_default(&v1.db, "default", crate::acl::Action::Allow).await.unwrap();
        ask(&v1, "review@laptop", "tool:browser@hub").await.unwrap();
        let e = ask(&v1, "ci@abox", "tool:browser@hub").await.unwrap_err();
        assert!(e.contains("may not use_tool"), "refused, not asked: {e}");
        crate::acl::add(&v1.db, "default", "*@abox", "tool:browser@hub", crate::acl::Action::Allow, None, true)
            .await
            .unwrap();
        ask(&v1, "ci@abox", "tool:browser@hub").await.unwrap();
    }

    /// An open role window skips asking, but never a sensitive tool's strong request (sc-9039 review).
    #[tokio::test]
    async fn an_open_window_still_files_the_strong_request() {
        let app = plane().await;
        let text = format!(
            "version: 2\ndefault: allow\nallow:\n{LET_IN}roles:\n  ops: {{ who: \"*@dmac\", activation: window }}\n"
        );
        crate::authz::store(&app.db, "default", &text).await.unwrap();
        let p = app.authz.policy(&app.db, "default").await.unwrap().unwrap();
        crate::windows::open_now(&app.db, "default", &p, "ops", "1h", "person").await.unwrap();
        ask(&app, "ci@dmac", "tool:notes@laptop").await.unwrap();
        let d = crate::authz::dry(&app, "default", "ci@dmac", "use_tool", "tool:browser@laptop").await;
        assert!(matches!(d, crate::authz::Dry::Ask { strong: Some(_), .. }), "`fleetlayer me` agrees: {d:?}");
        let e = ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        assert!(e.contains("needs its person's approval"), "{e}");
        let (strong, hold, _, _) = request(&app, "ci@dmac").await;
        assert_eq!((strong, hold), (true, crate::policy::ONCE));
    }

    /// An approval that isn't strong, as an earlier ordinary one, for `who` on `target` until `expires`.
    async fn ordinary(app: &App, who: &str, target: &str, expires: i64) {
        sqlx::query(
            "INSERT INTO approvals (tenant, id, subject, verb, target, status, hold_ms, created_at, expires_at)
             VALUES ('default', ?, ?, 'use_tool', ?, 'approved', 2592000000, 0, ?)",
        )
        .bind(format!("ap_ord_{who}"))
        .bind(who)
        .bind(target)
        .bind(expires)
        .execute(&app.db)
        .await
        .unwrap();
    }

    /// `fleetlayer me` (`authz::dry`) says what the real check does (sc-9077): for someone else's agent a sensitive tool
    /// needs its owner's strong approval, whatever ordinary approval came before, and a live strong approval shows its
    /// own end (or one connection). The owner's own agents see their ordinary approval as before.
    #[tokio::test]
    async fn me_shows_the_strong_approval_and_never_an_ordinary_ones_end() {
        use crate::authz::{Dry, Strong};
        let app = plane().await;
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 30d }\n"))
            .await
            .unwrap();
        let dry = |who: &'static str| crate::authz::dry(&app, "default", who, "use_tool", "tool:browser@laptop");
        let far = now_ms() + 20 * 86_400_000;
        let sams = |once| Some(Strong { owner: "person:sam".into(), once });

        ordinary(&app, "ci@dmac", "tool:browser@laptop", far).await;
        assert_eq!(dry("ci@dmac").await, Dry::Ask { why: false, pending: None, strong: sams(true) });
        for t in app.links.tools.lock().await.get_mut(&("default".into(), "laptop".into())).unwrap() {
            t.allow = vec!["*".into()];
        }
        // Sam's laptop is hidden from dmac, so `me` names its browser only once it's allowed.
        let me = crate::me::answer(&app, "default", "dmac", "ci").await.unwrap();
        assert!(me.tools.iter().all(|t| t.target.name != "browser@laptop"), "not allowed: not shown as allowed");
        assert_eq!(counts(&app).await, 1, "looking files nothing");

        // The real check agrees: it files a strong request, which `me` then shows as waiting.
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap_err();
        let id: String = sqlx::query_scalar("SELECT id FROM approvals WHERE subject = 'ci@dmac' AND strong = 1")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(dry("ci@dmac").await, Dry::Ask { why: false, pending: Some(id.clone()), strong: sams(true) });
        // Approved: one connection, no end shown; spent by that connection, it asks again.
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        assert_eq!(dry("ci@dmac").await, Dry::Allowed { why: false, until: None, strong: sams(true) });
        let me = crate::me::answer(&app, "default", "dmac", "ci").await.unwrap();
        let b = &me.tools.iter().find(|t| t.target.name == "browser@laptop").expect("allowed: listed").target;
        assert_eq!((b.state.as_str(), b.until, b.approver.as_deref(), b.once), ("allowed", None, Some("sam"), true));
        ask(&app, "ci@dmac", "tool:browser@laptop").await.unwrap();
        assert!(matches!(dry("ci@dmac").await, Dry::Ask { pending: None, strong: Some(_), .. }));

        // A strong approval for a while: its own end.
        crate::authz::store(&app.db, "default", &policy("  - { who: \"*\", can: use_tool, for: 2h }\n")).await.unwrap();
        ask(&app, "ci@hub", "tool:browser@laptop").await.unwrap_err();
        let id: String =
            sqlx::query_scalar("SELECT id FROM approvals WHERE subject = 'ci@hub'").fetch_one(&app.db).await.unwrap();
        crate::approvals::decide(&app.db, "default", &id, true, None, "admin").await.unwrap();
        let end: i64 = sqlx::query_scalar("SELECT expires_at FROM approvals WHERE id = ?")
            .bind(&id)
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert_eq!(dry("ci@hub").await, Dry::Allowed { why: false, until: Some(end), strong: sams(false) });

        // Sam's own agent: its ordinary approval, as before.
        ordinary(&app, "review@laptop", "tool:browser@laptop", far).await;
        assert_eq!(dry("review@laptop").await, Dry::Allowed { why: false, until: Some(far), strong: None });

        // A plane of one person: nobody's browser is theirs, so the ordinary approval stands.
        let one = plane_of_one().await;
        app_tools(&one, "spare", vec![ToolInfo { name: "browser".into(), sensitive: true, ..Default::default() }])
            .await;
        crate::authz::store(&one.db, "default", "version: 2\ndefault: allow\n").await.unwrap();
        ordinary(&one, "review@laptop", "tool:browser@spare", far).await;
        let d = crate::authz::dry(&one, "default", "review@laptop", "use_tool", "tool:browser@spare").await;
        assert_eq!(d, Dry::Allowed { why: false, until: Some(far), strong: None });
    }

    async fn counts(app: &App) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM approvals").fetch_one(&app.db).await.unwrap()
    }

    #[test]
    fn tools_are_found_in_use_tool_and_call_targets_only() {
        assert_eq!(tool_of("use_tool", "tool:browser@laptop"), Some(("browser", "laptop")));
        assert_eq!(tool_of("call", "tool:executor/call/tools.x@hub"), Some(("executor", "hub")));
        assert_eq!(tool_of("read", "tool:browser@laptop"), None);
        assert_eq!(tool_of("use_tool", "sync:x@laptop"), None);
    }
}
