//! Who belongs where, as decisions need it (`docs/sso.md`, step 1b): a snapshot of every tenant's members (people and
//! agents), teams and roles, and of nodes' owners. Loaded from the tables of step 1a and kept until any of them changes
//! (every change to them queues an audit entry, so the outbox's sequence number says when).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sqlx::Row;

use crate::db::Db;
use crate::people::Owner;

/// A member of a tenant, as its policy sees them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    pub id: String,
    pub role: String,
    /// The teams they're in directly.
    pub teams: Vec<String>,
}

/// One tenant's members, teams and admitted agents.
#[derive(Debug, Clone, Default)]
pub struct Tenant {
    pub id: String,
    pub slug: String,
    /// By handle.
    pub people: BTreeMap<String, Person>,
    /// Handles by person ID.
    pub handles: HashMap<String, String>,
    /// Each team and its parent.
    pub teams: BTreeMap<String, Option<String>>,
    /// Agent patterns the tenant admitted (`finances@laptop`, `*@laptop`).
    pub agents: Vec<String>,
    /// Services with a `send` token of this tenant (`service:<name>`): members, like its people.
    pub services: Vec<String>,
    /// Its outside agents (sc-12800), by address lower-cased (`kiwi@muse`). Never members: each gets only what a rule
    /// names it for.
    pub outside_agents: BTreeMap<String, OutsideMember>,
}

/// An outside agent as the policy sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideMember {
    /// `person:<handle>`.
    pub owner: String,
    /// What its messages say it is.
    pub title: String,
}

/// A node as one tenant sees it ([`Tenant::seen_node`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen<'f> {
    /// No node of that name, or this tenant's own node with no owner.
    Nobody,
    /// This tenant's own node, or one whose owner belongs here, with its owner.
    Owned(&'f Owner),
    /// Another tenant's node, with its owner when it's the only node of that name (and it has one).
    Elsewhere(Option<&'f Owner>),
}

/// The whole deployment's membership.
#[derive(Debug, Clone, Default)]
pub struct Fleet {
    pub tenants: Vec<Tenant>,
    /// Every node, keyed by the tenant it's enrolled in and its name (a node's name is unique only within its tenant,
    /// the nodes table's key), with its owner when it has one. [`Tenant::owner_of_node`] picks the one a tenant means.
    pub node_owners: HashMap<(String, String), Option<Owner>>,
    /// Nodes a provisioner made for its machines (sc-9206), keyed like `node_owners`: what `machine:<provisioner>/<profile>`
    /// and `machine-owner` in rules decide by. Only the plane writes these, from a `link/node_provision` it accepted.
    pub machines: HashMap<(String, String), Machine>,
    /// Every webhook endpoint, keyed by its tenant and label, with the node that owns it (sc-10308): an endpoint is its
    /// node's owner's, as what's on a machine is.
    pub endpoints: HashMap<(String, String), Option<String>>,
}

/// A provisioned machine's node, as the plane recorded it (`provisioned_nodes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub provisioner: String,
    pub profile: String,
    /// Its owner's team (`nodes.owner` is `team:<this>`).
    pub team: String,
    /// The caller of the gated call that made it, shared in; None for a machine `wake_on` started.
    pub requested_by: Option<String>,
}

/// The node a subject or target is on: the part after the last `@` (`tool:browser@laptop` is on `laptop`).
pub fn node_of(name: &str) -> Option<&str> {
    if is_tenant_thing(name) {
        return None;
    }
    name.rsplit_once('@').map(|(_, n)| n).filter(|n| !n.is_empty())
}

/// Things that belong to a tenant rather than to a node: services, pages, apps, people, and the internet hosts its
/// agents may connect to (`host:`, decided in the tenant of the egress plugin that asks).
pub fn is_tenant_thing(name: &str) -> bool {
    ["service:", "page:", "app:", "person:", "host:"].iter().any(|k| name.starts_with(k))
}

/// A service sending as itself (`service:<name>`), not someone's data in one (`service:<name>/<owner>/…`).
pub fn is_service_sender(name: &str) -> bool {
    name.starts_with("service:") && !name.contains('/')
}

/// Agents, and what's on a node (tools, bundles, terminals): decided in the tenants of whoever's on either side.
pub fn is_agent_side(name: &str) -> bool {
    node_of(name).is_some()
}

