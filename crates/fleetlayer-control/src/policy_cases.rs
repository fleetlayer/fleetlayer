//! Policies' suggestions and tests (`acl suggest`, `acl test`), split from policy.rs.

use super::*;

// ---------------------------------------------------------------- suggestions

/// The smallest `only` rules that allow what each subject did: `observed` is (subject, verb, target). Subjects are
/// grouped by node (`*@node`) when `by_node`, so a rule covers the node's sessions together.
pub fn suggest(observed: &[(String, String, String)], by_node: bool) -> String {
    let mut by: BTreeMap<(String, String), std::collections::BTreeSet<String>> = BTreeMap::new();
    for (who, verb, target) in observed {
        let who = if by_node {
            who.rsplit_once('@').map_or(who.clone(), |(_, node)| format!("*@{node}"))
        } else {
            who.clone()
        };
        by.entry((who, verb.clone())).or_default().insert(target.clone());
    }
    if by.is_empty() {
        return "# Nothing observed in that time.\n".into();
    }
    let mut out = String::from(
        "# Suggested from what each subject did; review before adding them under only: (or audit: only:).\nonly:\n",
    );
    for ((who, verb), targets) in by {
        let list: Vec<String> = targets.iter().map(|t| format!("{t:?}")).collect();
        out.push_str(&format!("  - who: {who:?}\n    can: {verb}\n    to: [{}]\n", list.join(", ")));
    }
    out
}

// ---------------------------------------------------------------- tests of a policy

/// One expected decision, for `acl test`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub from: String,
    pub can: String,
    pub to: String,
    pub expect: String,
    #[serde(default)]
    pub reply: bool,
    /// For a person (`from: person:<handle>`): their role in the tenant (`admin` or `member`, the default) and teams.
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub teams: Vec<String>,
    /// Who owns the nodes the case names: `person:<handle>`, `team:<name>` or `tenant`. Offline, every node the case
    /// names (its `from`'s and its `to`'s) is this owner's, or [`CASE_PERSON`]'s when none is given; in a real tenant,
    /// it replaces the owner of `from`'s node only.
    #[serde(default)]
    pub owner: Option<String>,
    /// Who started the target session (`<tab>@<node>`, `plugin:<name>@<node>` or `-@<node>`), so rules about
    /// `children` can be tested.
    #[serde(default, rename = "startedBy")]
    pub started_by: Option<String>,
}

/// The person who owns the nodes of an offline case that names no `owner`.
pub const CASE_PERSON: &str = "someone";

impl Case {
    /// The fleet and tenant this case is decided in: `real` (the control plane's tenant, with its members, teams and
    /// nodes' owners) with the case's `owner`, `role` and `teams` laid over it, or offline a tenant made up from the
    /// case, where every node it names has an owner so what an agent reaches is modelled, never assumed.
    pub(super) fn world(&self, real: Option<(&Fleet, &crate::directory::Tenant)>) -> (Fleet, crate::directory::Tenant) {
        let (mut fleet, mut t) = match real {
            Some((f, t)) => (f.clone(), t.clone()),
            None => {
                let mut t = crate::directory::Tenant { id: "test".into(), slug: "test".into(), ..Default::default() };
                t.agents.push("*".into());
                (Fleet::default(), t)
            }
        };
        if let Some(handle) = self.from.strip_prefix("person:") {
            case_person(&mut t, handle);
            let person = t.people.get_mut(handle).expect("just added");
            if let Some(role) = &self.role {
                person.role = role.clone();
            }
            if !self.teams.is_empty() {
                person.teams = self.teams.clone();
            }
            for team in &self.teams {
                t.teams.entry(team.clone()).or_insert(None);
            }
        }
        let nodes: Vec<&str> = match real {
            Some(_) if self.owner.is_some() => crate::directory::node_of(&self.from).into_iter().collect(),
            Some(_) => vec![],
            None => [&self.from, &self.to].into_iter().filter_map(|n| crate::directory::node_of(n)).collect(),
        };
        if !nodes.is_empty() {
            let default_owner = format!("person:{CASE_PERSON}");
            let owner = self.owner.as_deref().unwrap_or(&default_owner);
            let o = if owner == "tenant" {
                Some(crate::people::Owner::Tenant(t.id.clone()))
            } else if let Some(team) = owner.strip_prefix("team:") {
                t.teams.entry(team.into()).or_insert(None);
                Some(crate::people::Owner::Team { tenant: t.id.clone(), team: team.into() })
            } else {
                owner.strip_prefix("person:").map(|h| crate::people::Owner::Person(case_person(&mut t, h)))
            };
            for node in nodes {
                fleet.set_node_owner(&t.id, node, o.clone());
                // A node the case names is enrolled for the case, and its agents admitted as `node add` admits a
                // person's node by default: otherwise a case about a node the real tenant doesn't have is refused
                // for membership before any rule is read, and a `deny` case passes for the wrong reason.
                let admitted = format!("*@{node}");
                if !t.agents.contains(&admitted) {
                    t.agents.push(admitted);
                }
            }
        }
        (fleet, t)
    }
}

/// The ID of the person `handle` in `t`, added as a member when they aren't one.
fn case_person(t: &mut crate::directory::Tenant, handle: &str) -> String {
    if let Some(p) = t.people.get(handle) {
        return p.id.clone();
    }
    let id = format!("p_case_{handle}");
    t.people.insert(handle.into(), crate::directory::Person { id: id.clone(), role: "member".into(), teams: vec![] });
    t.handles.insert(id.clone(), handle.into());
    id
}

/// Check `cases` against `policy`; returns the failures as sentences. Each case is decided in `real` (the control
/// plane's tenant) when given, else offline in a tenant made up from it ([`Case::world`]).
pub fn run_cases(
    policy: &Compiled,
    cases: &[Case],
    real: Option<(&Fleet, &crate::directory::Tenant)>,
) -> anyhow::Result<Vec<String>> {
    let mut failures = vec![];
    for c in cases {
        let want = match c.expect.as_str() {
            "allow" => true,
            "deny" => false,
            e => anyhow::bail!("expect is allow or deny (got {e})"),
        };
        // Offline, a case about an agent that names no owner and no starter is decided outside any tenant, as `acl test`
        // always decided it: there's nothing to model reach from, and inventing an owner would refuse what the real
        // tenant allows (a deployer's existing tests). Cases that give an owner are decided in a tenant made from them.
        let plain = real.is_none() && c.owner.is_none() && c.started_by.is_none() && !c.from.starts_with("person:");
        let (fleet, tenant) = c.world(real);
        let child = c.started_by.as_deref() == Some(c.from.as_str());
        let scope = (!plain).then(|| Scope { child, ..Scope::new(&fleet, &tenant) });
        let d = policy.decide_in(scope, &c.from, &c.can, &c.to, c.reply)?;
        let refusal = policy.people_refusal(&d, &c.from, &c.can, &c.to);
        let allowed = d.allowed && refusal.is_none();
        if allowed != want {
            failures.push(format!(
                "{} {} {}: expected {}, got {} because {}",
                c.from,
                c.can,
                c.to,
                c.expect,
                if allowed { "allow" } else { "deny" },
                refusal.unwrap_or_else(|| d.because.join(", "))
            ));
        }
    }
    Ok(failures)
}