impl Tenant {
    /// A team and every team above it: being in Platform puts you in Engineering too.
    pub fn with_parents(&self, team: &str) -> Vec<String> {
        let mut out = vec![];
        let mut cur = Some(team.to_string());
        while let Some(t) = cur {
            if out.contains(&t) {
                break;
            }
            cur = self.teams.get(&t).cloned().flatten();
            out.push(t);
        }
        out
    }

    /// Every team a member is in, directly or through a sub-team.
    pub fn teams_of(&self, handle: &str) -> BTreeSet<String> {
        self.people
            .get(handle)
            .map_or_else(BTreeSet::new, |p| p.teams.iter().flat_map(|t| self.with_parents(t)).collect())
    }

    /// The outside agent `name` is, if it's one of this tenant's (compared lower-cased, as kept).
    pub fn outside_agent(&self, name: &str) -> Option<&OutsideMember> {
        if self.outside_agents.is_empty() || !name.contains('@') {
            return None;
        }
        self.outside_agents.get(&name.to_lowercase())
    }

    /// Whether `name` (`person:<handle>`, an agent, or a tool or bundle on a node) is a member here. Never an outside
    /// agent, whatever patterns the tenant admitted.
    pub fn is_member(&self, fleet: &Fleet, name: &str) -> bool {
        if self.outside_agent(name).is_some() {
            return false;
        }
        if let Some(h) = name.strip_prefix("person:") {
            return self.people.contains_key(h);
        }
        if name.starts_with("service:") {
            return self.services.iter().any(|s| s == name);
        }
        let Some(node) = node_of(name) else { return false };
        let owner = match self.seen_node(fleet, node) {
            Seen::Owned(o) | Seen::Elsewhere(Some(o)) => Some(o),
            Seen::Nobody => None,
            // Several other tenants' nodes have that name: which one it is can't be told, so it's no member.
            Seen::Elsewhere(None) => return false,
        };
        // A team's or tenant's node: its agents are its tenant's, without being admitted.
        if owner.and_then(|o| o.tenant()) == Some(self.id.as_str()) {
            return true;
        }
        // Tools, bundles and terminals count as their node's.
        let candidates = [name.to_string(), format!("-@{node}")];
        if !self.agents.iter().any(|p| candidates.iter().any(|c| crate::acl::glob(p, c))) {
            return false;
        }
        match owner {
            // A person's agents count only while the person is a member.
            Some(Owner::Person(p)) => self.handles.contains_key(p),
            _ => true,
        }
    }

    /// Who owns a node's things, in this tenant's words: `person:<handle>`, `team:<name>`, `tenant`, or "" (nobody,
    /// or someone outside this tenant).
    pub fn node_owner(&self, fleet: &Fleet, name: &str) -> String {
        let Some(node) = node_of(name) else { return String::new() };
        match self.owner_of_node(fleet, node) {
            Some(Owner::Person(p)) => self.handles.get(p).map(|h| format!("person:{h}")).unwrap_or_default(),
            Some(Owner::Team { tenant, team }) if *tenant == self.id => format!("team:{team}"),
            Some(Owner::Tenant(t)) if *t == self.id => "tenant".into(),
            _ => String::new(),
        }
    }

    /// Who owns the webhook endpoint `label`, in this tenant's words: its owner node's owner, or "" for an endpoint no
    /// node owns (sc-10308).
    pub fn endpoint_owner(&self, fleet: &Fleet, label: &str) -> String {
        match fleet.endpoints.get(&(self.id.clone(), label.to_string())) {
            Some(Some(node)) => self.node_owner(fleet, &format!("-@{node}")),
            _ => String::new(),
        }
    }

    /// Whether `name` is on a node whose owner doesn't belong here (a person who isn't a member, another tenant or one
    /// of its teams), or on another tenant's node: unlike a node nobody owns, its agents reach nothing here by the
    /// built-in default (sc-9040), though an explicit rule may still let them.
    pub fn foreign(&self, fleet: &Fleet, name: &str) -> bool {
        let Some(node) = node_of(name) else { return false };
        match self.seen_node(fleet, node) {
            Seen::Owned(o) => !self.belongs_here(o),
            Seen::Elsewhere(_) => true,
            Seen::Nobody => false,
        }
    }

    /// The owner of the node called `node`, when this tenant knows it as one of its own or as one its own member,
    /// team or itself owns ([`Tenant::seen_node`]). None for a node nobody owns, and for another tenant's node.
    pub fn owner_of_node<'f>(&self, fleet: &'f Fleet, node: &str) -> Option<&'f Owner> {
        match self.seen_node(fleet, node) {
            Seen::Owned(o) => Some(o),
            _ => None,
        }
    }

    /// The node called `node`, as this tenant means it. Its own node of that name first (the tenant a request is routed
    /// in names its own nodes); otherwise the only node of that name, in any tenant, whose owner belongs here (a node
    /// enrolled in one tenant and owned by another, or by one of its people). Any other tenant's node of that name is
    /// [`Seen::Elsewhere`]: never lent its owner, and never counted as nobody's.
    pub fn seen_node<'f>(&self, fleet: &'f Fleet, node: &str) -> Seen<'f> {
        if let Some(o) = fleet.node_owners.get(&(self.id.clone(), node.to_string())) {
            return o.as_ref().map_or(Seen::Nobody, Seen::Owned);
        }
        let named: Vec<Option<&Owner>> =
            fleet.node_owners.iter().filter(|((_, n), _)| n == node).map(|(_, o)| o.as_ref()).collect();
        if named.is_empty() {
            return Seen::Nobody;
        }
        let here: Vec<&Owner> = named.iter().flatten().copied().filter(|o| self.belongs_here(o)).collect();
        match (here.as_slice(), named.as_slice()) {
            ([one], _) => Seen::Owned(one),
            (_, [one]) => Seen::Elsewhere(*one),
            _ => Seen::Elsewhere(None),
        }
    }

    /// Whether an owner is this tenant's: one of its people, one of its teams, or the tenant itself.
    fn belongs_here(&self, o: &Owner) -> bool {
        match o {
            Owner::Person(p) => self.handles.contains_key(p),
            _ => o.tenant() == Some(self.id.as_str()),
        }
    }
}

impl Fleet {
    /// Record the node `name`, enrolled in `tenant`, with its owner (tests, `acl test`'s cases).
    pub fn set_node_owner(&mut self, tenant: &str, name: &str, owner: Option<Owner>) {
        self.node_owners.insert((tenant.to_string(), name.to_string()), owner);
    }

    /// The machine node `node` of `tenant` is, if a provisioner made it.
    pub fn machine(&self, tenant: &str, node: &str) -> Option<&Machine> {
        self.machines.get(&(tenant.to_string(), node.to_string()))
    }

    pub async fn load(db: &Db) -> anyhow::Result<Fleet> {
        let mut tenants: BTreeMap<String, Tenant> = BTreeMap::new();
        for r in sqlx::query("SELECT id, slug FROM tenants ORDER BY created_at, id").fetch_all(db).await? {
            let id: String = r.get(0);
            tenants.insert(id.clone(), Tenant { id, slug: r.get(1), ..Default::default() });
        }
        // Someone who never signs in (`person add`) has the automation role, whatever the row says.
        for r in sqlx::query(
            "SELECT m.tenant, m.person, m.handle, CASE WHEN p.sign_in = 0 THEN 'automation' ELSE m.role END
             FROM members m JOIN people p ON p.id = m.person WHERE m.removed_at IS NULL",
        )
        .fetch_all(db)
        .await?
        {
            if let Some(t) = tenants.get_mut(&r.get::<String, _>(0)) {
                let (person, handle): (String, String) = (r.get(1), r.get(2));
                t.handles.insert(person.clone(), handle.clone());
                t.people.insert(handle, Person { id: person, role: r.get(3), teams: vec![] });
            }
        }
        for r in sqlx::query("SELECT tenant, name, parent FROM teams").fetch_all(db).await? {
            if let Some(t) = tenants.get_mut(&r.get::<String, _>(0)) {
                t.teams.insert(r.get(1), r.get(2));
            }
        }
        for r in sqlx::query("SELECT tenant, team, person FROM team_members").fetch_all(db).await? {
            if let Some(t) = tenants.get_mut(&r.get::<String, _>(0))
                && let Some(h) = t.handles.get(&r.get::<String, _>(2)).cloned()
                && let Some(p) = t.people.get_mut(&h)
            {
                p.teams.push(r.get(1));
            }
        }
        for r in sqlx::query("SELECT tenant, pattern FROM member_agents").fetch_all(db).await? {
            if let Some(t) = tenants.get_mut(&r.get::<String, _>(0)) {
                t.agents.push(r.get(1));
            }
        }
        for r in sqlx::query("SELECT tenant, name FROM api_tokens WHERE scope = 'send'").fetch_all(db).await? {
            if let Some(t) = tenants.get_mut(&r.get::<String, _>(0)) {
                t.services.push(format!("service:{}", r.get::<String, _>(1)));
            }
        }
        for r in sqlx::query("SELECT tenant, name_norm, label, owner, title FROM outside_agents").fetch_all(db).await? {
            if let Some(t) = tenants.get_mut(&r.get::<String, _>(0)) {
                let address = format!("{}@{}", r.get::<String, _>(1), r.get::<String, _>(2));
                t.outside_agents.insert(address, OutsideMember { owner: r.get(3), title: r.get(4) });
            }
        }
        let mut node_owners = HashMap::new();
        for r in sqlx::query("SELECT tenant, name, owner FROM nodes").fetch_all(db).await? {
            let owner = r.get::<Option<String>, _>(2).and_then(|o| Owner::parse(&o));
            node_owners.insert((r.get(0), r.get(1)), owner);
        }
        let mut machines = HashMap::new();
        for r in sqlx::query("SELECT tenant, node, provisioner, profile, team, requested_by FROM provisioned_nodes")
            .fetch_all(db)
            .await?
        {
            let m = Machine { provisioner: r.get(2), profile: r.get(3), team: r.get(4), requested_by: r.get(5) };
            machines.insert((r.get(0), r.get(1)), m);
        }
        // The deployment's first tenant first, as `tenant_or_first` picks it.
        let mut list: Vec<Tenant> = tenants.into_values().collect();
        let first = sqlx::query("SELECT id FROM tenants ORDER BY created_at, id LIMIT 1")
            .fetch_optional(db)
            .await?
            .map(|r| r.get::<String, _>(0));
        list.sort_by_key(|t| Some(&t.id) != first.as_ref());
        let mut endpoints = HashMap::new();
        for r in sqlx::query("SELECT tenant, label, owner FROM endpoints").fetch_all(db).await? {
            endpoints.insert((r.get(0), r.get(1)), r.get(2));
        }
        Ok(Fleet { tenants: list, node_owners, machines, endpoints })
    }

    /// A change marker: it moves whenever a table the snapshot reads changes (they all queue an audit entry).
    pub async fn version(db: &Db) -> anyhow::Result<String> {
        let seq = sqlx::query("SELECT seq FROM sqlite_sequence WHERE name = 'audit_outbox'")
            .fetch_optional(db)
            .await?
            .map(|r| r.get::<i64, _>(0))
            .unwrap_or(0);
        let nodes: i64 = sqlx::query("SELECT COUNT(*) FROM nodes").fetch_one(db).await?.get(0);
        // Send tokens make services members; adding or replacing one doesn't go through the audit outbox.
        let sends: i64 = sqlx::query(
            "SELECT COALESCE(SUM(created_at % 1000003), 0) + COUNT(*) FROM api_tokens WHERE scope = 'send'",
        )
        .fetch_one(db)
        .await?
        .get(0);
        // Provisioned machines decide `machine:` and `machine-owner`; each change to them is audited too, but count them
        // so a snapshot never lags one.
        let machines: i64 =
            sqlx::query_scalar("SELECT COUNT(*) + COALESCE(SUM(created_at % 1000003), 0) FROM provisioned_nodes")
                .fetch_one(db)
                .await?;
        // An endpoint's owner decides who reads its settings (sc-10308), and `endpoint owner` isn't audited: every
        // endpoint's owner, exactly.
        let endpoints: Option<String> = sqlx::query_scalar(
            "SELECT group_concat(id || '=' || COALESCE(owner, ''), ',') FROM (SELECT id, owner FROM endpoints ORDER BY id)",
        )
        .fetch_one(db)
        .await?;
        Ok(format!("{}/{}", seq * 1_000_000 + nodes + sends * 7 + machines * 13, endpoints.unwrap_or_default()))
    }

    pub fn tenant(&self, id_or_slug: &str) -> Option<&Tenant> {
        self.tenants.iter().find(|t| t.id == id_or_slug).or_else(|| self.tenants.iter().find(|t| t.slug == id_or_slug))
    }

    /// The tenants `name` is a member of.
    pub fn tenants_of(&self, name: &str) -> Vec<&Tenant> {
        self.tenants.iter().filter(|t| t.is_member(self, name)).collect()
    }

    /// The tenants that decide `who` doing something to `target`: every tenant either side is a member of. Things that
    /// belong to a tenant (services, pages, apps) are decided by the caller's chosen tenant instead.
    pub fn deciders(&self, who: &str, target: &str) -> Vec<&Tenant> {
        self.deciders_from(None, who, target)
    }

    /// [`Fleet::deciders`] for a request made with `home`'s credentials: a service sending as itself
    /// (`service:<name>`) is a member only of its send token's tenant, whatever other tenant has a token of that name.
    pub fn deciders_from(&self, home: Option<&str>, who: &str, target: &str) -> Vec<&Tenant> {
        let mut out = self.tenants_of(who);
        if let Some(h) = home
            && is_service_sender(who)
        {
            out.retain(|t| t.id == h);
        }
        if is_agent_side(target) {
            for t in self.tenants_of(target) {
                if !out.iter().any(|o| o.id == t.id) {
                    out.push(t);
                }
            }
        }
        out
    }

    /// Whether `name` is a member of a tenant other than `tenant`.
    pub fn elsewhere(&self, tenant: &str, name: &str) -> bool {
        self.tenants.iter().any(|t| t.id != tenant && t.is_member(self, name))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Acme and Home from `docs/sso.md`'s worked example.
    pub fn example() -> Fleet {
        let person = |id: &str, role: &str, teams: &[&str]| Person {
            id: id.into(),
            role: role.into(),
            teams: teams.iter().map(|t| t.to_string()).collect(),
        };
        let mut acme = Tenant { id: "t_acme".into(), slug: "acme".into(), ..Default::default() };
        acme.people.insert("a".into(), person("p_a", "admin", &["everyone", "engineering"]));
        acme.people.insert("c".into(), person("p_c", "admin", &["everyone", "platform"]));
        acme.people.insert("d".into(), person("p_d", "member", &["everyone", "support"]));
        for (team, parent) in
            [("everyone", None), ("engineering", None), ("platform", Some("engineering")), ("support", None)]
        {
            acme.teams.insert(team.into(), parent.map(String::from));
        }
        acme.agents = vec!["billing@laptop".into(), "finances@laptop".into(), "*@c-vm".into()];
        let mut home = Tenant { id: "default".into(), slug: "home".into(), ..Default::default() };
        home.people.insert("a".into(), person("p_a", "admin", &["everyone"]));
        home.people.insert("b".into(), person("p_b", "admin", &["everyone"]));
        home.teams.insert("everyone".into(), None);
        home.agents = vec!["recipes@laptop".into(), "finances@laptop".into()];
        for t in [&mut acme, &mut home] {
            t.handles = t.people.iter().map(|(h, p)| (p.id.clone(), h.clone())).collect();
        }
        let mut f = Fleet { tenants: vec![home, acme], ..Fleet::default() };
        // Enrolled in the deployment's first tenant, as `fleetlayer admin node add` does, whoever owns them.
        f.set_node_owner("default", "laptop", Some(Owner::Person("p_a".into())));
        f.set_node_owner("default", "c-vm", Some(Owner::Person("p_c".into())));
        f.set_node_owner(
            "default",
            "build-vm",
            Some(Owner::Team { tenant: "t_acme".into(), team: "engineering".into() }),
        );
        f
    }

    #[test]
    fn agents_are_members_where_admitted() {
        let f = example();
        let slugs = |n: &str| f.tenants_of(n).iter().map(|t| t.slug.clone()).collect::<Vec<_>>();
        assert_eq!(slugs("finances@laptop"), ["home", "acme"]);
        assert_eq!(slugs("recipes@laptop"), ["home"]);
        assert_eq!(slugs("billing@laptop"), ["acme"]);
        assert_eq!(slugs("x@build-vm"), ["acme"], "a team's node is its tenant's without being admitted");
        assert_eq!(slugs("tool:shell@build-vm"), ["acme"]);
        assert!(slugs("x@nowhere").is_empty());
        assert_eq!(slugs("person:b"), ["home"]);
        assert!(f.elsewhere("t_acme", "finances@laptop"));
        assert!(!f.elsewhere("t_acme", "billing@laptop"));
    }

    #[test]
    fn a_persons_agents_leave_with_them() {
        let mut f = example();
        let acme = f.tenants.iter_mut().find(|t| t.slug == "acme").unwrap();
        acme.people.remove("c");
        acme.handles.remove("p_c");
        assert!(f.tenants_of("x@c-vm").is_empty());
    }

    #[test]
    fn deciders_are_both_sides_tenants() {
        let f = example();
        let slugs = |w: &str, t: &str| f.deciders(w, t).iter().map(|t| t.slug.clone()).collect::<Vec<_>>();
        assert_eq!(slugs("recipes@laptop", "billing@laptop"), ["home", "acme"]);
        assert_eq!(slugs("billing@laptop", "channel:news"), ["acme"]);
        assert_eq!(slugs("billing@laptop", "service:pages"), ["acme"]);
    }

    #[test]
    fn teams_include_their_sub_teams_and_owners_are_in_the_tenants_words() {
        let f = example();
        let acme = f.tenant("acme").unwrap();
        assert_eq!(acme.teams_of("c").into_iter().collect::<Vec<_>>(), ["engineering", "everyone", "platform"]);
        assert_eq!(acme.node_owner(&f, "billing@laptop"), "person:a");
        assert_eq!(acme.node_owner(&f, "x@build-vm"), "team:engineering");
        assert_eq!(f.tenant("home").unwrap().node_owner(&f, "x@c-vm"), "", "C isn't in Home");
        assert!(f.tenant("home").unwrap().foreign(&f, "x@c-vm"), "and that's not the same as nobody's");
        assert!(!acme.foreign(&f, "x@c-vm"));
        // Another tenant's team's node is foreign too, never nobody's (sc-9040 review).
        assert!(f.tenant("home").unwrap().foreign(&f, "x@build-vm"));
        assert!(!acme.foreign(&f, "x@build-vm"));
        assert!(!acme.foreign(&f, "x@nowhere"), "a node nobody enrolled is nobody's");
    }

    /// Two tenants each with a node called `laptop`, owned by different people: each tenant sees its own node's owner,
    /// and a tenant without one sees the one owned by its member (sc-9040 review).
    #[test]
    fn node_owners_are_keyed_by_tenant_and_name() {
        let mut f = example();
        f.node_owners.clear();
        f.set_node_owner("default", "laptop", Some(Owner::Person("p_b".into())));
        f.set_node_owner("t_acme", "laptop", Some(Owner::Person("p_c".into())));
        let (home, acme) = (f.tenant("home").unwrap(), f.tenant("acme").unwrap());
        assert_eq!(home.node_owner(&f, "x@laptop"), "person:b");
        assert_eq!(acme.node_owner(&f, "x@laptop"), "person:c");
        // A third tenant with no laptop of its own, where only B is a member: B's.
        let mut third = Tenant { id: "t_third".into(), slug: "third".into(), ..Default::default() };
        third.people.insert("b".into(), Person { id: "p_b".into(), role: "member".into(), teams: vec![] });
        third.handles.insert("p_b".into(), "b".into());
        assert_eq!(third.node_owner(&f, "x@laptop"), "person:b");
        // Where neither owner belongs: other tenants' nodes, whose owners are never lent.
        third.handles.clear();
        third.people.clear();
        assert_eq!(third.owner_of_node(&f, "laptop"), None);
        assert!(third.foreign(&f, "x@laptop"), "another tenant's node, not nobody's");
        assert!(!third.is_member(&f, "x@laptop"));
        // An ownerless node of the tenant's own isn't lent another tenant's owner.
        f.set_node_owner("default", "laptop", None);
        assert_eq!(f.tenant("home").unwrap().node_owner(&f, "x@laptop"), "");
    }
}
